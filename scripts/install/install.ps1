<#
.SYNOPSIS
    Install or update the algopal CLI from a GitHub release.

.DESCRIPTION
    Downloads the Windows x64 zip from the latest (or a named) GitHub release,
    checks its SHA256 against the published SHA256SUMS.txt, installs
    algopal.exe into %LOCALAPPDATA%\AlgoPal\bin, and puts that folder on the
    user PATH.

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
    Where algopal.exe goes. Default: %LOCALAPPDATA%\AlgoPal\bin

.PARAMETER NoPath
    Do not modify the user PATH; print what to add instead.

.PARAMETER Force
    Reinstall even when the same version is already present.

.EXAMPLE
    irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1 | iex
#>
[CmdletBinding()]
param(
    [string]$Version = 'latest',
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'AlgoPal\bin'),
    [switch]$NoPath,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'

$repo = 'samuel-1-avson/algo-pal-cli'
$assetName = 'algopal-x86_64-pc-windows-msvc.zip'
$sumsName = 'SHA256SUMS.txt'

[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$common = @{ 'User-Agent' = 'algopal-install-ps1' }
$apiHeaders = @{ 'User-Agent' = 'algopal-install-ps1'; Accept = 'application/vnd.github+json' }
if ($env:GITHUB_TOKEN) { $apiHeaders['Authorization'] = "Bearer $($env:GITHUB_TOKEN)" }

Write-Host "algopal install: resolving release ($Version)" -ForegroundColor Cyan
$api = if ($Version -eq 'latest') {
    "https://api.github.com/repos/$repo/releases/latest"
} else {
    "https://api.github.com/repos/$repo/releases/tags/$Version"
}

try {
    $release = Invoke-RestMethod -Uri $api -Headers $apiHeaders
} catch {
    throw "Could not read release '$Version' from $repo. $($_.Exception.Message)"
}

$tag = $release.tag_name
$zipAsset = @($release.assets | Where-Object { $_.name -eq $assetName })
$sumsAsset = @($release.assets | Where-Object { $_.name -eq $sumsName })
if ($zipAsset.Count -eq 0) { throw "Release $tag has no $assetName asset." }

$exePath = Join-Path $InstallDir 'algopal.exe'
if ((Test-Path -LiteralPath $exePath) -and -not $Force) {
    try { $have = (& $exePath --version) 2>$null } catch { $have = $null }
    if ($have) {
        Write-Host "already installed: $have" -ForegroundColor Yellow
        Write-Host "re-run with -Force to reinstall $tag"
        return
    }
}

$work = Join-Path ([IO.Path]::GetTempPath()) ('algopal-install-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $work | Out-Null

try {
    $zipPath = Join-Path $work $assetName
    $mb = [math]::Round($zipAsset[0].size / 1MB, 1)
    Write-Host "downloading $mb MB from $tag ..."
    Invoke-WebRequest -Uri $zipAsset[0].browser_download_url -OutFile $zipPath -UseBasicParsing -Headers $common

    if ($sumsAsset.Count -gt 0) {
        $sumsPath = Join-Path $work $sumsName
        Invoke-WebRequest -Uri $sumsAsset[0].browser_download_url -OutFile $sumsPath -UseBasicParsing -Headers $common
        $line = @(Get-Content -LiteralPath $sumsPath | Where-Object { $_ -like "*$assetName*" })
        if ($line.Count -gt 0) {
            $want = (@($line[0] -split ' ' | Where-Object { $_ })[0]).ToLower()
            $got = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLower()
            if ($want -ne $got) {
                throw "SHA256 mismatch for ${assetName}: published $want, downloaded $got"
            }
            Write-Host 'sha256 ok'
        }
    } else {
        Write-Host 'no SHA256SUMS.txt in the release; skipping the checksum' -ForegroundColor Yellow
    }

    $extract = Join-Path $work 'extract'
    Expand-Archive -LiteralPath $zipPath -DestinationPath $extract -Force
    $built = Join-Path $extract 'algopal.exe'
    if (-not (Test-Path -LiteralPath $built)) {
        $found = @(Get-ChildItem -LiteralPath $extract -Recurse -Filter 'algopal.exe' | Select-Object -First 1)
        if ($found.Count -eq 0) { throw "The archive has no algopal.exe." }
        $built = $found[0].FullName
    }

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

$installed = (& $exePath --version) 2>$null
Write-Host ''
Write-Host "installed $installed at $exePath" -ForegroundColor Green
Write-Host 'try: algopal --help'
Write-Host '     algopal live --venue hyperliquid BTC/USD'
