//! The simple semantic C ABI (se_sem_open / se_sem_call / se_sem_embed, closed by se_close, freed
//! by se_free) against the old exports it shares its code with, in either wire format.

use std::ffi::{c_char, CStr};
use std::ptr;

use seforim_engine::LineIndex;
use seforim_search_native::api::*;
use seforim_search_native::*;
use serde_json::{json, Value};

struct W {
    mp: bool,
}

impl W {
    fn enc(&self, v: &Value) -> Vec<u8> {
        if self.mp {
            rmp_serde::to_vec_named(v).unwrap()
        } else {
            serde_json::to_vec(v).unwrap()
        }
    }
    fn dec(&self, b: &[u8]) -> Value {
        if self.mp {
            assert!(
                !matches!(b.first(), Some(b'{' | b'[' | b'"')),
                "a JSON reply in MessagePack mode"
            );
            rmp_serde::from_slice(b).unwrap()
        } else {
            serde_json::from_slice(b).unwrap()
        }
    }
    /// An old export's result in the wire format.
    unsafe fn old(&self, p: *mut c_char) -> Value {
        assert!(!p.is_null(), "{}", last_error());
        if !self.mp {
            let v = serde_json::from_str(CStr::from_ptr(p).to_str().unwrap()).unwrap();
            se_string_free(p);
            return v;
        }
        let b = p as *const u8;
        let n = u64::from_le_bytes(std::slice::from_raw_parts(b, 8).try_into().unwrap()) as usize;
        let v = rmp_serde::from_slice(std::slice::from_raw_parts(b.add(8), n)).unwrap();
        se_msgpack_free(p);
        v
    }
    unsafe fn call(
        &self,
        h: u64,
        op: &str,
        args: Option<Value>,
        cancel: u64,
    ) -> Result<Value, i32> {
        let req = match args {
            Some(a) => json!({"op": op, "args": a}),
            None => json!({"op": op}),
        };
        let b = self.enc(&req);
        let mut out = SeBytes {
            ptr: ptr::null_mut(),
            len: 0,
        };
        if se_sem_call(h, b.as_ptr(), b.len(), cancel, &mut out) != 0 {
            assert!(out.ptr.is_null());
            return Err(se_last_error_code());
        }
        let v = self.dec(std::slice::from_raw_parts(out.ptr, out.len));
        se_free(out);
        Ok(v)
    }
    unsafe fn open(&self, kind: &str, path: &str, opts: Value) -> Result<u64, String> {
        let o = self.enc(&opts);
        let mut h = 0u64;
        if se_sem_open(
            kind.as_ptr(),
            kind.len(),
            path.as_ptr(),
            path.len(),
            o.as_ptr(),
            o.len(),
            &mut h,
        ) != 0
        {
            return Err(last_error());
        }
        Ok(h)
    }
}

unsafe fn last_error() -> String {
    CStr::from_ptr(se_last_error())
        .to_string_lossy()
        .into_owned()
}

fn axis(a: usize) -> Vec<f32> {
    let mut v = vec![0f32; 8];
    v[a] = 1.0;
    v
}

const LINES: &[(u64, &str)] = &[
    (1, "alpha beta"),
    (2, "beta gamma"),
    (3, "alpha beta alpha beta"),
    (4, "gamma"),
];

