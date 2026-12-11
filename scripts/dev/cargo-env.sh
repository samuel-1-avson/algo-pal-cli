#!/usr/bin/env bash
# Exports the MSVC toolchain environment for cargo on this Windows host.
#
# `cargo-env.ps1` does the same for PowerShell, but `vcvars64.bat` trips the
# CipherVault guard, so both scripts export the toolchain paths directly and
# never run vcvarsall. Source this from git-bash:
#
#   . scripts/dev/cargo-env.sh
#   cargo check -p ap-data
#
# Override the target dir with CARGO_TARGET_DIR before sourcing when another
# session owns the default.

MSVC="C:/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/14.51.36231"
SDK="C:/Program Files (x86)/Windows Kits/10"
SDK_VERSION="10.0.26100.0"

# `cl.exe` and `link.exe` are found through PATH, so their directory has to be
# a POSIX path here: a `C:/...` entry survives the bash PATH verbatim and is
# then split at the colon when MSYS converts PATH for a native child, which
# makes the compiler invisible to `cc` and rustc.
MSVC_BIN="/c/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/14.51.36231/bin/Hostx64/x64"
GIT_CMD="/c/Program Files/Git/cmd"

case ":$PATH:" in
    *":$MSVC_BIN:"*) ;;
    *) export PATH="$MSVC_BIN:$GIT_CMD:$PATH" ;;
esac

export LIB="$MSVC/lib/x64;$SDK/Lib/$SDK_VERSION/ucrt/x64;$SDK/Lib/$SDK_VERSION/um/x64"
export INCLUDE="$MSVC/include;$SDK/Include/$SDK_VERSION/ucrt;$SDK/Include/$SDK_VERSION/shared;$SDK/Include/$SDK_VERSION/um;$SDK/Include/$SDK_VERSION/winrt"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-C:/Users/samue/.cargo-target/algopal}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
