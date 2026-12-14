<#
.SYNOPSIS
    Install or update the algopal CLI from a GitHub release.

.DESCRIPTION
    Downloads the Windows x64 zip from the latest (or a named) GitHub release,
    verifies its SHA256 against the published SHA256SUMS.txt (failing closed
    when the checksum file or entry is missing, or when a URL is not HTTPS),
    installs algopal.exe into %LOCALAPPDATA%\Programs\AlgoPal, and puts that
    folder on the user PATH.

    The install folder is deliberately NOT %LOCALAPPDATA%\AlgoPal: on Windows
    that path is case-insensitively the same folder as the data directory
    %LOCALAPPDATA%\algopal, so the old installer/uninstall instructions could
    delete the user's ledger and Parquet data. Data always stays in
    %LOCALAPPDATA%\algopal (or ALGOPAL_DATA_DIR), separate from the program.

    It is written to run under the default PowerShell execution policy, so the
    install is one line:

        irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1 | iex

    Passing options through a pipe is awkward; when you want -Force or a pin,
    download the text first:

        $s = irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1
        & ([scriptblock]::Create($s)) -Force

.PARAMETER Version
    Release tag to install, for example v0.1.0. Default: the latest release.

.PARAMETER InstallDir
    Where algopal.exe goes. Default: %LOCALAPPDATA%\Programs\AlgoPal
    Must not overlap the data directory (%LOCALAPPDATA%\algopal).

.PARAMETER NoPath
    Do not modify the user PATH; print what to add instead.

.PARAMETER Force
    Reinstall or downgrade even when a same-or-newer version is already present.

.EXAMPLE
    irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1 | iex

.EXAMPLE
    # Uninstall: remove the program folder and its PATH entry; data stays.
    Remove-Item -Recurse -Force "$env:LOCALAPPDATA\Programs\AlgoPal"
