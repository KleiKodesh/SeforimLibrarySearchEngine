"""Writes BENCHMARK-RESULTS.md at the repo root from the latest build logs
and search_report.py JSON runs, and rewrites the generated specs summary between
the SPECS markers in ENGINE-REFERENCE.md and CLAUDE.md from the same data, so the three stay
consistent. Rerun it whenever new runs land or the engine changes.

    python -I -X utf8 dev/full-library-runs/benchmark_results_report.py [<results dir>] [--prefix P]

<results dir> (default: dev/full-library-runs/results/, committed, so any machine or
session regenerates the docs with the measured numbers) holds the run dirs
<P>sb-<set>-<engine>, logs/<P>build-<flavour>.log, logs/<P>parity-<set>-<flavour>-compare.log,
otz-hitcount.json and machine.txt. dev/full-library-runs/run-all.sh writes them there with an empty
prefix (the default); --prefix r11- reads the older scratchpad naming.
"""
import json, os, re, statistics, sys, datetime

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
_args = [a for i, a in enumerate(sys.argv[1:], 1) if a != "--prefix" and sys.argv[i - 1] != "--prefix"]
SP = _args[0] if _args else os.path.join(ROOT, "dev", "full-library-runs", "results")
P = sys.argv[sys.argv.index("--prefix") + 1] if "--prefix" in sys.argv else ""
OUT = os.path.join(ROOT, "BENCHMARK-RESULTS.md")
INDEX_FORMAT = "tantivy23"   # C# LineIndexAdapter.IndexFormatVersion
FTSLIB_FORMAT = "fts14"       # KitveiHakodesh SeforimDbFtsIndexer.IndexFormatVersion
MEASURED_FTSLIB = "fts14"     # FtsLib format of the runs in the results dir (= FTSLIB_FORMAT once rerun)
# Results measured on an older index format, to rerun on the full DB (set to [] once rerun).
STALE = [
    "Since 2026-12-07 (appendix G) a capped ktiv walk keeps the fewest-change forms first: capped ktiv "
    "hit counts above predate it.",
    "The keep-marks build row is from buildprof run 46244427221 (2026-11-29, `tantivy20`, the old full build, a "
    "windows-latest runner of its own); every other result is from fullrun run 46353395212 (2026-11-30, "
    "`tantivy21` / `fts14`, disjoint full build, one GitHub windows runner per job).",
    "Since 2026-12-02 (engine cfcd9b5) an expansion cap's cut ranks a slot of several forms by the lines "
    "holding any of them (not the sum), and an index without positions streams its candidates: capped "
    "expansion hit counts and no-positions first-page times above predate it.",
    "Format `tantivy22` (2026-12-04) holds the same fields in the same order as `tantivy21`, now declared by "
    "the host and stored beside the index (`schema_spec.json`); no result above was rerun on it.",
    "Format `tantivy23` (2026-12-21) drops the five old semantic columns (`chunk_key`, `line_hash`, "
    "`text_hash`, `line_check`, `window_keys`; branch `old-semantic`); index sizes above include them.",
    "Since 2026-12-07 (appendix F) wildcards have no FtsLib limit (letters, `?`, `*` budget): wildcard "
    "parity and hit counts above predate it (patterns beyond FtsLib's limits now differ on purpose).",
]
# Snippets from index positions vs the text path (median of 15, first 4000 hits, 8 cores).
SNIPPETS = [
    ("two words", 23.1, 19.5), ("two words, distance 0", 22.7, 18.7), ("two words, proximity", 24.6, 19.9),
    ("wildcard both sides", 19.8, 15.1), ("fuzzy ~1", 20.0, 15.3),
    ("three words", None, None), ("one common word", None, None), ("prefixes + suffixes", None, None),
    ("capped wildcard", None, None),
]

ENGINES = [  # (label, run dir prefix)
    ("ours, positions", P + "sb-{set}-pos"),
    ("ours, no positions", P + "sb-{set}-nopos"),
    ("FtsLib", P + "sb-{set}-fts"),
    ("Otzaria", P + "sb-{set}-otz"),
]
SETS = [("large", "queries-large.txt (61)"), ("words", "queries-words.txt (14)"), ("rules", "queries-rules.txt (21)")]
BUILDS = [("ours, positions", P + "build-pos.log"), ("ours, no positions", P + "build-nopos.log"),
          ("ours, positions + keep marks", P + "build-marks.log")]


def t(ms):
    """ms below one second, minutes otherwise (never seconds)."""
    if ms is None:
        return "n/a"
    return f"{ms:,.0f} ms" if ms < 1000 else f"{ms / 60000:.2f} min"


RUNS_ON = f"; runs below on {MEASURED_FTSLIB}" if MEASURED_FTSLIB != FTSLIB_FORMAT else ""


def load(set_, pattern):
    p = os.path.join(SP, pattern.format(set=set_), "search-report.json")
    if not os.path.exists(p):
        return None
    try:
        d = json.load(open(p, encoding="utf-8"))
    except Exception:
        return None
    rows = [r for r in d.get("rows", []) if r.get("exit", 1) == 0 and r.get("total_ms") is not None]
    # "summary": aggregates as originally measured, kept by runs reconstructed from rounded per-query
    # values (the results README); a real run has none and the aggregates are computed.
    return {"rows": {r["n"]: r for r in rows}, "all": d.get("rows", []), "summary": d.get("summary", {})}


