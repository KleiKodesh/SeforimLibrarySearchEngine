"""Search speed per search type: ours (C ABI, positions + keep-marks index) vs Otzaria
(search_engine 5babbce through dev/otzaria-reference-engine), same queries, equivalent options,
one machine, one run (comparable with each other). ASCII output only (queries by id).

usage:
  python -I -X utf8 dev/full-library-runs/search_speed_by_type.py <native lib> <ours index> <otzaria driver> <otzaria index>
         <seforim.db> <queries.json> <out dir> [warm runs, default 5]
  (internal) search_speed_by_type.py ours-one <native lib> <index> <seforim.db> <request.json> <runs>

Queries: dev/full-library-runs/search-speed-by-type-queries.json, one entry per search type with common / medium /
rare queries; each query has ours' request (SearchOptions JSON) and the Otzaria driver arguments.
"books": "top:N" in either side is replaced by the N books with the most lines.

Per query and engine, ONE fresh process opens the index (timed apart, not in the numbers), then
runs the query 1 + <warm runs> times: run 1 = cold (first search in the process), the rest =
warm, reported as their median.
  first   time until the first page (256 hits WITH snippet) is in the caller's hands
  total   time until every hit is known (exact total)
Ours (streamed search, se_search_stream): stages engine-first (the stream's first 256 hits),
  text (host: the page's line texts; virtual footnote lines are skipped, not fetched
  or located; from seforim.db in ONE query as the hosts do, Python sqlite + zstd), locate (engine snippets
  of the page), rest (the stream until complete). first = engine-first + text + locate,
  total = first + rest.
Otzaria: one engine call `search_and_count_*` with limit 256 returns the page (with snippets) and
  the exact total together, so first = total = that call. Its page cache is cleared before every
  run (--clear-cache), so a warm run searches again; `otz cached` = the same query repeated with
  the cache on (what the app serves when a query is repeated), measured once.
Writes <out dir>/typespeed.json, <out dir>/typespeed-report.md (tables + mermaid charts per type)
and per query logs <out dir>/q-<id>-{ours,otz}.log; prints every row and the report to stdout.
"""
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
PAGE = 256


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


# ---------------------------------------------------------------- ours, one process
class Buf(C.Structure):
    _fields_ = [("data", C.POINTER(C.c_uint32)), ("len", C.c_size_t), ("cap", C.c_size_t)]


def ours_one(lib, index, db, req_file, runs):
    sys.path.insert(0, str(HERE.parent / "ftslib-parity"))
    from explain_pos_diffs import Texts  # seforim.db line text (inline / zstd sidecar)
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
    d.se_buffer_free.argtypes = [Buf]
    d.se_last_error.restype = C.c_char_p
    d.se_search_close.argtypes = [C.c_void_p]

    def err():
        return (d.se_last_error() or b"").decode("utf-8", "replace").encode("ascii", "replace").decode()

    t0 = time.perf_counter()
    ix = d.se_index_open(index.encode(), len(index.encode()))
    if not ix:
        print(json.dumps({"error": "index open: " + err()})); return 1
    texts = Texts(db)
    print(json.dumps({"open_ms": (time.perf_counter() - t0) * 1000}), flush=True)
    js = Path(req_file).read_bytes()
    for r in range(runs + 1):
        a = time.perf_counter()
        s = d.se_search_stream(ix, js, len(js), None)
        if not s:
            print(json.dumps({"run": r, "error": err()})); return 1
        rc = d.se_search_stream_pull(s, PAGE, -1)
        if rc < 0:
            print(json.dumps({"run": r, "error": err()})); return 1
        k = min(PAGE, d.se_search_hit_count(s))
        arr = (C.c_uint64 * (3 * max(k, 1)))()
        k = d.se_search_copy_hits(s, 0, k, arr)
        b = time.perf_counter()
        page = texts.get_many([arr[3 * i + 1] for i in range(k)])  # one query, as the hosts
        page = [p.encode("utf-8") for p in page if p]
        c = time.perf_counter()
        located = 0
        if page:
            ptrs = (C.c_char_p * len(page))(*page)
            lens = (C.c_size_t * len(page))(*[len(p) for p in page])
            buf = d.se_search_locate_batch(s, ptrs, lens, len(page))
            located = buf.len
            d.se_buffer_free(buf)
        e = time.perf_counter()
        while rc == 0:
            rc = d.se_search_stream_pull(s, 1 << 62, -1)
        if rc < 0:
            print(json.dumps({"run": r, "error": err()})); return 1
        f = time.perf_counter()
        hits = d.se_search_hit_count(s)
        d.se_search_close(s)
        ms = lambda x, y: (y - x) * 1000
        print(json.dumps({"run": r, "hits": hits, "page": k, "page_texts": len(page), "located_u32": located,
                          "engine_first_ms": ms(a, b), "text_ms": ms(b, c), "locate_ms": ms(c, e),
                          "first_ms": ms(a, e), "rest_ms": ms(e, f), "total_ms": ms(a, f)}), flush=True)
    return 0


