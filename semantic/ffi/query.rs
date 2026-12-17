//! C ABI of the semantic query model (`semantic_query`): the host names the
//! ONNX Runtime library once, opens a model folder (Otzaria's model.json or
//! Pardes's pardes-model.json beside the graph) and turns a query into its
//! vector, which it then hands to `se_knn_search` / `se_semantic_search`.

use std::ffi::c_char;
use std::path::{Path, PathBuf};
use std::ptr;

use semantic_query::QueryModel;

use crate::{err, guard, out_value, str_arg};

/// Loads ONNX Runtime from `path` (the host's onnxruntime library), once per
/// process. Returns 0, or -1 on error.
///
/// # Safety
/// `path` valid for `path_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_query_runtime_init(path: *const u8, path_len: usize) -> i32 {
    guard(-1, || {
        semantic_query::init_runtime(Path::new(str_arg(path, path_len)?)).map_err(err)?;
        Ok(0)
    })
}

/// Opens the query model in `dir`; `graph` (empty = none) names the ONNX
/// file for Otzaria's model.json (Pardes's manifest names its own).
///
/// # Safety
/// `dir` valid for `dir_len`, `graph` for `graph_len`.
#[no_mangle]
pub unsafe extern "C" fn se_query_model_open(dir: *const u8, dir_len: usize, graph: *const u8, graph_len: usize) -> *mut QueryModel {
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let graph = if graph.is_null() || graph_len == 0 { None } else { Some(str_arg(graph, graph_len)?) };
        let model = QueryModel::open(&dir, graph).map_err(err)?;
        Ok(Box::into_raw(Box::new(model)))
    })
}

/// Frees a model.
///
/// # Safety
/// `model` from `se_query_model_open`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_query_model_close(model: *mut QueryModel) {
    if !model.is_null() {
        drop(Box::from_raw(model));
    }
}

/// The model's vector length, or -1 on error.
///
/// # Safety
/// `model` live.
#[no_mangle]
pub unsafe extern "C" fn se_query_model_dims(model: *const QueryModel) -> i64 {
    guard(-1, || Ok(model.as_ref().ok_or("null model")?.dimension() as i64))
}

/// Embeds `query` into `out` (`out_len` floats, at least the model's dims).
/// Returns the count written, or -1 on error.
///
/// # Safety
/// `model` live, `query` valid for `query_len`, `out` for `out_len` floats.
#[no_mangle]
pub unsafe extern "C" fn se_query_embed(model: *const QueryModel, query: *const u8, query_len: usize, out: *mut f32, out_len: usize) -> i64 {
    guard(-1, || {
        let model = model.as_ref().ok_or("null model")?;
        let v = model.embed(&str_arg(query, query_len)?).map_err(err)?;
        if out.is_null() || out_len < v.len() {
            return Err(format!("output holds {out_len} floats, the vector has {}", v.len()).into());
        }
        ptr::copy_nonoverlapping(v.as_ptr(), out, v.len());
        Ok(v.len() as i64)
    })
}

/// The token ids the model runs for `query`: a JSON array (or MessagePack in that wire format).
///
/// # Safety
/// `model` live, `query` valid for `query_len`.
#[no_mangle]
pub unsafe extern "C" fn se_query_tokens(model: *const QueryModel, query: *const u8, query_len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let model = model.as_ref().ok_or("null model")?;
        out_value(&model.query_tokens(&str_arg(query, query_len)?).map_err(err)?)
    })
}