def build(log):
    p = os.path.join(SP, "logs", log)
    if not os.path.exists(p):
        return None
    s = open(p, encoding="utf-8", errors="replace").read()
    st = {m.group(1).split("(")[0].strip(): float(m.group(2)) * 1000
          for m in re.finditer(r"stage: ([^:]+): ([\d.]+)s", s)}
    # issue #20: peak working set per stage (C# demo build report); absent in older logs
    mem = {m.group(1).strip(): float(m.group(2))
           for m in re.finditer(r"stage memory: ([^:]+): peak ([\d.]+) MB", s)}
    size = re.search(r"index size: ([\d.]+) MB", s)
    files = re.findall(r"^\s+(\.\w+)\s+([\d.]+) MB", s, re.M)
    return {"stages": st, "mem": mem, "total": sum(st.values()), "size": float(size.group(1)) if size else None,
            "files": [(f, float(m)) for f, m in files if float(m) > 0]}


def bar_chart(title, ylabel, labels, series, unit_div):
    out = ["```mermaid", "xychart-beta", f'    title "{title}"',
           "    x-axis [" + ", ".join(f'"{l}"' for l in labels) + "]", f'    y-axis "{ylabel}"']
    for _, vals in series:
        out.append("    bar [" + ", ".join(f"{(v or 0) / unit_div:.2f}" for v in vals) + "]")
    out.append("```")
    legend = " / ".join(f"bar {i + 1} = {name}" for i, (name, _) in enumerate(series))
    return "\n".join(out) + f"\n\n_Bars in order: {legend}._\n"


md = []


def read_machine():
    """(item, value) rows from OUT_DIR/machine.txt: OS, CPU / cores / RAM, disk, tool versions."""
    p = os.path.join(SP, "machine.txt")
    if not os.path.exists(p):
        return []
    keys = ("OS", "CPU", "disk free at out dir", "cargo", "dotnet SDKs", "python")
    rows = []
    for line in open(p, encoding="utf-8", errors="replace"):
        k, _, v = line.strip().partition(": ")
        if k in keys and v:
            rows.append((k, v))
    return rows


MACHINE = read_machine()
MACHINE_LINE = "; ".join(f"{k} {v}" for k, v in MACHINE if k in ("OS", "CPU", "disk free at out dir"))
now = datetime.datetime.now().strftime("%Y-%m-%d %H:%M")
md.append("# Benchmark results: specs and comparisons\n")
md.append(f"_Generated by `dev/full-library-runs/benchmark_results_report.py` on {now}. Kept up to date as the engine changes "
          "(see CLAUDE.md). Units: ms below one second, minutes otherwise._\n")
md.append(f"Current index formats: ours `{INDEX_FORMAT}`, FtsLib `{FTSLIB_FORMAT}`.\n")
if MACHINE:
    md.append("## Machine\n")
    md.append("From `machine.txt` (run-all.sh detect, written by the report step).\n")
    md.append("| Item | Value |\n|---|---|")
    for k, v in MACHINE:
        md.append(f"| {k} | {v} |")
    md.append("")
if STALE:
    md.append("> **Stale results (full-DB rerun pending):**\n>")
    md.extend(f"> - {s}" for s in STALE)
    md.append("")

