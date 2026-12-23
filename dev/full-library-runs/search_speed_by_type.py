"""First-page search speed per search type (CONTRIBUTING.md "Search speed": the first page within
100 ms warm, every query and search type, through the C# and the Dart host), beside Otzaria's
engine, one machine, one run (comparable with each other). ASCII output only (queries by id).

usage:
  python -I -X utf8 dev/full-library-runs/search_speed_by_type.py --lib <native lib> --index <ours index>
         --db <seforim.db> --queries <queries.json> --out <dir> [--runs 5] [--page 50]
         [--dart <otzaria_demo exe>] [--cs <SeforimSearch.Demo exe or .dll>]
         [--otz <otzaria-reference-engine exe> --otz-index <dir>] [--only id,id]
  (internal) search_speed_by_type.py engine-one <native lib> <index> <seforim.db> <request.json> <runs> <page>

Queries: dev/full-library-runs/search-speed-by-type-queries.json, per search type common / medium /
rare queries; each query has the Dart demo's `typespeed` args (Otzaria's query model), the C# demo's
`typespeed` args (FtsLib syntax + SearchOptions flags; null where the C# API has no such search) and
the Otzaria reference engine's args. "top:N" = the N books with most lines, "@generations" = a
generations file the harness writes (each book: its catalog-order block of 1,000 books).

What is inside the clock (each host: one fresh process; the index, the worker and the seforim.db
connection are opened BEFORE the clock and timed apart, as an app keeps them open; run 0 = cold, the
process's first search; then <runs> warm runs, reported as their median):
  Dart     SeforimLibrary.search(options, pageSize: page).first: from the call until the first
           ResultPage is in the caller's hands: the worker isolate's streamed search, the page's
           hits, their texts from seforim.db, the located snippets, the short rows' context, line
           references and book titles. The subscription is then cancelled.
  C#       SeforimIndex.SearchStreaming(SearchOptions) -> Pull(page) -> GetHits -> the page's texts
           and placements in one statement -> LocateBatch / LocatePairs -> the short rows' context:
           from the call until the page's rows are ready (kitveihakodesh/demo/TypeSpeedCommand.cs).
  engine   the Dart request (dumped by the Dart run) through the C ABI from Python: stages
           engine-first (se_search_stream + pull to the page + copy hits), text (Python sqlite, one
           query), locate; rest = the stream to its end (total). For profiling only.
  Otzaria  one search_and_count call with limit = page (page + exact total with snippets), page
           cache cleared before every run.
Writes <out>/typespeed.json, <out>/typespeed-report.md and per query logs <out>/q-<id>-<host>.log.
"""
import argparse
import ctypes as C
import json
import os
import re
import sqlite3
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
BUDGET_MS = 100.0


def median(v):
    v = sorted(x for x in v if x is not None)
    if not v:
        return None
    h = len(v) // 2
    return v[h] if len(v) % 2 else (v[h - 1] + v[h]) / 2


def t(ms):
    """ms below one second, minutes otherwise (never seconds)."""
    if ms is None:
        return "n/a"
    return f"{ms:,.0f} ms" if ms < 1000 else f"{ms / 60000:.2f} min"


# ---------------------------------------------------------------- engine (C ABI), one process
class Buf(C.Structure):
    _fields_ = [("data", C.POINTER(C.c_uint32)), ("len", C.c_size_t), ("cap", C.c_size_t)]


