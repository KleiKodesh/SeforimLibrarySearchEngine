"""Combined (hybrid) search on the full library (hybrid-full-library.yml).

1. seforim.db: per book, lineIndex runs 0..n-1 with no gap and no duplicate (the combined search reads a
   line's lineIndex as its position less its book's first position: ENGINE-REFERENCE.md "Combined (hybrid)
   search"). Prints the offending books' count and the first few.
2. The library index (built by the C# demo): se_hybrid_search per query, first page and second page,
   cold and warm (median), and every hit's (book_id, line_index) checked against seforim.db by its line
   id. Without --vectors: no vector set (the full-text side and the coordinator alone). With --vectors (and
   --catalog-url, --library-version, --onnx-runtime): Otzaria's published vector set and query model are
   installed there first through the engine's own update API (se_sss_update_*), then searched in hybrid
   and semantic mode.

Usage: python -I hybrid_full_library.py --lib <native> --index <dir> --db <seforim.db> [--runs 5] [--page 50]
       [--vectors <dir> --catalog-url <url> --library-version <n> --onnx-runtime <dll>]
Exit 1 when a hit's line index disagrees with seforim.db or a call fails.
"""
import argparse
import ctypes as C
import json
import sqlite3
import statistics
import sys
import time

# Common words (no Divine Name), each a plain one-word full-text search.
QUERIES = ["שבת", "תפילין", "אבן", "מאימתי קורין", "צדקה", "בית המקדש"]


def check_db(db):
    rows = db.execute(
        "SELECT bookId, COUNT(*), MIN(lineIndex), MAX(lineIndex), COUNT(DISTINCT lineIndex) FROM line GROUP BY bookId"
    ).fetchall()
    bad = [r for r in rows if r[2] != 0 or r[3] != r[1] - 1 or r[4] != r[1]]
    print(f"LINEINDEX-CHECK books={len(rows)} offending={len(bad)}", flush=True)
    for b in bad[:20]:
        print(f"  book {b[0]}: count {b[1]} min {b[2]} max {b[3]} distinct {b[4]}")
    return len(bad)


