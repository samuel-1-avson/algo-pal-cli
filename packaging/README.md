# Packaging and install channels

Algo Pal ships a Windows x64 release today; the other package-manager entries
here are templates that become publishable once matching archives exist.

| Channel | File | State |
| --- | --- | --- |
| Windows one-liner installer | `scripts/install/install.ps1` | Live: installs to `%LOCALAPPDATA%\Programs\AlgoPal`, verifies SHA-256, keeps data in `%LOCALAPPDATA%\algopal` |
| Scoop manifest | `packaging/scoop/algopal.json` | Manifest for `v0.1.0`; add it to a Scoop bucket to publish |
| cargo-binstall metadata | `crates/ap-cli/Cargo.toml` `[package.metadata.binstall]` | Points at the GitHub release zip (`algopal-{target}.zip`); Windows x64 only until other targets publish |
| Homebrew formula | `packaging/homebrew/algopal.rb.template` | Template only: Homebrew needs macOS and Linux `tar.gz` archives and their SHA-256 values, which are not published yet |

## Windows

```powershell
irm https://github.com/samuel-1-avson/algo-pal-cli/releases/latest/download/install.ps1 | iex
```

The installer logs the release tag and installed version, the verified archive
SHA-256, the program path and the data directory separately. It fails closed if
`SHA256SUMS.txt` is missing, has no entry for the archive, the hash does not
match, or a download URL is not HTTPS. Re-running against the same version is a
no-op; a newer release upgrades; a downgrade needs `-Force`. Installs that
still sit in the old `%LOCALAPPDATA%\AlgoPal\bin` folder get a migration notice:
that folder lies inside the data directory (`%LOCALAPPDATA%\algopal` is the same
folder on Windows), so it must not be deleted.

Uninstalling removes the program folder and its PATH entry only:

```powershell
Remove-Item -Recurse -Force "$env:LOCALAPPDATA\Programs\AlgoPal"
```

The ledger, Parquet data and config under `%LOCALAPPDATA%\algopal` and
`%APPDATA%\algopal` are never touched by the installer or uninstall. The
lifecycle test (`scripts/install/test-install-lifecycle.ps1`) proves this
offline: install, upgrade, simulated uninstall, data intact.

## Windows package managers

Scoop (`packaging/scoop/algopal.json`) uses the same release zip and its
published SHA-256 (`v0.1.0` today). `cargo binstall algopal` resolves the same
zip through `[package.metadata.binstall]`; because only the Windows x64 archive
is published, binstall is expected to succeed only on that target.

## Homebrew

`packaging/homebrew/algopal.rb.template` documents the intended formula. Do not
publish a tap entry until release archives exist for `x86_64`/`aarch64` macOS
and Linux and every `__SHA256_*__` token has been replaced with the hash from
that release's `SHA256SUMS.txt`.