def engine_one(lib, index, db, req_file, runs, page):
    sys.path.insert(0, str(HERE.parent / "ftslib-parity"))
    from explain_pos_diffs import Texts  # seforim.db line text (inline / zstd)
    d = C.CDLL(lib)
    d.se_index_open.restype = C.c_void_p; d.se_index_open.argtypes = [C.c_char_p, C.c_size_t]
    d.se_search_stream.restype = C.c_void_p
    d.se_search_stream.argtypes = [C.c_void_p, C.c_char_p, C.c_size_t, C.c_void_p]
    d.se_search_stream_pull.restype = C.c_int32
    d.se_search_stream_pull.argtypes = [C.c_void_p, C.c_uint64, C.c_int64]
    d.se_search_hit_count.restype = C.c_uint64; d.se_search_hit_count.argtypes = [C.c_void_p]
    d.se_search_copy_hits.restype = C.c_uint64
    d.se_search_copy_hits.argtypes = [C.c_void_p, C.c_uint64, C.c_uint64, C.POINTER(C.c_uint64)]
    d.se_search_locate_batch.restype = Buf
    d.se_search_locate_batch.argtypes = [C.c_void_p, C.POINTER(C.c_char_p), C.POINTER(C.c_size_t), C.c_size_t]
    d.se_search_count_batch.restype = C.c_int64
    d.se_search_count_batch.argtypes = [C.c_void_p, C.POINTER(C.c_char_p), C.POINTER(C.c_size_t), C.c_size_t]
    d.se_buffer_free.argtypes = [Buf]
    d.se_last_error.restype = C.c_char_p
    d.se_search_close.argtypes = [C.c_void_p]
    # ABI 86: the totals without the hits (Otzaria's count / countByBook), timed beside the search
    d.se_search_count.restype = C.c_void_p
    d.se_search_count.argtypes = [C.c_void_p, C.c_char_p, C.c_size_t, C.c_void_p]
    d.se_string_free.argtypes = [C.c_void_p]

    def err():
        return (d.se_last_error() or b"").decode("utf-8", "replace").encode("ascii", "replace").decode()

    t0 = time.perf_counter()
    ix = d.se_index_open(index.encode(), len(index.encode()))
    if not ix:
        print(json.dumps({"error": "index open: " + err()})); return 1
    texts = Texts(db)
    print(json.dumps({"open_ms": (time.perf_counter() - t0) * 1000}), flush=True)
    js = Path(req_file).read_bytes()
    # TYPESPEED_FIRST_ONLY=1 (the perf profile): the session closed after the first page
    first_only = os.environ.get("TYPESPEED_FIRST_ONLY") == "1"
    # a line regex on the timing run: its candidates' texts counted too (the
    # matching lines beside the candidates the index gave)
    matches_wanted = os.environ.get("SEFORIM_ENGINE_TIMING") == "1" and json.loads(js).get("line_regex")
    for r in range(runs + 1):
        a = time.perf_counter()
        s = d.se_search_stream(ix, js, len(js), None)
        if not s:
            print(json.dumps({"run": r, "error": err()})); return 1
        rc = d.se_search_stream_pull(s, page, -1)
        if rc < 0:
            print(json.dumps({"run": r, "error": err()})); return 1
        k = min(page, d.se_search_hit_count(s))
        arr = (C.c_uint64 * (3 * max(k, 1)))()
        k = d.se_search_copy_hits(s, 0, k, arr)
        b = time.perf_counter()
        rows = texts.get_many([arr[3 * i + 1] for i in range(k)])  # one query, as the hosts
        rows = [p.encode("utf-8") for p in rows if p]
        c = time.perf_counter()
        if rows:
            ptrs = (C.c_char_p * len(rows))(*rows)
            lens = (C.c_size_t * len(rows))(*[len(p) for p in rows])
            d.se_buffer_free(d.se_search_locate_batch(s, ptrs, lens, len(rows)))
        e = time.perf_counter()
        while rc == 0 and not first_only:
            rc = d.se_search_stream_pull(s, 1 << 62, -1)
        if rc < 0:
            print(json.dumps({"run": r, "error": err()})); return 1
        f = time.perf_counter()
        hits = d.se_search_hit_count(s)
        extra = {}
        if matches_wanted and not first_only:
            # every candidate's text counted in hit order (the cap of 100,000
            # matching lines ends the count where it is met)
            matched, at = 0, 0
            while at < hits:
                n = min(4096, hits - at)
                ids = (C.c_uint64 * (3 * n))()
                n = d.se_search_copy_hits(s, at, n, ids)
                if n == 0:
                    break
                rows = [(t or "").encode("utf-8") for t in texts.get_many([ids[3 * i + 1] for i in range(n)])]
                ptrs = (C.c_char_p * n)(*rows)
                lens = (C.c_size_t * n)(*[len(p) for p in rows])
                got = d.se_search_count_batch(s, ptrs, lens, n)
                if got < 0:
                    break
                matched += got
                at += n
            extra = {"candidates": hits, "matches": matched}
        d.se_search_close(s)
        g = time.perf_counter()
        cp = d.se_search_count(ix, js, len(js), None)
        h = time.perf_counter()
        if cp:
            counted = json.loads(C.string_at(cp).decode("utf-8"))
            d.se_string_free(cp)
            extra.update({"count_ms": (h - g) * 1000, "count_total": counted["total"], "count_exact": counted["exact"]})
        else:
            extra["count_error"] = err()
        ms = lambda x, y: (y - x) * 1000
        print(json.dumps({"run": r, "hits": hits, "page": k, "engine_first_ms": ms(a, b), "text_ms": ms(b, c),
                          "locate_ms": ms(c, e), "first_ms": ms(a, e), "rest_ms": ms(e, f), "total_ms": ms(a, f), **extra}),
              flush=True)
    return 0


