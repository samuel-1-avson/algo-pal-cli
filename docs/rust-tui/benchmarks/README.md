# Speed of Algo Pal: baseline and regression check (`V-06`)

`baseline.json` holds the reviewed speed of every benchmark, and the revision that was measured.
The check measures **that revision and your code in turns** and fails if the p95 of a benchmark rose
by **more than 10%**, or if a benchmark is over its absolute budget.

## Run the check

```bash
bash scripts/dev/plan-gate.sh bench
```

It measures both sides five times. That takes about half an hour, and other work on the computer
makes the numbers worse. Both records, the logs and the verdict stay in a new folder under
`bench/` in the practice folder of `plan-gate.sh`. The command never changes `baseline.json`.

On another system: `bash scripts/dev/bench-turns.sh 5 /some/new/folder`.

The baseline revision has its own build folder next to the usual one (`target-before`, about 4 GB).
The first check fills it, and has to compile DuckDB for that. It can be deleted at any time. The two
sides must not share a folder: Cargo takes the finished program of one copy of the project for the
program of the other, and the check would compare the code with itself.

| Exit code | Meaning |
| ---: | --- |
| 0 | Nothing is slower than allowed, and all budgets hold. Also a warning on a declared noisy runner. |
| 1 | A benchmark is slower than allowed, or over its budget. |
| 2 | No verdict: a number is missing, old or broken, or comes from another computer or workload. |

`BENCH_NOISY_RUNNER="<reason>"` turns code 1 into a warning that repeats the reason. It never
turns code 2 into anything else. The name does not start with `ALGOPAL_`, because the app reads
every such variable as a setting.

The command of the plan, `cargo bench --workspace --no-fail-fast -- --save-baseline pr`, always
fails: Cargo also starts the unit tests of every crate, and their harness does not know
`--save-baseline`. `scripts/dev/bench.sh` names the five benchmark targets instead (`D-189`).

## What is measured

One sample is **one operation**, never the average of several, so p95 is the time that 95 of 100
operations stay below.

| Benchmark | One operation | Budget (p95) |
| --- | --- | ---: |
| `append_scaling/1000`, `append_scaling/100000` | Save one event durably, with that many events already in the ledger | 2 ms (100,000) |
| `risk/pre_trade_check` | Judge one order: four positions, a bot's budget, a news calendar | 0.1 ms |
| `backtest/ema_3000`, `backtest/ema_10000` | One backtest of the EMA strategy | 150 ms (10,000) |
| `cpcv/6_groups_2_test_5000` | A whole CPCV study with 15 folds | 3,000 ms |
| `indicators/sma_20_3000`, `ema_20_3000`, `rsi_14_3000` | One indicator over 3,000 bars | none |
| `tui_frame/80x24`, `tui_frame/200x60` | Draw the fullest Markets screen | 16 ms |

- The market data is the frozen `fixtures/datasets/btc_1h.json` with 3,000 bars. The longer cases
  repeat it forwards and backwards, so no price is invented and no jump appears. If the file is
  missing, the benchmark stops with an error.
- The plan names `rust_decimal` for the 10,000-bar budget. The research backtester computes with
  `f64` (`D-020`), and that is what is measured here. Money in the ledger, the OMS and the risk
  check is exact.
- Whether the indicators compute the right numbers is checked by the parity tests, not here.
- **Not measured here:** the limits of a history query (10 s and 512 MB, enforced while it runs,
  `T-07a`) and the memory of a daemon after seven days (250 MB, open until the fresh run `B-79`).

## How a slowdown is told from noise

**A computer is not equally fast every hour.** On 2026-12-23 the same code was measured twice on the
owner's computer, three hours apart. The second time, every benchmark was slower, by up to 17% in the
quietest run. Compared with the stored numbers, four of the eleven benchmarks looked like a
regression. That is why the check measures the baseline revision again (`D-192`). A comparison with
the times in `baseline.json` is still possible with
[`check_bench_regression.py`](../../../scripts/dev/check_bench_regression.py), but it says how many
hours lie between the two.

**And the same code measured twice in a row is not equally fast twice.** In 20 equal runs, one run
looked more than 10% slower than another in 3 to 27% of all pairs, depending on the benchmark. So a
benchmark counts as slower only if **both its quietest and its middle run** of five rose by more than
10% (`D-190`). Each of the two alone raised a false alarm in about every third check of equal code.

Drawn 20,000 times from those runs, with both sides from the same two hours, the rule gave this:

| If the code is | then one check reports it |
| --- | --- |
| unchanged | in about 1 of 100 checks (a false alarm) |
| 15% slower | in 65 to 100 of 100 checks, depending on the benchmark |
| 25% slower | in 87 to 100 of 100 checks |
| 50% slower | in at least 99 of 100 checks |

So a pass does not prove that nothing got a little slower, and a failure that a second check does
not repeat was probably noise. These shares come from two hours on one computer and are an
estimate. The risk check and the screens were measured another 20 times for it, with longer runs:
in some moments an operation takes almost twice as long, probably because another program uses the
same processor core, and a short run sees too much or too little of that. The append is the least
steady one now, probably because it waits for the disk.

The budgets are compared with the middle run. The worst run is printed next to it: the append needed
more than its 2 ms in one of those 20 runs.

## A deliberate slowdown

[`deliberate-slowdown/`](./deliberate-slowdown/) holds both records and the output of a check that
had to fail (2026-12-23, owner's computer, the steps of the nightly job). `slow.diff` is the change
in that copy: every tenth append copies the whole ledger state (the old bug `AP-022`), and a backtest
computes a sixth of its bars twice. All five benchmarks that this touches were reported, and none of
the other six.

A benchmark that becomes a hundred times slower also takes a hundred times longer to measure. With a
copy at *every* append, one run took 26 minutes. On a slower computer the nightly job can then reach
its limit of four hours, and fails without a table.

## Change the baseline

Only after a review, when a change makes the app slower on purpose, when a benchmark changes, or
when another computer takes over:

1. Commit the code. A baseline of uncommitted code is refused.
2. Measure without comparing: `bash scripts/dev/plan-gate.sh bench 5 --collect`.
3. Read the numbers, copy `record.json` over `baseline.json`, and explain the change in the commit.

## The nightly job

[`bench-nightly.yml`](../../../.github/workflows/bench-nightly.yml) runs the same script on a hosted
computer. That one is another computer than the owner's and can change every night, which does not
matter because both sides are measured on it. The job keeps both records and the log for 90 days. The
repository variable `BENCH_NOISY_RUNNER` switches it to warnings.

**No nightly run has been seen yet.** Hosted jobs wait for the billing lock (`DEC-01`), and a
scheduled job only starts from the default branch. Its test and measuring steps were run on the
owner's Windows computer; checkout, Rust installation and upload were not. Nothing has run on Linux.
