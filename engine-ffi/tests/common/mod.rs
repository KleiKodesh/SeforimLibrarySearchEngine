//! One C ABI round trip (user index, documents, search, counts, info, terms, line
//! sources / texts / hashes, a helper) in either wire format (ABI 39). Each format
//! runs in its own test binary: the wire format is process-wide.

use std::ffi::{c_char, CStr};
use std::ptr;

use seforim_search_native::*;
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
        let schema: Value = serde_json::from_str(&seforim_engine::schema::sample_line_spec(true, false).to_json()).unwrap();
        let opts = enc(msgpack, &json!({"schema": schema}));
        let lib = se_index_create(l.as_ptr(), l.len(), opts.as_ptr(), opts.len());
        assert!(!lib.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let bad = enc(msgpack, &json!({"positions": true, "nope": 1}));
        assert!(se_index_create(l.as_ptr(), l.len(), bad.as_ptr(), bad.len()).is_null());
        let w = se_writer_open(lib, 30_000_000, 1);
        let text = "alpha beta";
        assert_eq!(se_writer_add(w, 1, 0, 1, text.as_ptr(), text.len()), 0);
        // ABI 41: searchable before the commit, and nothing committed by it
        assert_eq!(se_index_num_lines(lib), 0);
        assert_eq!(se_writer_refresh(w), 0, "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_index_num_lines(lib), 1);
        assert_eq!(take(msgpack, se_index_info(lib))["payload"], Value::Null);
        assert_eq!(se_writer_refresh(ptr::null_mut()), -1);
        let payload = "done=1";
        assert_eq!(se_writer_commit(w, payload.as_ptr(), payload.len()), 0);
        se_writer_close(w);
        let info = take(msgpack, se_index_info(lib));
        assert_eq!(info["payload"], "done=1");
        assert_eq!(info["num_lines"], 1);
        assert_eq!(info["positions"], true);

        let user = se_user_index_create(u.as_ptr(), u.len(), opts.as_ptr(), opts.len());
        assert!(!user.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        let uh = se_user_index_handle(user);
        let w = se_writer_open(uh, 30_000_000, 1);
        let doc = enc(msgpack, &json!({"path": "c:\\a.pdf", "stamp": "h1", "lines": [{"text": "gamma", "locator": 1}, {"text": "alpha", "locator": 2}]}));
        let book = se_writer_put_document(w, doc.as_ptr(), doc.len());
        assert!(book as u64 >= se_user_id_base(), "{:?}", CStr::from_ptr(se_last_error()));
        let line = |n: u64| ((book as u64 - se_user_id_base()) << 22) + se_user_id_base() + n;
        let doc2 = enc(msgpack, &json!({"path": "c:/b.pdf", "lines": [{"text": "delta", "locator": 1}]}));
        assert!(se_writer_put_document(w, doc2.as_ptr(), doc2.len()) >= 0);
        let keys = enc(msgpack, &json!(["c:/b.pdf", "c:/none"]));
        assert_eq!(se_writer_delete_documents(w, keys.as_ptr(), keys.len()), 1);
        assert_eq!(se_writer_commit(w, ptr::null(), 0), 0);
        se_writer_close(w);
        assert_eq!(se_index_attach_user(lib, user), 0);
        se_user_index_close(user);

        let docs = take(msgpack, se_index_documents(lib));
        assert_eq!(docs, json!([{"path": "c:/a.pdf", "stamp": "h1", "book_id": book, "lines": 2, "stored": true}]));

        for (sources, want, prefix) in [
            ("all", vec![1, line(1)], Value::Null),
            ("user", vec![line(1)], Value::Null),
            ("library", vec![1], Value::Null),
            ("all", vec![line(1)], json!(["c:/"])),
            ("all", vec![], json!(["c:/b"])),
        ] {
            let q = enc(msgpack, &json!({"query": "alpha", "sources": sources, "path_prefixes": prefix}));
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
        }

        // the low-level request form (no "query"), integer word keys as the C# writer sends them
        let req = enc(msgpack, &json!({"groups": [{"kind": "word", "word": "beta", "options": {}}], "max_word_distance": null}));
        let r = se_search(lib, req.as_ptr(), req.len());
        assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_search_hit_count(r), 1);
        se_search_close(r);
        let mut words = std::collections::BTreeMap::new();
        words.insert(0u32, json!({"alternatives": ["gamma"]}));
        #[derive(serde::Serialize)]
        struct Opts {
            query: &'static str,
            words: std::collections::BTreeMap<u32, Value>,
        }
        let req = enc(msgpack, &Opts { query: "zzz", words });
        let r = se_search(lib, req.as_ptr(), req.len());
        assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
        assert_eq!(se_search_hit_count(r), 1, "integer word key read");
        se_search_close(r);

        let ids = [line(1), 1];
        assert_eq!(
            take(msgpack, se_index_line_sources(lib, ids.as_ptr(), 2)),
            json!([{"path": "c:/a.pdf", "locator": 2, "line": 1, "stored": true}, null])
        );
        assert_eq!(take(msgpack, se_index_line_texts(lib, ids.as_ptr(), 2)), json!(["alpha", null]));
        assert!(take(msgpack, se_index_line_hashes(lib, ids.as_ptr(), 2)).is_array());
        se_index_close(lib);

        // a helper request and result
        let h = enc(msgpack, &json!({"op": "split_query_words", "query": "a b"}));
        let words = take(msgpack, se_text_helper(h.as_ptr(), h.len()));
        assert_eq!(words, json!(["a", "b"]));
    }
    let _ = std::fs::remove_dir_all(base);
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
        let request = enc(msgpack, &json!({"fast":["id","path"],"positions":[{"field":"words","value":"x"}],"scores":true}));
        let m = se_docs_search(index, query.as_ptr(), query.len(), request.as_ptr(), request.len());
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
        let m = se_docs_search(index, all.as_ptr(), all.len(), ptr::null(), 0);
        assert_eq!(se_docs_matches_count(m), 2);
        assert_eq!(se_docs_matches_scores(m, scores.as_mut_ptr()), 0);
        se_docs_matches_free(m);
        se_docs_close(index);
    }
    let _ = std::fs::remove_dir_all(&dir);
}
