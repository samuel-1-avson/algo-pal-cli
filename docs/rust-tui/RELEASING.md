# Releasing Algo Pal

Releases exist so nobody has to build to run it. A release is a GitHub release on
`samuel-1-avson/algo-pal-cli` carrying a Windows x64 zip, its SHA256, and the
installer. GitHub Actions cannot build them (billing is disabled on this
account), so releases are cut from a developer machine with
`scripts/dev/release.ps1`.

## Install (one line)

PowerShell, any directory:

```powershell
irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1 | iex
```

The installer:

1. asks the GitHub API for the latest release (a public repo, no token needed);
2. downloads `algopal-x86_64-pc-windows-msvc.zip` and `SHA256SUMS.txt`;
3. verifies the hash and fails closed if `SHA256SUMS.txt`, its entry for the
   zip, or an HTTPS download URL is missing;
4. installs `algopal.exe` to `%LOCALAPPDATA%\Programs\AlgoPal` (deliberately
   not `%LOCALAPPDATA%\AlgoPal`, which is the same folder as the data
   directory `%LOCALAPPDATA%\algopal` on Windows — `AP-029`);
5. adds that folder to the **user** PATH (open a new terminal afterwards).

Close any running `algopal` window first — Windows cannot replace a running
executable. An existing install under the old `%LOCALAPPDATA%\AlgoPal\bin` is
detected and reported; that folder overlaps the data directory and must not be
deleted. Data and config stay in `%LOCALAPPDATA%\algopal` and
`%APPDATA%\algopal` and survive uninstall (which only removes
`%LOCALAPPDATA%\Programs\AlgoPal` and its PATH entry).

## Update

Run the same line again: the installer compares the installed version with the
release tag (semver). Same version stops with "already installed"; a newer
release upgrades; an older tag needs `-Force` (a downgrade guard):

```powershell
$s = irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1
& ([scriptblock]::Create($s)) -Force
```

Pin a version instead of taking `latest`:

```powershell
$s = irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1
& ([scriptblock]::Create($s)) -Version v0.1.0 -Force
```

## Cut a release

```powershell
cd C:\Users\samue\OneDrive\Desktop\projects\algo-pal-cli
.\scripts\dev\preflight.ps1                 # the gate (fmt, clippy, tests)
.\scripts\dev\release.ps1 -Bump             # bump patch, build, tag, publish
```

`release.ps1` refuses to run on a dirty tree, refuses a tag that already exists,
refuses a tag that disagrees with `Cargo.toml`, smoke-tests the built binary's
`--version`, packages, hashes, tags (`git tag -a`), pushes **only the tag**, and
creates the release with `gh --generate-notes`. It never pushes the branch.

Options: `-Version vX.Y.Z` (explicit tag), `-Notes 'text'`, `-SkipBuild`,
`-NoPush`, `-DryRun` (everything except tag and publish).

First release after cloning onto a new machine needs `gh auth login` once.

## What the asset contains

| Asset | Purpose |
| --- | --- |
| `algopal-x86_64-pc-windows-msvc.zip` | `algopal.exe` plus `README.md`, `LICENSE`, `LICENSE-MIT`, `LICENSE-APACHE` at the repo root |
| `SHA256SUMS.txt` | `<sha256>  algopal-x86_64-pc-windows-msvc.zip` |
| `install.ps1` | the installer itself, so the one-liner never depends on a branch name |

## What a release does not do

- **No code signing.** Windows SmartScreen will warn on first run
  ("unrecognised app"). Verify the SHA256 against the release page.
- **No secrets.** The zip is a single binary and docs; there is no config, no
  `.env`, no data directory. Runtime state lives in `%LOCALAPPDATA%\algopal`
  (data) and `%APPDATA%\algopal` (config); any `ALGOPAL_*` override stays the
  user's responsibility.
- **No auto-update.** Nothing phones home; updating is re-running the installer.
  An `algopal update` subcommand is in the backlog.
- **Windows x64 only.** Linux/macOS assets need a build host (WSL or a machine
  with the target toolchain) — tracked in the backlog, since Actions is down.

## Rollback

```powershell
gh release delete v0.1.1 --yes --cleanup-tag     # from a clone, after gh auth login
```

then reinstall the previous tag with `-Version v0.1.0 -Force`.

## Gates before publishing

`preflight.ps1` runs `cargo fmt --all --check`, `cargo clippy --workspace
--all-targets -- -D warnings`, and `cargo nextest run --workspace`. Add `-Deny`
for `cargo deny check`. Optionally wire it into pushes:

```powershell
git config core.hooksPath .githooks
```