def install_and_open(d, a):
    """Installs the recommended profile's model and the vector set of --library-version into --vectors
    through the engine's update API (no-op when installed), then opens it."""
    d.se_sss_last_error.restype = C.c_char_p
    d.se_sss_update_start.restype = C.c_void_p
    d.se_sss_update_start.argtypes = [C.c_char_p, C.c_size_t]
    d.se_sss_update_wait.restype = C.c_void_p
    d.se_sss_update_wait.argtypes = [C.c_void_p]
    d.se_sss_update_free.argtypes = [C.c_void_p]
    d.se_sss_open.restype = C.c_void_p
    d.se_sss_open.argtypes = [C.c_char_p, C.c_size_t]
    d.se_sss_info.restype = C.c_void_p
    d.se_sss_info.argtypes = [C.c_void_p]
    update = {"vectors_dir": a.vectors, "library_version": a.library_version, "catalog_url": a.catalog_url,
              "api_base": f"https://api.github.com/repos/{a.releases_repo}",
              "web_base": f"https://github.com/{a.releases_repo}"}
    if a.library_tag:
        update["library_tag"] = a.library_tag
    if a.cached_releases:
        # The release list fetched by the caller (an authenticated runner): no anonymous API call.
        with open(a.cached_releases, encoding="utf-8") as f:
            update["cached_releases"] = f.read()
    req = json.dumps(update).encode()
    t = time.perf_counter()
    u = d.se_sss_update_start(req, len(req))
    if not u:
        sys.exit(f"update start: {d.se_sss_last_error().decode()}")
    out = d.se_sss_update_wait(u)
    if not out:
        sys.exit(f"update: {d.se_sss_last_error().decode()}")
    print(f"UPDATE {C.string_at(out).decode()[:2000]} ({time.perf_counter() - t:.0f} s)", flush=True)
    d.se_string_free(out)
    d.se_sss_update_free(u)
    req = json.dumps({"vectors_dir": a.vectors, "onnx_runtime": a.onnx_runtime}).encode()
    e = d.se_sss_open(req, len(req))
    if not e:
        sys.exit(f"open the set: {d.se_sss_last_error().decode()}")
    info = d.se_sss_info(e)
    print(f"SET {C.string_at(info).decode()[:2000]}", flush=True)
    d.se_string_free(info)
    return e


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--lib", required=True)
    ap.add_argument("--index", required=True)
    ap.add_argument("--db", required=True)
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--page", type=int, default=50)
    ap.add_argument("--vectors")
    ap.add_argument("--catalog-url")
    ap.add_argument("--library-version", type=int)
    ap.add_argument("--onnx-runtime")
    ap.add_argument("--releases-repo", default="Otzaria/SeforimLibrary",
                    help="the repository publishing the vectors releases (Otzaria's app reads SeforimLibrary)")
    ap.add_argument("--library-tag", help="the library's release tag (v<N>-<timestamp>)")
    ap.add_argument("--cached-releases", help="a file holding the repository's release list (GitHub's JSON)")
    a = ap.parse_args()

    db = sqlite3.connect(f"file:{a.db}?mode=ro", uri=True)
    offending = check_db(db)

    d = C.CDLL(a.lib)
    d.se_index_open.restype = C.c_void_p
    d.se_index_open.argtypes = [C.c_char_p, C.c_size_t]
    d.se_hybrid_search.restype = C.c_void_p
    d.se_hybrid_search.argtypes = [C.c_void_p, C.c_void_p, C.c_char_p, C.c_size_t, C.c_void_p]
    d.se_string_free.argtypes = [C.c_void_p]
    d.se_last_error.restype = C.c_char_p
    path = a.index.encode()
    index = d.se_index_open(path, len(path))
    if not index:
        sys.exit(f"open: {d.se_last_error().decode()}")

    engine = None
    if a.vectors:
        engine = install_and_open(d, a)

    def call(query, offset=0, mode="hybrid"):
        words = [{"text": w} for w in query.split()]
        req = json.dumps({"full_text": {"terms": words},
                          "semantic": {"query": query, "k": a.page, "offset": offset, "mode": mode}}).encode()
        t = time.perf_counter()
        p = d.se_hybrid_search(index, engine, req, len(req), None)
        ms = (time.perf_counter() - t) * 1000
        if not p:
            sys.exit(f"{query}: {d.se_last_error().decode()}")
        r = json.loads(C.string_at(p).decode())
        d.se_string_free(p)
        return ms, r

    d.se_hybrid_session_new.restype = C.c_void_p
    d.se_hybrid_session_new.argtypes = [C.c_char_p, C.c_size_t]
    d.se_hybrid_session_page.restype = C.c_void_p
    d.se_hybrid_session_page.argtypes = [C.c_void_p, C.c_void_p, C.c_void_p, C.c_size_t, C.c_size_t, C.c_void_p]
    d.se_hybrid_session_free.argtypes = [C.c_void_p]

    counts = {"mismatch": 0, "missing": 0, "repeated_lead": 0, "repeated_member": 0, "skipped_page": 0}

    def check_hit(q, h, where):
        """A hit against seforim.db: by its line id when the full-text side found it (a line id the db
        lacks is a mismatch: lines out of the semantic key are left out), else its (book, lineIndex)."""
        key = (h["book_id"], h["line_index"])
        if h["line_id"] is not None:
            row = db.execute("SELECT bookId, lineIndex FROM line WHERE id=?", (h["line_id"],)).fetchone()
            if row is None:
                counts["missing"] += 1
                print(f"  MISSING {q} {where}: line id {h['line_id']} not in seforim.db (engine {key})")
            elif tuple(row) != key:
                counts["mismatch"] += 1
                print(f"  MISMATCH {q} {where}: line {h['line_id']} db {tuple(row)} engine {key}")
        elif db.execute("SELECT 1 FROM line WHERE bookId=? AND lineIndex=?", key).fetchone() is None:
            counts["missing"] += 1
            print(f"  MISSING {q} {where}: semantic line {key} not in seforim.db")

    def session_walk(query, mode, pages):
        """A paging session (the apps' paging): pages 0, 1, 2 ... in order up to `pages` or the end.
        Each page's milliseconds; every hit checked against seforim.db; no line (lead or grouped)
        may repeat, and a page may come back short only at the end."""
        words = [{"text": w} for w in query.split()]
        req = json.dumps({"full_text": {"terms": words}, "semantic": {"query": query, "mode": mode}}).encode()
        s = d.se_hybrid_session_new(req, len(req))
        times, seen, lines = [], set(), 0
        try:
            for page in range(pages):
                t = time.perf_counter()
                p = d.se_hybrid_session_page(index, engine, s, page * a.page, a.page, None)
                times.append((time.perf_counter() - t) * 1000)
                if not p:
                    sys.exit(f"{query} session: {d.se_last_error().decode()}")
                r = json.loads(C.string_at(p).decode())
                d.se_string_free(p)
                for h in r["hits"]:
                    check_hit(query, h, f"session page {page}")
                    key = (h["book_id"], h["line_index"])
                    if key in seen:
                        counts["repeated_lead"] += 1
                        print(f"  REPEATED LINE {query} ({mode}) page {page}: {key}")
                    seen.add(key)
                    for m in h["merged"]:
                        mk = (m["book_id"], m["line_index"])
                        if mk in seen:
                            counts["repeated_member"] += 1
                            print(f"  REPEATED GROUPED LINE {query} ({mode}) page {page}: {mk}")
                        seen.add(mk)
                lines += len(r["hits"])
                if len(r["hits"]) < a.page and r["has_more"]:
                    counts["skipped_page"] += 1
                    print(f"  SHORT PAGE BEFORE THE END {query} ({mode}) page {page}")
                if not r["has_more"]:
                    break
        finally:
            d.se_hybrid_session_free(s)
        return times, lines

    report = []
    modes = ["hybrid", "semantic"] if engine else ["hybrid"]
    for q, mode in [(q, m) for m in modes for q in QUERIES]:
        cold, r = call(q, mode=mode)
        warm = statistics.median(call(q, mode=mode)[0] for _ in range(a.runs))
        page2 = statistics.median(call(q, offset=a.page, mode=mode)[0] for _ in range(a.runs))
        sessions = [session_walk(q, mode, 4) for _ in range(a.runs)]
        session_ms = [round(statistics.median(t[i] for t, _ in sessions if len(t) > i), 1)
                      if any(len(t) > i for t, _ in sessions) else None for i in (0, 1, 3)]
        # One walk to the end or the cap (10,000 lines): every window doubling, the far pages' cost.
        deep, deep_lines = session_walk(q, mode, -(-10_000 // a.page))
        checked = 0
        for h in r["hits"]:
            check_hit(q, h, "first page")
            checked += h["line_id"] is not None
        line = {"query": q, "mode": mode, "cold_ms": round(cold, 1), "warm_median_ms": round(warm, 1),
                "page2_warm_median_ms": round(page2, 1), "session_pages_1_2_4_ms": session_ms,
                "deep_walk": {"lines": deep_lines, "pages": len(deep), "max_page_ms": round(max(deep), 1),
                              "pages_over_100_ms": sum(t > 100 for t in deep),
                              "slowest": sorted(((round(t, 1), i) for i, t in enumerate(deep)), reverse=True)[:4]},
                "hits": len(r["hits"]),
                "semantic_available": r["semantic_available"], "fallback_reason": r["fallback_reason"],
                "sources": {s: sum(h["source"] == s for h in r["hits"]) for s in ("both", "lexical", "semantic")},
                "fulltext_total": r["fulltext_total"], "checked": checked, "truncated": r["truncated"],
                "engine_latency_ms": r["latency_ms"], "ran": r["mode"]}
        report.append(line)
        print("HYBRID " + json.dumps(line, ensure_ascii=False), flush=True)
    failed = sum(counts.values())
    page1 = [x['session_pages_1_2_4_ms'][0] for x in report if x['session_pages_1_2_4_ms'][0] is not None]
    print(f"HYBRID-SUMMARY offending_books={offending} " + " ".join(f"{k}={v}" for k, v in counts.items()) +
          f" vectors={'yes' if engine else 'no'} warm_max_ms={max(x['warm_median_ms'] for x in report)} "
          f"page2_warm_max_ms={max(x['page2_warm_median_ms'] for x in report)} "
          f"session_page1_max_ms={max(page1)} "
          f"deep_walk_max_page_ms={max(x['deep_walk']['max_page_ms'] for x in report)}", flush=True)
    sys.exit(1 if failed or offending else 0)


if __name__ == "__main__":
    main()