# ---------------------------------------------------------------- orchestration
def top_books(db, n, cache={}):
    if n not in cache:
        con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
        cache[n] = [r[0] for r in con.execute(
            "SELECT bookId FROM line GROUP BY bookId ORDER BY COUNT(*) DESC, bookId LIMIT ?", (n,))]
    return cache[n]


def resolve_books(spec, db):
    if isinstance(spec, str) and spec.startswith("top:"):
        return top_books(db, int(spec[4:]))
    return spec


def run_ours(lib, index, db, q, runs, out):
    req = dict(q["ours"])
    if "books" in req:
        req["books"] = resolve_books(req["books"], db)
    rf = out / f"q-{q['id']}-ours.json"
    rf.write_text(json.dumps(req, ensure_ascii=False), encoding="utf-8")
    a = [sys.executable, "-I", "-X", "utf8", str(Path(__file__).resolve()), "ours-one", lib, index, db, str(rf), str(runs)]
    env = dict(os.environ, **q.get("ours_env", {}))
    p = subprocess.run(a, capture_output=True, env=env)
    log = p.stdout.decode("utf-8", "replace") + "\n--- stderr ---\n" + p.stderr.decode("utf-8", "replace")
    (out / f"q-{q['id']}-ours.log").write_text(f"exit {p.returncode}\n{log}", encoding="utf-8")
    recs = [json.loads(l) for l in p.stdout.decode("utf-8", "replace").splitlines() if l.startswith("{")]
    runs_ = [x for x in recs if "run" in x and "error" not in x]
    errs = [x["error"] for x in recs if "error" in x]
    if p.returncode or errs or not runs_:
        return {"exit": p.returncode or 1, "error": (errs or [p.stderr.decode("utf-8", "replace")[-300:]])[0]}
    cold, warm = runs_[0], runs_[1:]
    keys = ("engine_first_ms", "text_ms", "locate_ms", "first_ms", "rest_ms", "total_ms")
    return {"exit": 0, "hits": cold["hits"], "open_ms": next((x["open_ms"] for x in recs if "open_ms" in x), None),
            "cold": {k: cold[k] for k in keys}, "warm": {k: median([w[k] for w in warm]) for k in keys}}


def run_otz(exe, index, db, q, runs, out):
    args = list(q["otz"])
    if "--books" in args:
        i = args.index("--books")
        args[i + 1] = ",".join(str(b) for b in resolve_books(args[i + 1], db))
    base = [exe, "search", db, index, "--limit", str(PAGE)]
    logf = out / f"q-{q['id']}-otz.log"
    res = {}
    with logf.open("w", encoding="utf-8") as lf:
        for label, extra in (("uncached", ["--repeat", str(runs + 1), "--clear-cache"]), ("cached", ["--repeat", "2"])):
            a = base + extra + args
            p = subprocess.run(a, capture_output=True)
            err = p.stderr.decode("utf-8", "replace")
            lf.write(f"=== {label}\n$ {' '.join(a)}\nexit {p.returncode}\nstdout lines {p.stdout.count(10)}\n{err}\n")
            times = [(int(m.group(1)), float(m.group(2))) for m in re.finditer(r"search: (\d+) hits in ([\d.]+) ms", err)]
            if p.returncode or not times:
                return {"exit": p.returncode or 1, "error": err[-300:]}
            res[label] = times
    un = res["uncached"]
    op = re.search(r"open: (\d+) ms", logf.read_text(encoding="utf-8"))
    return {"exit": 0, "hits": un[0][0], "open_ms": float(op.group(1)) if op else None,
            "cold": {"first_ms": un[0][1], "total_ms": un[0][1]},
            "warm": {"first_ms": median([x[1] for x in un[1:]]), "total_ms": median([x[1] for x in un[1:]])},
            "cached_ms": res["cached"][-1][1]}


