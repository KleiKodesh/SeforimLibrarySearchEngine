//! C ABI of a Lucene byte-vector index searched as Lucene does
//! (`seforim_vectors::lucene`): open once, then HNSW k-NN searches whose
//! results are identical to Lucene 10.5's (Pardes's dense search). The
//! host names the fields; the query vector comes from the host's model.

use std::ffi::c_char;
use std::path::PathBuf;
use std::ptr;

use seforim_vectors::lucene::{quantize_int8, KnnOptions, LuceneVectorSet};

use crate::{err, guard, in_value, in_value_or_default, out_value, str_arg};

#[derive(serde::Deserialize)]
pub(crate) struct OpenRequest {
    /// Byte vector fields, in the order searches name them by index.
    vector_fields: Vec<String>,
    /// Long stored field holding each vector's id (e.g. a line id).
    id_field: String,
    /// Long stored field holding each vector's group (e.g. a book id).
    group_field: String,
}

#[derive(serde::Deserialize)]
#[serde(default)]
pub(crate) struct SearchRequest {
    pub(crate) k: usize,
    /// Field indexes to search; empty = all.
    pub(crate) fields: Vec<usize>,
    /// Only vectors of these groups; absent = all.
    pub(crate) groups: Option<Vec<i64>>,
    pub(crate) exact_limit: usize,
    pub(crate) exact_share: usize,
}

impl Default for SearchRequest {
    fn default() -> Self {
        SearchRequest { k: 150, fields: Vec::new(), groups: None, exact_limit: 100_000, exact_share: 8 }
    }
}

#[derive(serde::Serialize)]
pub(crate) struct Hit {
    id: i64,
    group: i64,
    score: f32,
    field: u16,
}

#[derive(serde::Serialize)]
pub(crate) struct SearchResult {
    hits: Vec<Hit>,
    short: bool,
}

/// Opens a Lucene vector index (`{"vector_fields": [...], "id_field": "...",
/// "group_field": "..."}`). Null on error.
///
/// # Safety
/// `dir` valid for `dir_len`, `request` for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_knn_open(dir: *const u8, dir_len: usize, request: *const u8, request_len: usize) -> *mut LuceneVectorSet {
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let r: OpenRequest = in_value(request, request_len)?;
        let fields: Vec<&str> = r.vector_fields.iter().map(String::as_str).collect();
        let set = LuceneVectorSet::open(&dir, &fields, &r.id_field, &r.group_field).map_err(err)?;
        Ok(Box::into_raw(Box::new(set)))
    })
}

/// Frees a set.
///
/// # Safety
/// `set` from `se_knn_open`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_knn_close(set: *mut LuceneVectorSet) {
    if !set.is_null() {
        drop(Box::from_raw(set));
    }
}

/// Reads the set's graph and vector pages once (call on a background
/// thread after `se_knn_open`): the first searches then need no disk reads.
/// Returns the bytes read, or -1 on error.
///
/// # Safety
/// `set` live for the whole call.
#[no_mangle]
pub unsafe extern "C" fn se_knn_prefetch(set: *const LuceneVectorSet) -> i64 {
    guard(-1, || Ok(set.as_ref().ok_or("null set")?.prefetch(None) as i64))
}

/// `{"dims", "fields": [[name, count]...], "vectors", "documents", "user_data": [[k, v]...]}`.
///
/// # Safety
/// `set` live.
#[no_mangle]
pub unsafe extern "C" fn se_knn_info(set: *const LuceneVectorSet) -> *mut c_char {
    guard(ptr::null_mut(), || out_value(&set.as_ref().ok_or("null set")?.info()))
}

/// k-NN search for the host's float query (`dims` values), quantized to
/// int8 as Pardes does (`round(v * 127 / max|v|)`). Request (all optional):
/// `{"k": 150, "fields": [0, 1], "groups": [ids], "exact_limit": 100000,
/// "exact_share": 8}`. Result `{"hits": [{"id", "group", "score", "field"}],
/// "short": bool}`, best first, score = Lucene's `(1 + cos) / 2`.
///
/// # Safety
/// `set` live, `query` valid for `dims` floats, `request` for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_knn_search(set: *const LuceneVectorSet, query: *const f32, dims: usize, request: *const u8, request_len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let set = set.as_ref().ok_or("null set")?;
        if query.is_null() {
            return Err("null query".into());
        }
        let q = quantize_int8(std::slice::from_raw_parts(query, dims));
        let r: SearchRequest = in_value_or_default(request, request_len)?;
        out_value(&knn_search_of(set, &q, r)?)
    })
}

/// [`se_knn_search`] on a quantized query and a decoded request.
pub(crate) fn knn_search_of(set: &LuceneVectorSet, q: &[i8], r: SearchRequest) -> Result<SearchResult, String> {
    {
        let options = KnnOptions {
            k: r.k,
            fields: r.fields,
            groups: r.groups.map(|g| g.into_iter().collect()),
            exact_limit: r.exact_limit,
            exact_share: r.exact_share,
        };
        let found = set.search_knn(q, &options).map_err(err)?;
        Ok(SearchResult {
            hits: found.hits.into_iter().map(|h| Hit { id: h.id, group: h.group, score: h.score, field: h.field }).collect(),
            short: found.short,
        })
    }
}