md.append(f"""## Engines compared

| Engine | What it is |
|---|---|
| ours, positions | this repo: modified tantivy + the engine's Hebrew text layer walks, index with positions (span queries) |
| ours, no positions | same engine, index without positions; distance/order checked on the text by the locator |
| FtsLib | KitveiHakodesh FtsLib (SQLite FTS5, `detail=none`, index {FTSLIB_FORMAT}{RUNS_ON}) |
| Otzaria | otzaria_search_engine 5babbce (tantivy), driven by dev/otzaria-reference-engine |

## Feature specs (ours)

| Feature | Status |
|---|---|
| FtsLib query syntax (`* ? % ~N \\|`), results identical to FtsLib | done, parity below |
| Every option one FST walk per word, shortest first, cap per request (default 2000, 0 = none) across all segments, exact word kept, matched terms returned | done |
| Otzaria word options (grammar/advanced/Aramaic prefixes+suffixes, ktiv, part of word, typo modes, quotes); typo as Otzaria engine 7.0.1 (single-letter edits in phrases and beside other options, exact option forms first when a typo expansion overflows; issue #36) | done; Otzaria 7.0.1 cases |
| Ketiv rule sets: the vav / yod rules (Otzaria's) or FtsLib's KetivExpander (`ktiv_rules`) | done |
| One search options object, per-word options (negative words too), alternatives, acronyms | done |
| Divine-name placeholder spellings (issue #39): a word in one spelling of the tetragrammaton (full, U+05E7 / U+05D3 placeholders, double yod) or of Elohim (U+05E7 for U+05D4) also finds the other spellings, up to two prefixes, other-word prefix pairs excluded, always on, every literal word and quoted phrase (both engines) | done; unit tests; parity rerun pending |
| Otzaria proximity (per-pair gaps, any order), word match (all/any/most/at least N) | done |
| Otzaria tokenizer rules (one-letter words, digits, joiners, geresh, paired readings, 128-byte limit) in both engines | done |
| Vocalized matching (nikud / te'amim) as a walk on a keep-marks index (plain, wildcard and fuzzy words) | done |
| Wildcards with no FtsLib limit (appendix F): any letter count, `*` unbounded, any number of `?`; the walk cap is the only limit (named FtsLib parity break) | done |
| Exact totals + per-book counts, cancellation, pull streaming | done |
| Substring find (FtsLib `FindSubstringCandidates`, issue G-K1): `substring` query (every term containing each fragment, FM sidecar, no budget), `position_ranges` filter, `decline_over_cap`; C# Core-shaped coordinator (build, progress, reset, DB change, one-shot / streamed / lines search, related forms) | done; unit tests + selftest; parity on fixtures only |
| Per-book updates by seforim.db `contentHash` (delete by book, crash-safe pending record) + background full merge / repack at low priority, restarted on open (issue #29) | built; unit tests; full-DB not measured |
| Search before the commit (C ABI 41): `se_writer_refresh` writes the queued lines to segments without committing (tantivy `IndexWriter::flush`) and shows them on the handle (`IndexReader::reload_from_writer`); queued deletes apply to the view; rollback, crash or close leave the last commit | built; unit tests (tantivy, engine, C ABI, C# selftest); full-DB not measured |
| Hits decided from positions during the search, streamed in batches (issue #21): exact totals with no text, word-tightest window | done |
| Non-blocking search in the packages (Dart worker isolate `SearchWorker`, also serving the index writer (#38), C# `SearchAsync` / `IAsyncEnumerable` batches) | done |
| Release rebuildable caches without closing the index (`releaseMemory`, #40) | done |
| Cold start: an opened index warms its dictionaries, fast fields, norms and FM sidecar into the OS page cache on a background thread (tantivy `PageWarmer`), no search, no API | done |
| Packaging (issue #17): C ABI version check at load (`se_abi_version`), Dart Native Assets hook (SHA-256 pinned prebuilt download / cargo / local file), NuGet RIDs win/linux/osx x64+arm64, release workflow + sync check | done |
| Resume after a catalog position (FtsLib's `afterPosition`; C# demo `PositionOfLine`, Core's `StreamSearch` with `Restarted`) | done |
| User regex `/.../` (word kind, several words AND-ed; the line kind in a book's text and, since ABI 71, over the library: `line_regex`, the host's texts decide the candidates) | done |
| Relevance / generation order (option; catalog default) + notice when positions are needed | done |
| Truncated flag when a cap is hit | done |
| Locate match mode: best window (default) or ALL MATCHES (whole text, every full occurrence marked, session locates; Core passes it through); find in an open text without an index (`se_find_all_matches`: words or phrase, quotes / marks options; both engines); find in texts with no index with the library search's whole request (`se_find_in_texts`, ABI 71: C# `TextFinder.Find`, Dart `findInTexts`) | done; unit tests |
| Footnotes (schema 7 `line_note`) as a virtual notes book after each book; ids in a reserved 64-bit range (2^52+, JS-safe), hit maps to the source line (both engines) | done; unit tests; full-DB rerun pending |
| Cross-line phrases (one break, any search type; line-edge enumerators skipped as Otzaria) and same-section scope | built; unit tests; full-DB verification pending |
| Fuzzy: a swap of two adjacent letters is one edit (Otzaria; FtsLib changed too) | done |
| Quoted phrases (Otzaria's rule, both engines): a whole-query phrase is literal and may cross a line (ours); a phrase among words is required in the line; in lexical fuzzy mode each quoted word keeps its slot (fuzzy, forms), in order, at most 1 word between | done; unit tests; FtsLib per line only |
| Snippets from index positions (`locate_lines`, per-batch cost rule) | done |
| Morphology (Otzaria's MagicDictionary over lexical.db) as host lexicon: Dart `LexicalDb` (`otzaria/lib`, `seforim_db_sqlite.dart`) + expansion step (opt-in per word), dictionary forms as `lexical_forms` (lexical tier in relevance), blacklisted forms searched but not marked (`unmarked_alternatives` / `unmarked_lexical_forms`), per-word cap | done (Dart package host); unit tests + real lexical.db smoke test |
| Negative query with its own distance rule only (none = anywhere in the line; the host sends Otzaria's negativeDistance) | done |
""")

md.append("## Index builds (full DB, 7,080,797 lines)\n")
bl = [(name, build(log)) for name, log in BUILDS]


def ref_build(log, label, fallback):
    """FtsLib / Otzaria build row from this run's log (total + size), else the reference numbers
    (label, time text, size text) measured earlier."""
    p = os.path.join(SP, "logs", log)
    if os.path.exists(p):
        s = open(p, encoding="utf-8", errors="replace").read()
        tot = re.search(r"^build: .*? in ([\d.]+)s", s, re.M)
        size = re.search(r"index size: ([\d.]+) MB", s)
        if tot and size:
            return (label, t(float(tot.group(1)) * 1000), f"{float(size.group(1)):,.1f} MB", True)
    return fallback + (False,)


REF_BUILDS = [ref_build(P + "build-ftslib.log", f"FtsLib ({FTSLIB_FORMAT})", ("FtsLib (fts8)", "16.2 min", "746.0 MB")),
              ref_build(P + "build-otzaria.log", "Otzaria 5babbce", ("Otzaria v5.0.0", "8.1 min", "1,914 MB"))]
