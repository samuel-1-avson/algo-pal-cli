<#
.SYNOPSIS
  Exports the Algo Pal Rust build environment for this Windows host.

.DESCRIPTION
  Dot-source it before any cargo command:

      . .\scripts\dev\cargo-env.ps1
      cargo nextest run --workspace

  It sets the MSVC linker and Windows SDK paths directly (vcvars64.bat trips
  the CipherVault guard on this host), puts Git for Windows on PATH for
  cargo fmt/clippy/deny/audit, and points CARGO_TARGET_DIR outside OneDrive
  so build output never lands in the repository. It does not change any
  persistent system setting.

  The target directory is shared state: a build from any branch or worktree
  reuses it, which is why a warm build is minutes and a cold one is an hour.
  Never delete it casually; a full rebuild costs ~30 min in dev and longer in
  release because DuckDB's C++ is compiled per profile.

  CARGO_BUILD_JOBS defaults to 4 here. Default parallelism (16) exhausted
  commit charge on this 15 GB host (`os error 1455`) and made Windows grow
  the pagefile by ~20 GB, which can take the disk under 5 GB free.

.EXAMPLE
  . .\scripts\dev\cargo-env.ps1
  cargo build --release -p ap-cli
#>

$ErrorActionPreference = 'Stop'

# Paths use forward slashes on purpose: cargo-env.sh (git-bash/plan-gate.sh)
# exports the same strings, and the libduckdb-sys build script fingerprints
# INCLUDE. Mixed slash styles made PowerShell runs invalidate the warm DuckDB
# build (a 25-30 min C++ recompile). Keep this block byte-identical to
# cargo-env.sh.
$msvc = 'C:/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/14.51.36231'
$sdk = 'C:/Program Files (x86)/Windows Kits/10'
$sdkVersion = '10.0.26100.0'

foreach ($libPath in @(
        "$msvc/lib/x64",
        "$sdk/Lib/$sdkVersion/ucrt/x64",
        "$sdk/Lib/$sdkVersion/um/x64")) {
    if (-not (Test-Path -LiteralPath $libPath)) { throw "Missing MSVC/SDK library path: $libPath" }
}

$env:LIB = (@(
        "$msvc/lib/x64",
        "$sdk/Lib/$sdkVersion/ucrt/x64",
        "$sdk/Lib/$sdkVersion/um/x64") -join ';')
$env:INCLUDE = (@(
        "$msvc/include",
        "$sdk/Include/$sdkVersion/ucrt",
        "$sdk/Include/$sdkVersion/shared",
        "$sdk/Include/$sdkVersion/um",
        "$sdk/Include/$sdkVersion/winrt") -join ';')
$env:PATH = (@((Join-Path $msvc 'bin\Hostx64\x64'), 'C:\Program Files\Git\cmd') + ($env:PATH -split ';')) -join ';'

# Outside OneDrive, and shared by every branch/worktree.
$env:CARGO_TARGET_DIR = 'C:/Users/samue/.cargo-target/algopal'
if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }

Write-Host "cargo env ready: CARGO_TARGET_DIR=$env:CARGO_TARGET_DIR JOBS=$env:CARGO_BUILD_JOBS"
