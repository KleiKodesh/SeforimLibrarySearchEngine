//! The simple C ABI (ABI 74, `api.rs`) driven through its exports, and the same
//! searches through the old exports on the same index (hits, counts, windows,
//! locate output must be identical).

use std::ffi::CStr;

use seforim_search_native::api::*;
use seforim_search_native::*;
use serde_json::{json, Value};

/// The wire format of this round (process-wide; one test function in this binary).
static MSGPACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn mp() -> bool {
    MSGPACK.load(std::sync::atomic::Ordering::SeqCst)
}

/// A request in the round's wire format.
fn enc(v: &Value) -> Vec<u8> {
    if mp() {
        rmp_serde::to_vec_named(v).unwrap()
    } else {
        serde_json::to_vec(v).unwrap()
    }
}

/// A reply in the round's wire format.
fn dec(b: &[u8]) -> Value {
    if mp() {
        assert!(!matches!(b.first(), Some(b'{' | b'[')), "not MessagePack");
        rmp_serde::from_slice(b).unwrap()
    } else {
        serde_json::from_slice(b).unwrap()
    }
}

unsafe fn bytes(b: SeBytes) -> Vec<u8> {
    let v = if b.ptr.is_null() {
        Vec::new()
    } else {
        std::slice::from_raw_parts(b.ptr, b.len).to_vec()
    };
    se_free(b);
    v
}