PARITY_SETS = [("diff10", "queries-diff10"), ("large", "queries-large"), ("words", "queries-words"),
               ("rules", "queries-rules"), ("ketiv", "queries-ketiv (ketiv on)")]


def parity(set_, flavour):
    """No positions: 'n/m' identical queries. Positions: 'n/m identical hit sets, issue #21 rule ok'
    (the word-tightest window: snippet fields differ, distance queries may only add hits).
    None when not run."""
    p = os.path.join(SP, "logs", f"{P}parity-{set_}-{flavour}-compare.log")
    if not os.path.exists(p):
        return None
    s_ = open(p, encoding="utf-8", errors="replace").read()
    m = re.findall(r"(\d+)/(\d+) queries identical", s_)
    if not m:
        return "failed"
    rule = re.search(r"positions rule .*?: (ok|FAILED.*)$", s_, re.M)
    if flavour == "pos" and rule:
        h = re.findall(r"(\d+)/(\d+) queries with identical hits", s_)
        hits = f"{h[-1][0]}/{h[-1][1]} identical hit sets" if h else "hit sets n/a"
        return f"{hits}, issue #21 rule {rule.group(1)}"
    return f"{m[-1][0]}/{m[-1][1]}"


PAR = [(set_, title, parity(set_, "pos"), parity(set_, "nopos")) for set_, title in PARITY_SETS]
PAR_RUN = [x for x in PAR if x[2] or x[3]]
PAR_ALL_SAME = bool(PAR_RUN) and all(
    v and v != "failed" and (v.endswith("rule ok") or ("/" in v and v.split("/")[0] == v.split("/")[1]))
    for x in PAR_RUN for v in x[2:])


def parity_summary():
    if not PAR_RUN:
        return "not run in this output dir"
    return ", ".join(f"{s_} {a or 'n/a'} / {b or 'n/a'}" for s_, _, a, b in PAR_RUN) + " (positions / no positions)"
md.append("| Build | Indexing | Merge | FM sidecar | Total | Size | Peak memory (indexing / merge / FM) |\n"
          "|---|---|---|---|---|---|---|")


def peak_mem(b):
    m = b.get("mem") or {}
    g = lambda k: next((v for kk, v in m.items() if kk.startswith(k)), None)
    vals = [g("indexing"), g("merge"), g("FM")]
    if all(v is None for v in vals):
        return "not measured (next full build)"
    return " / ".join("n/a" if v is None else f"{v:,.0f} MB" for v in vals)


for name, b in bl:
    if not b:
        md.append(f"| {name} | n/a | n/a | n/a | n/a | n/a | n/a |")
        continue
    st = b["stages"]
    g = lambda k: next((v for kk, v in st.items() if kk.startswith(k)), None)
    md.append(f"| {name} | {t(g('indexing'))} | {t(g('merge'))} | {t(g('FM'))} | {t(b['total'])} | {b['size']:,.1f} MB | {peak_mem(b)} |")
for label, tm, mb, measured in REF_BUILDS:
    if measured:
        md.append(f"| {label} | n/a | n/a | n/a | {tm} | {mb} | n/a |")
md.append("\nPeak memory = the process's peak working set during each build stage (issue #20: sampled every "
          "50 ms, raised to the OS lifetime peak when the stage set it).\n")
_ref = [f"{label.replace('(', '').replace(')', '')} {tm} / {mb}" for label, tm, mb, measured in REF_BUILDS if not measured]
md.append("\nReference builds measured earlier: " + "; ".join(_ref) + " (not merged to one segment).\n" if _ref
          else "\nOtzaria's index is not merged to one segment.\n")
for name, b in bl:
    if b and b["files"]:
        md.append(f"**{name}, per file:** " + ", ".join(f"`{f}` {m:,.1f} MB" for f, m in b["files"]) + "\n")
ok = [(n, b) for n, b in bl if b]
if ok:
    md.append(bar_chart("Index build time (minutes)", "minutes", [n for n, _ in ok],
                        [("total", [b["total"] for _, b in ok])], 60000))
    md.append(bar_chart("Index size (MB)", "MB", [n for n, _ in ok], [("size", [b["size"] for _, b in ok])], 1))

md.append("## Parity with FtsLib (identical lines, first 20,000 hits, both index flavours)\n")
md.append("| Set | Positions | No positions |\n|---|---|---|")
for set_, title, a, b in PAR:
    md.append(f"| {title} | {a or 'not run'} | {b or 'not run'} |")
md.append("")

md.append("## Search speed (every hit read, median of 3 runs after one warm-up)\n")
md.append("Stages per query: walks + collect (engine), host (text fetch + locate + widening), first batch, total. "
          "Otzaria runs only the queries it has an equivalent for (no `*`, `?`, `%`, `|`, phrase). All four "
          "engines run in one fullrun workflow job on the same GitHub windows runner, so they compare with each "
          "other; absolute times are the shared runner's, not a user machine's.\n")
