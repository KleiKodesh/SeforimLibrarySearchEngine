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

3. With --segments <dir>: the index is copied there and measured twice, merged (one segment) and after a
   per-book update (one more segment, its book's new line numbering overlapping the next book's, before the
   repack): the first page of a full-text search limited to a book (se_search and se_hybrid_search) and of a
   combined search with a broad position range (half the library). Cold and warm (median). Lines SEGMENTS.

Usage: python -I hybrid_full_library.py --lib <native> --index <dir> --db <seforim.db> [--runs 5] [--page 50]
       [--vectors <dir> --catalog-url <url> --library-version <n> --onnx-runtime <dll>]
Exit 1 when a hit's line index disagrees with seforim.db or a call fails.
"""
import argparse
import ctypes as C
import json
import os
import sqlite3
import statistics
import sys
import time

# Common words (no Divine Name), each a plain one-word full-text search.
QUERIES = ["שבת", "תפילין", "אבן", "מאימתי קורין", "צדקה", "בית המקדש"]



# Fields added to every combined-search request (SEFORIM_HYBRID_EXTRA, a JSON object; its
# "full_text" and "semantic" objects are merged into the request's own), e.g. {"otzaria_ranking": true,
# "full_text": {"max_word_distance": 0, "require_ordered": true}}, or {"order": "books", "semantic":
# {"mode": "lexical"}}: the same runs with another option.
HYBRID_EXTRA = json.loads(os.environ.get("SEFORIM_HYBRID_EXTRA") or "{}")


def hybrid_request(req):
    extra = dict(HYBRID_EXTRA)
    for key in ("full_text", "semantic"):
        if key in extra and key in req:
            req = {**req, key: {**req[key], **extra.pop(key)}}
    return json.dumps({**req, **extra}).encode()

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
    ap.add_argument("--segments", help="a folder to copy the index into for the segments measurement")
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

    def call(query, offset=0, mode="hybrid", full_text=None):
        words = [{"text": w} for w in query.split()]
        req = hybrid_request({"full_text": {"terms": words, **(full_text or {})},
                              "semantic": {"query": query, "k": a.page, "offset": offset, "mode": mode}})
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

    def session_walk(query, mode, pages, grouping=None):
        """A paging session (the apps' paging): pages 0, 1, 2 ... in order up to `pages` or the end.
        Each page's milliseconds; every hit checked against seforim.db; no line (lead or grouped)
        may repeat, and a page may come back short only at the end."""
        words = [{"text": w} for w in query.split()]
        semantic = {"query": query, "mode": mode, **({"grouping": grouping} if grouping else {})}
        req = hybrid_request({"full_text": {"terms": words}, "semantic": semantic})
        s = d.se_hybrid_session_new(req, len(req))
        if not s:
            sys.exit(f"{query} session: {d.se_last_error().decode()}")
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
                        check_hit(query, {"book_id": mk[0], "line_index": mk[1], "line_id": None},
                                  f"session page {page} grouped line")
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

    d.se_search.restype = C.c_void_p
    d.se_search.argtypes = [C.c_void_p, C.c_char_p, C.c_size_t]
    d.se_search_hit_count.restype = C.c_uint64
    d.se_search_hit_count.argtypes = [C.c_void_p]
    d.se_search_copy_hits.restype = C.c_size_t
    d.se_search_copy_hits.argtypes = [C.c_void_p, C.c_size_t, C.c_size_t, C.POINTER(C.c_uint64)]
    d.se_search_close.argtypes = [C.c_void_p]

    def search_in_a_book(query, mode):
        """A search limited by position ranges (the apps' search inside a book): the range of the book
        with the most full-text hits (its least to greatest hit position). First page cold and warm
        median; every hit must be in the range."""
        words = [{"text": w} for w in query.split()]
        req = json.dumps({"terms": words}).encode()
        sr = d.se_search(index, req, len(req))
        if not sr:
            sys.exit(f"{query} search: {d.se_last_error().decode()}")
        n = d.se_search_hit_count(sr)
        buf = (C.c_uint64 * (3 * n))()
        d.se_search_copy_hits(sr, 0, n, buf)
        d.se_search_close(sr)
        by_book = {}
        for i in range(n):
            pos, book = buf[3 * i], buf[3 * i + 2]
            lo, hi, c = by_book.get(book, (pos, pos, 0))
            by_book[book] = (min(lo, pos), max(hi, pos), c + 1)
        book, (lo, hi, c) = max(by_book.items(), key=lambda kv: kv[1][2])
        ranges = {"position_ranges": [[lo, hi]]}
        cold, r = call(query, mode=mode, full_text=ranges)
        warm = statistics.median(call(query, mode=mode, full_text=ranges)[0] for _ in range(a.runs))
        outside = [h for h in r["hits"] if h["book_id"] != book]
        for h in r["hits"]:
            check_hit(query, h, "range search")
        if outside:
            counts["out_of_range"] = counts.get("out_of_range", 0) + len(outside)
            print(f"  OUT OF RANGE {query} ({mode}): {[(h['book_id'], h['line_index']) for h in outside[:5]]}")
        return {"book": book, "book_hits": c, "cold_ms": round(cold, 1), "warm_median_ms": round(warm, 1),
                "hits": len(r["hits"]), "sources": {s: sum(h["source"] == s for h in r["hits"])
                                                    for s in ("both", "lexical", "semantic")}}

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
        # The same walk under same-section grouping (grouped lines checked too), 20 pages.
        grouped, grouped_lines = session_walk(q, mode, 20, grouping="same_section")
        checked = 0
        for h in r["hits"]:
            check_hit(q, h, "first page")
            checked += h["line_id"] is not None
        line = {"query": q, "mode": mode, "cold_ms": round(cold, 1), "warm_median_ms": round(warm, 1),
                "page2_warm_median_ms": round(page2, 1), "session_pages_1_2_4_ms": session_ms,
                "deep_walk": {"lines": deep_lines, "pages": len(deep), "max_page_ms": round(max(deep), 1),
                              "pages_over_100_ms": sum(t > 100 for t in deep),
                              "slowest": sorted(((round(t, 1), i) for i, t in enumerate(deep)), reverse=True)[:4]},
                "grouped_walk": {"lines": grouped_lines, "pages": len(grouped), "max_page_ms": round(max(grouped), 1)},
                "range": search_in_a_book(q, mode),
                "hits": len(r["hits"]),
                "semantic_available": r["semantic_available"], "fallback_reason": r["fallback_reason"],
                "sources": {s: sum(h["source"] == s for h in r["hits"]) for s in ("both", "lexical", "semantic")},
                "fulltext_total": r["fulltext_total"], "checked": checked, "truncated": r["truncated"],
                "engine_latency_ms": r["latency_ms"], "ran": r["mode"]}
        report.append(line)
        print("HYBRID " + json.dumps(line, ensure_ascii=False), flush=True)
    session_memory(d, a, index, engine)
    if a.segments:
        segments_check(d, a, db, index)
    failed = sum(counts.values())
    page1 = [x['session_pages_1_2_4_ms'][0] for x in report if x['session_pages_1_2_4_ms'][0] is not None]
    print(f"HYBRID-SUMMARY offending_books={offending} " + " ".join(f"{k}={v}" for k, v in counts.items()) +
          f" vectors={'yes' if engine else 'no'} warm_max_ms={max(x['warm_median_ms'] for x in report)} "
          f"page2_warm_max_ms={max(x['page2_warm_median_ms'] for x in report)} "
          f"session_page1_max_ms={max(page1)} "
          f"deep_walk_max_page_ms={max(x['deep_walk']['max_page_ms'] for x in report)} "
          f"range_warm_max_ms={max(x['range']['warm_median_ms'] for x in report)}", flush=True)
    sys.exit(1 if failed or offending else 0)


def rss_kb():
    """The process's memory in kB: private bytes on Windows (GetProcessMemoryInfo), resident memory on
    Linux (/proc); None elsewhere."""
    if sys.platform == "win32":
        class Counters(C.Structure):
            _fields_ = [("cb", C.c_uint32), ("PageFaultCount", C.c_uint32)] + [
                (n, C.c_size_t) for n in ("PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage",
                                          "QuotaPagedPoolUsage", "QuotaPeakNonPagedPoolUsage",
                                          "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage",
                                          "PrivateUsage")]
        c = Counters()
        c.cb = C.sizeof(Counters)
        k32 = C.WinDLL("kernel32")
        k32.GetCurrentProcess.restype = C.c_void_p
        psapi = C.WinDLL("psapi")
        psapi.GetProcessMemoryInfo.argtypes = [C.c_void_p, C.POINTER(Counters), C.c_uint32]
        if not psapi.GetProcessMemoryInfo(k32.GetCurrentProcess(), C.byref(c), c.cb):
            return None
        return c.PrivateUsage // 1024
    try:
        with open("/proc/self/status") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    return int(line.split()[1])
    except OSError:
        return None
    return None


def session_memory(d, a, index, engine, query="שבת", n=20):
    """The memory an open combined session holds: `n` sessions of `query` open at once, after their
    first page and after a page at the cap (the full-text side read to its 10,001 lines), then freed.
    Lines SESSION-MEMORY (kB per session)."""
    req = hybrid_request({"full_text": {"terms": [{"text": w} for w in query.split()]},
                          "semantic": {"query": query, "mode": "hybrid"}})

    def page(s, offset):
        p = d.se_hybrid_session_page(index, engine, s, offset, a.page, None)
        if not p:
            sys.exit(f"{query} memory session: {d.se_last_error().decode()}")
        d.se_string_free(p)

    # one session first: the engine's own first-use allocations (pools, caches) are not counted
    warm = d.se_hybrid_session_new(req, len(req))
    page(warm, 0)
    page(warm, 10_000 - a.page)
    d.se_hybrid_session_free(warm)
    before = rss_kb()
    sessions = [d.se_hybrid_session_new(req, len(req)) for _ in range(n)]
    for s in sessions:
        page(s, 0)
    first = rss_kb()
    for s in sessions:
        page(s, 10_000 - a.page)
    deep = rss_kb()
    for s in sessions:
        d.se_hybrid_session_free(s)
    after = rss_kb()
    if before is None:
        print("SESSION-MEMORY not measured (no memory counter)", flush=True)
        return
    per = lambda x: round((x - before) / n, 1)
    print(f"SESSION-MEMORY query={query} sessions={n} rss_before_kb={before} "
          f"per_session_after_first_page_kb={per(first)} per_session_at_the_cap_kb={per(deep)} "
          f"rss_after_free_kb={after}", flush=True)


def segments_check(d, a, db, library):
    """Books-filter and broad-range first pages on a copy of the index, merged and after a per-book update."""
    import os
    import shutil
    d.se_index_close.argtypes = [C.c_void_p]
    d.se_writer_open.restype = C.c_void_p
    d.se_writer_open.argtypes = [C.c_void_p, C.c_size_t, C.c_size_t]
    d.se_writer_delete_book.argtypes = [C.c_void_p, C.c_uint64]
    d.se_writer_add_line.argtypes = [C.c_void_p, C.c_uint64, C.c_uint64, C.c_uint64, C.c_uint64, C.c_uint32,
                                     C.c_char_p, C.c_size_t]
    d.se_writer_commit.argtypes = [C.c_void_p, C.c_char_p, C.c_size_t]
    d.se_writer_close.argtypes = [C.c_void_p]
    shutil.rmtree(a.segments, ignore_errors=True)
    shutil.copytree(a.index, a.segments)
    path = a.segments.encode()
    index = d.se_index_open(path, len(path))
    if not index:
        sys.exit(f"open the copy: {d.se_last_error().decode()}")
    word = "שבת"

    def hits_of(req):
        req = json.dumps(req).encode()
        t = time.perf_counter()
        sr = d.se_search(index, req, len(req))
        ms = (time.perf_counter() - t) * 1000
        if not sr:
            sys.exit(f"search: {d.se_last_error().decode()}")
        n = d.se_search_hit_count(sr)
        buf = (C.c_uint64 * (3 * n))()
        d.se_search_copy_hits(sr, 0, n, buf)
        d.se_search_close(sr)
        return ms, [(buf[3 * i], buf[3 * i + 1], buf[3 * i + 2]) for i in range(n)]

    def hybrid(full_text):
        req = hybrid_request({"full_text": {"terms": [{"text": word}], **full_text},
                              "semantic": {"query": word, "k": a.page}})
        t = time.perf_counter()
        p = d.se_hybrid_search(index, None, req, len(req), None)
        ms = (time.perf_counter() - t) * 1000
        if not p:
            sys.exit(f"hybrid: {d.se_last_error().decode()}")
        r = json.loads(C.string_at(p).decode())
        d.se_string_free(p)
        return ms, r

    _, hits = hits_of({"terms": [{"text": word}]})
    by_book = {}
    for pos, _, book in hits:
        by_book[book] = by_book.get(book, 0) + 1
    book = max(by_book, key=by_book.get)
    positions = sorted(p for p, _, _ in hits)
    broad = [[positions[0], positions[len(positions) // 2]]]

    def measure(phase):
        segs = len(json.load(open(os.path.join(a.segments, "meta.json"), encoding="utf-8"))["segments"])
        out = {"phase": phase, "segments": segs, "book": book, "range": broad[0]}
        for name, run in [("books_search", lambda: hits_of({"terms": [{"text": word}], "books": [book]})[0]),
                          ("books_hybrid", lambda: hybrid({"books": [book]})[0]),
                          ("broad_range_search", lambda: hits_of({"terms": [{"text": word}], "position_ranges": broad})[0]),
                          ("broad_range_hybrid", lambda: hybrid({"position_ranges": broad})[0]),
                          ("no_range_hybrid", lambda: hybrid({})[0])]:
            cold = run()
            warm = statistics.median(run() for _ in range(a.runs))
            out[name] = {"cold_ms": round(cold, 1), "warm_median_ms": round(warm, 1)}
            # One more, warm, with the engine's stage timings (stderr), after the measured runs.
            print(f"SEGMENTS-TIMING {phase} {name}:", flush=True)
            os.environ["SEFORIM_ENGINE_TIMING"] = "1"
            run()
            del os.environ["SEFORIM_ENGINE_TIMING"]
            sys.stderr.flush()
        # A session walked to the cap (10,000 lines): each page's milliseconds.
        req = hybrid_request({"full_text": {"terms": [{"text": word}]}, "semantic": {"query": word}})
        sess = d.se_hybrid_session_new(req, len(req))
        if not sess:
            sys.exit(f"session: {d.se_last_error().decode()}")
        times = []
        for page in range(10_000 // a.page):
            t = time.perf_counter()
            p = d.se_hybrid_session_page(index, None, sess, page * a.page, a.page, None)
            times.append((time.perf_counter() - t) * 1000)
            if not p:
                sys.exit(f"session page: {d.se_last_error().decode()}")
            r = json.loads(C.string_at(p).decode())
            d.se_string_free(p)
            if not r["has_more"]:
                break
        d.se_hybrid_session_free(sess)
        times.sort()
        out["deep_walk"] = {"pages": len(times), "max_ms": round(times[-1], 1),
                            "p95_ms": round(times[int(len(times) * 0.95)], 1),
                            "pages_over_70_ms": sum(t > 70 for t in times)}
        print("SEGMENTS " + json.dumps(out, ensure_ascii=False), flush=True)
        return out

    merged = measure("merged")
    # A per-book update of the book and the one after it: each gets one line more, so its new numbering
    # overlaps the next book's old one until a repack (none is started).
    first_pos = {}
    for pos, line_id, b in hits:
        if b not in first_pos:
            row = db.execute("SELECT lineIndex FROM line WHERE id=?", (line_id,)).fetchone()
            if row:
                first_pos[b] = pos - row[0]
    next_id = db.execute("SELECT MAX(id) FROM line").fetchone()[0] + 1
    hit_ids = {line_id for _, line_id, _ in hits}
    w = d.se_writer_open(index, 200_000_000, 1)
    if not w:
        sys.exit(f"writer: {d.se_last_error().decode()}")
    updated = []
    for b in sorted(first_pos, key=lambda b: first_pos[b]):
        if b != book and len(updated) == 0:
            continue
        ids = [r[0] for r in db.execute("SELECT id FROM line WHERE bookId=? ORDER BY lineIndex", (b,))]
        if d.se_writer_delete_book(w, b) != 0:
            sys.exit(f"delete book: {d.se_last_error().decode()}")
        for i, line_id in enumerate(ids + [next_id]):
            # the word stays in the lines that held it, so the hit counts stay as before
            text = (f"{word} שורה {i}" if line_id in hit_ids else f"שורה {i}").encode()
            if d.se_writer_add_line(w, line_id, first_pos[b] + i, b, 0, 0, text, len(text)) != 0:
                sys.exit(f"add: {d.se_last_error().decode()}")
        next_id += 1
        updated.append(b)
        if len(updated) == 2:
            break
    if d.se_writer_commit(w, None, 0) != 0:
        sys.exit(f"commit: {d.se_last_error().decode()}")
    d.se_writer_close(w)
    print(f"SEGMENTS-UPDATE books={updated}", flush=True)
    after = measure("after a per-book update")
    d.se_index_close(index)
    worst = max(m[k]["warm_median_ms"] for m in (merged, after)
                for k in ("books_search", "books_hybrid", "broad_range_hybrid"))
    # (broad_range_search / no_range_hybrid: what the full-text search alone and a search with no
    # range take, beside it)
    print(f"SEGMENTS-SUMMARY warm_max_ms={worst} segments_after={after['segments']}", flush=True)


if __name__ == "__main__":
    main()