# ---------------------------------------------------------------- orchestration
def fuzzy_expansion(log, path):
    """The fuzzy expansion's terms and warm median ms from an engine timing log
    (`[timing] fuzzy expansion (<path>): N terms, X ms`, one per search and one
    per count; the cold run's two lines dropped)."""
    got = [(int(m.group(1)), float(m.group(2))) for m in re.finditer(
        rf"\[timing\] fuzzy expansion \({path}\): (\d+) terms, ([0-9.]+) ms", log.read_text(encoding="utf-8"))]
    warm = got[2:] or got
    return {"terms": warm[0][0] if warm else None, "ms": median([ms for _, ms in warm])}


def fuzzy_ab(spec, rows):
    """The fuzzy A/B table: FM sidecar vs walk, engine first page (warm median),
    expansion and the rest (postings read, scan, page) apart."""
    md = ["## Fuzzy: FM sidecar vs Levenshtein walk (engine C ABI, same run)\n",
          "Engine first page warm (median) per path; expansion = the fuzzy word's terms (walk: timed on a weight "
          "of its own; fm: the sidecar's expansion, verified and capped); rest = first page minus expansion "
          "(postings read, scan, the page).\n",
          "| query | hits | walk: first / expansion / rest (terms) | fm: first / expansion / rest (terms) |",
          "|---|---|---|---|"]
    for ty in spec["types"]:
        for q in ty["queries"]:
            r = rows.get(q["id"], {})
            if "engine_fm" not in r:
                continue

            def cell(host, path):
                e, x = r.get(host) or {}, r.get(f"expansion_{path}") or {}
                if not e or e.get("exit"):
                    return f"exit {e.get('exit')}" if e else "-"
                first = e["warm"].get("engine_first_ms")
                ms = x.get("ms")
                rest = first - ms if first is not None and ms is not None else None
                return f"{t(first)} / {t(ms)} / {t(rest)} ({x.get('terms')})"

            e = r.get("engine") or {}
            hits = f"{e['hits']:,}" if e and not e.get("exit") else "-"
            md.append(f"| {q['id']} | {hits} | {cell('engine', 'walk')} | {cell('engine_fm', 'fm')} |")
    return "\n".join(md) + "\n"


def top_books(db, n, cache={}):
    if n not in cache:
        con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
        cache[n] = [r[0] for r in con.execute(
            "SELECT bookId FROM line GROUP BY bookId ORDER BY COUNT(*) DESC, bookId LIMIT ?", (n,))]
    return cache[n]