/// A small line index (otzaria's line profile) as a core handle, and a vector set file.
unsafe fn fixture(w: &W) -> (std::path::PathBuf, *mut LineIndex, u64, String) {
    let base = std::env::temp_dir().join(format!(
        "se_sem_simple{}_{}",
        w.mp as u8,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let dir = base.join("index").to_string_lossy().into_owned();
    let schema: Value =
        serde_json::from_str(&otzaria_semantic::semantic::sample_line_spec(true, false).to_json())
            .unwrap();
    let opts = w.enc(&json!({ "schema": schema }));
    let index = se_index_create(dir.as_ptr(), dir.len(), opts.as_ptr(), opts.len());
    assert!(!index.is_null(), "{}", last_error());
    let wr = se_writer_open(index, 30_000_000, 1);
    assert!(!wr.is_null(), "{}", last_error());
    for (i, (id, text)) in LINES.iter().enumerate() {
        assert_eq!(
            se_writer_add(wr, *id, i as u64, 1, text.as_ptr(), text.len()),
            0,
            "{}",
            last_error()
        );
    }
    assert_eq!(se_writer_commit(wr, ptr::null(), 0), 0, "{}", last_error());
    se_writer_close(wr);
    assert_eq!(se_index_reload(index), 0, "{}", last_error());
    // the handle owns the index; the old exports read it through its stable boxed address
    let h = handles::insert_shared(KIND_INDEX, *Box::from_raw(index), 0);
    let index = &*handles::line_index(h).unwrap() as *const LineIndex as *mut LineIndex;
    let oxv = base.join("vec.oxv");
    seforim_vectors::oxv::write_test_segment(
        &oxv,
        8,
        false,
        "v1",
        &[("id:1", vec![(0, 0, axis(1)), (1, 0, axis(2))])],
    )
    .unwrap();
    (base, index, h, oxv.to_string_lossy().into_owned())
}

fn no_timings(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.remove("timings");
    }
    v
}

pub fn run_all(mp: bool) {
    let w = W { mp };
    if mp {
        assert_eq!(se_set_wire_format(SE_WIRE_MSGPACK), 0);
    }
    unsafe {
        let (base, index, ih, oxv) = fixture(&w);

        // vectors: open + info = se_vectors_open / se_vectors_info
        let v = w.open("vectors", &oxv, json!({ "index": ih })).unwrap();
        let info = w.call(v, "info", None, 0).unwrap();
        assert_eq!(info, w.old(se_vectors_info(index)));
        assert!(info.is_object());

        // semantic search = se_semantic_search
        let q = axis(1);
        let opts = json!({ "top_k": 5 });
        let new = w
            .call(v, "search", Some(json!({"query": q, "options": opts})), 0)
            .unwrap();
        let o = w.enc(&opts);
        assert_eq!(
            new,
            w.old(se_semantic_search(
                index,
                q.as_ptr(),
                q.len(),
                o.as_ptr(),
                o.len(),
                ptr::null()
            ))
        );

        // add_rows: raw content (a string in JSON, bin in MessagePack)
        let content = if mp { Value::Null } else { json!("alpha beta") };
        let mut row = json!({"line_id": 1, "content": content});
        if mp {
            // bin: encode the request by hand (serde_json has no bytes)
            #[derive(serde::Serialize)]
            struct Row<'a> {
                line_id: u64,
                #[serde(with = "serde_bytes_like")]
                content: &'a [u8],
            }
            mod serde_bytes_like {
                pub fn serialize<S: serde::Serializer>(b: &&[u8], s: S) -> Result<S::Ok, S::Error> {
                    s.serialize_bytes(b)
                }
            }
            #[derive(serde::Serialize)]
            struct Args<'a> {
                rows: Vec<Row<'a>>,
            }
            #[derive(serde::Serialize)]
            struct Req<'a> {
                op: &'a str,
                args: Args<'a>,
            }
            let b = rmp_serde::to_vec_named(&Req {
                op: "add_rows",
                args: Args {
                    rows: vec![Row {
                        line_id: 1,
                        content: b"alpha beta",
                    }],
                },
            })
            .unwrap();
            let mut out = SeBytes {
                ptr: ptr::null_mut(),
                len: 0,
            };
            assert_eq!(
                se_sem_call(v, b.as_ptr(), b.len(), 0, &mut out),
                0,
                "{}",
                last_error()
            );
            se_free(out);
            row = Value::Null;
        }
        if !row.is_null() {
            w.call(v, "add_rows", Some(json!({ "rows": [row] })), 0)
                .unwrap();
        }

        // errors: wrong op for the handle, unknown handle, missing index, unknown kind
        assert!(w.call(v, "page", Some(json!({})), 0).is_err());
        assert!(
            last_error().contains("not an op of a vectors handle"),
            "{}",
            last_error()
        );
        assert!(w.call(987_654, "info", None, 0).is_err());
        assert!(w
            .open("vectors", &oxv, json!({}))
            .unwrap_err()
            .contains("index"));
        assert!(w.open("nope", "", json!({})).is_err());

        // hybrid, lexical only = the old session's page
        let hopts = json!({ "retrieval": "lexical_only" });
        let hy = w
            .open(
                "hybrid",
                "",
                json!({ "index": ih, "query": "alpha", "options": hopts }),
            )
            .unwrap();
        let page = w
            .call(hy, "page", Some(json!({"offset": 0, "limit": 10})), 0)
            .unwrap();
        let ho = w.enc(&hopts);
        let s = se_hybrid_open(
            index,
            "alpha".as_ptr(),
            5,
            ptr::null(),
            0,
            ho.as_ptr(),
            ho.len(),
            ptr::null(),
        );
        assert!(!s.is_null(), "{}", last_error());
        let was = w.old(se_hybrid_page(s, 0, 10, ptr::null()));
        se_hybrid_close(s);
        assert_eq!(no_timings(page.clone()), no_timings(was));
        assert_eq!(page["hits"].as_array().unwrap().len(), 2);
        assert!(w
            .call(hy, "set_lexical_count", Some(json!({"on": true})), 0)
            .is_ok());

        // cancellation: a cancelled token stops the open (code 2)
        let mut c = 0u64;
        assert_eq!(se_cancel_new(&mut c), 0);
        assert_eq!(se_cancel(c), 0);
        assert!(w
            .open(
                "hybrid",
                "",
                json!({ "index": ih, "query": "alpha", "options": hopts, "cancel": c })
            )
            .is_err());
        assert_eq!(se_last_error_code(), SE_ERROR_CANCELLED);
        assert_eq!(se_cancel_free(c), 0);

        // stateless ops = the old ones
        let new = w
            .call(0, "oxv_info", Some(json!({"path": oxv})), 0)
            .unwrap();
        assert_eq!(new, w.old(se_oxv_info(oxv.as_ptr(), oxv.len())));
        let req = json!({"targets": [{"text": "alpha beta", "window": 0}]});
        let new = w
            .call(0, "passage_window_texts", Some(req.clone()), 0)
            .unwrap();
        let r = w.enc(&req);
        assert_eq!(new, w.old(se_passage_window_texts(r.as_ptr(), r.len())));
        let moved = w
            .call(
                0,
                "moved_query",
                Some(json!({"query": axis(0), "relevant": [axis(1)]})),
                0,
            )
            .unwrap();
        let (q0, rel) = (axis(0), axis(1));
        let mut out = vec![0f32; 8];
        if se_semantic_moved_query(
            q0.as_ptr(),
            8,
            rel.as_ptr(),
            1,
            ptr::null(),
            0,
            out.as_mut_ptr(),
        ) == 1
        {
            let got: Vec<f32> = serde_json::from_value(moved["vector"].clone()).unwrap();
            assert_eq!(got, out);
        } else {
            assert_eq!(moved["vector"], Value::Null);
        }
        if !mp {
            let new = w
                .call(
                    0,
                    "vectors_book_lines",
                    Some(json!({"rows": [{"content": "alpha"}, {"content": "beta"}]})),
                    0,
                )
                .unwrap();
            let content = b"alphabeta";
            let offsets = [0u64, 5, 9];
            assert_eq!(
                new,
                w.old(se_vectors_book_lines(
                    2,
                    content.as_ptr(),
                    content.len(),
                    offsets.as_ptr(),
                    ptr::null(),
                    0
                ))
            );
        }
        assert!(w.call(0, "info", None, 0).is_err());

        // embed: needs a query_model handle
        let t = w.enc(&json!(["a"]));
        let mut eb = SeBytes {
            ptr: ptr::null_mut(),
            len: 0,
        };
        assert_eq!(se_sem_embed(v, t.as_ptr(), t.len(), 0, &mut eb), -1);
        assert!(eb.ptr.is_null());
        embed_with_a_model(&w);

        // close: semantic handles through the core's se_close
        assert_eq!(se_close(hy), 0);
        assert_eq!(se_close(hy), -1);
        assert_eq!(se_close(v), 0);
        assert_eq!(se_close(ih), 0);
        let _ = std::fs::remove_dir_all(base);
    }
}