def bar_chart(title, labels, series):
    """Mermaid xychart (ms), bars in series order; values in ms."""
    out = ["```mermaid", "xychart-beta", f'    title "{title}"',
           "    x-axis [" + ", ".join(f'"{l}"' for l in labels) + "]", '    y-axis "ms"']
    for _, vals in series:
        out.append("    bar [" + ", ".join(f"{(v or 0):.1f}" for v in vals) + "]")
    out.append("```")
    legend = " / ".join(f"bar {i + 1} = {name}" for i, (name, _) in enumerate(series))
    return "\n".join(out) + f"\n\n_Bars in order: {legend}._\n"


def report(spec, rows, meta):
    md = ["# Search speed per search type: ours vs Otzaria\n",
          f"{meta}\n",
          "first = first page (256 hits with snippets) in hand; total = every hit known. Ours: "
          "engine-first + text + locate = first, + rest = total. Otzaria: one call returns the page "
          "and the exact total, so first = total; page cache cleared before each run (`cached` = "
          "repeat served with the cache on). Cold = first search in a fresh process; warm = median "
          "of the warm runs. Units: ms below one second, minutes otherwise.\n"]
    flagged = []
    for ty in spec["types"]:
        md.append(f"## {ty['name']}\n")
        if ty.get("note"):
            md.append(ty["note"] + "\n")
        md.append("| query | tier | ours hits | Otzaria hits | ours first warm | Otzaria first warm | "
                  "ours total warm | Otzaria total warm | ours first cold | Otzaria cold | ours stages warm "
                  "(engine-first / text / locate / rest) | Otzaria cached |")
        md.append("|---|---|---|---|---|---|---|---|---|---|---|---|")
        labels, s = [], {k: [] for k in ("ef", "tx", "lo", "re", "of", "ot")}
        for q in ty["queries"]:
            r = rows[q["id"]]
            o, z = r.get("ours", {}), r.get("otz", {})
            ow, zw = o.get("warm", {}), z.get("warm", {})
            oc, zc = o.get("cold", {}), z.get("cold", {})
            hits = lambda x: (f"{x['hits']:,}" if x.get("exit") == 0 else f"exit {x.get('exit')}") if x else "n/a"
            stages = " / ".join(t(ow.get(k)) for k in ("engine_first_ms", "text_ms", "locate_ms", "rest_ms")) if ow else "n/a"
            md.append(f"| {q['id']} | {q['tier']} | {hits(o)} | {hits(z)} | {t(ow.get('first_ms'))} | "
                      f"{t(zw.get('first_ms'))} | {t(ow.get('total_ms'))} | {t(zw.get('total_ms'))} | "
                      f"{t(oc.get('first_ms'))} | {t(zc.get('first_ms'))} | {stages} | {t(z.get('cached_ms'))} |")
            labels.append(q["id"])
            for k, key in (("ef", "engine_first_ms"), ("tx", "text_ms"), ("lo", "locate_ms"), ("re", "rest_ms")):
                s[k].append(ow.get(key))
            s["of"].append(zw.get("first_ms")); s["ot"].append(zw.get("total_ms"))
            if ow and zw:
                for what in ("first_ms", "total_ms"):
                    ov, zv = ow.get(what), zw.get(what)
                    if ov is not None and ((zv is not None and ov > zv) or ov > 1000):
                        flagged.append((ty["name"], q["id"], what[:-3], ov, zv, ow))
            elif o.get("exit") == 0 and (ow.get("total_ms") or 0) > 1000:
                flagged.append((ty["name"], q["id"], "total", ow["total_ms"], None, ow))
        md.append("")
        md.append(bar_chart(f"{ty['id']}: ours stages (warm)", labels,
                            [("engine-first", s["ef"]), ("text", s["tx"]), ("locate", s["lo"]), ("rest", s["re"])]))
        md.append(bar_chart(f"{ty['id']}: first and total (warm)", labels,
                            [("ours first", [o.get("warm", {}).get("first_ms") for o in (rows[q["id"]].get("ours", {}) for q in ty["queries"])]),
                             ("Otzaria first", s["of"]),
                             ("ours total", [o.get("warm", {}).get("total_ms") for o in (rows[q["id"]].get("ours", {}) for q in ty["queries"])]),
                             ("Otzaria total", s["ot"])]))
    md.append("## Slower than Otzaria or over 1 second (warm)\n")
    if not flagged:
        md.append("None.\n")
    else:
        md.append("| type | query | measure | ours | Otzaria | ours stages (engine-first / text / locate / rest) |")
        md.append("|---|---|---|---|---|---|")
        for ty, qid, what, ov, zv, ow in flagged:
            st = " / ".join(t(ow.get(k)) for k in ("engine_first_ms", "text_ms", "locate_ms", "rest_ms"))
            md.append(f"| {ty} | {qid} | {what} | {t(ov)} | {t(zv)} | {st} |")
    return "\n".join(md) + "\n"


