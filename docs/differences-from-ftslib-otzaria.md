# Parity, reports and differences from FtsLib / Otzaria

[Back to README](../README.md)

## Parity with FtsLib

`tools/parity/` runs KitveiHakodesh Core's own searcher on an FtsLib index
(`FtsLibDump`) and our demo (`KitveiHakodesh.Demo dump`) on the same DB and
query list, then diffs every hit with `compare.py`. The diff covers hit
order, word distance, snippet window, flags (short bit included), and each
mark's offsets and term. Query sets: `tools/parity/queries-*.txt` (diff10,
large, words, rules, ketiv; ketiv runs with `--ketiv` on both dumpers).

Current full-DB result: see the Specs section of the README and
FTS-SPECS-AND-COMPARISONS.md (no positions: every set identical; positions:
identical hit sets, snippet windows differ as below). Every difference is
analysed before it is fixed (whose bug is it, ours or FtsLib's?), and an
FtsLib bug is fixed in FtsLib. Ported tables (e.g. `%`'s grammar tables) are
checked byte-for-byte against FtsLib's `\u` escapes, never its comments.

## Differences from FtsLib (known, deliberate)

Deviations from Otzaria are named inline with each feature ("Deviations,
named"); the hit-count comparison in FTS-SPECS-AND-COMPARISONS.md classifies
every differing query.
- **Wildcards have no FtsLib limit** (USAGE-CAPABILITIES-API appendix F, the
  user's decision): FtsLib rejected a pattern with fewer than 2 letters or
  more than 4 `?`s and let a `*` match at most 3 characters (leading), 4
  (trailing / internal) or 7 (both ends). Here only the walk cap limits a
  wildcard (default 2000, shortest first), so a one-letter pattern (`a*`)
  or a long star searches where FtsLib skipped the slot or found fewer
  terms: FtsLib parity breaks on purpose for such patterns (identical for
  patterns within FtsLib's limits, unless the cap cuts differently because
  longer forms compete). Only a pattern with no required letter is
  rejected.
- **Word-tightest window on an index with positions** (issue #21, the
  user's decision): the snippet window (and the occurrence a distance
  filter reads) is the one spanning the fewest word positions, the earliest
  on a tie, decided from the postings during the search; FtsLib picks the
  fewest UTF-16 units. 0.1-3% of the hits show another occurrence than
  FtsLib (measured on full-library samples; a single word: the first
  occurrence instead of the shortest; `tools/parity/explain_pos_diffs.py`
  explains such diffs). The hit SET is the same in both flavours: a line
  passes a distance when ANY occurrence set is within it, in FtsLib and our
  no-positions path too (`distance_hits_equal_in_both_flavours`).
  In order, the slots follow in strictly increasing positions in BOTH
  flavours (a paired reading's two readings share one position, one word
  slot, and never chain, as Otzaria's positions), and
  in any-order proximity one position fills one group (both readings of a
  paired reading never fill two groups, as the span query on positions).
  Otherwise an index without positions is FtsLib's rule exactly.
- **A quoted phrase across lines:** one phrase holding the whole query may
  cross into the next line here (Otzaria's literal phrase search); FtsLib
  has no cross-line matching, so it finds the in-line phrases only.
- **Quotes:** the index keeps intra-word quotes (רש"י) where FtsLib dropped
  them. Matching ignores them through the "ignore gershayim" option, which the
  C# demo turns on by default, so results match FtsLib. After the
  last letter a geresh is kept (`'`, Otzaria), a gershayim never. Walks also
  match a term by its quote-free form unless `exact_quotes` is set (Otzaria's
  `QuoteTransparent`); in FtsLib mode that is FtsLib's own behaviour, since
  its index stored only quote-free terms (parity queries רמבם, רשי, זל).
- **Marks and window ends stop at the word's own text (NE-036, a named
  deviation from FtsLib).** A tag that closes a word (`<sup>`, `</b>`, `<br>`,
  a heading's `</h1>`, a footnote marker) is not inside its mark, and a window
  never ends inside or on a tag, at the line's end included (trailing tags
  and whitespace are cut). A tag BETWEEN the word's letters stays inside the
  mark. FtsLib's mark runs up to that tag's `>` (e.g. `word</h1`). The window
  score (raw span) is unchanged.
- **`%word`** uses FtsLib's GrammarExpander tables (34 prefixes / 32
  suffixes). The Otzaria prefix/suffix options are separate walk options.
- **Ketiv/qere expansion** (`expandKetiv`) is replaced by the Otzaria walk
  options (`ktiv_male_haser`). As FtsLib (KitveiHakodesh `71162c83`),
  ketiv also varies a wildcard's literal core (only leading / trailing
  `*`, no `?`) and a `%` word: each variant is expanded like the typed
  pattern and ORed in its slot. The rules are a per-word option,
  `ktiv_rules`: `otzaria` (default, Otzaria's vav / yod rules) or `ftslib`,
  a step-for-step port of FtsLib's `KetivExpander` (`hebrew-fts/src/ftslib_ketiv.rs`:
  preserved suffixes, edge vav / yod consonantal, single deletions, bare
  skeleton, base-3 insertion masks over the first 4 gaps, original-stem
  insertions, cap 40 distinct forms in FtsLib's order), whose forms are the
  walk's core forms. The C# demo sets `ftslib`, so with ketiv
  on its plain, wildcard and `%` words take exactly FtsLib's variants; a test
  checks the port against output generated by running FtsLib's own code.
  Parity set: `tools/parity/queries-ketiv.txt` with `--ketiv` on both dumpers.
- **Order and distance:** results are in catalog order, as FtsLib (the
  default; Otzaria's relevance and generation orders are options). Word
  distance is checked from the line text, so an index without positions works.
- **Doc order = catalog order**: the index is
  created sorted by the `position` fast field (tantivy's `sort_by_field`,
  recorded in `meta.json`), so every segment is written in position order
  and the merge keeps it; the merged single segment's doc ids ARE the
  catalog order. `LineIndex::catalog_ordered` is true for such an index with
  one segment, and the search then skips its sort of all hits (catalog
  order, no cross-line hits). An update (delete + add) adds a segment: the
  flag is off and the sort runs until the next `merge_all`; deletes alone
  keep it. Build cost on a
  300k-line fixture (4 threads): indexing +50-60 %, merge +40-55 %; the
  search over 300k hits 53 ms -> 23-31 ms.
- **Hosts keep seforim.db open:** the C# demo rents corpora from a
  `SeforimDbFtsCorpusPool` (one connection each, with its schema probe, zstd
  dictionary and prepared statements; one user at a time, a second one
  opened for a concurrent search; up to 4 kept
  idle). Each rent is a fresh lease: Dispose returns the connection exactly
  once (a second Dispose does nothing, a disposed lease refuses calls), and a
  lease that ends with a result sequence still open (an abandoned
  enumerator) closes its connection instead of pooling it. Tested by the
  demo's `selftest` command (double Dispose, abandoned enumerator,
  concurrent rent, reopen on file change, and an end-to-end build
  + search on a small seforim.db-shaped fixture; net10 and net48); the Dart demo's `SeforimDb` keeps its one connection and prepared
  statements. Both reopen when the database file changes size
  or write time, or when `PRAGMA data_version` moved (a commit through the
  WAL, e.g. a new zstd dictionary; issue #8). The Dart demo opens the new
  connection before closing the old one, closes idempotently, and reads a
  book in chunks so no cursor outlives a call. Content decoding (C#, Core,
  Dart): a frame naming a dictionary the codec lacks re-reads `zstd_dict`
  once and retries; a `KLUv` string is decoded only when it is valid base64
  with a zstd frame header, and a frame that cannot be decoded (or, in Dart,
  malformed UTF-8) raises an error naming the line id instead of returning
  raw text.


## Build and search reports

Full comparison on any machine (index builds, parity, speed, Otzaria hit counts, report) with one command: [tools/bench/README.md](../tools/bench/README.md) (`tools/bench/run-all.sh`). Its small result files are committed in [bench-results/](../bench-results/README.md); `python -I -X utf8 tools/report/specs_report.py` (no argument) regenerates the specs docs from them.

On GitHub Actions: the manual workflow [fullrun](../.github/workflows/fullrun.yml) (`gh workflow run fullrun.yml`) runs the full-DB correctness checks through `run-all.sh`: seforim.db from a pinned Otzaria release (input `db_tag`, cached), our positions / no-positions, FtsLib and Otzaria index builds, the FtsLib parity sets (fail on a regression: no positions any difference, positions hit set and order), the Otzaria hit-count comparison and the full-DB cross-line + sameSection check (`tools/bench/verify_xl_ss.py`). Speed stays local; times the workflow prints are not representative. Per search type speed, ours (positions + keep marks) vs Otzaria in one job: the manual workflow [typespeed](../.github/workflows/typespeed.yml) (`tools/bench/typespeed.py`, queries `tools/bench/typespeed-queries.json`; results in `bench-results/typespeed/`). One artifact `fullrun-report` holds every log, every parity diff in full, the hit-count table, the verification output, the build reports, the regenerated specs and `summary.json`: `gh run download <run id> -n fullrun-report`.

- `KitveiHakodesh.Demo build` prints progress, then each stage's time
  (indexing, merge into one segment, FM-index sidecar), the total, and the
  index size in total and per file type.
- `python -I tools/report/search_report.py <demo exe> <index> <queries> <out> [--runs N]`
  runs every query with the engine's stage timing on and writes
  `search-report.md`: per query the engine hits and the time of each stage
  (query weight; FST walks / FM lookups + hit collection; host text fetch +
  snippet locate + seeded short-row context), time to the first batch, total, and exit code. Every run's full
  log is kept next to the report. `--runs N` adds one warm-up run, then
  reports each stage as the median of N runs (every run in `search-<n>.log`).
- Load mode (issue #31): `python -I tools/report/search_report.py <demo exe> <index> <queries> <out>
  --load N [--db <seforim.db>] [--rounds R] [--commit-every MS] [--update-lines K]` copies the
  index to `<out>/load-index`, runs `KitveiHakodesh.Demo load` (N concurrent searcher threads, each
  running every query R times through the streaming path, while one writer re-indexes K lines,
  delete + add of the same documents, and commits every MS ms; defaults 3 / 1000 / 100), and writes
  `load-report.md` / `.json` (per query first-batch and total p50 / p95 / max, hit counts stable;
  commit latency p50 / p95 / max) plus the full `load.log`. In the full benchmark it is the `load`
  step (`LOAD_*` in `tools/bench/bench.env`); its section in FTS-SPECS-AND-COMPARISONS.md says
  "not run yet" until it is run on the full DB.
