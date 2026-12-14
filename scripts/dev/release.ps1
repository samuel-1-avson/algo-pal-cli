<#
.SYNOPSIS
    Build, package, tag and publish an algopal release without GitHub Actions.

.DESCRIPTION
    The repository's Actions are unavailable (billing), so a release is cut from
    this host: build the Windows binary, zip it with the installer, hash it, tag
    the commit, push the tag, and create the GitHub release with `gh`.

    The result is what `scripts/install/install.ps1` downloads, so one install
    line - and one re-install line - keeps a machine current:

        irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1 | iex

    Preconditions: a clean working tree, `gh` logged in, and a commit you are
    willing to tag. The script never pushes the branch, only the tag.

.PARAMETER Version
    Tag to publish, for example v0.1.1. Default: v + the Cargo.toml version.

.PARAMETER Bump
    Increment the workspace version in Cargo.toml (patch) before building.

.PARAMETER Notes
    Release notes. Default: `gh --generate-notes` from the commits since the
    previous tag.

.PARAMETER SkipBuild
    Package whatever release binary already exists.

.PARAMETER NoPush
    Create the tag and the release locally; do not push the tag.

.PARAMETER DryRun
    Do every step except tagging and publishing, and print the artifact paths.

.EXAMPLE
    .\scripts\dev\release.ps1 -Bump

.EXAMPLE
    .\scripts\dev\release.ps1 -Version v0.2.0 -Notes 'Live 1 s series, OMS hardening'
