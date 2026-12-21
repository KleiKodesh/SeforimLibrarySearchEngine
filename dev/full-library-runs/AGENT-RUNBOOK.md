# Agent runbook: run the benchmarks, report, push

For an AI agent asked to "run the benchmarks" on a fresh clone. Follow it end to end.
Background: [DETAILS.md](../../DETAILS.md) (what is tested and why). Repo rules: `CLAUDE.md`.

## Rules

- Inventory FIRST, reuse everything that exists (tools, DB, binaries, indexes of the current format, finished results). Never redo a finished unit unless asked.
- One heavy job at a time. Timing runs strictly sequential; nothing CPU/disk heavy in parallel (no builds, no other agents' runs). Close browsers/IDEs if possible and note load in the report.
- Every long run: full log (run-all does it: `OUT_DIR/logs/<unit>.log`, last line `EXIT <code> (<min>)`), watch progress, read the log's error on failure.
- Units: ms below one second, minutes otherwise; never seconds.
- On NetFree networks (`API Error: 418`): no Hebrew in your output, prompts or subagent reports; refer to queries by set + number.
- Commits: explicit-path staging only, never `git add -A`; no AI attribution / co-author line ever; QA subagent reviews the staged diff first; never commit indexes, DB or OUT_DIR.

## Steps

1. `git submodule update --init --recursive` (if `detect` says a submodule is missing).
2. `dev/full-library-runs/run-all.sh --steps detect` -> read the inventory and plan. Missing tools: `--steps bootstrap` (or install by hand, see README section 3).
3. `dev/full-library-runs/run-all.sh --steps db` (finds or downloads seforim.db; ~1.9 GB download, resumable).
4. `dev/full-library-runs/run-all.sh --steps build-tools` (15-25 min first time). Must end with `all requested steps done`.
5. `dev/full-library-runs/run-all.sh --steps build-indexes` (~1 h total; run in the background, watch `OUT_DIR/logs/build-*.log`).
6. `--steps parity` (~30 min). Every compare log must say identical; a difference is analysed (our gap or FtsLib bug) before anything is fixed, and reported.
7. `--steps speed` (1-3 h). Nothing else on the machine.
   Then `--steps load` (a few minutes; copies the positions index first, ~1.7 GB free disk): every query must say hits stable, 0 errors.
8. `--steps hitcount` (~10 min). New non-zero diffs come out `unclassified`: analyse (diff lines, read samples) and add the class + reason to `hitcount-classes.json`.
9. `--steps report`. It first publishes the run's small result files into `bench-results/` (`RESULTS_DIR`); the generator then writes the machine (`OUT_DIR/machine.txt`: OS, CPU, cores, RAM, disk), the FtsLib / Otzaria build rows (from `logs/build-ftslib.log`, `logs/build-otzaria.log`; reference numbers only when a log is missing) and the parity table (from the compare logs) into FTS-SPECS-AND-COMPARISONS.md; check them.
10. Results now on the current index format: set `MEASURED_FTSLIB` and drop the rerun items from `STALE` in `dev/full-library-runs/specs_report.py`, rerun `--steps report`. Commit `bench-results/`, FTS-SPECS-AND-COMPARISONS.md, DETAILS.md, CLAUDE.md (+ hitcount-classes.json if changed) and push.

## GitHub Actions (correctness only)

`gh workflow run full-library-correctness.yml [-f db_tag=<SeforimLibrary tag>] [-f parity_sets="..."]` runs steps db, build-tools, build-indexes, parity (`PARITY_STRICT=1`), Otzaria counts (`SPEED_ENGINES=otz RUNS=1`), hitcount and verify-xl on windows runners (jobs `db`, `parity`, `otzaria`, `report`), configured through `full-library.local.env` (`TOOLS`, `INDEXES`, `SPEED_ENGINES`, `PARITY_STRICT`, `DB_TAG`). No speed numbers: runner times are not representative. Fetch the result with `gh run download <run id> -n fullrun-report` (logs with exit codes, `parity/*-diffs.json`, `otz-hitcount.json`, `verify-xl.json`, `specs/`, `summary.json`, `summary.md`). Its results are not published into `bench-results/` automatically.

Recovery: rerun the same command; finished units are skipped (`OUT_DIR/.done/`). `--force` redoes all requested units; delete one marker to redo one unit. An index is rebuilt automatically when its format string changed.

## Slowness analysis (when ours is slower than FtsLib or Otzaria on any query or stage)

- Use the per-query stages in `sb-<set>-pos/search-report.md`: weight, walks+collect, host (text fetch + locate + widening), first batch, total; compare with FtsLib/Otzaria first batch and total.
- Profile the first page: `SeforimSearch.Demo search --index <idx> --db <db> --repeat 3 <query>` with `SEFORIM_ENGINE_TIMING=1` (cold vs warm: search 1 vs later), and the stage split collect / sort / host / locate.
- Find the cause with evidence (numbers, logs), write it in an analysis section of the report, propose fixes. Do NOT change engine code without the user's OK.

## TODO for the next agent (not finished in the first version)

- Not yet run on a real Mac/Linux (cross-checked from Windows only: `dotnet build -r osx-arm64 / osx-x64 / linux-x64` of the demo and the portable FtsLibDump compile; the portable FtsLibDump gives the same dump as the Windows one; `cargo check --target aarch64-apple-darwin` needs Apple's clang for `zstd-sys`, so the Rust side was not compiled for macOS; no `cfg(windows)` code exists in our crates or the driver, and the rust-lld setting is scoped to the Windows target): bootstrap (brew/apt), cargo builds, `.dylib/.so` loading by the demo, Otzaria driver build, DB download + zstd unpack (tested only the find path). First Mac run: report anything that breaks here.
- `find_or_download_seforim_db.py` download path not run end to end (needs 1.9 GB); the split-manifest branch untested.
- hitcount: the old classification was made on tantivy9/fts8; rows may change.
- Not yet verified: a full run through run-all (only `detect`, `build-tools` and `--dry-run` were run).
