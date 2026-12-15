# Run 4 incident — 2026-12-15

## Summary

Run 4 stopped 22 h 15 min into its planned 7-day paper soak. The ledger is intact and is left untouched as the Run 4 archive (`soak-e07c`). The run was ended by a host reboot after two independent supervision failures: the daemon's IPC token files in the temporary directory disappeared while the daemon kept running, and no task existed to restart the daemon after boot.

| Item | Value |
| --- | --- |
| Run started (after the 2026-12-14 restart) | `2026-12-14T03:29:57Z` |
| Token files absent | 2026-12-14T13:00:00Z — missing from `%TEMP%` |
| Last ledger event | `2026-12-15T01:45:00Z` (seq 6182) |
| Host reboot | `2026-12-15T01:48:27Z` |
| First check recording no daemon | `2026-12-15T01:58:44Z` |
| Hourly check exit code | `3` (`daemon gone`) |
| Task Scheduler recorded result | `0` |
| Ledger integrity | `audit verify` through seq 6182, chain intact |

## Timeline

- **2026-12-14T03:29:57Z** — Run 4 restarted with the five paper bots on Hyperliquid's public feed.
- **2026-12-14T13:00:00Z** — the IPC token files disappeared from `%TEMP%`. The daemon process stayed alive, but no local IPC client could authenticate. The hourly check reported the missing token and exited `3` from that hour onward.
- **2026-12-15T01:45:00Z** — last ledger event written. The bots had stopped receiving marks because no client could reach the daemon.
- **2026-12-15T01:48:27Z** — the host rebooted (Windows Update). The old daemon process was gone after boot.
- **2026-12-15T01:58:44Z** — the hourly task found no daemon and the wrapper again exited `3`.
- **Task Scheduler** — recorded `0` for every failed hourly check because the `conhost --headless` wrapper did not propagate the child's exit code. The failure was visible only in `check-run4.log`, not in Task Scheduler history.

## Root causes

1. **Volatile token storage.** Endpoint auth tokens were written to `%TEMP%` (`std::env::temp_dir()`), where disk-cleanup or temp-file removers can delete them. On Unix the socket path is already per-user; on Windows the pipe endpoint used temp storage.
2. **No token self-heal.** `bind` published both client keys once and a background task watched for rotation requests, but nothing noticed that a published key had vanished. The daemon remained alive and unreachable until the next restart.
3. **No restart supervision.** The only scheduled task ran `daemon check`; it never started the daemon. It also had no boot trigger, so a reboot ended the soak until a person intervened.
4. **Masked exit codes.** Task Scheduler ran the checker through `conhost --headless`, which returned `0` to Task Scheduler even when `daemon check` returned `3` ("daemon gone"). Alerts were lost.

## What survived

- The SQLite ledger remains a valid hash chain through seq 6182, checked locally with `audit verify`.
- Bots, positions and registry files remain under `soak-e07c`; the archive is read-only from the project's point of view and is never restarted or modified.
- No live or external orders were placed; the run was paper-only.

## Recovery work

The Run 4 archive is not resumed. Before starting Run 5:

1. Move endpoint token files to a durable per-user runtime directory (`%LOCALAPPDATA%\algopal\run` on Windows; the existing per-user runtime directory with `0600` files on Unix).
2. Make the daemon detect and republish missing keys while it is running.
3. Replace the check-only task with a boot + periodic supervisor that runs `algopal daemon start --live …` when the daemon is gone and returns real failure exit codes to Task Scheduler (no `conhost --headless` mask).
4. Rehearse kill/restart on a scratch ledger and prove the token, bots, and ledger chain recover.
5. Run the full gate, test the real binary on an isolated ledger, and do a short burn-in before freezing the binary.
6. Launch a fresh 7-day Run 5 in a new clean soak directory with the same paper-only configuration. `soak-e07c` remains the Run 4 archive.

While Run 5 runs, only strictly offline packages are allowed; no daemon, IPC or ledger-schema changes during the live soak.
