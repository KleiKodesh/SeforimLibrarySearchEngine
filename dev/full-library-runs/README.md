# Benchmarks on any machine

One command runs the whole comparison on the full `seforim.db`: index builds, FtsLib
parity, search speed, Otzaria hit counts, and the generated report
([BENCHMARK-RESULTS.md](../../BENCHMARK-RESULTS.md), README / CLAUDE.md Specs blocks).

```
git clone --recursive https://github.com/Otzaria/SeforimSearchEngine.git
cd SeforimSearchEngine
dev/full-library-runs/run-all.sh --steps detect           # inventory + plan, changes nothing
dev/full-library-runs/run-all.sh --steps bootstrap        # install missing prerequisites
dev/full-library-runs/run-all.sh                          # everything (resume-safe)
```

Windows: run it in Git Bash, or `powershell -ExecutionPolicy Bypass -File tools\bench\run-all.ps1 <same args>`.
An AI agent follows section 5 (agent runbook).

## 1. What is compared

| Engine | What | Version / index format |
|---|---|---|
| ours, positions | this repo: modified tantivy (`engine/tantivy/` submodule) + the engine's Hebrew text layer walks; index with positions (span queries for distance) | `LineIndexAdapter.IndexFormatVersion` (tantivy12 at the time of writing) |
| ours, no positions | same engine; distance/order checked on the line text by the locator | same |
| ours, keep marks | positions index that keeps nikud/te'amim (vocalized walks); build only | same |
| FtsLib | KitveiHakodesh's FtsLib (SQLite FTS5, `detail=none`) through Core's own searcher (`dev/ftslib-parity/FtsLibDump`) | sibling checkout `../KleiKodeshProject` at `KITVEI_REF` (a commit that still holds the FTS5 index; run-all makes a worktree of it and applies `dev/ftslib-parity/ftslib-named-differences.patch`), `SeforimDbFtsIndexer.IndexFormatVersion` |
| Otzaria | `otzaria_search_engine` commit e5b040a (7.6.2), unmodified, through `dev/otzaria-reference-engine` (cargo git dependency, `rev`) | Otzaria's own tantivy index |

Feature specs and the latest numbers: [BENCHMARK-RESULTS.md](../../BENCHMARK-RESULTS.md).

## 2. What is tested and why

