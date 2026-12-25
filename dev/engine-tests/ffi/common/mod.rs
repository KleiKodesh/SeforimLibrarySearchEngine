//! One C ABI round trip (user index, documents, search, counts, info, terms, line
//! sources / texts / hashes, a helper) in either wire format (ABI 39). Each format
//! runs in its own test binary: the wire format is process-wide.

use std::ffi::{c_char, CStr};
use std::ptr;

use seforim_engine::ffi::*;
use serde_json::{json, Value};

/// A request of this shape in the wire format (MessagePack: rmp-serde named maps).
fn enc<T: serde::Serialize + ?Sized>(msgpack: bool, v: &T) -> Vec<u8> {
    if msgpack { rmp_serde::to_vec_named(v).unwrap() } else { serde_json::to_vec(v).unwrap() }
}

/// Reads and frees a result in the wire format.
unsafe fn take(msgpack: bool, p: *mut c_char) -> Value {
    assert!(!p.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
    if !msgpack {
        let v = serde_json::from_str(CStr::from_ptr(p).to_str().unwrap()).unwrap();
        se_string_free(p);
        return v;
    }
    let b = p as *const u8;
    let n = u64::from_le_bytes(std::slice::from_raw_parts(b, 8).try_into().unwrap()) as usize;
    let bytes = std::slice::from_raw_parts(b.add(8), n);
    // no JSON on the wire: a JSON text would start with '{' / '[' / '"'
    assert!(!matches!(bytes.first(), Some(b'{' | b'[' | b'"')), "not MessagePack");
    let v: Value = rmp_serde::from_slice(bytes).unwrap();
    se_msgpack_free(p);
    v
}

#[allow(dead_code)]
pub fn round_trip(msgpack: bool) {
    assert_eq!(se_wire_format(), SE_WIRE_JSON);
    assert_eq!(se_set_wire_format(7), -1);
    if msgpack {
        assert_eq!(se_set_wire_format(SE_WIRE_MSGPACK), 0);
        assert_eq!(se_wire_format(), SE_WIRE_MSGPACK);
    }
    let base = std::env::temp_dir().join(format!("se_ffi_wire{}_{}", msgpack as u8, std::process::id()));
    let (l, u) = (base.join("lib").to_string_lossy().into_owned(), base.join("user").to_string_lossy().into_owned());
    unsafe {
        let schema: Value = serde_json::from_str(&seforim_engine::index::schema::sample_line_spec(true, false).to_json()).unwrap();
        let opts = enc(msgpack, &json!({"schema": schema}));
        let lib = se_index_create(l.as_ptr(), l.len(), opts.as_ptr(), opts.len());
        assert!(!lib.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let bad = enc(msgpack, &json!({"positions": true, "nope": 1}));
        assert!(se_index_create(l.as_ptr(), l.len(), bad.as_ptr(), bad.len()).is_null());
        let w = se_writer_open(lib, 30_000_000, 1);
        let text = "alpha beta";
        assert_eq!(se_writer_add(w, 1, 0, 1, text.as_ptr(), text.len()), 0);
        // searches see commits only
        assert_eq!(se_index_num_lines(lib), 0);
        let payload = "done=1";
        assert_eq!(se_writer_commit(w, payload.as_ptr(), payload.len()), 0);
        se_writer_close(w);
        let info = take(msgpack, se_index_info(lib));
        assert_eq!(info["payload"], "done=1");
        assert_eq!(info["num_lines"], 1);
        assert_eq!(info["positions"], true);

        // a shareable peer: the library's schema plus a stored text column and a facet
        let mut peer_schema = schema.clone();
        let fields = peer_schema["fields"].as_array_mut().unwrap();
        fields.push(json!({"name": "note", "type": "text", "indexed": false, "stored": true}));
        fields.push(json!({"name": "tag", "type": "facet", "indexed": true}));
        let popts = enc(msgpack, &json!({"schema": peer_schema}));
        let user = se_shared_index_create(u.as_ptr(), u.len(), popts.as_ptr(), popts.len());
        assert!(!user.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let uh = se_shared_index_handle(user);
        let rules = enc(msgpack, &json!({"peer": true}));
        assert_eq!(se_index_set_rules(uh, rules.as_ptr(), rules.len()), 0);
        // ABI 96: no `refresh` rule any more (refresh is gone)
        let old = enc(msgpack, &json!({"refresh": false}));
        assert_eq!(se_index_set_rules(uh, old.as_ptr(), old.len()), -1);
        let w = se_writer_open(uh, 30_000_000, 1);
        let big = 1u64 << 62;
        let book = big;
        let line = |n: u64| big + n;
        let lines = enc(
            msgpack,
            &json!([
                {"line_id": line(0), "position": line(0), "book_id": book, "text": "gamma", "values": {"note": "gamma", "tag": "/c/a"}},
                {"line_id": line(1), "position": line(1), "book_id": book, "text": "alpha", "scope_key": line(0), "values": {"note": "alpha", "tag": "/c/a"}},
                {"line_id": line(5), "position": line(5), "book_id": book + 1, "text": "delta", "values": {"tag": "/c/b"}},
            ]),
        );
        assert_eq!(se_writer_add_lines_values(w, lines.as_ptr(), lines.len()), 3, "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_writer_delete_book(w, book + 1), 0);
        let host = "host registry";
        assert_eq!(se_writer_commit(w, host.as_ptr(), host.len()), 0);
        se_writer_close(w);
        assert_eq!(take(msgpack, se_index_info(uh))["payload"], "host registry");
        let peers = [user as *const _];
        assert_eq!(se_index_attach_peers(lib, peers.as_ptr(), 1), 0, "{:?}", CStr::from_ptr(se_last_error()));

        for (sources, want, books) in [
            ("all", vec![1, line(1)], Value::Null),
            ("user", vec![line(1)], Value::Null),
            ("library", vec![1], Value::Null),
            ("all", vec![line(1)], json!([book])),
            ("all", vec![], json!([book + 1])),
        ] {
            let q = enc(msgpack, &json!({"terms": ftslib_query_syntax::terms("alpha"), "sources": sources, "books": books}));
            let r = se_search(lib, q.as_ptr(), q.len());
            assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
            let n = se_search_hit_count(r);
            let mut out = vec![0u64; n as usize * 3];
            se_search_copy_hits(r, 0, n, out.as_mut_ptr());
            let ids: Vec<u64> = out.chunks(3).map(|c| c[1]).collect();
            assert_eq!(ids, want, "{sources}");
            let counts = take(msgpack, se_search_counts(r));
            assert_eq!(counts["total"], want.len());
            assert_eq!(counts["exact"], true);
            let info = take(msgpack, se_search_info(r));
            assert!(info.is_object(), "{info}");
            let terms = take(msgpack, se_search_take_new_terms(r));
            assert!(terms.is_array(), "{terms}");
            se_search_close(r);
            // ABI 86: the same totals without the hits
            let c = take(msgpack, se_search_count(lib, q.as_ptr(), q.len(), ptr::null()));
            assert_eq!((&c["total"], &c["exact"], &c["declined"]), (&json!(want.len()), &json!(true), &json!(false)), "{sources}");
            assert_eq!(c["books"], counts["books"], "{sources}");
        }
        // ABI 97: a hit's window with its words' term ids: matcher 0, word 1 to word 1, one term
        let q = enc(msgpack, &json!({"terms": ftslib_query_syntax::terms("beta"), "sources": "library", "word_windows": true}));
        let r = se_search(lib, q.as_ptr(), q.len());
        assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let b = se_search_window_words(r, 0, u64::MAX);
        assert_eq!(std::slice::from_raw_parts(b.data, b.len), [0, 1, 1, 1, 0]);
        se_buffer_free(b);
        assert_eq!(take(msgpack, se_search_take_new_terms(r)), json!(["beta"]));
        se_search_close(r);
        let bad = enc(msgpack, &json!({"terms": [{"text": "alpha", "fuzzy_distance": "nine"}]}));
        assert!(se_search_count(lib, bad.as_ptr(), bad.len(), ptr::null()).is_null());

        // a request naming nothing to search is an error, not zero hits (the "query" string is no key)
        for nothing in [json!({"query": "beta"}), json!({"same_section": true}), json!({})] {
            let bad = enc(msgpack, &nothing);
            assert!(se_search(lib, bad.as_ptr(), bad.len()).is_null(), "{nothing}");
            assert!(CStr::from_ptr(se_last_error()).to_string_lossy().contains("nothing to search"), "{nothing}");
            assert!(se_search_count(lib, bad.as_ptr(), bad.len(), ptr::null()).is_null(), "{nothing}");
        }
        // no words typed is a search with no hits
        let empty = enc(msgpack, &json!({"terms": []}));
        let r = se_search(lib, empty.as_ptr(), empty.len());
        assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_search_hit_count(r), 0);
        se_search_close(r);

        // the low-level request form (no "terms")
        let req = enc(msgpack, &json!({"groups": [{"kind": "word", "word": "beta", "options": {}}], "max_word_distance": null}));
        let r = se_search(lib, req.as_ptr(), req.len());
        assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_search_hit_count(r), 1);
        se_search_close(r);
        // the words + flags form: a word with an alternative
        let req = enc(msgpack, &json!({"terms": [{"text": "zzz", "alternatives": ["gamma"]}]}));
        let r = se_search(lib, req.as_ptr(), req.len());
        assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_search_hit_count(r), 1, "alternative searched");
        se_search_close(r);

        let ids = [line(1), 1];
        let f = "note";
        assert_eq!(take(msgpack, se_index_stored_texts(uh, f.as_ptr(), f.len(), ids.as_ptr(), 2)), json!(["alpha", null]));
        // ABI 86: a column's first value per line, the peers read too
        let mut values = [9u64; 3];
        let keys = [1, line(1), 77];
        let bf = "book_id";
        assert_eq!(se_index_first_values(lib, bf.as_ptr(), bf.len(), keys.as_ptr(), 3, values.as_mut_ptr()), 0);
        assert_eq!(values, [1, book, 0]);
        assert_eq!(se_index_first_values(lib, bf.as_ptr(), bf.len(), keys.as_ptr(), 0, ptr::null_mut()), 0);
        assert_eq!(se_index_first_values(lib, bf.as_ptr(), bf.len(), ptr::null(), 2, values.as_mut_ptr()), -1);
        se_shared_index_close(user); // the library still holds its peer
        let q = enc(msgpack, &json!({"terms": ftslib_query_syntax::terms("gamma"), "sources": "user"}));
        let r = se_search(lib, q.as_ptr(), q.len());
        assert_eq!(se_search_hit_count(r), 1);
        se_search_close(r);
        // a line regex over the library (Otzaria's line kind): candidates the
        // host's texts decide, every match marked, exact counts from the texts
        let q = enc(msgpack, &json!({"line_regex": "/^alpha[ ,]beta$/", "sources": "library"}));
        let r = se_search_stream(lib, q.as_ptr(), q.len(), ptr::null());
        assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_search_stream_pull(r, u64::MAX, -1), 1);
        assert_eq!(se_search_hit_count(r), 1);
        assert_eq!(se_search_count_needs_text(r), 1);
        let texts = ["alpha beta", "alpha  beta gamma"];
        let ptrs: Vec<*const u8> = texts.iter().map(|t| t.as_ptr()).collect();
        let lens: Vec<usize> = texts.iter().map(|t| t.len()).collect();
        let b = se_search_locate_batch(r, ptrs.as_ptr(), lens.as_ptr(), 2);
        let flat = std::slice::from_raw_parts(b.data, b.len).to_vec();
        se_buffer_free(b);
        // [1, score, distance, window words, start 0, end 10, flags, 1 mark, 0 window terms, (0, 10, term 0)], then [0]
        assert_eq!(flat, vec![1, 0, 0, u32::MAX, 0, 10, 0, 1, 0, 0, 10, 0, 0]);
        assert_eq!(take(msgpack, se_search_take_new_terms(r)), json!(["/^alpha[ ,]beta$/"]));
        // ABI 97: the search's matcher as bytes, opened with no index: the same rows and terms
        let mut size = 0usize;
        let saved = se_search_save_matcher(r, &mut size);
        assert!(!saved.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let h = se_highlighter_open(saved, size, 8, 0);
        assert!(!h.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert!(se_highlighter_open(saved, size - 1, 8, 0).is_null());
        assert_eq!(se_last_error_kind(), 8, "bytes cut short");
        assert!(se_highlighter_open(saved, size, 8, 2).is_null(), "an unknown match mode");
        se_bytes_free(saved, size);
        let (nexts, next_lens) = ([ptr::null::<u8>(); 2], [0usize; 2]);
        let b = se_highlighter_highlight(h, ptrs.as_ptr(), lens.as_ptr(), nexts.as_ptr(), next_lens.as_ptr(), 2);
        assert_eq!(std::slice::from_raw_parts(b.data, b.len), flat);
        se_buffer_free(b);
        assert_eq!(take(msgpack, se_highlighter_take_new_terms(h)), json!(["/^alpha[ ,]beta$/"]));
        assert_eq!(take(msgpack, se_highlighter_take_new_terms(h)), json!([]));
        se_highlighter_close(h);
        se_highlighter_close(ptr::null_mut());
        assert_eq!(take(msgpack, se_search_counts(r))["exact"], false);
        assert_eq!(se_search_count_batch(r, ptrs.as_ptr(), lens.as_ptr(), 1), 1);
        let counts = take(msgpack, se_search_counts(r));
        assert_eq!((&counts["total"], &counts["exact"]), (&json!(1), &json!(true)));
        se_search_close(r);
        // the same count, also saying which texts passed (the host locates only those)
        let r = se_search_stream(lib, q.as_ptr(), q.len(), ptr::null());
        assert_eq!(se_search_stream_pull(r, u64::MAX, -1), 1);
        let mut passing = [7u8; 1];
        assert_eq!(se_search_count_batch_passing(r, ptrs[1..].as_ptr(), lens[1..].as_ptr(), 1, passing.as_mut_ptr()), 0);
        assert_eq!(passing, [0]);
        assert_eq!(take(msgpack, se_search_counts(r))["total"], json!(0));
        se_search_close(r);
        let r = se_search_stream(lib, q.as_ptr(), q.len(), ptr::null());
        assert_eq!(se_search_stream_pull(r, u64::MAX, -1), 1);
        assert_eq!(se_search_count_batch_passing(r, ptrs.as_ptr(), lens.as_ptr(), 1, passing.as_mut_ptr()), 1);
        assert_eq!(passing, [1]);
        assert_eq!(se_search_count_batch_passing(r, ptrs.as_ptr(), lens.as_ptr(), 1, ptr::null_mut()), -1, "past the last hit");
        se_search_close(r);
        // find in texts with no index: the library search's words + flags on given texts
        let q = enc(msgpack, &json!({"terms": [{"text": "beta"}, {"text": "alpha"}], "max_word_distance": 1, "require_ordered": true}));
        let texts = ["alpha beta", "alpha x beta and alpha y y beta", "beta alpha"];
        let ptrs: Vec<*const u8> = texts.iter().map(|t| t.as_ptr()).collect();
        let lens: Vec<usize> = texts.iter().map(|t| t.len()).collect();
        let found = take(msgpack, se_find_in_texts(q.as_ptr(), q.len(), ptrs.as_ptr(), lens.as_ptr(), 3, ptr::null()));
        assert_eq!(found["matches"], json!([{"text": 1, "marks": [8, 4, 0, 17, 5, 1]}, {"text": 2, "marks": [0, 4, 0, 5, 5, 1]}]), "{found}");
        assert_eq!(found["terms"], json!(["beta", "alpha"]));
        let bad = enc(msgpack, &json!({"line_regex": "/a b$/"}));
        assert!(se_find_in_texts(bad.as_ptr(), bad.len(), ptrs.as_ptr(), lens.as_ptr(), 3, ptr::null()).is_null());
        se_index_close(lib);

        // a user regex plan, and the line matcher of a pattern that spans a space
        let q = "/al.ha/";
        let plan = take(msgpack, se_regex_plan(q.as_ptr(), q.len()));
        assert_eq!((&plan["kind"], plan["words"].as_array().map(Vec::len)), (&json!("word"), Some(1)));
        let q = "/a b/";
        assert_eq!(take(msgpack, se_regex_plan(q.as_ptr(), q.len()))["kind"], json!("words"));
        let q = "/a[ ,]b/";
        assert_eq!(take(msgpack, se_regex_plan(q.as_ptr(), q.len()))["kind"], json!("line"));
        let m = se_line_regex_open(q.as_ptr(), q.len());
        assert!(!m.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        // UTF-16 ranges into the source, markup included ("\u{1D400}" is two units)
        let text = "\u{1D400} <i>a</i> b, xa a  b";
        assert_eq!(take(msgpack, se_line_regex_find(m, text.as_ptr(), text.len())), json!([[6, 13], [18, 22]]));
        se_line_regex_free(m);
        // a word pattern of the plan as a whole-term matcher (case-insensitive)
        let w = plan["words"][0].as_str().unwrap().to_string();
        let t = se_term_regex_open(w.as_ptr(), w.len());
        assert!(!t.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        for (term, want) in [("ALPHA", 1), ("alxha", 1), ("alpha2", 0), ("xalpha", 0)] {
            assert_eq!(se_term_regex_is_match(t, term.as_ptr(), term.len()), want, "{term}");
        }
        se_term_regex_free(t);
        let bad = "(";
        assert!(se_term_regex_open(bad.as_ptr(), bad.len()).is_null());
        let word = "/alpha/";
        assert!(se_line_regex_open(word.as_ptr(), word.len()).is_null(), "a word pattern has no line matcher");
        scope_keys(msgpack, &base.join("scope").to_string_lossy());
    }
    let _ = std::fs::remove_dir_all(base);
}

/// ABI 44: a line's scope key is the host's value (`SE_LINE_HAS_SCOPE_KEY`,
/// single lines and batches), searched by the same-scope option and read back
/// with `se_index_scope_of` / `_scope_before` (as searches see the index) and
/// `se_writer_scope_of` / `_scope_before` (the last commit only).
unsafe fn scope_keys(msgpack: bool, dir: &str) {
    let schema: Value = serde_json::from_str(&seforim_engine::index::schema::sample_line_spec(true, false).to_json()).unwrap();
    let opts = enc(msgpack, &json!({"schema": schema}));
    let index = se_index_create(dir.as_ptr(), dir.len(), opts.as_ptr(), opts.len());
    assert!(!index.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
    let w = se_writer_open(index, 30_000_000, 1);
    let (alpha, beta) = ("alpha", "beta");
    // lines 1 + 2 share scope 50; lines 3 (no flag: the value is not read) and 4 are their own scope
    assert_eq!(se_writer_add_line(w, 1, 10, 1, 50, SE_LINE_HAS_SCOPE_KEY, alpha.as_ptr(), alpha.len()), 0);
    let rec = |id: u64, sort: u64, scope_key: u64, flags: u32, len: usize| SeLineRecord {
        line_id: id,
        position: sort,
        book_id: 1,
        scope_key,
        text_len: len as u64,
        flags,
        reserved: 0,
    };
    let texts = format!("{beta}{alpha}");
    let recs = [rec(2, 20, 50, SE_LINE_HAS_SCOPE_KEY, beta.len()), rec(3, 30, 50, SE_LINE_NO_CROSS, alpha.len())];
    assert_eq!(se_writer_add_lines(w, recs.as_ptr(), 2, texts.as_ptr(), texts.len()), 2);
    assert_eq!(se_writer_add(w, 4, 40, 1, beta.as_ptr(), beta.len()), 0);
    assert_eq!(se_writer_commit(w, ptr::null(), 0), 0);

    let mut out = u64::MAX;
    let mut of = |key: u64| -> (i32, u64) {
        out = u64::MAX;
        (se_index_scope_of(index, key, &mut out), out)
    };
    assert_eq!(of(1), (1, 50));
    assert_eq!(of(2), (1, 50));
    assert_eq!(of(3), (1, 3));
    assert_eq!(of(4), (1, 4));
    assert_eq!(of(9), (0, u64::MAX), "none: out untouched");
    let mut out = u64::MAX;
    let mut before = |group: u64, sort: u64| -> (i32, u64) {
        out = u64::MAX;
        (se_index_scope_before(index, group, sort, &mut out), out)
    };
    assert_eq!(before(1, 10), (0, u64::MAX));
    assert_eq!(before(1, 21), (1, 50));
    assert_eq!(before(1, 31), (1, 3));
    assert_eq!(before(1, 1000), (1, 4));
    assert_eq!(before(2, 1000), (0, u64::MAX));
    // null arguments: an error, with a message
    let mut out = 0u64;
    assert_eq!(se_index_scope_of(ptr::null(), 1, &mut out), -1);
    assert_eq!(se_index_scope_of(index, 1, ptr::null_mut()), -1);
    assert!(CStr::from_ptr(se_last_error()).to_str().unwrap().contains("null out"));
    assert_eq!(se_index_scope_before(ptr::null(), 1, 1, &mut out), -1);
    assert_eq!(se_index_scope_before(index, 1, 1, ptr::null_mut()), -1);
    assert_eq!(se_writer_scope_of(ptr::null(), 1, &mut out), -1);
    assert_eq!(se_writer_scope_of(w, 1, ptr::null_mut()), -1);
    assert_eq!(se_writer_scope_before(ptr::null(), 1, 1, &mut out), -1);
    assert_eq!(se_writer_scope_before(w, 1, 1, ptr::null_mut()), -1);

    // the same-scope search runs on the given keys: only scope 50 holds both words
    let q = enc(msgpack, &json!({"terms": ftslib_query_syntax::terms("alpha beta"), "same_section": true}));
    let r = se_search(index, q.as_ptr(), q.len());
    assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
    let n = se_search_hit_count(r);
    let mut hits = vec![0u64; n as usize * 3];
    se_search_copy_hits(r, 0, n, hits.as_mut_ptr());
    assert_eq!(hits.chunks(3).map(|c| c[1]).collect::<Vec<_>>(), vec![1, 2]);
    se_search_close(r);

    // queued lines: the writer's lookups and the index's read the last commit
    assert_eq!(se_writer_add_line(w, 5, 50, 1, 60, SE_LINE_HAS_SCOPE_KEY, alpha.as_ptr(), alpha.len()), 0);
    out = u64::MAX;
    assert_eq!((se_index_scope_of(index, 5, &mut out), out), (0, u64::MAX));
    assert_eq!((se_index_scope_before(index, 1, 1000, &mut out), out), (1, 4));
    out = u64::MAX;
    assert_eq!((se_writer_scope_of(w, 5, &mut out), out), (0, u64::MAX));
    assert_eq!((se_writer_scope_of(w, 2, &mut out), out), (1, 50));
    assert_eq!((se_writer_scope_before(w, 1, 1000, &mut out), out), (1, 4));
    assert_eq!(se_writer_commit(w, ptr::null(), 0), 0);
    assert_eq!((se_writer_scope_of(w, 5, &mut out), out), (1, 60));
    assert_eq!((se_writer_scope_before(w, 1, 1000, &mut out), out), (1, 60));
    se_writer_close(w);
    se_index_close(index);
}

/// The documents index (ABI 42) end to end in either wire format.
#[allow(dead_code)]
pub fn docs_round_trip(msgpack: bool) {
    if msgpack {
        assert_eq!(se_set_wire_format(SE_WIRE_MSGPACK), 0);
    }
    let dir = std::env::temp_dir().join(format!("se-docs-abi-{}-{msgpack}", std::process::id()));
    let dir_s = dir.to_str().unwrap().as_bytes();
    unsafe {
        let spec = enc(
            msgpack,
            &json!({"fields":[
                {"name":"id","type":"u64","indexed":true,"fast":true},
                {"name":"ord","type":"u64","fast":true},
                {"name":"path","type":"text","indexed":true,"fast":true,"stored":true},
                {"name":"words","type":"text","indexed":true,"positions":true}],
                "roles":{"key":"id","sort":"ord"}}),
        );
        let index = se_docs_create(dir_s.as_ptr(), dir_s.len(), spec.as_ptr(), spec.len());
        assert!(!index.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let bad = enc(msgpack, &json!({"fields":[]}));
        assert!(se_docs_create(dir_s.as_ptr(), dir_s.len(), bad.as_ptr(), bad.len()).is_null());
        assert!(!CStr::from_ptr(se_last_error()).to_bytes().is_empty());

        let writer = se_docs_writer_open(index, 20_000_000, 1);
        assert!(!writer.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let docs = enc(
            msgpack,
            &json!([
                {"id":2,"ord":20,"path":["c:\\b\\two.txt","alias"],"words":{"tokens":[{"text":"x"},{"text":"y","position":4},{"text":"x","position":6}]}},
                {"id":1,"ord":10,"path":"c:\\a\\one.pdf","words":{"tokens":[{"text":"y"}]}},
                {"id":3,"ord":30,"path":"d:\\three.txt"}
            ]),
        );
        assert_eq!(se_docs_writer_add(writer, docs.as_ptr(), docs.len()), 3);
        assert_eq!(se_docs_writer_commit(writer, b"p1".as_ptr(), 2), 0);
        assert_eq!(se_docs_writer_merge(writer), 0);

        let info = take(msgpack, se_docs_info(index));
        assert_eq!(info["num_docs"], 3);
        assert_eq!(info["payload"], "p1");
        assert_eq!(info["spec"]["roles"]["sort"], "ord");

        let query = enc(msgpack, &json!({"type":"wildcard","field":"path","pattern":"c:*"}));
        let request = enc(msgpack, &json!({"fast":["id","path"],"positions":[{"field":"words","value":"x"}],"scores":true,
            "presence":[{"field":"words","value":"x"},{"field":"words","value":"y"}],
            "flags":[{"type":"term","field":"words","value":"x"},{"type":"all"}]}));
        let m = se_docs_search(index, query.as_ptr(), query.len(), request.as_ptr(), request.len(), ptr::null());
        assert!(!m.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_docs_matches_count(m), 2);
        let mut addresses = [0u64; 2];
        assert_eq!(se_docs_matches_addresses(m, addresses.as_mut_ptr()), 2);
        let mut scores = [0f32; 2];
        assert_eq!(se_docs_matches_scores(m, scores.as_mut_ptr()), 2);
        let (mut values, mut bytes) = (0u64, 0u64);
        assert_eq!(se_docs_matches_column_size(m, 0, &mut values, &mut bytes), 0);
        assert_eq!((values, bytes), (2, 0));
        let (mut counts, mut ids) = ([0u32; 2], [0u64; 2]);
        assert_eq!(se_docs_matches_numbers(m, 0, counts.as_mut_ptr(), ids.as_mut_ptr()), 0);
        assert_eq!((counts, ids), ([1, 1], [1, 2]));
        assert_eq!(se_docs_matches_column_size(m, 1, &mut values, &mut bytes), 0);
        assert_eq!(values, 3);
        let (mut lengths, mut text) = ([0u32; 3], vec![0u8; bytes as usize]);
        assert_eq!(se_docs_matches_blobs(m, 1, counts.as_mut_ptr(), lengths.as_mut_ptr(), text.as_mut_ptr()), 0);
        assert_eq!(counts, [1, 2]);
        assert_eq!(&text[..lengths[0] as usize], b"c:\\a\\one.pdf");
        assert_eq!(se_docs_matches_numbers(m, 1, counts.as_mut_ptr(), ids.as_mut_ptr()), -1);
        assert_eq!(se_docs_matches_positions_size(m, 0), 2);
        let mut positions = [0u32; 2];
        assert_eq!(se_docs_matches_positions(m, 0, counts.as_mut_ptr(), positions.as_mut_ptr()), 0);
        assert_eq!((counts, positions), ([0, 2], [0, 6]));
        assert_eq!(se_docs_matches_presence_words(m), 1);
        let mut presence = [0u64; 2];
        assert_eq!(se_docs_matches_presence(m, presence.as_mut_ptr()), 0);
        assert_eq!(presence, [0b10, 0b11]);
        assert_eq!(se_docs_matches_flag_words(m), 1);
        let mut flags = [0u64; 2];
        assert_eq!(se_docs_matches_flags(m, flags.as_mut_ptr()), 0);
        assert_eq!(flags, [0b10, 0b11]);
        let doc = take(msgpack, se_docs_matches_document(index, m, addresses[1]));
        assert_eq!(doc, json!({"path":["c:\\b\\two.txt","alias"]}));
        se_docs_matches_free(m);

        let terms = take(msgpack, se_docs_terms(index, b"words".as_ptr(), 5, b"".as_ptr(), 0, 0));
        assert_eq!(terms, json!([["x", 1], ["y", 2]]));

        let delete = enc(msgpack, &json!({"type":"term","field":"id","value":2}));
        assert_eq!(se_docs_writer_delete(writer, delete.as_ptr(), delete.len()), 0);
        assert_eq!(se_docs_writer_rollback(writer), 0);
        assert_eq!(se_docs_writer_delete(writer, delete.as_ptr(), delete.len()), 0);
        assert_eq!(se_docs_writer_commit(writer, ptr::null(), 0), 0);
        se_docs_writer_close(writer);
        se_docs_close(index);

        let index = se_docs_open(dir_s.as_ptr(), dir_s.len());
        assert!(!index.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let all = enc(msgpack, &json!({"type":"all"}));
        let m = se_docs_search(index, all.as_ptr(), all.len(), ptr::null(), 0, ptr::null());
        assert_eq!(se_docs_matches_count(m), 2);
        assert_eq!(se_docs_matches_scores(m, scores.as_mut_ptr()), 0);
        se_docs_matches_free(m);
        se_docs_close(index);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// One index directory, several handles (ABI 70): read-only opens, changed / reload if
/// changed, the update lock and its owner, in either wire format (one process: the
/// cross-process cases are in multi_process.rs).
#[allow(dead_code)]
pub fn lock_round_trip(msgpack: bool) {
    if msgpack {
        assert_eq!(se_set_wire_format(SE_WIRE_MSGPACK), 0);
    }
    let base = std::env::temp_dir().join(format!("se_ffi_lock{}_{}", msgpack as u8, std::process::id()));
    let l = base.join("lib").to_string_lossy().into_owned();
    unsafe {
        // free before anything exists: owner null
        assert_eq!(take(msgpack, se_update_owner(l.as_ptr(), l.len())), Value::Null);
        let schema: Value = serde_json::from_str(&seforim_engine::index::schema::sample_line_spec(true, false).to_json()).unwrap();
        let opts = enc(msgpack, &json!({"schema": schema}));
        let lib = se_index_create(l.as_ptr(), l.len(), opts.as_ptr(), opts.len());
        assert!(!lib.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let ro = se_index_open_ex(l.as_ptr(), l.len(), SE_OPEN_READ_ONLY);
        assert!(!ro.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert!(se_index_open_ex(l.as_ptr(), l.len(), 8).is_null(), "unknown flag");
        assert_eq!(se_index_changed(ro), 0);
        assert!(se_writer_open(ro, 30_000_000, 1).is_null(), "a read-only open refuses a writer");

        // the explicit hold: owner visible, joined by this process's writer
        let owner = "ffi test";
        let hold = se_update_lock_take(l.as_ptr(), l.len(), owner.as_ptr(), owner.len());
        assert!(!hold.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let o = take(msgpack, se_update_owner(l.as_ptr(), l.len()));
        assert_eq!(o["host"], owner);
        assert_eq!(o["phase"], "writing");
        assert_eq!(o["here"], true);
        assert_eq!(o["pid"], std::process::id());
        let w = se_writer_open(lib, 30_000_000, 1);
        assert!(!w.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let text = "alpha";
        assert_eq!(se_writer_add(w, 1, 0, 1, text.as_ptr(), text.len()), 0);
        assert_eq!(se_writer_commit(w, ptr::null(), 0), 0);
        se_writer_close(w);
        se_update_lock_free(hold);
        se_update_lock_free(ptr::null_mut());
        assert_eq!(take(msgpack, se_update_owner(l.as_ptr(), l.len())), Value::Null);

        // the other handle follows the commit
        assert_eq!(se_index_num_lines(ro), 0);
        assert_eq!(se_index_changed(ro), 1);
        assert_eq!(se_index_reload_if_changed(ro), 1);
        assert_eq!(se_index_reload_if_changed(ro), 0);
        assert_eq!(se_index_num_lines(ro), 1);
        assert_eq!(se_index_changed(ptr::null()), -1);
        assert_eq!(se_index_reload_if_changed(ptr::null()), -1);
        se_index_close(ro);
        se_index_close(lib);

        // documents: the same calls
        let d = base.join("docs").to_string_lossy().into_owned();
        let spec = enc(
            msgpack,
            &json!({"fields":[{"name":"id","type":"u64","indexed":true,"fast":true},
                              {"name":"words","type":"text","indexed":true}], "roles":{"key":"id"}}),
        );
        let docs = se_docs_create(d.as_ptr(), d.len(), spec.as_ptr(), spec.len());
        assert!(!docs.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let dro = se_docs_open_ex(d.as_ptr(), d.len(), SE_OPEN_READ_ONLY);
        assert!(!dro.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert!(se_docs_writer_open(dro, 20_000_000, 1).is_null(), "a read-only open refuses a writer");
        assert_eq!(se_docs_changed(dro), 0);
        let dw = se_docs_writer_open(docs, 20_000_000, 1);
        assert!(!dw.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let rows = enc(msgpack, &json!([{"id": 1, "words": "alpha"}]));
        assert!(se_docs_writer_add(dw, rows.as_ptr(), rows.len()) >= 0, "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_docs_writer_commit(dw, ptr::null(), 0), 0);
        se_docs_writer_close(dw);
        assert_eq!(se_docs_changed(dro), 1);
        assert_eq!(se_docs_reload_if_changed(dro), 1);
        assert_eq!(se_docs_reload_if_changed(dro), 0);
        se_docs_close(dro);
        se_docs_close(docs);

        // a shareable index opens read-only too
        let s = base.join("shared").to_string_lossy().into_owned();
        let sh = se_shared_index_create(s.as_ptr(), s.len(), opts.as_ptr(), opts.len());
        assert!(!sh.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        se_shared_index_close(sh);
        let sro = se_shared_index_open_ex(s.as_ptr(), s.len(), SE_OPEN_READ_ONLY);
        assert!(!sro.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert!(se_writer_open(se_shared_index_handle(sro), 30_000_000, 1).is_null());
        se_shared_index_close(sro);
    }
    let _ = std::fs::remove_dir_all(base);
}

/// The index lifecycle calls (ABI 83): the no-merge open, the close that waits for the
/// merges, the index format number.
#[allow(dead_code)]
pub fn lifecycle_round_trip(msgpack: bool) {
    if msgpack {
        assert_eq!(se_set_wire_format(SE_WIRE_MSGPACK), 0);
    }
    let base = std::env::temp_dir().join(format!("se_ffi_life{}_{}", msgpack as u8, std::process::id()));
    let l = base.join("lib").to_string_lossy().into_owned();
    unsafe {
        let schema: Value = serde_json::from_str(&seforim_engine::index::schema::sample_line_spec(true, false).to_json()).unwrap();
        let opts = enc(msgpack, &json!({"schema": schema}));
        let lib = se_index_create(l.as_ptr(), l.len(), opts.as_ptr(), opts.len());
        assert!(!lib.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        // ten commits with tantivy's merges; the close waits for them
        let w = se_writer_open(lib, 30_000_000, 1);
        assert!(!w.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        for i in 0..10u64 {
            let text = "alpha";
            assert_eq!(se_writer_add(w, i, i, 1, text.as_ptr(), text.len()), 0);
            assert_eq!(se_writer_commit(w, ptr::null(), 0), 0);
        }
        assert_eq!(se_writer_close_wait(w), 0, "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_writer_close_wait(ptr::null_mut()), 0);
        se_index_close(lib);

        // the no-merge open: a writer that keeps every commit's segment
        let nm = se_index_open_ex(l.as_ptr(), l.len(), SE_OPEN_NO_MERGE);
        assert!(!nm.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let w = se_writer_open(nm, 30_000_000, 1);
        assert!(!w.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        for i in 10..20u64 {
            let text = "beta";
            assert_eq!(se_writer_add(w, i, i, 1, text.as_ptr(), text.len()), 0);
            assert_eq!(se_writer_commit(w, ptr::null(), 0), 0);
        }
        assert_eq!(se_writer_close_wait(w), 0, "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_index_num_lines(nm), 20);
        assert_eq!(se_index_background_merge_state(nm), 0);
        se_index_close(nm);
        let both = se_index_open_ex(l.as_ptr(), l.len(), SE_OPEN_NO_MERGE | SE_OPEN_READ_ONLY);
        assert!(!both.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        se_index_close(both);
        let sh = se_shared_index_open_ex(l.as_ptr(), l.len(), SE_OPEN_NO_MERGE);
        assert!(!sh.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        se_shared_index_close(sh);
        let warm = se_index_open_ex(l.as_ptr(), l.len(), SE_OPEN_NO_MERGE | SE_OPEN_WARM);
        assert!(!warm.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_index_background_merge_state(warm), 0);
        se_index_close(warm);
        assert!(se_index_open_ex(l.as_ptr(), l.len(), 8).is_null(), "unknown flag");
        assert!(se_docs_open_ex(l.as_ptr(), l.len(), SE_OPEN_NO_MERGE).is_null(), "line indexes only");

        assert_eq!(se_index_format(), seforim_engine::INDEX_FORMAT);
    }
    let _ = std::fs::remove_dir_all(base);
}