# A/B rows (ours only): the same queries with one engine path forced by an environment variable.
AB = [
    (("fuzzy1", "fuzzy2"), "SEFORIM_FUZZY_PATH", ("fm", "walk"), "Fuzzy expansion: FM sidecar vs DFA walk"),
    (("phrase", "dist-ordered", "dist-any", "cross-line"), "SEFORIM_CROSS_LINE", ("legacy", "chained"),
     "Cross-line: bitmap pass (default) vs chained pass"),
]


def ab_types(spec):
    by_id = {ty["id"]: ty for ty in spec["types"]}
    out = []
    for ids, var, values, name in AB:
        for value in values:
            qs = []
            for tid in ids:
                for q in by_id.get(tid, {}).get("queries", []):
                    if q.get("ours") is None:
                        continue
                    qs.append(dict(q, id=f"{q['id']}-{value}", otz=None, ours_env={var: value}))
            if qs:
                out.append({"id": f"ab-{var.lower()}-{value}", "name": f"A/B {name}: {var}={value} (ours only)",
                            "queries": qs})
    return out


def main(lib, index, otz, otz_index, db, queries, out, runs="5"):
    runs = int(runs)
    out = Path(out); out.mkdir(parents=True, exist_ok=True)
    spec = json.loads(Path(queries).read_text(encoding="utf-8"))
    spec["types"] += ab_types(spec)
    rows, bad = {}, []
    total_q = sum(len(ty["queries"]) for ty in spec["types"])
    n = 0
    for ty in spec["types"]:
        for q in ty["queries"]:
            n += 1
            r = {}
            if q.get("ours") is not None:
                r["ours"] = run_ours(lib, index, db, q, runs, out)
            if q.get("otz") is not None:
                r["otz"] = run_otz(otz, otz_index, db, q, runs, out)
            rows[q["id"]] = r
            for eng, x in r.items():
                if x.get("exit"):
                    bad.append(f"{q['id']}/{eng}")
            o, z = r.get("ours", {}), r.get("otz", {})
            print(f"[{n}/{total_q}] {q['id']}: ours hits {o.get('hits')} first {t(o.get('warm', {}).get('first_ms'))} "
                  f"total {t(o.get('warm', {}).get('total_ms'))} cold {t(o.get('cold', {}).get('first_ms'))} | "
                  f"otz hits {z.get('hits')} warm {t(z.get('warm', {}).get('total_ms'))} "
                  f"cold {t(z.get('cold', {}).get('total_ms'))} cached {t(z.get('cached_ms'))}"
                  + (f" | errors: {o.get('error', '')[:120]!a} {z.get('error', '')[:120]!a}" if o.get("exit") or z.get("exit") else ""),
                  flush=True)
    meta = (f"Ours: {Path(index).name} (positions + keep marks); Otzaria: search_engine 5babbce; "
            f"{runs} warm runs after one cold run; machine: {os.environ.get('TYPESPEED_MACHINE', 'see machine.txt')}; "
            f"commit {os.environ.get('GITHUB_SHA', '?')[:10]}, run {os.environ.get('GITHUB_RUN_ID', 'local')}.")
    (out / "typespeed.json").write_text(json.dumps({"meta": meta, "runs": runs, "page": PAGE,
                                                    "types": [{"id": ty["id"], "name": ty["name"],
                                                               "queries": [q["id"] for q in ty["queries"]]}
                                                              for ty in spec["types"]],
                                                    "rows": rows}, indent=1), encoding="utf-8")
    md = report(spec, rows, meta)
    (out / "typespeed-report.md").write_text(md, encoding="utf-8")
    print(md)
    print(f"done, failed: {bad}", flush=True)
    return 1 if bad else 0


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "ours-one":
        sys.exit(ours_one(sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5], int(sys.argv[6])))
    sys.exit(main(*sys.argv[1:]))