/// A real model: SEFORIM_TEST_ORT + SEFORIM_TEST_QUERY_MODEL (+ _GRAPH), as query_model.rs.
unsafe fn embed_with_a_model(w: &W) {
    let (Ok(ort), Ok(dir)) = (
        std::env::var("SEFORIM_TEST_ORT"),
        std::env::var("SEFORIM_TEST_QUERY_MODEL"),
    ) else {
        eprintln!("embed with a model skipped: SEFORIM_TEST_ORT / SEFORIM_TEST_QUERY_MODEL unset");
        return;
    };
    let graph = std::env::var("SEFORIM_TEST_QUERY_GRAPH").unwrap_or_default();
    w.call(0, "query_runtime_init", Some(json!({"path": ort})), 0)
        .unwrap();
    let h = w
        .open("query_model", &dir, json!({ "graph": graph }))
        .unwrap();
    let dims = w.call(h, "dims", None, 0).unwrap()["dims"]
        .as_u64()
        .unwrap() as usize;
    let texts = w.enc(&json!(["shabbat", "tefillin"]));
    let mut out = SeBytes {
        ptr: ptr::null_mut(),
        len: 0,
    };
    assert_eq!(
        se_sem_embed(h, texts.as_ptr(), texts.len(), 0, &mut out),
        0,
        "{}",
        last_error()
    );
    let b = std::slice::from_raw_parts(out.ptr, out.len);
    assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 2);
    assert_eq!(
        u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize,
        dims
    );
    let got: Vec<f32> = b[8..]
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    se_free(out);
    let model = se_query_model_open(dir.as_ptr(), dir.len(), graph.as_ptr(), graph.len());
    let mut want = vec![0f32; 2 * dims];
    assert_eq!(
        se_query_embed_batch(
            model,
            texts.as_ptr(),
            texts.len(),
            0,
            want.as_mut_ptr(),
            want.len()
        ),
        2
    );
    se_query_model_close(model);
    assert_eq!(got, want);
    assert_eq!(se_close(h), 0);
}