for set_, title in SETS:
    data = [(name, load(set_, pat)) for name, pat in ENGINES]
    md.append(f"### {title}\n")
    md.append("| Engine | Queries run | Total (sum) | Median per query | First batch median | Slowest query |\n|---|---|---|---|---|---|")
    have = []
    for name, d in data:
        if not d or not d["rows"]:
            md.append(f"| {name} | pending | | | | |")
            continue
        rows = list(d["rows"].values())
        tot = [r["total_ms"] for r in rows]
        first = [r["first_ms"] for r in rows if r.get("first_ms") is not None]
        slow = max(rows, key=lambda r: r["total_ms"])
        sm = d["summary"]
        slow_n, slow_ms = sm.get("slowest", (slow["n"], slow["total_ms"]))
        first_med = sm.get("first_median_ms", statistics.median(first) if first else None)
        md.append(f"| {name} | {len(rows)} | {t(sm.get('total_sum_ms', sum(tot)))} | "
                  f"{t(sm.get('median_ms', statistics.median(tot)))} | "
                  f"{t(first_med) if first_med is not None else 'n/a'} | q{slow_n + 1}: {t(slow_ms)} |")
        have.append((name, d))
    md.append("")
    if not have:
        continue
    # common queries for fair totals
    common = sorted(set.intersection(*[set(d["rows"]) for _, d in have]))
    if len(have) > 1 and common:
        md.append(f"Over the {len(common)} queries every engine ran:\n")
        md.append(bar_chart(f"{set_}: total time over common queries (minutes)", "minutes", [n for n, _ in have],
                            [("total", [d["summary"].get("common_total_ms", sum(d['rows'][q]['total_ms'] for q in common))
                                        for _, d in have])], 60000))
        md.append(bar_chart(f"{set_}: median first batch (ms)", "ms", [n for n, _ in have],
                            [("first", [d["summary"].get("common_first_median_ms",
                                                         statistics.median([d['rows'][q].get('first_ms') or 0 for q in common]))
                                        for _, d in have])], 1))
    qs = sorted(set.union(*[set(d["rows"]) for _, d in have]))
    md.append(bar_chart(f"{set_}: total per query (minutes)", "minutes", [f"q{q + 1}" for q in qs],
                        [(n, [d["rows"].get(q, {}).get("total_ms") for q in qs]) for n, d in have], 60000))
    md.append("<details><summary>Per query, each stage</summary>\n")
    md.append("| q | Query | Engine | Hits | Walks + collect | Host | First batch | Total |\n|---|---|---|---|---|---|---|---|")
    for q in qs:
        for n, d in have:
            r = d["rows"].get(q)
            if not r:
                continue
            md.append(f"| q{q + 1} | `{r.get('query', '')}` {r.get('dist', '') if r.get('dist') not in (None, '-') else ''} | {n} | "
                      f"{int(r.get('hits') or 0):,} | {t(r.get('walks_collect_ms'))} | {t(r.get('host_ms'))} | "
                      f"{t(r.get('first_ms'))} | {t(r.get('total_ms'))} |")
    md.append("\n</details>\n")

_ts = os.path.join(SP, "typespeed", "typespeed.json")
md.append("## First-page speed per search type (the 100 ms rule)\n")
if not os.path.exists(_ts):
    md.append("Pending: workflow search-speed-vs-otzaria.yml, results in `dev/full-library-runs/results/typespeed/`.\n")
else:
    _d = json.load(open(_ts, encoding="utf-8"))
    _b = _d.get("budget_ms", 100)
    md.append(_d["meta"] + "\n")
    md.append(f"Rule (CONTRIBUTING.md \"Search speed\"): the first page ({_d['page']} rows with snippets) within {_b:.0f} ms "
              "warm through each host. Dart = the simple API `SeforimLibrary.search(...).first` (worker isolate, streamed "
              "search, page texts from seforim.db, snippets, short rows' context, references, titles); C# = "
              "`SeforimIndex.SearchStreaming` + `Pull` + `GetHits` + the page's texts in one statement + `LocateBatch` + the "
              "short rows' context; Otzaria = its engine's `search_and_count` with the same page size (page cache cleared). "
              "Each clock starts at the search call; the index, worker and DB connection are open before it. Warm = median "
              "of the warm runs (slowest warm run in brackets), cold = the process's first search; **bold** = over budget. "
              "Engine stages, per-query logs and the engine's stage timings: `dev/full-library-runs/results/typespeed/`.\n")
    md.append("| type | query | hits | Dart warm | C# warm | Otzaria warm | Dart cold | C# cold | Otzaria cold |")
    md.append("|---|---|---|---|---|---|---|---|---|")
    _over = []
    for _ty in _d["types"]:
        for _q in _ty["queries"]:
            _r = _d["rows"].get(_q) or {}
            def _c(h, kind="warm", _r=_r, _q=_q):
                x = _r.get(h)
                if not x:
                    return "-"
                if x.get("exit"):
                    _over.append((_q, h, "failed")) if kind == "warm" and h in ("dart", "cs") else None
                    return f"exit {x['exit']}"
                v = x[kind]["first_ms"]
                if kind == "warm" and h in ("dart", "cs") and v > _b:
                    _over.append((_q, h, t(v)))
                    return f"**{t(v)}** ({t(x.get('warm_max'))})"
                return t(v) + (f" ({t(x['warm_max'])})" if kind == "warm" and x.get("warm_max") is not None else "")
            _e = _r.get("engine") or {}
            _h = f"{_e['hits']:,}" if _e and not _e.get("exit") else "-"
            md.append(f"| {_ty['name']} | {_q} | {_h} | {_c('dart')} | {_c('cs')} | {_c('otz')} | {_c('dart', 'cold')} | "
                      f"{_c('cs', 'cold')} | {_c('otz', 'cold')} |")
    md.append("")
    md.append("Over budget (warm): " + ("none." if not _over else "; ".join(f"{q} ({h}: {v})" for q, h, v in _over) + ".") + "\n")
    _bf = os.path.join(SP, "typespeed-before", "typespeed.json")
    if os.path.exists(_bf):
        _p = json.load(open(_bf, encoding="utf-8"))
        md.append("Before / after, the queries over 50 ms warm in either run (warm medians; before = "
                  + _p["meta"].split("commit ")[-1].rstrip(".") + "; shared runners differ in speed: "
                  "Otzaria's column, the same engine in both runs, shows by how much):\n")
        md.append("| query | Dart before | Dart after | C# before | C# after | Otzaria before | Otzaria after |")
        md.append("|---|---|---|---|---|---|---|")
        def _w(d, q, h):
            x = (d["rows"].get(q) or {}).get(h)
            return None if not x or x.get("exit") else x["warm"]["first_ms"]
        for _ty in _d["types"]:
            for _q in _ty["queries"]:
                _vals = [_w(_p, _q, "dart"), _w(_d, _q, "dart"), _w(_p, _q, "cs"), _w(_d, _q, "cs")]
                if max((v for v in _vals if v is not None), default=0) > 50:
                    md.append(f"| {_q} | " + " | ".join(t(v) for v in _vals)
                              + f" | {t(_w(_p, _q, 'otz'))} | {t(_w(_d, _q, 'otz'))} |")
        md.append("")
    for _h, _n in (("dart", "Dart"), ("cs", "C#"), ("otz", "Otzaria")):
        _v = sorted((x[_h]["cold"]["first_ms"], q) for q, x in _d["rows"].items() if x.get(_h) and not x[_h].get("exit"))
        if _v:
            md.append(f"- Cold, {_n}: median {t(statistics.median(c for c, _ in _v))}, max {t(_v[-1][0])} ({_v[-1][1]}).")
    md.append("")

