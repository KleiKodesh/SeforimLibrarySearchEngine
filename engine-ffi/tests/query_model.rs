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
        se_query_model_close(model);
    }
}