#>
[CmdletBinding()]
param(
    [string]$Version = 'latest',
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\AlgoPal'),
    [switch]$NoPath,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'

$repo = 'samuel-1-avson/algo-pal-cli'
$assetName = 'algopal-x86_64-pc-windows-msvc.zip'
$sumsName = 'SHA256SUMS.txt'

function Get-ReleaseVersion {
    param([string]$Text)
    if (-not $Text) { return $null }
    $m = [regex]::Match($Text, '(\d+)\.(\d+)\.(\d+)')
    if (-not $m.Success) { return $null }
    return [version]::new([int]$m.Groups[1].Value, [int]$m.Groups[2].Value, [int]$m.Groups[3].Value)
}

function Assert-Https {
    param([string]$Uri, [string]$What)
    if ($Uri -notmatch '^https://') {
        throw "Refusing $What from a non-HTTPS URL: $Uri"
    }
}

[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$dataDir = if ($env:ALGOPAL_DATA_DIR) { $env:ALGOPAL_DATA_DIR } else { Join-Path $env:LOCALAPPDATA 'algopal' }
$normInstall = $InstallDir.TrimEnd('\')
$normData = $dataDir.TrimEnd('\')
if ($normInstall -ieq $normData -or $normInstall.StartsWith("$normData\", [StringComparison]::OrdinalIgnoreCase)) {
    throw "Refusing InstallDir '$InstallDir': it overlaps the data directory '$dataDir'. Installs go in %LOCALAPPDATA%\Programs\AlgoPal; your ledger and Parquet data live in $dataDir."
}

$common = @{ 'User-Agent' = 'algopal-install-ps1' }
$apiHeaders = @{ 'User-Agent' = 'algopal-install-ps1'; Accept = 'application/vnd.github+json' }
if ($env:GITHUB_TOKEN) { $apiHeaders['Authorization'] = "Bearer $($env:GITHUB_TOKEN)" }

Write-Host "algopal install: resolving release ($Version)" -ForegroundColor Cyan
$api = if ($Version -eq 'latest') {
    "https://api.github.com/repos/$repo/releases/latest"
} else {
    "https://api.github.com/repos/$repo/releases/tags/$Version"
}
Assert-Https -Uri $api -What 'release metadata'

try {
    $release = Invoke-RestMethod -Uri $api -Headers $apiHeaders
} catch {
    throw "Could not read release '$Version' from $repo. $($_.Exception.Message)"
}

$tag = $release.tag_name
if (-not $tag) { throw "Release '$Version' has no tag_name." }
$zipAsset = @($release.assets | Where-Object { $_.name -eq $assetName })
$sumsAsset = @($release.assets | Where-Object { $_.name -eq $sumsName })
if ($zipAsset.Count -eq 0) { throw "Release $tag has no $assetName asset." }
if ($sumsAsset.Count -eq 0) {
    throw "Release $tag has no $sumsName; refusing to install without SHA256 verification."
}
Assert-Https -Uri $zipAsset[0].browser_download_url -What $assetName
Assert-Https -Uri $sumsAsset[0].browser_download_url -What $sumsName

$exePath = Join-Path $InstallDir 'algopal.exe'
$haveRaw = ''
$haveVer = $null
if (Test-Path -LiteralPath $exePath) {
    try { $haveRaw = (& $exePath --version 2>$null | Out-String).Trim() } catch { $haveRaw = '' }
    if ($haveRaw) { $haveVer = Get-ReleaseVersion $haveRaw }
}
$wantVer = Get-ReleaseVersion $tag
$same = $false
if ($haveVer -and $wantVer) {
    $same = ($haveVer -eq $wantVer)
} elseif ($haveRaw) {
    $bare = $tag.TrimStart('v')
    $same = ($haveRaw -match [regex]::Escape($tag)) -or ($haveRaw -match ('(^|\s)' + [regex]::Escape($bare) + '$'))
}
if ($haveRaw -and $same -and -not $Force) {
    Write-Host "already installed: $haveRaw (release $tag)" -ForegroundColor Yellow
    Write-Host "re-run with -Force to reinstall $tag"
    Write-Host "install path: $exePath"
    Write-Host "data directory: $dataDir (kept across uninstall)"
    return
}
if ($haveVer -and $wantVer -and $haveVer -gt $wantVer -and -not $Force) {
    throw "Installed version $haveRaw is newer than requested $tag; pass -Force to downgrade."
}

$legacyExe = Join-Path $env:LOCALAPPDATA 'AlgoPal\bin\algopal.exe'
if ((Test-Path -LiteralPath $legacyExe) -and ($legacyExe -ine $exePath)) {
    Write-Host "legacy install found: $legacyExe" -ForegroundColor Yellow
    Write-Host '  That folder is inside the old data directory (%LOCALAPPDATA%\AlgoPal, same folder as %LOCALAPPDATA%\algopal).'
    Write-Host "  Do NOT delete it: your ledger and Parquet data live there. Only the new install at $InstallDir is removable."
    Write-Host '  Remove the old bin folder from your user PATH and delete just that algopal.exe if you want to tidy up.'
}

$work = Join-Path ([IO.Path]::GetTempPath()) ('algopal-install-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $work | Out-Null

try {
    $zipPath = Join-Path $work $assetName
    $sumsPath = Join-Path $work $sumsName
    $mb = if ($zipAsset[0].size) { [math]::Round($zipAsset[0].size / 1MB, 1) } else { 0 }
    Write-Host "downloading $assetName ($mb MB) from $tag ..."
    Invoke-WebRequest -Uri $zipAsset[0].browser_download_url -OutFile $zipPath -UseBasicParsing -Headers $common
    Invoke-WebRequest -Uri $sumsAsset[0].browser_download_url -OutFile $sumsPath -UseBasicParsing -Headers $common

    $line = @(Get-Content -LiteralPath $sumsPath | Where-Object { $_ -match ('(^|[ \t])\*?' + [regex]::Escape($assetName) + '[ \t]*$') })
    if ($line.Count -eq 0) {
        throw "$sumsName has no entry for $assetName; refusing to install an unverified binary."
    }
    if ($line[0] -notmatch '^([0-9a-fA-F]{64})\b') {
        throw "$sumsName entry for $assetName is malformed (expected a 64-hex SHA256)."
    }
    $want = $Matches[1].ToLowerInvariant()
    $got = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($want -ne $got) {
        throw "SHA256 mismatch for ${assetName}: published $want, downloaded $got"
    }

    $extract = Join-Path $work 'extract'
    Expand-Archive -LiteralPath $zipPath -DestinationPath $extract -Force
    $built = Join-Path $extract 'algopal.exe'
    if (-not (Test-Path -LiteralPath $built)) {
        $found = @(Get-ChildItem -LiteralPath $extract -Recurse -Filter 'algopal.exe' | Select-Object -First 1)
        if ($found.Count -eq 0) { throw "The archive has no algopal.exe." }
        $built = $found[0].FullName
    }
    if ((Get-Item -LiteralPath $built).Length -le 0) { throw "The archived algopal.exe is empty." }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    try {
        Copy-Item -LiteralPath $built -Destination $exePath -Force
    } catch {
        throw "Could not write $exePath - close any running algopal window and run the installer again. $($_.Exception.Message)"
    }
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}

if (-not $NoPath) {
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @($userPath -split ';' | Where-Object { $_ })
    $already = $false
    foreach ($p in $parts) {
        if ($p.TrimEnd('\') -ieq $InstallDir.TrimEnd('\')) { $already = $true }
        if ($p.TrimEnd('\') -ieq $legacyExe.Substring(0, $legacyExe.Length - '\algopal.exe'.Length).TrimEnd('\')) {
            Write-Host "note: your user PATH still contains the old install folder $p; remove it and keep $InstallDir" -ForegroundColor Yellow
        }
    }
    if (-not $already) {
        $newPath = (@($parts + $InstallDir) -join ';')
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        Write-Host "added $InstallDir to the user PATH - open a new terminal to pick it up" -ForegroundColor Yellow
    }
    $env:Path = "$InstallDir;$env:Path"
} else {
    Write-Host "add this to your PATH to call algopal from anywhere: $InstallDir"
}

$installed = ''
try { $installed = (& $exePath --version 2>$null | Out-String).Trim() } catch { $installed = '' }
Write-Host ''
Write-Host 'installed' -ForegroundColor Green
Write-Host "  version     : $tag ($installed)"
Write-Host "  sha256      : $got"
Write-Host "  program     : $exePath"
Write-Host "  data        : $dataDir"
Write-Host "  uninstall   : delete $InstallDir and remove it from PATH; $dataDir is left untouched"
Write-Host 'try: algopal --help'
Write-Host '     algopal paper --help'