| Step | What | Why |
|---|---|---|
| `detect` | OS/arch, CPU/RAM/disk, tools, submodules, seforim.db, built binaries, indexes (with their format), finished results; then the plan | never redo work; reuse what exists |
| `bootstrap` | installs git, Rust (rustup), .NET 10 SDK, Python 3, zstd (brew / apt / dnf / winget); `git submodule update --init --recursive` | clean machine |
| `db` | finds seforim.db or downloads it (below) | the corpus |
| `build-tools` | FtsLibDump, `cargo build --release -p seforim-engine`, C# demo, Otzaria driver; the first that does not build ends the run | the later steps need them all |
| `build-indexes` | ours pos, nopos, keep_marks; FtsLib; Otzaria, one at a time; each log has total time, stage times (indexing, merge, FM sidecar) and size per file type | build cost and index size |
| `parity` | for every set: FtsLibDump dumps FtsLib's hits (first 20,000), the demo dumps ours (pos and nopos), `dev/ftslib-parity/compare.py` diffs lines, snippets and marks | the engine must return exactly what FtsLib returns; two named differences are applied to the baseline itself (`dev/ftslib-parity/ftslib-named-differences.patch`), so the `speed` step's FtsLib also searches `*` with no letter limit |
| `speed` | every query of every speed set through each engine as a separate process: one warm-up, then RUNS (3) timed runs, median; every hit is read; strictly sequential | speed |
| `load` | load mode (issue #31): LOAD_SEARCHERS (4) concurrent searches, each running the LOAD_SET query set LOAD_ROUNDS (3) times, on a COPY of the positions index while one writer re-indexes LOAD_UPDATE_LINES (100) lines and commits every LOAD_COMMIT_MS (1000) ms; first-batch and total p50 / p95 / max per query, hit counts stable, commit latency (`search_report.py --load`) | sb-load-pos |
| `hitcount` | ours vs Otzaria hit counts with equivalent options (`hitcount.py`); differences carry the hand classification in `hitcount-classes.json` (our bug / Otzaria bug / deliberate deviation / not equivalent query / mixed), else `unclassified`; an engine error, or no hits of ours where Otzaria has some, fails the step | Otzaria parity of results |
| `report` | publishes this run's small result files from `OUT_DIR` into `RESULTS_DIR` (committed `dev/full-library-runs/results/`), then `dev/full-library-runs/benchmark_results_report.py` regenerates the specs md + README/CLAUDE.md blocks from there; `machine.txt` holds the machine inventory | one report |

**Timing definitions** (see `dev/full-library-runs/search_report.py`): total = the whole search call
from the host's side, every hit read; first batch = from the search call to the first page
(256 hits with text + snippet) in the caller's hands, index already open; stages (ours):
weight, walks+collect, host (text fetch + locate + widening). Units: ms below one second,
minutes otherwise.

**Query sets** (`dev/ftslib-parity/`): `queries-diff10.txt` (10 queries that once differed),
`queries-large.txt` (61: broad words, phrases, wildcards, fuzzy, grammar `%`, OR, distance),
`queries-words.txt` (14: word-model edge cases), `queries-rules.txt` (21: tokenizer rules),
`queries-ketiv.txt` (12, run with `--ketiv`). A TAB after a query gives the word distance.

**Otzaria mapping** (`otzaria_search_timing.py`): one word = exact; several words = advanced with the TAB
distance, or 1000 (anywhere in the line); `w~k` = fuzzy k; wildcards, `%`, `|` and quoted
phrases have no Otzaria equivalent and are `n/a`.

**Speed per search type** (`search_speed_by_type.py`, workflow [typespeed](../../.github/workflows/search-speed-vs-otzaria.yml)),
the measure of CONTRIBUTING.md's 100 ms first-page rule: every search type of
`search-speed-by-type-queries.json` (single word, AND, phrase, distance in order / any order, prefix / suffix /
infix, fuzzy 1 and 2, nikud ignored / required, grammar, ktiv, negative, word and line regex, cross-line, same
section, book filters, relevance and generation order), common / medium / rare queries, on the app's index
(positions + keep marks). Per query: the first page (page 50, rows with snippets) warm (median of 5) and cold
through the Dart simple API (`SeforimLibrary.search` + `rows`, demo `typespeed`), the C# simple API
(`SeforimIndex.SearchStreaming` + page texts + locate, demo `typespeed`), the C ABI (stages engine-first / text /
locate / rest, and one run with the engine's `[timing]` lines) and Otzaria's engine. Input `baseline` (a commit)
runs the same rows on the engine built at that commit too and prints a before / after table (one runner, one
run). Input `perf` profiles the
given queries' first page on Linux under `perf` instead. Results: `dev/full-library-runs/results/typespeed/`
(`typespeed-before/`: the first run, before the speed work, for the before / after table).

## 3. What you need

- Disk: ~10 GB outputs (indexes: ours pos ~2.5 GB, nopos, marks, FtsLib ~0.75 GB, Otzaria ~1.9 GB) + seforim.db 3.9 GB (+1.9 GB for the compressed download).
- RAM: 16 GB recommended. CPU: more cores = faster builds.
- Time (8-core laptop): build-tools 15-25 min the first time (tantivy and Otzaria's engine);
  each index 8-20 min; parity ~30 min; speed 1-3 h; hitcount ~10 min.
- Prerequisites: git, Rust stable, .NET 10 SDK, Python 3 (3.14 unpacks zstd natively; older
  needs `pip install zstandard` or the zstd CLI). Windows only: the .NET Framework 4.8
  targeting pack (the demo also builds net48) and the MSVC C++ build tools for Rust.
- Submodule `tantivy` (our modified copy). KitveiHakodesh (FtsLib + Core): clone
  KleiKodesh/KleiKodeshProject NEXT TO this repo (`../KleiKodeshProject`), or set `KITVEI_DIR`.
- seforim.db: found at `--db` / `DB_PATH`, else Otzaria's location
  (Windows `%APPDATA%\otzaria\books`, macOS `~/Library/Application Support/otzaria/books`,
  Linux `~/.local/share/otzaria/books`), else Zayit's, else `<out>/data`; otherwise
  downloaded from the latest release of `github.com/Otzaria/SeforimLibrary`, the asset the
  Otzaria app uses (`seforim-schema7.db.zst`, `seforim-schema6.db.zst` or `seforim.db.zst`,
  ~1.9 GB), resumable, size and sha256 checked, unpacked to `<out>/data/seforim.db`. A
  downloaded DB may be newer than the one earlier results were measured on.

### Clean Mac (Apple silicon or Intel)

```sh
xcode-select --install                      # clang + SDK for Rust's C deps (zstd-sys)
# Homebrew from https://brew.sh, then:
git clone --recursive --shallow-submodules https://github.com/Otzaria/SeforimSearchEngine.git
cd SeforimSearchEngine
dev/full-library-runs/run-all.sh --steps bootstrap    # git, python, zstd, rustup, .NET 10 SDK
dev/full-library-runs/run-all.sh --steps detect       # inventory: OS, CPU, cores, RAM, disk, tools
dev/full-library-runs/run-all.sh                      # everything (or step by step, see section 2)
```

What differs from Windows: the native engine is `libseforim_search_native.dylib` (copied
next to the demo by the engine package); the demo builds only net10.0 (AnyCPU, so arm64 and
x64 both run natively); FtsLibDump builds against `KitveiHakodesh.Core.Portable` (a plain
net10.0 build of Core's own FTS / seforim.db / catalog sources, registry calls guarded) and
lands in `bin/Release/net10.0/`; the DB is looked up under `~/Library/Application Support`.
Measured runs stay sequential; close other apps and keep the laptop on power (macOS
throttles on battery).

## 4. Running

Configuration: `dev/full-library-runs/full-library.env` (copy to `full-library.local.env` for local overrides):
`DB_PATH`, `OUT_DIR` (default `~/seforim-bench`), `RESULTS_DIR` (default `dev/full-library-runs/results/`), `KITVEI_DIR`, `KITVEI_REF`, index dirs, `STEPS`, `RUNS`,
sets. Flags: `--steps a,b`, `--db PATH`, `--out DIR`, `--force`, `--dry-run`.

Outputs in `OUT_DIR`: `logs/` (full log of every unit with `EXIT <code> (<min>)`),
`indexes/`, `parity/<set>-{fts,pos,nopos}`, `sb-<set>-<engine>/` (search-report.md/json +
per-query logs), `otz-hitcount.json`, `machine.txt`, `.done/` (resume markers; delete one to
redo that unit, or `--force`).

Reading the report: BENCHMARK-RESULTS.md has build tables, parity, per-set speed
charts and per-query stage tables, and the hit-count table with classes.

Copying results back: commit `dev/full-library-runs/results/`, `BENCHMARK-RESULTS.md`,
`README.md`, `CLAUDE.md` (the generated blocks) by explicit path. Never commit indexes or the DB. To keep raw runs,
zip `OUT_DIR` without `indexes/` and `data/`.

## Troubleshooting

- `418 I'm a Teapot` / blocked downloads: the NetFree filter. Keep Hebrew out of agent output; download the DB in a browser and pass `--db`.
- .NET Framework 4.8 is Windows-only; on macOS/Linux only net10.0 is built.
- FtsLibDump references `KitveiHakodesh.Core.Portable` (net10.0, over FtsLib on SQLite FTS5) on every OS, never Core itself: at `KITVEI_REF` Core runs on this engine (FtsLib.Tantivy).
- macOS: `cargo` fails in `zstd-sys` without the Xcode command line tools (`xcode-select --install`).
- Windows long paths: `git config --system core.longpaths true`.
- Hebrew in consoles: scripts print ASCII; use `python -X utf8` for anything that prints Hebrew.
- A failed unit: read its log in `OUT_DIR/logs`, fix, rerun the same command (finished units are skipped).

## 5. Agent runbook: run the benchmarks, report, push

For an AI agent asked to "run the benchmarks" on a fresh clone. Follow it end to end.
Background: sections 1-2 above (what is tested and why). Repo rules: `CONTRIBUTING.md`, `CLAUDE.md`.

### Rules

- Inventory FIRST, reuse everything that exists (tools, DB, binaries, indexes of the current format, finished results). Never redo a finished unit unless asked.
- One heavy job at a time. Timing runs strictly sequential; nothing CPU/disk heavy in parallel (no builds, no other agents' runs). Close browsers/IDEs if possible and note load in the report.
- Every long run: full log (run-all does it: `OUT_DIR/logs/<unit>.log`, last line `EXIT <code> (<min>)`), watch progress, read the log's error on failure.
- Units: ms below one second, minutes otherwise; never seconds.
- On NetFree networks (`API Error: 418`): no Hebrew in your output, prompts or subagent reports; refer to queries by set + number.
- Commits: explicit-path staging only, never `git add -A`; no AI attribution / co-author line ever; QA subagent reviews the staged diff first; never commit indexes, DB or OUT_DIR.

### Steps

1. `git submodule update --init --recursive` (if `detect` says a submodule is missing).
2. `dev/full-library-runs/run-all.sh --steps detect` -> read the inventory and plan. Missing tools: `--steps bootstrap` (or install by hand, see README section 3).
3. `dev/full-library-runs/run-all.sh --steps db` (finds or downloads seforim.db; ~1.9 GB download, resumable).
4. `dev/full-library-runs/run-all.sh --steps build-tools` (15-25 min first time). Must end with `all requested steps done`.
5. `dev/full-library-runs/run-all.sh --steps build-indexes` (~1 h total; run in the background, watch `OUT_DIR/logs/build-*.log`).
6. `--steps parity` (~30 min). Every compare log must say identical; a difference is analysed (our gap or FtsLib bug) before anything is fixed, and reported.
7. `--steps speed` (1-3 h). Nothing else on the machine.
   Then `--steps load` (a few minutes; copies the positions index first, ~1.7 GB free disk): every query must say hits stable, 0 errors.
8. `--steps hitcount` (~10 min). New non-zero diffs come out `unclassified`: analyse (diff lines, read samples) and add the class + reason to `hitcount-classes.json`.
9. `--steps report`. It first publishes the run's small result files into `dev/full-library-runs/results/` (`RESULTS_DIR`); the generator then writes the machine (`OUT_DIR/machine.txt`: OS, CPU, cores, RAM, disk), the FtsLib / Otzaria build rows (from `logs/build-ftslib.log`, `logs/build-otzaria.log`; reference numbers only when a log is missing) and the parity table (from the compare logs) into BENCHMARK-RESULTS.md; check them.
10. Results now on the current index format: set `MEASURED_FTSLIB` and drop the rerun items from `STALE` in `dev/full-library-runs/benchmark_results_report.py`, rerun `--steps report`. Commit `dev/full-library-runs/results/`, BENCHMARK-RESULTS.md, ENGINE-REFERENCE.md, CLAUDE.md (+ hitcount-classes.json if changed) and push.

### GitHub Actions (correctness only)

`gh workflow run full-library-correctness.yml [-f db_tag=<SeforimLibrary tag>] [-f parity_sets="..."]` runs steps db, build-tools, build-indexes, parity (`PARITY_STRICT=1`), Otzaria counts (`SPEED_ENGINES=otz RUNS=1`), hitcount and verify-xl on windows runners (jobs `db`, `parity`, `otzaria`, `report`), configured through `full-library.local.env` (`TOOLS`, `INDEXES`, `SPEED_ENGINES`, `PARITY_STRICT`, `DB_TAG`). No speed numbers: runner times are not representative. Fetch the result with `gh run download <run id> -n fullrun-report` (logs with exit codes, `parity/*-diffs.json`, `otz-hitcount.json`, `verify-xl.json`, `specs/`, `summary.json`, `summary.md`). Its results are not published into `bench-results/` automatically.

Recovery: rerun the same command; finished units are skipped (`OUT_DIR/.done/`). `--force` redoes all requested units; delete one marker to redo one unit. An index is rebuilt automatically when its format string changed.

### Slowness analysis (when ours is slower than FtsLib or Otzaria on any query or stage)

- Use the per-query stages in `sb-<set>-pos/search-report.md`: weight, walks+collect, host (text fetch + locate + widening), first batch, total; compare with FtsLib/Otzaria first batch and total.
- Profile the first page: `SeforimSearch.Demo search --index <idx> --db <db> --repeat 3 <query>` with `SEFORIM_ENGINE_TIMING=1` (cold vs warm: search 1 vs later), and the stage split collect / sort / host / locate.
- Find the cause with evidence (numbers, logs), write it in an analysis section of the report, propose fixes. Do NOT change engine code without the user's OK.

### TODO for the next agent (not finished in the first version)

- Not yet run on a real Mac/Linux (cross-checked from Windows only: `dotnet build -r osx-arm64 / osx-x64 / linux-x64` of the demo and the portable FtsLibDump compile; `cargo check --target aarch64-apple-darwin` needs Apple's clang for `zstd-sys`, so the Rust side was not compiled for macOS; no `cfg(windows)` code exists in our crates or the driver, and the rust-lld setting is scoped to the Windows target): bootstrap (brew/apt), cargo builds, `.dylib/.so` loading by the demo, Otzaria driver build, DB download + zstd unpack (tested only the find path). First Mac run: report anything that breaks here.
- `find_or_download_seforim_db.py` download path not run end to end (needs 1.9 GB); the split-manifest branch untested.
- hitcount: the old classification was made on tantivy9/fts8; rows may change.
- Not yet verified: a full run through run-all (only `detect`, `build-tools` and `--dry-run` were run).
