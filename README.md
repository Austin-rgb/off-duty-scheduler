# workforce-scheduler

Monthly off-duty and reliever rostering for regular workers (day/night) and relievers,
solved as a mixed-integer program (not round-robin), with an independent validator,
SQLite history, CSV/Excel export and a Clap CLI.

## STATUS - READ FIRST

The MILP version of this project compiled on the user's machine (its slow sample-config tests led to
the heuristic default). The new `src/heuristic.rs`, `tests/heuristic_tests.rs` and the scheduler/CLI
changes that wire it in were written **without compiling or running them**, so expect small fixes.
Nothing here has produced an example roster yet; `render_text_roster` prints one row per date
(`Date | Day | Day shift | Night shift | Off duty <- reliever`).

First steps on your machine:

```bash
cargo fmt && cargo clippy --all-targets && cargo test
cargo run --release -- generate --config examples/config.json -o output --export both
```

## Optimizer modes

The default is a fast **constructive planner** (`src/heuristic.rs`, `settings.optimizer = "heuristic"`):
pin mandatory dates, place reliever rests where capacity is spare, deal flexible off days in fair
rounds (previously shorted workers first, patterns and same-shift clustering respected, full dates
"negotiated" to the next best date, unmet requests reduced and reported), then assign relievers
greedily by workload with a shift-switch penalty. It does not guarantee optimality, but every roster
is independently validated. `--optimizer milp` (or `"optimizer": "milp"`) uses the MILP model, which can
be very slow on large rosters.

## Usage

```bash
workforce-scheduler generate --config config.json [--optimizer heuristic|milp] [-o output] [--db workforce.db] [--seed N] [--replace] [--no-save] [--export csv|excel|both]
workforce-scheduler validate --file output/roster_2026_12.json [--config config.json]
workforce-scheduler export --month 12 --year 2026 --format excel|csv|both [-o output]
workforce-scheduler history [--worker 1]
workforce-scheduler diagnostics --month 12 --year 2026
```
Exit codes: 0 ok, 1 error, 2 mandatory infeasibility (conflict report written), 3 validation failed.
Logging: `-v` or `RUST_LOG=debug`.

## Configuration

See `examples/config.json`. Notable fields per worker: `type` (regular|reliever), `default_shift`,
`requested_off_days` (default `max_off_days`), `off_pattern` (consecutive|distributed|none),
`mandatory_off_dates`, `unavailable_dates`, `shift_overrides` ("YYYY-MM-DD": shift).
Settings: `max_off_days`, `min_staff_per_shift`, `random_seed`, `history_months`, feature toggles.
Weights: `optimization.weights.*`.

Interpretation choices (change in code if you disagree):
* Unavailable dates are forced off days and count toward the monthly cap.
* The number of daily assignments = one slot per regular worker per date (on their shift for that
  date); `min_staff_per_shift` validates the configured slot counts.
* A reliever's "working days" = days covering someone; days neither covering nor resting are "standby".
* Shift switches count only calendar-adjacent working days (carry-over from the previous stored month is included).

## Model (src/constraints.rs)

Variables: `off[w][d]`, `rest[v][d]`, `cover[v][d][shift]`. Hard: one assignment per reliever per
date, exact coverage per date/shift, off-day caps, fixed mandatory dates. Soft (weighted tiers):
off-shortfall total + max (fair reductions) > reliever workload spread > shift switching > off patterns >
history. Tiers are ~10x apart: an approximation of lexicographic order, not a strict staged solve.
Reliever off-day shortfall is weighted slightly above regular shortfall, so a reliever is not worked 31 days
to give regulars one extra day off (tunable).

## Conflict handling

1. Malformed config -> error listing every problem.
2. Mandatory conflicts (too many mandatory dates, more mandatory-off workers than available relievers
   on a date, insufficient staffing) -> no roster, a report naming dates and workers; nothing is moved.
3. Flexible requests that capacity cannot fit are reduced fairly and listed in the report.
4. Every solved roster is re-checked by `validator.rs` (derived from the raw config, not the model).

## Solver

OR-Tools CP-SAT has no maintained Rust binding, so the model is solver-neutral (`optimizer::Model`) and
solved through `good_lp` with pure-Rust `microlp`. For bigger rosters try HiGHS: `cargo build --release --features highs`
(needs a C++ toolchain and cmake).

## Troubleshooting

* "already stored": add `--replace`.
* Exit code 2: read `output/infeasible_YYYY_MM.txt`; add relievers or move mandatory dates.
* Slow solve: use `--features highs`.