def generations_file(db, out):
    f = out / "generations.json"
    if not f.exists():
        con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
        cols = [r[1] for r in con.execute("pragma table_info(book)")]
        order = "orderIndex, id" if "orderIndex" in cols else "id"
        ids = [r[0] for r in con.execute(f"SELECT id FROM book ORDER BY {order}")]
        f.write_text(json.dumps({str(b): i // 1000 for i, b in enumerate(ids)}), encoding="utf-8")
    return f


def resolve(args, db, out):
    res = list(args)
    for i, a in enumerate(res):
        if a == "--books" and res[i + 1].startswith("top:"):
            res[i + 1] = ",".join(str(b) for b in top_books(db, int(res[i + 1][4:])))
        if a == "@generations":
            res[i] = str(generations_file(db, out))
    return res


def run_json_lines(cmd, log, env=None):
    p = subprocess.run(cmd, capture_output=True, env=env)
    out = p.stdout.decode("utf-8", "replace")
    log.write_text(f"$ {' '.join(map(str, cmd))}\nexit {p.returncode}\n{out}\n--- stderr ---\n"
                   + p.stderr.decode("utf-8", "replace"), encoding="utf-8")
    recs = [json.loads(l) for l in out.splitlines() if l.startswith("{")]
    runs = [x for x in recs if "run" in x and "error" not in x]
    errs = [x["error"] for x in recs if "error" in x]
    if p.returncode or errs or not runs:
        tail = (errs or [p.stderr.decode("utf-8", "replace")[-300:]])[0]
        return {"exit": p.returncode or 1, "error": tail}
    cold, warm = runs[0], runs[1:]
    keys = [k for k in cold if k.endswith("_ms")]
    r = {"exit": 0, "open_ms": next((x["open_ms"] for x in recs if "open_ms" in x), None),
         "cold": {k: cold[k] for k in keys}, "warm": {k: median([w.get(k) for w in warm]) for k in keys},
         "warm_max": max((w["first_ms"] for w in warm), default=None)}
    for k in ("hits", "rows", "snippets", "hits_so_far", "complete"):
        if k in cold:
            r[k] = cold[k]
    return r


def perf_profile(o, one, qid, out):
    """The first page only (session closed after it), --perf-runs times in one process under
    `perf record -g`; the heaviest functions (self, and with their callees) into q-<id>-perf.txt."""
    data = out / f"q-{qid}.perf.data"
    rec = [o.perf, "record", "-F", "2000", "-g", "-o", str(data), "--"] + one + [str(o.perf_runs), str(o.page)]
    run_json_lines(rec, out / f"q-{qid}-perf-run.log", env=dict(os.environ, TYPESPEED_FIRST_ONLY="1"))
    parts = []
    for title, extra in (("self", ["--no-children"]), ("with callees", ["--children"])):
        p = subprocess.run([o.perf, "report", "-i", str(data), "--stdio", "-g", "none", "--percent-limit", "0.5",
                            "--sort", "dso,symbol"] + extra, capture_output=True)
        lines = [l for l in p.stdout.decode("utf-8", "replace").splitlines() if l.strip() and not l.startswith("#")]
        parts.append(f"===== perf {qid}: {title}\n" + "\n".join(l[:220] for l in lines[:60]))
    text = "\n".join(parts)
    (out / f"q-{qid}-perf.txt").write_text(text, encoding="utf-8")
    print(text, flush=True)
    data.unlink(missing_ok=True)


def host_cmd(exe):
    return ["dotnet", exe] if exe.endswith(".dll") else [exe]


def run_otz(exe, index, db, args, runs, page, log):
    base = [exe, "search", db, index, "--limit", str(page)]
    res, text = {}, []
    for label, extra in (("uncached", ["--repeat", str(runs + 1), "--clear-cache"]), ("cached", ["--repeat", "2"])):
        a = base + extra + args
        p = subprocess.run(a, capture_output=True)
        err = p.stderr.decode("utf-8", "replace")
        text.append(f"=== {label}\n$ {' '.join(a)}\nexit {p.returncode}\n{err}\n")
        times = [(int(m.group(1)), float(m.group(2))) for m in re.finditer(r"search: (\d+) hits in ([\d.]+) ms", err)]
        if p.returncode or not times:
            log.write_text("".join(text), encoding="utf-8")
            return {"exit": p.returncode or 1, "error": err[-300:]}
        res[label] = times
    log.write_text("".join(text), encoding="utf-8")
    un = res["uncached"]
    op = re.search(r"open: (\d+) ms", "".join(text))
    return {"exit": 0, "hits": un[0][0], "open_ms": float(op.group(1)) if op else None,
            "cold": {"first_ms": un[0][1]}, "warm": {"first_ms": median([x[1] for x in un[1:]])},
            "warm_max": max(x[1] for x in un[1:]) if un[1:] else None, "cached_ms": res["cached"][-1][1]}


def report(spec, rows, meta, page):
    md = ["# First-page search speed per search type\n", f"{meta}\n",
          f"First page = {page} rows with snippets in the caller's hands (the harness header, "
          f"dev/full-library-runs/search_speed_by_type.py, says what each clock holds). Warm = median of the "
          f"warm runs in one process (in brackets the slowest warm run); cold = the process's first search. "
          f"Budget (CONTRIBUTING.md): {BUDGET_MS:.0f} ms warm through each host; **bold** = over budget. "
          f"Units: ms below one second, minutes otherwise.\n"]
    over = []

    def cell(r, kind="warm"):
        if not r:
            return "-"
        if r.get("exit"):
            return f"exit {r['exit']}"
        v = r[kind].get("first_ms")
        s = t(v)
        return f"**{s}**" if kind == "warm" and v is not None and v > BUDGET_MS else s

    for ty in spec["types"]:
        md.append(f"## {ty['name']}\n")
        if ty.get("note"):
            md.append(ty["note"] + "\n")
        md.append("| query | hits | Dart warm (max) | C# warm (max) | Otzaria warm | Dart cold | C# cold | "
                  "Otzaria cold | engine warm: engine-first / text / locate; total; count without hits |")
        md.append("|---|---|---|---|---|---|---|---|---|")
        for q in ty["queries"]:
            r = rows.get(q["id"], {})
            e = r.get("engine", {})
            ew = e.get("warm", {}) if e and not e.get("exit") else {}
            stages = (" / ".join(t(ew.get(k)) for k in ("engine_first_ms", "text_ms", "locate_ms"))
                      + f"; {t(ew.get('total_ms'))}; {t(ew.get('count_ms'))}") if ew else "-"
            hits = f"{e['hits']:,}" if e and not e.get("exit") else "-"

            def mx(h):
                x = r.get(h)
                return f" ({t(x['warm_max'])})" if x and not x.get("exit") and x.get("warm_max") is not None else ""

            md.append(f"| {q['id']} | {hits} | {cell(r.get('dart'))}{mx('dart')} | {cell(r.get('cs'))}{mx('cs')} | "
                      f"{cell(r.get('otz'))} | {cell(r.get('dart'), 'cold')} | {cell(r.get('cs'), 'cold')} | "
                      f"{cell(r.get('otz'), 'cold')} | {stages} |")
            for h in ("dart", "cs"):
                x = r.get(h)
                if x and (x.get("exit") or (x["warm"].get("first_ms") or 0) > BUDGET_MS):
                    over.append((q["id"], h, x))
        md.append("")
    md.append(f"## Over budget (warm first page > {BUDGET_MS:.0f} ms) or failed\n")
    if not over:
        md.append("None.\n")
    else:
        md.append("| query | host | warm | cold | engine warm: engine-first / text / locate |")
        md.append("|---|---|---|---|---|")
        for qid, h, x in over:
            e = rows[qid].get("engine", {})
            ew = e.get("warm", {}) if e and not e.get("exit") else {}
            st = " / ".join(t(ew.get(k)) for k in ("engine_first_ms", "text_ms", "locate_ms")) if ew else "-"
            if x.get("exit"):
                md.append(f"| {qid} | {h} | exit {x['exit']}: {x.get('error', '')[:80]!a} | | {st} |")
            else:
                md.append(f"| {qid} | {h} | {t(x['warm']['first_ms'])} | {t(x['cold']['first_ms'])} | {st} |")
        md.append("")
    md.append("## Cold (the process's first search)\n")
    for h, name in (("dart", "Dart"), ("cs", "C#"), ("otz", "Otzaria")):
        v = [(rows[q][h]["cold"]["first_ms"], q) for q in rows if rows[q].get(h) and not rows[q][h].get("exit")]
        if v:
            md.append(f"- {name}: median {t(median([c for c, _ in v]))}, max {t(max(v)[0])} ({max(v)[1]}).")
    return "\n".join(md) + "\n", over


def main():
    ap = argparse.ArgumentParser()
    for a in ("--lib", "--index", "--db", "--queries", "--out"):
        ap.add_argument(a, required=True)
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--page", type=int, default=50)
    ap.add_argument("--dart"); ap.add_argument("--cs"); ap.add_argument("--otz"); ap.add_argument("--otz-index")
    ap.add_argument("--only")
    ap.add_argument("--perf", help="perf executable (Linux): also profile each query's first page through the C ABI")
    ap.add_argument("--perf-runs", type=int, default=30)
    o = ap.parse_args()
    out = Path(o.out); out.mkdir(parents=True, exist_ok=True)
    spec = json.loads(Path(o.queries).read_text(encoding="utf-8"))
    only = set(o.only.split(",")) if o.only else None
    if only:
        for ty in spec["types"]:
            ty["queries"] = [q for q in ty["queries"] if q["id"] in only or ty["id"] in only]
        spec["types"] = [ty for ty in spec["types"] if ty["queries"]]
    rows, bad = {}, []
    total_q = sum(len(ty["queries"]) for ty in spec["types"])
    n = 0
    common = ["--db", o.db, "--index", o.index, "--runs", str(o.runs), "--page", str(o.page)]
    for ty in spec["types"]:
        for q in ty["queries"]:
            n += 1
            r = {}
            req = out / f"q-{q['id']}-request.json"
            if o.dart and q.get("dart") is not None:
                r["dart"] = run_json_lines(host_cmd(o.dart) + ["typespeed", "--native", o.lib, "--dump-request", str(req)]
                                           + common + resolve(q["dart"], o.db, out), out / f"q-{q['id']}-dart.log")
            if o.cs and q.get("cs") is not None:
                r["cs"] = run_json_lines(host_cmd(o.cs) + ["typespeed"] + common + resolve(q["cs"], o.db, out),
                                         out / f"q-{q['id']}-cs.log")
            if req.exists():
                one = [sys.executable, "-I", "-X", "utf8", str(Path(__file__).resolve()), "engine-one", o.lib, o.index,
                       o.db, str(req)]
                r["engine"] = run_json_lines(one + [str(o.runs), str(o.page)], out / f"q-{q['id']}-engine.log")
                # one more run with the engine's stage timing on stderr (profile; not in the numbers)
                run_json_lines(one + ["1", str(o.page)], out / f"q-{q['id']}-engine-timing.log",
                               env=dict(os.environ, SEFORIM_ENGINE_TIMING="1"))
            if q["id"].startswith("fuzzy") and req.exists():
                # the same run's A/B: the fuzzy word through the FM sidecar
                # (SEFORIM_FUZZY_PATH=fm) beside the default walk, and each
                # path's expansion timed apart (engine stage timing, warm runs)
                fm = dict(os.environ, SEFORIM_FUZZY_PATH="fm")
                r["engine_fm"] = run_json_lines(one + [str(o.runs), str(o.page)], out / f"q-{q['id']}-engine-fm.log", env=fm)
                for path, env in (("walk", os.environ), ("fm", fm)):
                    log = out / f"q-{q['id']}-engine-timing-{path}.log"
                    run_json_lines(one + [str(o.runs), str(o.page)], log, env=dict(env, SEFORIM_ENGINE_TIMING="1"))
                    r[f"expansion_{path}"] = fuzzy_expansion(log, path)
            if o.perf and req.exists():
                perf_profile(o, one, q["id"], out)
            if o.otz and q.get("otz") is not None:
                r["otz"] = run_otz(o.otz, o.otz_index, o.db, resolve(q["otz"], o.db, out), o.runs, o.page,
                                   out / f"q-{q['id']}-otz.log")
            rows[q["id"]] = r
            for h, x in r.items():
                if x.get("exit"):
                    bad.append(f"{q['id']}/{h}")
            line = " | ".join(f"{h} " + (f"exit {x['exit']} {x.get('error', '')[:100]!a}" if x.get("exit")
                                         else f"warm {t(x['warm']['first_ms'])} cold {t(x['cold']['first_ms'])}")
                              for h, x in r.items() if "exit" in x)
            print(f"[{n}/{total_q}] {q['id']}: {line}", flush=True)
    meta = (f"Index {Path(o.index).name}; page {o.page}; {o.runs} warm runs after one cold run; machine: "
            f"{os.environ.get('TYPESPEED_MACHINE', 'see machine.txt')}; commit {os.environ.get('GITHUB_SHA', '?')[:10]}, "
            f"run {os.environ.get('GITHUB_RUN_ID', 'local')}.")
    (out / "typespeed.json").write_text(json.dumps({"meta": meta, "runs": o.runs, "page": o.page, "budget_ms": BUDGET_MS,
                                                    "types": [{"id": ty["id"], "name": ty["name"],
                                                               "queries": [q["id"] for q in ty["queries"]]}
                                                              for ty in spec["types"]], "rows": rows}, indent=1),
                                        encoding="utf-8")
    md, over = report(spec, rows, meta, o.page)
    if any("engine_fm" in r for r in rows.values()):
        md += "\n" + fuzzy_ab(spec, rows)
    (out / "typespeed-report.md").write_text(md, encoding="utf-8")
    print(md)
    print(f"done; failed: {bad}; over budget: {[f'{q}/{h}' for q, h, x in over if not x.get('exit')]}", flush=True)
    return 1 if bad else 0


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "engine-one":
        a = sys.argv
        sys.exit(engine_one(a[2], a[3], a[4], a[5], int(a[6]), int(a[7])))
    sys.exit(main())