md.append("## Snippets from positions\n")
md.append("Snippet location from the index positions (`locate_lines`) against the text path, on an index with "
          "positions: median of 15 runs, first 4000 hits, 8 cores. The per-batch cost rule keeps the text path "
          "where reading positions would cost more.\n")
md.append("| Query | Text path | From positions | Saved |\n|---|---|---|---|")
for name, before, after in SNIPPETS:
    if before is None:
        md.append(f"| {name} | text path (no change) | | |")
    else:
        md.append(f"| {name} | {t(before)} | {t(after)} | {100 * (before - after) / before:.0f}% |")
md.append("")

md.append("## Search under load (concurrent searches while a writer commits)\n")
md.append("Load mode of the speed benchmark (issue #31, `dev/full-library-runs/run-all.sh --steps load` = "
          "`search_report.py --load N`): N searcher threads in one process each run the query set several times "
          "through the host's streaming path, while one writer on the same index re-indexes a few lines (delete + add "
          "of the same documents) and commits periodically; on a copy of the positions index. A hit count that changes "
          "under the updates is a failure.\n")
_load = os.path.join(SP, "sb-load-pos", "load-report.json")
if not os.path.exists(_load):
    md.append("Not run yet: the user runs it on the full DB (`--steps load`, then `--steps report`).\n")
else:
    with open(_load, encoding="utf-8") as _f:
        L = json.load(_f)
    md.append(f"{L['searchers']} concurrent searchers x {L['rounds']} rounds; writer: {L['update_lines']} lines per commit, "
              f"a commit every {t(L['commit_every_ms'])}. Exit {L['exit']}, {L['errors']} errors. "
              f"Commits: {L['commits']['n']}, latency p50 {t(L['commits']['p50'])}, p95 {t(L['commits']['p95'])}, "
              f"max {t(L['commits']['max'])}.\n")
    md.append("| # | query | searches | hits | stable | first p50 | first p95 | first max | total p50 | total p95 | total max |")
    md.append("|---|---|---|---|---|---|---|---|---|---|---|")
    for r in L["rows"]:
        fm, tm = r["first_ms"], r["total_ms"]
        md.append(f"| q{r['n'] + 1} | `{r['query']}` | {r['searches']} | {', '.join(f'{h:,}' for h in r['hits']) or '-'} | "
                  f"{'yes' if r['hits_stable'] else 'NO'} | {t(fm['p50'])} | {t(fm['p95'])} | {t(fm['max'])} | "
                  f"{t(tm['p50'])} | {t(tm['p95'])} | {t(tm['max'])} |")
    md.append("")

