//! Live: Pardes's real semantic pack through the C ABI (se_query_* + se_knn_*), as
//! the app searches it. Needs the pack unpacked and the app's reference data
//! (KitveiHakodesh SemanticSearchCheck/testdata: queries.txt, vectors.f32 = Pardes's
//! own query vectors, hits.txt = the k-NN ids that matched Pardes):
//! SEFORIM_TEST_ORT = onnxruntime library, SEFORIM_TEST_PARDES_PACK = folder holding
//! pardes-model/ and pardes.vec.lucene/, SEFORIM_TEST_PARDES_REF = that testdata folder.
//! Skipped when unset (semantic-live.yml sets them). Prints counts only.

use seforim_search_native::*;
use std::ffi::{c_char, CStr};

unsafe fn read(p: *mut c_char) -> serde_json::Value {
    assert!(!p.is_null(), "C ABI call failed");
    let v = serde_json::from_str(CStr::from_ptr(p).to_str().unwrap()).unwrap();
    se_string_free(p);
    v
}

fn ids(hits: &serde_json::Value) -> Vec<i64> {
    hits["hits"].as_array().unwrap().iter().map(|h| h["id"].as_i64().unwrap()).collect()
}

#[test]
fn pardes_pack_live() {
    let (Ok(ort), Ok(pack), Ok(refdir)) = (
        std::env::var("SEFORIM_TEST_ORT"),
        std::env::var("SEFORIM_TEST_PARDES_PACK"),
        std::env::var("SEFORIM_TEST_PARDES_REF"),
    ) else {
        eprintln!("skipped: SEFORIM_TEST_ORT / SEFORIM_TEST_PARDES_PACK / SEFORIM_TEST_PARDES_REF unset");
        return;
    };
    let refdir = std::path::Path::new(&refdir);
    let queries: Vec<String> = std::fs::read_to_string(refdir.join("queries.txt")).unwrap().lines().map(|l| l.trim().to_string()).collect();
    let want: Vec<Vec<i64>> = std::fs::read_to_string(refdir.join("hits.txt"))
        .unwrap()
        .lines()
        .map(|l| l.split(' ').map(|x| x.parse().unwrap()).collect())
        .collect();
    let raw = std::fs::read(refdir.join("vectors.f32")).unwrap();
    let reference: Vec<f32> = raw.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
    assert_eq!(queries.len(), want.len());
    let n = queries.len();
    let dims = reference.len() / n;

    unsafe {
        assert_eq!(se_query_runtime_init(ort.as_ptr(), ort.len()), 0);
        let model_dir = format!("{pack}/pardes-model");
        let model = se_query_model_open(model_dir.as_ptr(), model_dir.len(), "".as_ptr(), 0);
        assert!(!model.is_null(), "pardes-model did not open");
        assert_eq!(se_query_model_dims(model) as usize, dims);

        let index_dir = format!("{pack}/pardes.vec.lucene");
        let open = r#"{"vector_fields":["vec","vec_base"],"id_field":"line_id","group_field":"book_id"}"#;
        let set = se_knn_open(index_dir.as_ptr(), index_dir.len(), open.as_ptr(), open.len());
        assert!(!set.is_null(), "pardes.vec.lucene did not open");
        let info = read(se_knn_info(set));
        println!("pack: {} vectors, {} dims", info["vectors"], info["dims"]);
        assert_eq!(info["dims"].as_u64().unwrap() as usize, dims);
        assert!(info["vectors"].as_u64().unwrap() > 1_000_000, "pack too small: {}", info["vectors"]);
        assert!(se_knn_prefetch(set) > 0);

        let request = r#"{"k":150}"#;
        let (mut same_ref, mut top10_ref, mut overlap_ours) = (0, 0, 0usize);
        let mut out = vec![0f32; dims];
        let started = std::time::Instant::now();
        for q in 0..n {
            // Pardes's own query vector: the engine's k-NN must give the hits that matched Pardes.
            let v = &reference[q * dims..(q + 1) * dims];
            let got = ids(&read(se_knn_search(set, v.as_ptr(), dims, request.as_ptr(), request.len())));
            if got == want[q] {
                same_ref += 1;
            }
            if got.len() >= 10 && got[..10] == want[q][..10] {
                top10_ref += 1;
            }
            // The engine's own query vector, end to end (int8 kernels differ by CPU: overlap, not order).
            assert_eq!(se_query_embed(model, queries[q].as_ptr(), queries[q].len(), out.as_mut_ptr(), dims) as usize, dims);
            let ours = ids(&read(se_knn_search(set, out.as_ptr(), dims, request.as_ptr(), request.len())));
            overlap_ours += ours.iter().take(10).filter(|id| want[q][..10].contains(id)).count();
        }
        println!(
            "pardes k-NN: reference vectors {same_ref}/{n} lists identical, {top10_ref}/{n} top-10 identical; \
             engine-embedded queries: top-10 overlap {overlap_ours}/{}; {:.1} ms/query",
            n * 10,
            started.elapsed().as_secs_f64() * 1000.0 / (2 * n) as f64
        );
        se_knn_close(set);
        se_query_model_close(model);
        // As SemanticSearchCheck: at most 2 top-10 lists may differ for the exact reference vectors;
        // the engine's own vectors (cosine >= 0.98 to Pardes's on every platform) keep 80 % of the top 10.
        assert!(top10_ref + 2 >= n, "k-NN hits differ from the reference: {top10_ref}/{n} top-10 identical");
        assert!(overlap_ours * 10 >= n * 10 * 8, "engine-embedded queries: top-10 overlap {overlap_ours}/{}", n * 10);
    }
}