unsafe fn error() -> Value {
    let mut b = SeBytes {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    assert_eq!(se_error(&mut b), 0);
    dec(&bytes(b))
}

fn ok(r: i32) {
    assert_eq!(r, 0, "{}", unsafe { error() });
}

unsafe fn call_raw(h: u64, req: Value) -> Vec<u8> {
    let r = enc(&req);
    let mut b = SeBytes {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    ok(se_call(h, r.as_ptr(), r.len(), &mut b));
    bytes(b)
}
unsafe fn call(h: u64, req: Value) -> Value {
    dec(&call_raw(h, req))
}
unsafe fn scall_raw(s: u64, req: Value) -> Vec<u8> {
    let r = enc(&req);
    let mut b = SeBytes {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    ok(se_session_call(s, r.as_ptr(), r.len(), &mut b));
    bytes(b)
}
unsafe fn wop(w: u64, req: Value) -> Value {
    let r = enc(&req);
    let mut b = SeBytes {
        ptr: std::ptr::null_mut(),
        len: 0,
    };
    ok(se_writer_op(w, r.as_ptr(), r.len(), &mut b));
    dec(&bytes(b))
}

/// A decoded hit batch.
#[derive(Debug, Default)]
struct Batch {
    flags: u16,
    first: u64,
    positions: Vec<u64>,
    lines: Vec<u64>,
    books: Vec<u64>,
    windows: Vec<[u32; 3]>,
    json: Option<Value>,
}

fn decode(b: &[u8]) -> Batch {
    let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    assert_eq!(u32_at(0), SE_BATCH_MAGIC);
    let header = u16::from_le_bytes(b[4..6].try_into().unwrap()) as usize;
    assert_eq!(header, SE_BATCH_HEADER);
    let flags = u16::from_le_bytes(b[6..8].try_into().unwrap());
    let n = u32_at(8) as usize;
    let mask = u32_at(12);
    let json_len = u32_at(40) as usize;
    let mut at = header;
    let mut out = Batch {
        flags,
        first: u64_at(16),
        ..Default::default()
    };
    let pad = |x: usize| (x + 7) / 8 * 8;
    for bit in [SE_HIT_POSITION, SE_HIT_LINE, SE_HIT_BOOK, SE_HIT_NEXT_LINE] {
        if mask & bit != 0 {
            let v: Vec<u64> = (0..n).map(|i| u64_at(at + i * 8)).collect();
            at += n * 8;
            match bit {
                SE_HIT_POSITION => out.positions = v,
                SE_HIT_LINE => out.lines = v,
                SE_HIT_BOOK => out.books = v,
                _ => {}
            }
        }
    }
    if mask & SE_HIT_SCORE != 0 {
        at += pad(n * 4);
    }
    if mask & SE_HIT_WINDOW != 0 {
        out.windows = (0..n)
            .map(|i| {
                [
                    u32_at(at + i * 12),
                    u32_at(at + i * 12 + 4),
                    u32_at(at + i * 12 + 8),
                ]
            })
            .collect();
        at += pad(n * 12);
    }
    assert_eq!(at + json_len, b.len());
    if json_len > 0 {
        out.json = Some(dec(&b[at..]));
    }
    out
}

fn words() -> [&'static str; 6] {
    ["alpha", "beta", "gamma", "delta", "omega", "zeta"]
}

/// Builds a small index through the simple ABI: JSON and packed lines.
unsafe fn build(dir: &str) -> u64 {
    let schema: Value =
        serde_json::from_str(&seforim_engine::schema::sample_line_spec(true, false).to_json())
            .unwrap();
    let opts = enc(&json!({"create": true, "schema": schema}));
    let mut h = 0u64;
    ok(se_open(
        dir.as_ptr(),
        dir.len(),
        opts.as_ptr(),
        opts.len(),
        &mut h,
    ));
    let wopts = enc(&json!({"heap_bytes": 30000000, "threads": 1}));
    let mut w = 0u64;
    ok(se_writer_new(h, wopts.as_ptr(), wopts.len(), &mut w));
    let w6 = words();
    // 40 lines as JSON, 40 packed
    let mut json_lines = Vec::new();
    for i in 0..40u64 {
        let text = format!(
            "{} {} {}",
            w6[(i % 6) as usize],
            w6[((i + 1) % 6) as usize],
            w6[((i * 7) % 6) as usize]
        );
        json_lines
            .push(json!({"line_id": i + 1, "position": i, "book_id": 1 + i / 10, "text": text}));
    }
    let j = enc(&Value::Array(json_lines));
    ok(se_writer_feed(w, SE_FEED_LINES, j.as_ptr(), j.len()));
    let mut packed = Vec::new();
    let mut texts = Vec::new();
    packed.extend_from_slice(&40u64.to_le_bytes());
    for i in 40..80u64 {
        let text = format!(
            "{} {} beta",
            w6[(i % 6) as usize],
            w6[((i * 5) % 6) as usize]
        );
        for v in [i + 1, i, 1 + i / 10, 0, text.len() as u64] {
            packed.extend_from_slice(&v.to_le_bytes());
        }
        packed.extend_from_slice(&0u32.to_le_bytes());
        packed.extend_from_slice(&0u32.to_le_bytes());
        texts.extend_from_slice(text.as_bytes());
    }
    packed.extend_from_slice(&texts);
    ok(se_writer_feed(
        w,
        SE_FEED_LINES_PACKED,
        packed.as_ptr(),
        packed.len(),
    ));
    assert_eq!(
        wop(w, json!({"op": "scope_of", "key": 1}))["value"],
        Value::Null
    ); // not committed yet
    let c = enc(&json!({"payload": "p1"}));
    ok(se_writer_save(
        w,
        SE_SAVE_COMMIT,
        c.as_ptr(),
        c.len(),
        0,
        std::ptr::null_mut(),
    ));
    ok(se_writer_save(
        w,
        SE_SAVE_MERGE_AND_CLOSE,
        std::ptr::null(),
        0,
        0,
        std::ptr::null_mut(),
    ));
    assert_eq!(se_close(w), -1, "a closing save consumes the writer");
    h
}

unsafe fn open_search(h: u64, req: Value, cancel: u64) -> u64 {
    let r = enc(&req);
    let mut s = 0u64;
    ok(se_search_open(h, r.as_ptr(), r.len(), cancel, &mut s));
    s
}

/// The same requests through JSON and through MessagePack give identical
/// results (one test: the wire format is process-wide).
#[test]
fn simple_abi_json_and_msgpack() {
    let json_round = (lines_round(), docs_round());
    unsafe { raw_rows_and_background() };
    assert_eq!(se_set_wire_format(SE_WIRE_MSGPACK), 0);
    MSGPACK.store(true, std::sync::atomic::Ordering::SeqCst);
    let msgpack_round = (lines_round(), docs_round());
    unsafe { raw_rows_and_background() };
    assert_eq!(se_set_wire_format(SE_WIRE_JSON), 0);
    assert_eq!(json_round, msgpack_round);
}

fn lines_round() -> Value {
    let base = std::env::temp_dir().join(format!("se_simple_abi_{}_{}", std::process::id(), mp()));
    let digest;
    let dir = base.join("lib").to_string_lossy().into_owned();
    unsafe {
        let mut b = SeBytes {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        ok(se_about(&mut b));
        let about: Value = dec(&bytes(b));
        assert_eq!(about["abi"], SE_ABI_VERSION);

        let h = build(&dir);
        let info = call(h, json!({"op": "info"}));
        assert_eq!(info["num_lines"], 80);
        assert_eq!(info["payload"], "p1");
        assert_eq!(call(h, json!({"op": "num_lines"}))["num_lines"], 80);
        assert_eq!(
            call(0, json!({"op": "exists", "path": dir}))["exists"],
            true
        );
        assert_eq!(
            call(0, json!({"op": "user_id_base"}))["value"],
            se_user_id_base()
        );
        assert!(call(h, json!({"op": "order_stamp"}))["stamp"]
            .as_str()
            .is_some());
        assert_eq!(call(h, json!({"op": "scope_of", "key": 3}))["value"], 3);
        let fm = call(h, json!({"op": "fm_status"}));
        assert!(fm["has"].is_boolean());
        let st = call(h, json!({"op": "merge_state"}));
        assert_eq!(st["running"], false);
        // a stateless binary op
        let found = call_raw(
            0,
            json!({"op": "find_all_matches", "text": "alpha beta alpha", "words": ["alpha"], "flags": 0}),
        );
        assert_eq!(found.len(), 2 * 3 * 4);
        let q = call(0, json!({"op": "reduce_paired_readings", "query": "a b"}));
        assert!(q["query"].is_string());

        // ---- search: simple ABI vs the old exports on the same index
        let search = json!({"terms": [{"text": "beta"}], "word_windows": true});
        let s = open_search(
            h,
            json!({"search": search, "fields": 39, "first_page": 7}),
            0,
        );
        let mut got = Batch::default();
        let mut last_counts = None;
        loop {
            let mut b = SeBytes {
                ptr: std::ptr::null_mut(),
                len: 0,
            };
            ok(se_next(s, 7, &mut b));
            let batch = decode(&bytes(b));
            assert_eq!(batch.first as usize, got.lines.len());
            assert!(batch.lines.len() <= 7);
            if batch.flags & SE_BATCH_COUNTS_CHANGED != 0 {
                last_counts = batch.json.clone();
            }
            got.positions.extend(batch.positions);
            got.lines.extend(batch.lines);
            got.books.extend(batch.books);
            got.windows.extend(batch.windows);
            if batch.flags & SE_BATCH_DONE != 0 {
                break;
            }
        }
        let mut b = SeBytes {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        ok(se_session_info(s, &mut b));
        let mut si: Value = dec(&bytes(b));
        assert_eq!(si["complete"], true);
        assert_eq!(si["counts"]["exact"], true);
        assert_eq!(
            si["counts"]["total"].as_u64().unwrap() as usize,
            got.lines.len()
        );
        assert_eq!(last_counts.unwrap(), si["counts"]);
        assert!(!got.lines.is_empty());

        let texts = vec!["alpha beta gamma".to_string(), "zeta beta".to_string()];
        let newb = scall_raw(s, json!({"op": "locate", "texts": texts}));
        // the old exports on the same index (JSON round)
        if !mp() {
            let ix = &*handles::line_index(h).unwrap() as *const seforim_engine::LineIndex;
            let req = serde_json::to_vec(&search).unwrap();
            let old = se_search(ix, req.as_ptr(), req.len());
            assert!(!old.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
            let n = se_search_hit_count(old) as usize;
            assert_eq!(n, got.lines.len());
            let mut hits = vec![0u64; n * 3];
            se_search_copy_hits(old, 0, n as u64, hits.as_mut_ptr());
            for i in 0..n {
                assert_eq!(
                    (hits[i * 3], hits[i * 3 + 1], hits[i * 3 + 2]),
                    (got.positions[i], got.lines[i], got.books[i])
                );
            }
            let mut w = vec![0u32; n * 3];
            assert_eq!(
                se_search_copy_windows(old, 0, n as u64, w.as_mut_ptr()) as usize,
                n
            );
            let ow: Vec<[u32; 3]> = w.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
            assert_eq!(ow, got.windows);
            let oc: Value =
                serde_json::from_str(CStr::from_ptr(se_search_counts(old)).to_str().unwrap())
                    .unwrap();
            assert_eq!(oc["total"], si["counts"]["total"]);
            assert_eq!(oc["books"], si["counts"]["books"]);
            // locate: same output both ways
            let ptrs: Vec<*const u8> = texts.iter().map(|t| t.as_ptr()).collect();
            let lens: Vec<usize> = texts.iter().map(|t| t.len()).collect();
            let ob = se_search_locate_batch(old, ptrs.as_ptr(), lens.as_ptr(), 2);
            let oldb: Vec<u8> = std::slice::from_raw_parts(ob.data, ob.len)
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect();
            se_buffer_free(ob);
            assert_eq!(newb, oldb);
            se_search_close(old);
        }
        // page (random access) = the streamed hits
        let page = decode(&scall_raw(
            s,
            json!({"op": "page", "offset": 2, "count": 3}),
        ));
        assert_eq!(page.lines, got.lines[2..5].to_vec());
        let gt: Value = dec(&scall_raw(s, json!({"op": "group_terms"})));
        assert_eq!(gt, si["group_terms"]);
        ok(se_close(s));
        si["info"]["order_stamp"] = json!("(per index)");
        digest = json!({"info": info, "positions": got.positions, "lines": got.lines, "books": got.books,
            "windows": got.windows, "session": si, "locate": newb, "found": found, "query": q});

        // ---- cancel: a cancelled token stops the search
        let mut c = 0u64;
        ok(se_cancel_new(&mut c));
        ok(se_cancel(c));
        let r = enc(&json!({"search": {"terms": [{"text": "beta"}]}}));
        let mut s2 = 0u64;
        assert_eq!(se_search_open(h, r.as_ptr(), r.len(), c, &mut s2), -1);
        let e = error();
        assert_eq!(e["cancelled"], true);
        assert_eq!(e["code"], 2);
        ok(se_cancel_free(c));

        // ---- cancel never waits on a lock: another thread holds the session (as a
        // running se_next would) while se_cancel runs here; the search then ends with 2
        let mut c3 = 0u64;
        ok(se_cancel_new(&mut c3));
        let s3 = open_search(
            h,
            json!({"search": {"terms": [{"text": "beta"}]}, "first_page": 1}),
            c3,
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _busy = handles::lock::<Session>(s3, &[KIND_SESSION]).unwrap();
            tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(400));
        });
        rx.recv().unwrap();
        let t0 = std::time::Instant::now();
        let canceller = std::thread::spawn(move || se_cancel(c3));
        assert_eq!(canceller.join().unwrap(), 0);
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(100),
            "se_cancel waited {:?}",
            t0.elapsed()
        );
        holder.join().unwrap();
        let mut b = SeBytes {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        assert_eq!(se_next(s3, 1_000_000, &mut b), -1);
        assert_eq!(error()["code"], 2);
        ok(se_close(s3));
        ok(se_cancel_free(c3));

        // ---- errors
        assert_eq!(se_close(999_999), -1);
        assert!(error()["message"]
            .as_str()
            .unwrap()
            .contains("invalid handle"));
        let bad = enc(&json!({"op": "nope"}));
        let mut b = SeBytes {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        assert_eq!(se_call(h, bad.as_ptr(), bad.len(), &mut b), -1);
        assert!(error()["message"].as_str().unwrap().contains("nope"));
        let junk = b"{not json";
        assert_eq!(se_call(h, junk.as_ptr(), junk.len(), &mut b), -1);
        assert_eq!(error()["code"], 1);
        let missing = base.join("missing").to_string_lossy().into_owned();
        let mut h2 = 0u64;
        assert_eq!(
            se_open(
                missing.as_ptr(),
                missing.len(),
                std::ptr::null(),
                0,
                &mut h2
            ),
            -1
        );
        assert!(!error()["message"].as_str().unwrap().is_empty());
        // a session op on an index handle
        assert_eq!(se_next(h, 1, &mut b), -1);

        ok(se_close(h));
    }
    let _ = std::fs::remove_dir_all(&base);
    digest
}

fn docs_round() -> Value {
    let dir = std::env::temp_dir().join(format!("se_simple_docs_{}_{}", std::process::id(), mp()));
    let digest;
    let d = dir.to_string_lossy().into_owned();
    unsafe {
        let spec = json!({"fields":[
            {"name":"id","type":"u64","indexed":true,"fast":true},
            {"name":"ord","type":"u64","fast":true},
            {"name":"path","type":"text","indexed":true,"fast":true,"stored":true}],
            "roles":{"key":"id","sort":"ord"}});
        let opts = enc(&json!({"kind": "documents", "create": true, "schema": spec}));
        let mut h = 0u64;
        ok(se_open(
            d.as_ptr(),
            d.len(),
            opts.as_ptr(),
            opts.len(),
            &mut h,
        ));
        let mut w = 0u64;
        ok(se_writer_new(h, std::ptr::null(), 0, &mut w));
        let docs = enc(
            &json!([{"id":2,"ord":20,"path":"c:\\b"},{"id":1,"ord":10,"path":"c:\\a"},{"id":3,"ord":30,"path":"d:\\c"}]),
        );
        ok(se_writer_feed(w, SE_FEED_DOCS, docs.as_ptr(), docs.len()));
        let c = enc(&json!({"payload": "x"}));
        ok(se_writer_save(
            w,
            SE_SAVE_COMMIT,
            c.as_ptr(),
            c.len(),
            0,
            std::ptr::null_mut(),
        ));
        wop(w, json!({"op": "merge"}));
        ok(se_close(w));
        let call_info_docs = call(h, json!({"op": "info"}));
        assert_eq!(call_info_docs["num_docs"], 3);
        let m = call(
            h,
            json!({"op": "search", "query": {"type":"wildcard","field":"path","pattern":"c:*"}, "request": {"fast": ["id", "path"]}}),
        );
        assert_eq!(m["count"], 2);
        let mh = m["handle"].as_u64().unwrap();
        assert_eq!(call_raw(mh, json!({"op": "addresses"})).len(), 16);
        let nums = call_raw(mh, json!({"op": "numbers", "column": 0}));
        assert_eq!(nums.len(), 2 * 4 + 2 * 8);
        let ids: Vec<u64> = nums[8..]
            .chunks(8)
            .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
            .collect();
        assert_eq!(ids, vec![1, 2]);
        let blobs = call_raw(mh, json!({"op": "blobs", "column": 1}));
        assert!(blobs.len() > 16);
        let doc = call(mh, json!({"op": "document", "address": 0}));
        ok(se_close(mh));
        ok(se_close(h));
        digest = json!({"ids": ids, "blobs": blobs, "doc": doc, "info": call_info_docs});
    }
    let _ = std::fs::remove_dir_all(&dir);
    digest
}

/// Non-UTF-8 rows (raw content as stored) reach `book_content_fingerprint` as
/// bytes (JSON base64, MessagePack bin) and give the old export's value; text
/// rows still work; `thread_background` pairs.
unsafe fn raw_rows_and_background() {
    let rows: [&[u8]; 3] = [b"abc \xff\xfe def", b"\xc3\x28 x", b"plain"];
    let lens: Vec<u64> = rows.iter().map(|r| r.len() as u64).collect();
    let flat: Vec<u8> = rows.concat();
    let mut old = 0u64;
    assert_eq!(
        se_book_content_fingerprint(
            flat.as_ptr(),
            lens.as_ptr(),
            rows.len(),
            std::ptr::null(),
            0,
            &mut old
        ),
        1
    );
    let got = if mp() {
        // {"op": "book_content_fingerprint", "rows": [bin, bin, bin]} by hand.
        let mut r = vec![0x82, 0xa2, b'o', b'p', 0xb8];
        r.extend_from_slice(b"book_content_fingerprint");
        r.extend_from_slice(&[0xa4, b'r', b'o', b'w', b's', 0x93]);
        for row in rows {
            r.extend_from_slice(&[0xc4, row.len() as u8]);
            r.extend_from_slice(row);
        }
        let mut b = SeBytes {
            ptr: std::ptr::null_mut(),
            len: 0,
        };
        ok(se_call(0, r.as_ptr(), r.len(), &mut b));
        dec(&bytes(b))
    } else {
        let b64: Vec<Value> = rows.iter().map(|r| json!({ "base64": b64(r) })).collect();
        call(0, json!({"op": "book_content_fingerprint", "rows": b64}))
    };
    assert_eq!(got["fingerprint"].as_u64(), Some(old));
    // Text rows = their UTF-8 bytes.
    let text = ["one", "two"];
    let (tl, tf): (Vec<u64>, Vec<u8>) = (
        text.iter().map(|t| t.len() as u64).collect(),
        text.concat().into_bytes(),
    );
    let mut old_t = 0u64;
    assert_eq!(
        se_book_content_fingerprint(tf.as_ptr(), tl.as_ptr(), 2, std::ptr::null(), 0, &mut old_t),
        1
    );
    let got = call(0, json!({"op": "book_content_fingerprint", "rows": text}));
    assert_eq!(got["fingerprint"].as_u64(), Some(old_t));
    call_raw(0, json!({"op": "thread_background", "on": true}));
    call_raw(0, json!({"op": "thread_background", "on": false}));
}

fn b64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |a, (i, &x)| a | (x as u32) << (16 - 8 * i));
        for i in 0..=c.len() {
            s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    while s.len() % 4 != 0 {
        s.push('=');
    }
    s
}