md.append("""## First-page latency (history: profiled 2026-10-22, before the hosts kept their connections open)

One single common word (802,677 hits), first page of 256 in both engines, fresh process per run, positions
index (no-positions in brackets). What each tool's "first batch" measures differs: ours (C# demo) starts its
clock before the search call, so it includes the per-search SQLite corpus open and every first-use (JIT)
cost; the Otzaria driver opens its index and configures its line source before the clock.

| Stage | Ours | Otzaria |
|---|---|---|
| Engine search: collect every hit (3 fast fields x 802k) | 72-98 ms | count + top-256 over 8 segments, with texts and snippets: 55-65 ms |
| Sort of all hits by catalog position (943 runs, nearly sorted) | 105-120 ms (55-70 ms) | none (top-K) |
| C# / FFI / JSON around the call | 5-50 ms | none |
| SQLite corpus open per search (provider init 40 ms, schema 10 ms, zstd dict 35 ms) | 80-120 ms cold | before the clock |
| Text fetch, 256 lines | 41-58 ms cold (6 ms warm) | in the 55-65 ms |
| Locate 256 / build hits (Parallel.For start) / neighbour widening | 10 / 13-16 / 20 ms cold (2 / 0.2 / 2 ms warm) | in the 55-65 ms |
| First batch | 350-420 ms | 55-110 ms |

A rare word (20 hits): ours 186-345 ms (engine 6-18 ms; the rest is corpus open, cold fetch and first-use
costs), Otzaria 37-58 ms. Page size is not the cause (both 256; Otzaria's call costs about the same for
1, 16 or 256 rows, +55 ms at 2048). Built since (`tantivy11`, not yet measured on the full DB): the hosts
keep the SQLite corpus open across searches and widenings (C# corpus pool, Dart kept connection with
prepared statements; reopened when the file changes), and the index is sorted by catalog position so the
merged segment's hits arrive sorted and the sort is skipped. Still proposed: first page from a top-K pass
with the full hit list built lazily; measure warm in-process (second query) alongside the cold numbers.
""")

md.append("## Hit-count comparison with Otzaria\n")
hc_path = os.path.join(SP, "otz-hitcount.json")
parity_path = os.path.join(ROOT, "dev/full-library-runs/results/otzaria-parity/parity.json")


def parity_section(path):
    """The Otzaria 7.6.2 comparison (dev/full-library-runs/otzaria_parity.py): classes and every case
    that is neither equal nor footnotes only."""
    pj = json.load(open(path, encoding="utf-8"))
    m, cs = pj["meta"], pj["cases"]
    out = [f"Otzaria {m['otzaria']} beside ours through the Dart simple API, full library, run {m['run']} "
           f"(commit {m['commit']}): per query of every search type and of the FtsLib sets, the count, the per-book "
           f"counts and the first page ({m['page']} rows). Every case: "
           "[results/otzaria-parity/parity-report.md](dev/full-library-runs/results/otzaria-parity/parity-report.md).\n",
           "| Class | Cases |\n|---|---|"]
    k = {}
    for c in cs:
        k[c["class"]] = k.get(c["class"], 0) + 1
    out += [f"| {n} | {v} |" for n, v in sorted(k.items(), key=lambda x: -x[1])]
    out += ["", "| Case | Otzaria | Ours (real books) | Class | Reason |", "|---|---:|---:|---|---|"]
    for c in cs:
        if c["class"] in ("equal", "notes (intentional)"):
            continue
        out.append(f"| {c['id']} | {c['otz'].get('total')} | {c['ours'].get('total')} ({c['ours'].get('real_total')}) | "
                   f"{c['class']} | {c['reason'].replace('|', '/')} |")
    return out + [""]


if os.path.exists(parity_path):
    md.extend(parity_section(parity_path))
elif not os.path.exists(hc_path):
    md.append("Pending: filled in from the comparison run (same queries, equivalent options; differences analysed: whose bug).\n")
else:
    hc = json.load(open(hc_path, encoding="utf-8"))
    md.append(hc.get("method", "") + "\n")
    classes = {}
    for rows in hc["sets"].values():
        for r in rows:
            classes[r["class"]] = classes.get(r["class"], 0) + 1
    md.append("| Class | Queries |\n|---|---|")
    for c, k in sorted(classes.items(), key=lambda x: -x[1]):
        md.append(f"| {c} | {k} |")
    md.append("")
    for set_, title in SETS:
        rows = hc["sets"].get(set_)
        if not rows:
            continue
        md.append(f"### {title}\n")
        md.append("| q | Query | Otzaria mode | Otzaria hits | Ours hits | Diff | Class | Reason |\n|---|---|---|---|---|---|---|---|")
        for r in rows:
            d = r["ours"] - r["otz"]
            md.append(f"| q{r['n'] + 1} | `{r['query']}` {r.get('dist') or ''} | {r['mode']} | {r['otz']:,} | {r['ours']:,} | "
                      f"{d:+,} | {r['class']} | {r['reason']} |")
        md.append("")
    if hc.get("notes"):
        md.append("**Causes, with evidence:**\n")
        md.extend(f"- {x}" for x in hc["notes"])
        md.append("")
open(OUT, "w", encoding="utf-8", newline="\n").write("\n".join(md))
print("wrote", OUT)

# ---- generated summaries in ENGINE-REFERENCE.md and CLAUDE.md (between the SPECS markers) ----
def speed_lines():
    out = []
    for set_, title in SETS:
        cells = []
        for name, pat in ENGINES:
            d = load(set_, pat)
            if d and d["rows"]:
                rows = list(d["rows"].values())
                first = [r["first_ms"] for r in rows if r.get("first_ms") is not None]
                sm = d["summary"]
                first_med = sm.get("first_median_ms", statistics.median(first) if first else None)
                cells.append(f"{name}: median {t(sm.get('median_ms', statistics.median([r['total_ms'] for r in rows])))}"
                             + (f", first batch {t(first_med)}" if first_med is not None else ""))
        if cells:  # a set with no result in this output dir gets no row (issue #55 item 230)
            out.append(f"| {title} | " + "; ".join(cells) + " |")
    return out


