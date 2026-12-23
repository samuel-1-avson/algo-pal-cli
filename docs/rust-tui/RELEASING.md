# Releasing Algo Pal

Releases exist so nobody has to build to run it. A release is a GitHub release on
`samuel-1-avson/algo-pal-cli` carrying a Windows x64 zip, its SHA256, and the
installer. GitHub Actions cannot build them (billing is disabled on this
account), so releases are cut from a developer machine with
`scripts/dev/release.ps1`.

**The newest release is `v0.1.0` of 2026-12-11.** Its installer is older than the one
described here and puts the program into the folder of the data
(`%LOCALAPPDATA%\AlgoPal\bin`, `AP-029`). Until the next release, run
`scripts\install\install.ps1` from a checkout instead of the line below. The program
of that release also lacks everything that was made after it; for that, build from
source (see the [README](../../README.md#quickstart-5-minutes)).

## Install (one line)

PowerShell, any directory, from the next release on:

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

From the root of the repository:

```powershell
.\scripts\dev\preflight.ps1                 # the gate, see the end of this page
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
  The program has no command for updates yet.
- **Windows x64 only.** Linux/macOS assets need a build host (WSL or a machine
  with the target toolchain) — tracked in the backlog, since Actions is down.

## What is missing before a public delivery

These are packages of their own on the
[live board](PLAN_V2_STATUS.md). The workflows of `V-02` are written and have never
run; `V-05` and `O-05` are not started.

| Missing | Package | Waits for |
| --- | --- | --- |
| Automatic checks on Linux, macOS and Windows that have really run | `V-02` | The billing of GitHub Actions (`DEC-01`) |
| Archives for Linux and macOS | `V-05` | `V-02` |
| Signed programs and a signed list of checksums | `V-05` | `V-02`, and a certificate |
| An update command that checks the signature before it replaces the program | `V-05` | Signing |
| A software inventory (SBOM) for each release | `V-05` | `V-02` |
| Documentation with one version for each release | `O-05` | `V-05` |

Until then a release is for people who can check a SHA-256 themselves. The
documents describe the newest code, which can be ahead of the last release.

## Rollback

```powershell
gh release delete v0.1.1 --yes --cleanup-tag     # from a clone, after gh auth login
```

then reinstall the previous tag with `-Version v0.1.0 -Force`.

## Gates before publishing

`preflight.ps1` runs the format check, Clippy with warnings denied, all workspace
tests, the parity tests, the doctests, `cargo deny` and `cargo audit`, and measures
the coverage. The last one needs `cargo-llvm-cov`; `-NoCoverage` leaves it out. The
script uses folders of its own for the settings and data of `algopal`. `-Quick`
runs only the format check and Clippy and is not enough for a release. Optionally
wire it into pushes:

```powershell
git config core.hooksPath .githooks
```