#>
[CmdletBinding()]
param(
    [string]$Version,
    [switch]$Bump,
    [string]$Notes,
    [switch]$SkipBuild,
    [switch]$NoPush,
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Push-Location $root

function Step([string]$text) {
    Write-Host ''
    Write-Host "== $text" -ForegroundColor Cyan
}

function Invoke-Native([string]$what, [scriptblock]$block) {
    & $block
    if ($LASTEXITCODE -ne 0) { throw "$what failed with exit code $LASTEXITCODE" }
}

function Get-WorkspaceVersion {
    $lines = Get-Content -LiteralPath (Join-Path $root 'Cargo.toml')
    $inSection = $false
    foreach ($line in $lines) {
        if ($line -match '^\[workspace\.package\]') { $inSection = $true; continue }
        if ($inSection -and $line -match '^\[') { break }
        if ($inSection -and $line -match '^version\s*=\s*"([^"]+)"') { return $Matches[1] }
    }
    throw 'Could not read [workspace.package] version from Cargo.toml'
}

function Set-WorkspaceVersion([string]$next) {
    $path = Join-Path $root 'Cargo.toml'
    $text = Get-Content -LiteralPath $path -Raw
    $pattern = '(?s)(\[workspace\.package\].*?version\s*=\s*")[^"]+(")'
    $updated = [regex]::Replace($text, $pattern, { param($m) $m.Groups[1].Value + $next + $m.Groups[2].Value })
    if ($updated -eq $text) { throw 'Could not bump the workspace version in Cargo.toml' }
    Set-Content -LiteralPath $path -Value $updated -NoNewline
}

try {
    # This host's PATH puts Hermes's MSIX shims ahead of the real tools, and a
    # shim launched from PowerShell fails with 'Access is denied'. Call the
    # absolute paths, which `where.exe` confirms run.
    $gitCmd = 'C:\Program Files\Git\cmd'
    $gitExe = Join-Path $gitCmd 'git.exe'
    if (-not (Test-Path -LiteralPath $gitExe)) {
        $gitExe = (Get-Command git -ErrorAction Stop).Source
    }
    $ghExe = 'C:\Program Files\GitHub CLI\gh.exe'
    if (-not (Test-Path -LiteralPath $ghExe)) {
        $ghExe = (Get-Command gh -ErrorAction Stop).Source
    }
    if ((Test-Path -LiteralPath $gitCmd) -and ($env:PATH -notlike "*$gitCmd*")) {
        $env:PATH = "$gitCmd;$env:PATH"
    }

    Step 'checking preconditions'
    Invoke-Native 'gh auth status' { & $ghExe auth status *> $null }
    $dirty = @(& $gitExe status --porcelain)
    if ($dirty.Count -gt 0 -and -not $DryRun) {
        $dirty | ForEach-Object { Write-Host "  $_" -ForegroundColor Yellow }
        throw 'The working tree is dirty; commit first so the tag points at reviewed code.'
    }

    if ($Bump) {
        $current = Get-WorkspaceVersion
        $parts = $current.Split('.')
        if ($parts.Count -ne 3) { throw "Version '$current' is not major.minor.patch" }
        $next = '{0}.{1}.{2}' -f $parts[0], $parts[1], ([int]$parts[2] + 1)
        Step "bumping Cargo.toml $current -> $next"
        Set-WorkspaceVersion $next
        Invoke-Native 'git add Cargo.toml' { & $gitExe add Cargo.toml }
        if (-not $DryRun) {
            Invoke-Native 'git commit' { & $gitExe commit -m "chore(release): v$next" }
        }
    }

    # PowerShell variables are case-insensitive: a local `$version` would be the
    # same variable as the `$Version` parameter and silently clobber the tag.
    $manifestVersion = Get-WorkspaceVersion
    if (-not $Version) {
        $Version = "v$manifestVersion"
    } elseif (-not $Version.StartsWith('v')) {
        $Version = "v$Version"
    }
    if ($Version -ne "v$manifestVersion") {
        throw "Tag $Version does not match Cargo.toml version $manifestVersion. Use -Bump or edit the manifest."
    }

    $tagExists = $false
    & $gitExe rev-parse -q --verify "refs/tags/$Version" *> $null
    if ($LASTEXITCODE -eq 0) { $tagExists = $true }
    if ($tagExists) { throw "Tag $Version already exists locally; delete it or pick another version." }

    Step 'preparing the build environment'
    $envScript = Join-Path $root 'scripts\dev\cargo-env.ps1'
    . $envScript
    $exe = Join-Path $env:CARGO_TARGET_DIR 'release\algopal.exe'
    if (-not $SkipBuild) {
        Step 'building the release binary'
        Invoke-Native 'cargo build --release' { cargo build --release -p ap-cli }
    }
    if (-not (Test-Path -LiteralPath $exe)) { throw "No release binary at $exe (run without -SkipBuild)." }
    $built = (& $exe --version) 2>$null
    if ($built -notlike "*$manifestVersion*") { throw "The binary reports '$built' but the manifest says $manifestVersion; rebuild." }
    Write-Host "  $built"

    Step 'packaging'
    $stage = Join-Path ([IO.Path]::GetTempPath()) "algopal-$Version"
    if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
    New-Item -ItemType Directory -Path $stage | Out-Null
    Copy-Item -LiteralPath $exe -Destination (Join-Path $stage 'algopal.exe')
    $files = @(Join-Path $stage 'algopal.exe')
    foreach ($extra in @('README.md', 'LICENSE', 'LICENSE-MIT', 'LICENSE-APACHE')) {
        $p = Join-Path $root $extra
        if (Test-Path -LiteralPath $p) {
            Copy-Item -LiteralPath $p -Destination $stage
            $files += (Join-Path $stage $extra)
        }
    }
    $zipName = 'algopal-x86_64-pc-windows-msvc.zip'
    $zip = Join-Path $stage $zipName
    Compress-Archive -LiteralPath $files -DestinationPath $zip -CompressionLevel Optimal
    $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLower()
    $sums = Join-Path $stage 'SHA256SUMS.txt'
    Set-Content -LiteralPath $sums -Value "$hash  $zipName"
    $installer = Join-Path $root 'scripts\install\install.ps1'
    $zipMb = [math]::Round((Get-Item -LiteralPath $zip).Length / 1MB, 1)
    Write-Host "  $zip ($zipMb MB)"
    Write-Host "  sha256 $hash"

    if ($DryRun) {
        Step 'dry run: nothing tagged or published'
        Write-Host "  artifacts in $stage"
        return
    }

    Step "tagging $Version"
    Invoke-Native 'git tag' { & $gitExe tag -a $Version -m "algopal $Version" }
    if (-not $NoPush) {
        Invoke-Native 'git push tag' { & $gitExe push origin $Version }
    }

    Step 'publishing the GitHub release'
    $assets = @($zip, $sums, $installer)
    if ($Notes) {
        Invoke-Native 'gh release create' { & $ghExe release create $Version @assets --title "algopal $Version" --notes $Notes }
    } else {
        Invoke-Native 'gh release create' { & $ghExe release create $Version @assets --title "algopal $Version" --generate-notes }
    }

    Step 'verifying the published assets'
    # Don't pass --jq: PowerShell word-splits the expression into extra
    # positionals and gh rejects the call after a successful publish.
    $view = & $ghExe release view $Version --json tagName,url,assets
    if ($LASTEXITCODE -ne 0) { throw 'gh release view failed' }
    $info = $view | ConvertFrom-Json
    Write-Host "  $($info.tagName)  $($info.url)"
    foreach ($asset in $info.assets) { Write-Host "  $($asset.name)  $($asset.size) bytes" }

    Step 'done'
    Write-Host "  install or update any machine with:" -ForegroundColor Green
    Write-Host "  irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1 | iex"
} finally {
    Pop-Location
}