def build_lines():
    out = []
    for name, b in bl:
        if b:
            out.append(f"| {name} | {t(b['total'])} | {b['size']:,.1f} MB |")
    for label, tm, mb, measured in REF_BUILDS:
        out.append(f"| {label} | {tm} | {mb} |")
    return out


_all = "\n".join(md)
_feat = _all[_all.index("## Feature specs (ours)"):]
feature_rows = [l for l in _feat.split("\n## ")[0].splitlines() if l.startswith("|")]
stale_md = ("\n**Stale (full-DB rerun pending):** " + " ".join(STALE) + "\n") if STALE else ""
readme_block = "\n".join([
    "## Specs",
    "",
    f"_Generated by `dev/full-library-runs/benchmark_results_report.py` from the same data as "
    f"[BENCHMARK-RESULTS.md](BENCHMARK-RESULTS.md) (full charts, per-query stages, "
    f"hit-count comparison, first-page profile). Index formats: ours `{INDEX_FORMAT}`, FtsLib `{FTSLIB_FORMAT}`._",
    stale_md,
    *feature_rows,
    "",
    "**Index builds (full DB, 7,920,835 lines; CI runner, times not representative):**", "",
    "| Build | Total | Size |", "|---|---|---|", *build_lines(), "",
    ("**Parity with FtsLib** (first 20,000 hits): " + "no positions: every set identical (" + ", ".join(x[0] for x in PAR_RUN) + "); positions: " + ("identical hit sets on every set" if all(x[2] and x[2].startswith(x[2].split(" ")[0].split("/")[1] + "/") for x in PAR_RUN) else "same hits without a distance, only added hits with one") + ", snippet windows differ (word-tightest window, issue #21)" + "." if PAR_ALL_SAME
     else "**Parity with FtsLib** (identical lines, first 20,000 hits): " + parity_summary() + "."), "",
    *([f"**Machine:** {MACHINE_LINE}", ""] if MACHINE_LINE else []),
    *(["**Search speed** (every hit read, median per query):", "",
       "| Set | Per engine |", "|---|---|", *speed_lines(), ""] if speed_lines()
      else ["**Search speed:** not run in this output dir (per search type: the typespeed workflow, "
            "`dev/full-library-runs/results/typespeed/`).", ""]),
])
claude_block = "\n".join([
    "## Current specs (generated; update with the specs md)",
    "",
    f"Generated by `dev/full-library-runs/benchmark_results_report.py` together with BENCHMARK-RESULTS.md and the README "
    f"Specs section: rerun it whenever the engine, index format or a full-DB run changes. Index formats: "
    f"ours `{INDEX_FORMAT}`, FtsLib `{FTSLIB_FORMAT}`. Features: words + flags API (no query syntax; apps parse their own) + FtsLib parity, per-word Otzaria "
    f"options as FST walks (cap per request, default 2000, global across segments), proximity / word match, vocalized walks (plain, wildcard and fuzzy words), user regex "
    f"(word, several words AND-ed; line only in a book), relevance / generation order, totals + per-book counts, cancellation, re-sort into a new catalog order (one merge), per-book updates + background merge (restart on open), search before the first commit (writer refresh), non-blocking package APIs, hits decided from positions + streamed (word-tightest window, word-level descriptors finished for display), resume after position, "
    f"truncated flag, cross-line (enumerators skipped) and same-section, quoted phrases, divine-name placeholder spellings, positions snippets, FM sidecar, all-matches locate + find in an open text, substring find over position ranges (decline over the cap), "
    f"morphology forms from the host (lexical tier, unmarked forms), Otzaria's text and query helpers (query split, display highlight patterns and matchers incl. the index patterns from the search's matched terms per word, user regex in a book, book stamps; otzaria_search_engine 7.2.0, byte-identical).",
    "Builds: " + "; ".join(l.strip("| ").replace(" | ", " ") for l in build_lines()) + ".",
    ("Parity with FtsLib: " + "no positions: every set identical (" + ", ".join(x[0] for x in PAR_RUN) + "); positions: " + ("identical hit sets on every set" if all(x[2] and x[2].startswith(x[2].split(" ")[0].split("/")[1] + "/") for x in PAR_RUN) else "same hits without a distance, only added hits with one") + ", snippet windows differ (word-tightest window, issue #21)" + "."
     if PAR_ALL_SAME else "Parity with FtsLib: " + parity_summary() + "."),
    *(["Machine: " + MACHINE_LINE + "."] if MACHINE_LINE else []),
    ("Stale: " + " ".join(STALE)) if STALE else "All results current.",
    "",
])


def splice(path, block):
    if not os.path.exists(path):
        return
    s = open(path, encoding="utf-8").read()
    b, e = "<!-- SPECS:BEGIN (generated by dev/full-library-runs/benchmark_results_report.py) -->", "<!-- SPECS:END -->"
    if b in s and e in s:
        s = s[:s.index(b) + len(b)] + "\n" + block + "\n" + s[s.index(e):]
        open(path, "w", encoding="utf-8", newline="\n").write(s)
        print("updated", path)
    else:
        print("no SPECS markers in", path)


splice(os.path.join(ROOT, "ENGINE-REFERENCE.md"), readme_block)
splice(os.path.join(ROOT, "CLAUDE.md"), claude_block)
