# Benchmarks on any machine

One command runs the whole comparison on the full `seforim.db`: index builds, FtsLib
parity, search speed, Otzaria hit counts, and the generated report
([FTS-SPECS-AND-COMPARISONS.md](../../FTS-SPECS-AND-COMPARISONS.md), README / CLAUDE.md Specs blocks).

```
git clone --recursive https://github.com/Otzaria/SeforimSearchEngine.git
cd SeforimSearchEngine
dev/full-library-runs/run-all.sh --steps detect           # inventory + plan, changes nothing
dev/full-library-runs/run-all.sh --steps bootstrap        # install missing prerequisites
dev/full-library-runs/run-all.sh                          # everything (resume-safe)
```

Windows: run it in Git Bash, or `powershell -ExecutionPolicy Bypass -File tools\bench\run-all.ps1 <same args>`.
An AI agent follows [AGENT-RUNBOOK.md](AGENT-RUNBOOK.md).

## 1. What is compared

| Engine | What | Version / index format |
|---|---|---|
| ours, positions | this repo: modified tantivy (`engine/tantivy/` submodule) + the engine's Hebrew text layer walks; index with positions (span queries for distance) | `TantivySeforimIndex.IndexFormatVersion` (tantivy12 at the time of writing) |
| ours, no positions | same engine; distance/order checked on the line text by the locator | same |
| ours, keep marks | positions index that keeps nikud/te'amim (vocalized walks); build only | same |
| FtsLib | KitveiHakodesh's FtsLib (SQLite FTS5, `detail=none`) through Core's own searcher (`dev/ftslib-parity/FtsLibDump`) | sibling checkout `../KleiKodeshProject` at `KITVEI_REF` (the last commit on FTS5; run-all makes a worktree of it), `SeforimDbFtsIndexer.IndexFormatVersion` |
| Otzaria | `otzaria_search_engine` commit 5babbce (7.0.1 + 38, the Otzaria app pin), unmodified, through `dev/otzaria-reference-engine` (cargo git dependency, `rev`) | Otzaria's own tantivy index |

Feature specs and the latest numbers: [FTS-SPECS-AND-COMPARISONS.md](../../FTS-SPECS-AND-COMPARISONS.md).

## 2. What is tested and why

| Step | What | Why |
|---|---|---|
| `detect` | OS/arch, CPU/RAM/disk, tools, submodules, seforim.db, built binaries, indexes (with their format), finished results; then the plan | never redo work; reuse what exists |
| `bootstrap` | installs git, Rust (rustup), .NET 10 SDK, Python 3, zstd (brew / apt / dnf / winget); `git submodule update --init --recursive` | clean machine |
| `db` | finds seforim.db or downloads it (below) | the corpus |
| `build-tools` | `cargo build --release -p seforim-engine`, C# demo, FtsLibDump, Otzaria driver | |
| `build-indexes` | ours pos, nopos, keep_marks; FtsLib; Otzaria, one at a time; each log has total time, stage times (indexing, merge, FM sidecar) and size per file type | build cost and index size |
| `parity` | for every set: FtsLibDump dumps FtsLib's hits (first 20,000), the demo dumps ours (pos and nopos), `dev/ftslib-parity/compare.py` diffs lines, snippets and marks | the engine must return exactly what FtsLib returns |
| `speed` | every query of every speed set through each engine as a separate process: one warm-up, then RUNS (3) timed runs, median; every hit is read; strictly sequential | speed |
| `load` | load mode (issue #31): LOAD_SEARCHERS (4) concurrent searches, each running the LOAD_SET query set LOAD_ROUNDS (3) times, on a COPY of the positions index while one writer re-indexes LOAD_UPDATE_LINES (100) lines and commits every LOAD_COMMIT_MS (1000) ms; first-batch and total p50 / p95 / max per query, hit counts stable, commit latency (`search_report.py --load`) | sb-load-pos |
| `hitcount` | ours vs Otzaria hit counts with equivalent options (`hitcount.py`); differences carry the hand classification in `hitcount-classes.json` (our bug / Otzaria bug / deliberate deviation / not equivalent query / mixed), else `unclassified` | Otzaria parity of results |
| `report` | publishes this run's small result files from `OUT_DIR` into `RESULTS_DIR` (committed `bench-results/`), then `dev/full-library-runs/specs_report.py` regenerates the specs md + README/CLAUDE.md blocks from there; `machine.txt` holds the machine inventory | one report |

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

**Speed per search type** (`search_speed_by_type.py`, workflow [typespeed](../../.github/workflows/search-speed-vs-otzaria.yml)):
ours (C ABI, positions + keep-marks index) vs Otzaria on `search-speed-by-type-queries.json`: every search type
(single word, AND, phrase, distance in order / any order, prefix / suffix / infix by option and
FtsLib syntax, fuzzy 1 and 2, nikud ignored / required, grammar, ktiv, negative, cross-line,
same section, book filter), common / medium / rare queries, each with ours' request and the
Otzaria driver's arguments. Per query and engine: first page (256 hits with snippets) and total,
cold (first search in a fresh process) and warm (median), hit counts, ours' stages
(engine-first / text / locate / rest); Otzaria's page cache is cleared before each run
(`--clear-cache`), its cached repeat is reported apart. Results: `bench-results/typespeed/`.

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
`DB_PATH`, `OUT_DIR` (default `~/seforim-bench`), `RESULTS_DIR` (default `bench-results/`), `KITVEI_DIR`, `KITVEI_REF`, index dirs, `STEPS`, `RUNS`,
sets. Flags: `--steps a,b`, `--db PATH`, `--out DIR`, `--force`, `--dry-run`.

Outputs in `OUT_DIR`: `logs/` (full log of every unit with `EXIT <code> (<min>)`),
`indexes/`, `parity/<set>-{fts,pos,nopos}`, `sb-<set>-<engine>/` (search-report.md/json +
per-query logs), `otz-hitcount.json`, `machine.txt`, `.done/` (resume markers; delete one to
redo that unit, or `--force`).

Reading the report: FTS-SPECS-AND-COMPARISONS.md has build tables, parity, per-set speed
charts and per-query stage tables, and the hit-count table with classes.

Copying results back: commit `bench-results/` (see its README), `FTS-SPECS-AND-COMPARISONS.md`,
`README.md`, `CLAUDE.md` (the generated blocks) by explicit path. Never commit indexes or the DB. To keep raw runs,
zip `OUT_DIR` without `indexes/` and `data/`.

## Troubleshooting

- `418 I'm a Teapot` / blocked downloads: the NetFree filter. Keep Hebrew out of agent output; download the DB in a browser and pass `--db`.
- .NET Framework 4.8 is Windows-only; on macOS/Linux only net10.0 is built.
- macOS / Linux: FtsLibDump references `KitveiHakodesh.Core.Portable` (net10.0); on Windows it references Core itself (`-p:FtsLibDumpPortable=true` forces the portable build there too; both give identical dumps).
- macOS: `cargo` fails in `zstd-sys` without the Xcode command line tools (`xcode-select --install`).
- Windows long paths: `git config --system core.longpaths true`.
- Hebrew in consoles: scripts print ASCII; use `python -X utf8` for anything that prints Hebrew.
- A failed unit: read its log in `OUT_DIR/logs`, fix, rerun the same command (finished units are skipped).
