<#
.SYNOPSIS
    Offline lifecycle test for scripts/install/install.ps1 (O-01a / AP-029).

.DESCRIPTION
    Runs the real installer against mocked GitHub releases in a throwaway
    sandbox under %TEMP% (never the real %LOCALAPPDATA%, never user PATH).
    Covers: fresh install into %LOCALAPPDATA%\Programs\AlgoPal, SHA-256
    verification and fail-closed errors (missing sums asset, missing entry,
    mismatch, non-HTTPS URL), same-version detection, upgrade, downgrade guard,
    -Force, legacy-folder notice, the data-directory overlap guard, and the
    AP-029 exit check: install -> upgrade -> simulate uninstall -> the
    %LOCALAPPDATA%\algopal data directory and its ledger still exist.

    Needs csc.exe (ships with the .NET Framework on Windows) to build a tiny
    fake algopal.exe that prints "algopal <version>".

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/install/test-install-lifecycle.ps1
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$installerPath = Join-Path $root 'scripts\install\install.ps1'
if (-not (Test-Path -LiteralPath $installerPath)) { throw "installer not found: $installerPath" }
$assetName = 'algopal-x86_64-pc-windows-msvc.zip'
$sumsName = 'SHA256SUMS.txt'

$script:sandbox = Join-Path ([IO.Path]::GetTempPath()) ('algopal-install-test-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $script:sandbox -Force | Out-Null
$script:oldLocalAppData = $env:LOCALAPPDATA
$script:oldFakeVersion = $env:ALGOPAL_FAKE_VERSION

function Assert-True {
    param([bool]$Condition, [string]$Message)
    if (-not $Condition) { throw "ASSERT: $Message" }
}

function Assert-Match {
    param([string]$Text, [string]$Pattern, [string]$What)
    if ($Text -notmatch $Pattern) { throw "ASSERT: $What - pattern '$Pattern' not found in output:`n$Text" }
}

function Assert-NoMatch {
    param([string]$Text, [string]$Pattern, [string]$What)
    if ($Text -match $Pattern) { throw "ASSERT: $What - pattern '$Pattern' unexpectedly matched in output:`n$Text" }
}

try {
    $env:LOCALAPPDATA = Join-Path $script:sandbox 'localappdata'
    New-Item -ItemType Directory -Path $env:LOCALAPPDATA -Force | Out-Null
    $dataDir = Join-Path $env:LOCALAPPDATA 'algopal'
    $ledger = Join-Path $dataDir 'data\ledger.sqlite'
    New-Item -ItemType Directory -Path (Split-Path -Parent $ledger) -Force | Out-Null
    Set-Content -LiteralPath $ledger -Value 'precious ledger bytes' -Encoding Ascii

    # Tiny fake algopal.exe built with the .NET Framework C# compiler.
    $csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    if (-not (Test-Path -LiteralPath $csc)) { $csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework\v4.0.30319\csc.exe' }
    if (-not (Test-Path -LiteralPath $csc)) { throw 'csc.exe (.NET Framework) not found; cannot build the fake executable.' }
    $fakeCs = Join-Path $script:sandbox 'fake-algopal.cs'
    $fakeExe = Join-Path $script:sandbox 'fake-algopal.exe'
    Set-Content -LiteralPath $fakeCs -Encoding Ascii -Value @'
using System;
class P {
    static void Main() {
        string v = Environment.GetEnvironmentVariable("ALGOPAL_FAKE_VERSION");
        if (String.IsNullOrEmpty(v)) { v = "0.1.0"; }
        Console.WriteLine("algopal " + v);
    }
}
'@
    & $csc /nologo "/out:$fakeExe" $fakeCs | Out-Null
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $fakeExe)) { throw 'csc.exe failed to build the fake executable.' }

    # Mock network cmdlets used by install.ps1.
    $global:AlgoPalMockDownloads = @{}
    $global:AlgoPalMockRelease = $null
    function global:Invoke-RestMethod {
        param([string]$Uri, $Headers)
        if (-not $global:AlgoPalMockRelease) { throw 'mock: no release configured' }
        return $global:AlgoPalMockRelease
    }
    function global:Invoke-WebRequest {
        param([string]$Uri, [string]$OutFile, [switch]$UseBasicParsing, $Headers)
        $name = $Uri.Substring($Uri.LastIndexOf('/') + 1)
        if (-not $global:AlgoPalMockDownloads.ContainsKey($name)) { throw "mock: no staged download for $name" }
        Copy-Item -LiteralPath $global:AlgoPalMockDownloads[$name] -Destination $OutFile -Force
    }

    function New-StagedRelease {
        param([string]$Tag, [string]$Salt = '')
        $dir = Join-Path $script:sandbox ('release-' + $Tag + '-' + [guid]::NewGuid().ToString('N').Substring(0, 6))
        $stage = Join-Path $dir 'stage'
        New-Item -ItemType Directory -Path $stage -Force | Out-Null
        Copy-Item -LiteralPath $fakeExe -Destination (Join-Path $stage 'algopal.exe')
        if ($Salt) { Set-Content -LiteralPath (Join-Path $stage 'salt.txt') -Value $Salt -Encoding Ascii }
        $zip = Join-Path $dir $assetName
        Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -Force
        $hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant()
        $sums = Join-Path $dir $sumsName
        Set-Content -LiteralPath $sums -Value "$hash  $assetName" -Encoding Ascii
        $assets = @(
            [pscustomobject]@{ name = $assetName; size = (Get-Item -LiteralPath $zip).Length; browser_download_url = "https://example.invalid/$assetName" },
            [pscustomobject]@{ name = $sumsName; size = (Get-Item -LiteralPath $sums).Length; browser_download_url = "https://example.invalid/$sumsName" }
        )
        return [pscustomobject]@{ tag_name = $Tag; assets = $assets; dir = $dir; zip = $zip; sums = $sums; hash = $hash }
    }

    function Use-Release {
        param([pscustomobject]$Release)
        $global:AlgoPalMockRelease = [pscustomobject]@{ tag_name = $Release.tag_name; assets = $Release.assets }
        $global:AlgoPalMockDownloads = @{}
        foreach ($asset in $Release.assets) {
            if ($asset.name -eq $assetName) { $global:AlgoPalMockDownloads[$assetName] = $Release.zip }
            if ($asset.name -eq $sumsName) { $global:AlgoPalMockDownloads[$sumsName] = $Release.sums }
        }
    }

    $script:installer = [scriptblock]::Create((Get-Content -LiteralPath $installerPath -Raw))

    function Invoke-Install {
        param([hashtable]$Named)
        $out = & $script:installer @Named 6>&1 | Out-String -Width 4096
        return $out
    }

    function Invoke-InstallFail {
        param([hashtable]$Named, [string]$Needle)
        $threw = $false
        $text = ''
        try {
            $text = & $script:installer @Named 6>&1 | Out-String -Width 4096
        } catch {
            $threw = $true
            $text = $_.Exception.Message
        }
        if (-not $threw) { throw "ASSERT: expected failure containing '$Needle', but the installer succeeded:`n$text" }
        if ($text -notlike "*$Needle*") { throw "ASSERT: expected error containing '$Needle', got: $text" }
    }

    $rel100 = New-StagedRelease -Tag 'v0.1.0' -Salt 'first build'
    $rel200 = New-StagedRelease -Tag 'v0.2.0' -Salt 'second build with different bytes'

    Write-Host '[1] fresh install with default InstallDir'
    Use-Release $rel100
    $env:ALGOPAL_FAKE_VERSION = '0.1.0'
    $out = Invoke-Install @{ Version = 'v0.1.0'; NoPath = $true }
    $defaultDir = Join-Path $env:LOCALAPPDATA 'Programs\AlgoPal'
    $exe = Join-Path $defaultDir 'algopal.exe'
    Assert-True (Test-Path -LiteralPath $exe) "exe not installed at $exe"
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'AlgoPal\bin\algopal.exe'))) 'default install must not use %LOCALAPPDATA%\AlgoPal\bin'
    Assert-Match $out 'version\s+:\s+v0\.1\.0 \(algopal 0\.1\.0\)' 'installed version line'
    Assert-Match $out 'sha256\s+:\s+[0-9a-f]{64}' 'sha256 line'
    Assert-Match $out 'program\s+:.*Programs\\AlgoPal\\algopal\.exe' 'program path line'
    Assert-Match $out ('data\s+:.*' + [regex]::Escape($dataDir)) 'data path line'
    Assert-Match $out 'left untouched' 'uninstall note'
    Assert-Match $out ([regex]::Escape($rel100.hash)) 'logged sha256 equals the published sums hash'
    Assert-True (Test-Path -LiteralPath $ledger) 'data ledger must exist after install'

    Write-Host '[2] same version is detected (no Force)'
    $out = Invoke-Install @{ Version = 'v0.1.0'; NoPath = $true }
    Assert-Match $out 'already installed' 'same-version message'
    Assert-NoMatch $out 'downloading' 'must not download when already installed'

    Write-Host '[3] upgrade v0.1.0 -> v0.2.0'
    Use-Release $rel200
    $env:ALGOPAL_FAKE_VERSION = '0.1.0'
    $out = Invoke-Install @{ Version = 'v0.2.0'; NoPath = $true }
    Assert-Match $out 'version\s+:\s+v0\.2\.0' 'upgraded version line'
    $env:ALGOPAL_FAKE_VERSION = '0.2.0'
    $shown = (& $exe --version | Out-String).Trim()
    Assert-True ($shown -eq 'algopal 0.2.0') "installed exe should report 0.2.0, got: $shown"

    Write-Host '[4] downgrade is refused without -Force, allowed with -Force'
    Use-Release $rel100
    Invoke-InstallFail @{ Version = 'v0.1.0'; NoPath = $true } 'newer than requested'
    $out = Invoke-Install @{ Version = 'v0.1.0'; NoPath = $true; Force = $true }
    Assert-Match $out 'version\s+:\s+v0\.1\.0' 'forced downgrade version line'
    $env:ALGOPAL_FAKE_VERSION = '0.1.0'

    Write-Host '[5] fail closed: release without SHA256SUMS.txt'
    $r = New-StagedRelease -Tag 'v0.3.0'
    $global:AlgoPalMockRelease = [pscustomobject]@{ tag_name = 'v0.3.0'; assets = @($r.assets | Where-Object { $_.name -ne $sumsName }) }
    Invoke-InstallFail @{ Version = 'v0.3.0'; NoPath = $true } 'refusing to install without SHA256 verification'

    Write-Host '[6] fail closed: SHA256SUMS.txt has no entry for the zip'
    $r = New-StagedRelease -Tag 'v0.3.1'
    $badSums = Join-Path $r.dir 'bad-sums.txt'
    Set-Content -LiteralPath $badSums -Value (('0' * 64) + '  other-file.zip') -Encoding Ascii
    $global:AlgoPalMockRelease = [pscustomobject]@{ tag_name = 'v0.3.1'; assets = $r.assets }
    $global:AlgoPalMockDownloads = @{ $assetName = $r.zip; $sumsName = $badSums }
    Invoke-InstallFail @{ Version = 'v0.3.1'; NoPath = $true } 'no entry for'

    Write-Host '[7] fail closed: SHA256 mismatch'
    $r = New-StagedRelease -Tag 'v0.3.2'
    $wrongSums = Join-Path $r.dir 'wrong-sums.txt'
    Set-Content -LiteralPath $wrongSums -Value (('0' * 64) + "  $assetName") -Encoding Ascii
    $global:AlgoPalMockRelease = [pscustomobject]@{ tag_name = 'v0.3.2'; assets = $r.assets }
    $global:AlgoPalMockDownloads = @{ $assetName = $r.zip; $sumsName = $wrongSums }
    Invoke-InstallFail @{ Version = 'v0.3.2'; NoPath = $true } 'SHA256 mismatch'

    Write-Host '[8] fail closed: non-HTTPS download URL'
    $r = New-StagedRelease -Tag 'v0.3.3'
    $httpAssets = @(
        [pscustomobject]@{ name = $assetName; size = 1; browser_download_url = "http://example.invalid/$assetName" },
        [pscustomobject]@{ name = $sumsName; size = 1; browser_download_url = "https://example.invalid/$sumsName" }
    )
    $global:AlgoPalMockRelease = [pscustomobject]@{ tag_name = 'v0.3.3'; assets = $httpAssets }
    Invoke-InstallFail @{ Version = 'v0.3.3'; NoPath = $true } 'non-HTTPS URL'

    Write-Host '[9] installer refuses the legacy/data folder as InstallDir'
    Invoke-InstallFail @{ Version = 'v0.1.0'; InstallDir = (Join-Path $env:LOCALAPPDATA 'AlgoPal\bin'); NoPath = $true } 'overlaps the data directory'

    Write-Host '[10] legacy install notice'
    $legacyDir = Join-Path $env:LOCALAPPDATA 'AlgoPal\bin'
    New-Item -ItemType Directory -Path $legacyDir -Force | Out-Null
    Copy-Item -LiteralPath $fakeExe -Destination (Join-Path $legacyDir 'algopal.exe')
    Use-Release $rel200
    $env:ALGOPAL_FAKE_VERSION = '0.1.0'
    $out = Invoke-Install @{ Version = 'v0.2.0'; NoPath = $true }
    Assert-Match $out 'legacy install found' 'legacy notice'
    Assert-Match $out 'Do NOT delete it' 'legacy data warning'
    Assert-Match $out 'version\s+:\s+v0\.2\.0' 'upgrade next to legacy install'
    $env:ALGOPAL_FAKE_VERSION = '0.2.0'

    Write-Host '[11] AP-029 exit: simulated uninstall leaves data intact'
    Assert-True (Test-Path -LiteralPath $ledger) 'ledger must survive until uninstall check'
    $ledgerBytes = Get-Content -LiteralPath $ledger -Raw
    Remove-Item -LiteralPath $defaultDir -Recurse -Force
    Assert-True (-not (Test-Path -LiteralPath $exe)) 'uninstall removes the program exe'
    Assert-True (Test-Path -LiteralPath $ledger) 'uninstall (deleting Programs\AlgoPal) must NOT remove the ledger'
    $after = Get-Content -LiteralPath $ledger -Raw
    Assert-True ($after -eq $ledgerBytes) 'ledger content must be unchanged after uninstall'
    Assert-True (Test-Path -LiteralPath (Join-Path $dataDir 'bin\algopal.exe')) 'legacy file inside the data folder is left alone too'

    Write-Host ''
    Write-Host "PASS: install lifecycle (11 checks, sandbox $($script:sandbox))" -ForegroundColor Green
    Remove-Item -LiteralPath $script:sandbox -Recurse -Force -ErrorAction SilentlyContinue
} catch {
    Write-Host "FAIL: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host "sandbox kept for inspection: $($script:sandbox)" -ForegroundColor Yellow
    exit 1
} finally {
    $env:LOCALAPPDATA = $script:oldLocalAppData
    if ($null -eq $script:oldFakeVersion) { Remove-Item Env:ALGOPAL_FAKE_VERSION -ErrorAction SilentlyContinue } else { $env:ALGOPAL_FAKE_VERSION = $script:oldFakeVersion }
}
