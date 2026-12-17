//! The semantic query model through the C ABI (se_query_*). Needs a real model:
//! SEFORIM_TEST_ORT = the onnxruntime library, SEFORIM_TEST_QUERY_MODEL = a model
//! folder, SEFORIM_TEST_QUERY_GRAPH = the graph file for Otzaria's model.json
//! (unset for Pardes). Skipped when the variables are unset.

use seforim_search_native::*;

#[test]
fn query_model_through_c_abi() {
    let (Ok(ort), Ok(dir)) = (std::env::var("SEFORIM_TEST_ORT"), std::env::var("SEFORIM_TEST_QUERY_MODEL")) else {
        eprintln!("skipped: SEFORIM_TEST_ORT / SEFORIM_TEST_QUERY_MODEL unset");
        return;
    };
    let graph = std::env::var("SEFORIM_TEST_QUERY_GRAPH").unwrap_or_default();
    unsafe {
        assert_eq!(se_query_runtime_init(ort.as_ptr(), ort.len()), 0);
        let model = se_query_model_open(dir.as_ptr(), dir.len(), graph.as_ptr(), graph.len());
        assert!(!model.is_null());
        let dims = se_query_model_dims(model);
        assert!(dims > 0);
        let q = "shabbat";
        let mut out = vec![0f32; dims as usize];
        assert_eq!(se_query_embed(model, q.as_ptr(), q.len(), out.as_mut_ptr(), out.len()), dims);
        let norm: f32 = out.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "norm {norm}");
        // Too small an output buffer is an error, not a partial write.
        assert_eq!(se_query_embed(model, q.as_ptr(), q.len(), out.as_mut_ptr(), 1), -1);
        let tokens = se_query_tokens(model, q.as_ptr(), q.len());
        assert!(!tokens.is_null());
        let ids: Vec<i64> = serde_json::from_str(std::ffi::CStr::from_ptr(tokens).to_str().unwrap()).unwrap();
        assert!(ids.len() >= 2);
        se_string_free(tokens);

        // Batch, query role: the same vectors as one by one.
        let texts = r#"["shabbat","  tefillin  "]"#;
        let d = dims as usize;
        let mut batch = vec![0f32; 2 * d];
        assert_eq!(se_query_embed_batch(model, texts.as_ptr(), texts.len(), 0, batch.as_mut_ptr(), batch.len()), 2);
        assert_eq!(&batch[..d], &out[..]);
        assert_eq!(se_query_embed_batch(model, texts.as_ptr(), texts.len(), 0, batch.as_mut_ptr(), batch.len() - 1), -1);
        assert_eq!(se_query_embed_batch(model, texts.as_ptr(), texts.len(), 2, batch.as_mut_ptr(), batch.len()), -1);
        let empty = "[]";
        assert_eq!(se_query_embed_batch(model, empty.as_ptr(), empty.len(), 0, std::ptr::null_mut(), 0), 0);

        let read = |p: *mut std::ffi::c_char| -> serde_json::Value {
            assert!(!p.is_null());
            let v = serde_json::from_str(std::ffi::CStr::from_ptr(p).to_str().unwrap()).unwrap();
            se_string_free(p);
            v
        };
        let q_ids = read(se_query_tokens_batch(model, texts.as_ptr(), texts.len(), 0));
        assert_eq!(q_ids[0], serde_json::to_value(&ids).unwrap());

        if graph.is_empty() {
            // Pardes: queries only.
            assert_eq!(se_query_embed_batch(model, texts.as_ptr(), texts.len(), 1, batch.as_mut_ptr(), batch.len()), -1);
        } else {
            // Otzaria: passages differ from queries (role prefix / recipe), unit length, capped at max_tokens.
            let mut passages = vec![0f32; 2 * d];
            assert_eq!(se_query_embed_batch(model, texts.as_ptr(), texts.len(), 1, passages.as_mut_ptr(), passages.len()), 2);
            let n: f32 = passages[..d].iter().map(|x| x * x).sum::<f32>().sqrt();
            assert!((n - 1.0).abs() < 1e-4, "passage norm {n}");
            assert_ne!(&passages[..d], &batch[..d]);
            let identity: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(&dir).join("model.json")).unwrap()).unwrap();
            let max_tokens = identity["max_tokens"].as_u64().unwrap() as usize;
            let query_cap = identity["query_max_tokens"].as_u64().map_or(max_tokens, |c| c as usize);
            let long = serde_json::to_string(&vec!["word ".repeat(2000)]).unwrap();
            let p_ids = read(se_query_tokens_batch(model, long.as_ptr(), long.len(), 1));
            assert_eq!(p_ids[0].as_array().unwrap().len(), max_tokens);
            let lq_ids = read(se_query_tokens_batch(model, long.as_ptr(), long.len(), 0));
            assert_eq!(lq_ids[0].as_array().unwrap().len(), query_cap);
            let counts = read(se_query_token_counts(model, long.as_ptr(), long.len()));
            assert!(counts["counts"][0].as_u64().unwrap() as usize > max_tokens);
            assert_eq!(counts["query_max_tokens"].as_u64().unwrap() as usize, query_cap);
            assert!(counts["overhead_tokens"].as_u64().unwrap() >= 2);
            let blank = r#"["   "]"#;
            assert_eq!(read(se_query_token_counts(model, blank.as_ptr(), blank.len()))["counts"][0], 0);
        }
        se_query_model_close(model);
    }
}
