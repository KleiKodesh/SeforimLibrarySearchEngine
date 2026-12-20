# Building: profiling, build reports, release profile

[Back to README](../README.md)

Build profiling: `--heap-mb N` builds with a fixed writer (N MB total, normal priority, at most 4
threads) instead of the auto mode, for comparison. With `SEFORIM_ENGINE_TIMING` set, the engine
prints `engine timing:` lines to stderr: the writer's threads and budget, the feeding thread's own
work per line apart from the time `add_document` waits on the indexing threads, the commits, the
segments before and after the final merge, and the merge time. `.github/workflows/buildprof.yml`
runs these builds on GitHub Actions (Windows timings + CPU sampling, Linux `perf` top functions).
`.github/workflows/buildexp.yml` and `.github/workflows/memexp.yml` (TEST ONLY) time the full build
(`base` = the defaults) against other variants on the same runner (`tools/bench/buildexp_variant.sh`):
`legacy` is the full build before the disjoint default (`SEFORIM_EXP_LEGACY_BUILD=1`,
`seforim-engine/src/experiments.rs`: threads per core in the OS background mode, tantivy's merge
policy, 512 MB budget cap, no mapping trim / heap release, the C# demo's feeding threads in the
background mode and its 64 MB SQLite cache with mmap; plus `--lines-per-commit 20000`), `lpcN` a
commit every N lines. Each variant's hits on the buildexp + diff10 queries are hashed and compared
with base's; memexp also samples the build under `tools/bench/memsample.py` (Linux anon /
file-backed RSS, Windows private / shared working set) and the demo prints the peak private bytes.

Build report (issue #20): both demos print each stage's time AND its peak process memory
(`stage memory: <stage>: peak X MB (+Y MB over the stage start)`). The OS keeps only a lifetime
peak (Windows `PeakWorkingSetSize`, Linux `VmHWM` / `ru_maxrss`), so the stage peak is the working
set sampled during the stage (C#: every 50 ms on a timer thread; Dart: after every engine batch),
raised to the lifetime peak when the stage set it. Lines read from seforim.db wait in a queue
bounded by line count AND text bytes, so a book of huge lines cannot balloon memory: C# = a reader
thread + bounded queue (4,096 lines / 64 MB; `ReadQueueMaxLines` / `ReadQueueMaxBytes`; one larger
line passes alone), its peaks and both sides' waits printed (`read queue ...`); Dart = synchronous
feed, DB chunks capped at 2,000 lines / 32 MB and engine batches at 1,000 lines / 16 MB, read and
add time printed. `specs_report.py` carries the stage peaks into FTS-SPECS's build table.

Release profile (workspace `Cargo.toml`): fat LTO, `codegen-units = 1`, `strip = "symbols"`.
Measured win-x64: `seforim_search_native.dll` 8.92 MB -> 8.35 MB, locate_bench / find_all_bench
same or faster (find_all one word best 24.1 -> 21.3 ms); release build ~7.4 -> ~13.5 min from clean.
Rejected: opt-level "s" (7.22 MB, find_all ~23% slower); panic = "abort" (engine-ffi catches panics
at the C boundary).

Tests: `cargo test` at the root (hebrew-fts, seforim-engine, engine-ffi), and
`cargo test --lib query::` in `tantivy/`.

Measured on the real Otzaria DB (7.08M lines), first 200k lines:
- Building takes ~12 s through the C# feed, so a full build is roughly 5–7 min.
- Searching תורה with prefixes returns 2,002 hits with snippets, identical on
  .NET 10 and .NET Framework 4.8.
