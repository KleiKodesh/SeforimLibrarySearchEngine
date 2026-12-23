//! The engine's C ABI: the exports of the native library `seforim_search_native` (this crate
//! built as a cdylib), which the C# and Dart bindings call.
//!
//! Conventions (stable for C#, Dart, C):
//! - Objects are opaque pointers: `se_*_open/create` returns one (null on
//!   error), `se_*_close` frees it (a search on the engine's freeing thread, off the
//!   caller's path; closing an index waits for its closed searches). Never use one after closing it.
//! - Text crosses as UTF-8 `ptr + len` (no terminator needed).
//! - Status-returning calls return 0 on success, -1 on error.
//! - On any error, `se_last_error()` returns the message for the calling
//!   thread (UTF-8, null-terminated, valid until the next call on that
//!   thread). It never needs freeing.
//! - Strings returned by the engine (JSON) are null-terminated UTF-8 and
//!   must be freed with `se_string_free`.
//! - Text the engine returns that may hold any character (a query's own
//!   text, e.g. `se_reduce_paired_readings`) comes back as owned bytes
//!   `ptr + out_len`, freed with `se_bytes_free`: an embedded NUL survives.
//!   JSON results cannot hold a raw NUL (JSON escapes it), so they stay
//!   null-terminated; an error message's NUL reads as a space.
//! - Ids (`line_id`, `position`, `book_id`, `scope_key`) are u64 in the ABI
//!   but their domain is 0..=i64::MAX (SQLite rowids; C# `long`, Dart
//!   `int`): a larger value is rejected with an error at ingest. u64::MAX
//!   is reserved as "none" in outputs (`se_search_copy_next_lines`).
//! - Threading (issue #31; README "Threading and writers"):
//!   - An INDEX (`LineIndex`) is shared by threads: searches, counts,
//!     `se_index_reload`, info and sidecar calls on one index may run
//!     concurrently from any number of threads.
//!   - Every other object (writer, search session) is used by one thread at
//!     a time: one per thread, or a host lock. Different sessions are
//!     independent; each keeps the snapshot it started with.
//!   - One writer per index directory: a second `se_writer_open` /
//!     `se_writer_open_ex` (same index pointer, another pointer opened on the
//!     same directory, or another process) returns null and
//!     `se_last_error()` holds tantivy's lockfile error ("Failed to acquire
//!     Lockfile: LockBusy. ..."); the first writer is not affected.
//!   - Freshness: a commit, rollback or merge through a writer of this index
//!     pointer reloads its reader before returning (the next search sees
//!     it); a write through another pointer or process needs
//!     `se_index_reload` (or a reopen).
//!   - Rollback drops everything queued since the last commit (never seen by
//!     searches); a crash before a commit loses only that queue.

// The generic documents index (se_docs_*).
mod documents {
//! C ABI of the generic documents index (`seforim_engine::index::documents`): an
//! index over a schema the host declares, a query tree that names its fields,
//! and every match with the columns, term positions and scores asked for.

use std::ffi::c_char;
use std::path::PathBuf;
use std::ptr;

use seforim_engine::CancelToken;
use seforim_engine::index::documents::{ColumnValues, DocIndex, DocQuery, DocWriter, InputDoc, MatchRequest, Matches};
use seforim_engine::index::schema::SchemaSpec;

use super::{err, guard, in_value, in_value_or_default, out_value, str_arg};

/// Creates a fresh documents index in `dir` (wiping it) with the schema
/// `spec_json`: `{"fields":[{"name","type","indexed","fast","stored",
/// "positions","tokenizer"}],"roles":{role: field}}`. Types: `u64`, `i64`,
/// `f64`, `text`, `facet`, `bytes`. Roles: `key`, `sort` (the index sort key),
/// `group`, `scope`, `flags`, `text`. Null on error.
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_docs_create(dir: *const u8, dir_len: usize, spec_json: *const u8, spec_len: usize) -> *mut DocIndex {
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let spec: SchemaSpec = in_value(spec_json, spec_len).map_err(|e| format!("schema spec: {e}"))?;
        spec.validate().map_err(err)?;
        Ok(Box::into_raw(Box::new(DocIndex::create(&dir, spec).map_err(err)?)))
    })
}

/// Opens a documents index with the schema it was created with. Null on error.
///
/// # Safety
/// `dir` must be valid for `dir_len`.
#[no_mangle]
pub unsafe extern "C" fn se_docs_open(dir: *const u8, dir_len: usize) -> *mut DocIndex {
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        Ok(Box::into_raw(Box::new(DocIndex::open(&dir).map_err(err)?)))
    })
}

/// Closes an index handle. Its writers stay usable and its matches keep their
/// data; `se_docs_matches_document` needs an open index handle.
///
/// # Safety
/// `index` must come from `se_docs_create` / `se_docs_open`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_docs_close(index: *mut DocIndex) {
    if !index.is_null() {
        drop(Box::from_raw(index));
    }
}

/// `{"spec": <the schema spec>, "num_docs": n, "payload": <last commit's payload or null>}`.
///
/// # Safety
/// `index` must be a live documents index.
#[no_mangle]
pub unsafe extern "C" fn se_docs_info(index: *const DocIndex) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        #[derive(serde::Serialize)]
        struct Info<'a> {
            spec: &'a SchemaSpec,
            num_docs: u64,
            payload: Option<String>,
        }
        out_value(&Info { spec: index.spec(), num_docs: index.num_docs(), payload: index.committed_payload().map_err(err)? })
    })
}

/// Shows the latest commit (another process's too) to the searches that
/// start after it. 0 on success, -1 on error.
///
/// # Safety
/// `index` must be a live documents index.
#[no_mangle]
pub unsafe extern "C" fn se_docs_reload(index: *const DocIndex) -> i32 {
    guard(-1, || {
        index.as_ref().ok_or("null index")?.reload().map_err(err)?;
        Ok(0)
    })
}

/// Opens the index's one writer. `heap_bytes` is the indexing memory budget
/// (at least 15 MB per thread); `num_threads` 0 = the engine's choice.
///
/// # Safety
/// `index` must be a live documents index.
#[no_mangle]
pub unsafe extern "C" fn se_docs_writer_open(index: *const DocIndex, heap_bytes: u64, num_threads: u32) -> *mut DocWriter {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        Ok(Box::into_raw(Box::new(index.writer(heap_bytes as usize, num_threads as usize).map_err(err)?)))
    })
}

/// Adds documents: `docs_json` is an array of `{field: value | [values]}`.
/// Text: a string (the field's tokenizer splits it) or `{"text","tokens":
/// [{"text","position"}]}` (tokenized by the host). Bytes: a base64 string (in
/// both wire formats). Facet:
/// `/a/b`. Returns how many were added, or -1 on error (the documents before
/// the failing one stay added until a rollback).
///
/// # Safety
/// `writer` must be a live documents writer; `docs_json` valid for its length.
#[no_mangle]
pub unsafe extern "C" fn se_docs_writer_add(writer: *mut DocWriter, docs_json: *const u8, docs_len: usize) -> i64 {
    guard(-1, || {
        let writer = writer.as_mut().ok_or("null writer")?;
        let docs: Vec<InputDoc> = in_value(docs_json, docs_len)?;
        let n = docs.len();
        for doc in docs {
            writer.add_input(doc).map_err(err)?;
        }
        Ok(n as i64)
    })
}

/// Adds a compact binary batch of documents (layout: seforim-engine
/// `documents::batch`): each distinct string once, field names once, numbers as
/// varints; indexed exactly as the same documents through `se_docs_writer_add`.
/// Returns how many were added, or -1 on error (the documents before the failing
/// one stay added until a rollback).
///
/// # Safety
/// `writer` must be a live documents writer; `batch` valid for `batch_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_docs_writer_add_batch(writer: *mut DocWriter, batch: *const u8, batch_len: usize) -> i64 {
    guard(-1, || {
        let writer = writer.as_mut().ok_or("null writer")?;
        let bytes: &[u8] = if batch.is_null() || batch_len == 0 { &[] } else { std::slice::from_raw_parts(batch, batch_len) };
        Ok(writer.add_batch(bytes).map_err(err)? as i64)
    })
}

/// Deletes every document matching the query tree `query_json` (see
/// `se_docs_search`); `{"type":"all"}` deletes everything. 0 / -1.
///
/// # Safety
/// As `se_docs_writer_add`.
#[no_mangle]
pub unsafe extern "C" fn se_docs_writer_delete(writer: *mut DocWriter, query_json: *const u8, query_len: usize) -> i32 {
    guard(-1, || {
        let writer = writer.as_mut().ok_or("null writer")?;
        let query: DocQuery = in_value(query_json, query_len)?;
        match query {
            DocQuery::All => writer.delete_all(),
            query => writer.delete(&query),
        }
        .map_err(err)?;
        Ok(0)
    })
}

/// Commits (with an optional payload stored atomically with the commit) and
/// shows the commit to new searches. 0 / -1.
///
/// # Safety
/// `writer` must be a live documents writer; `payload` valid for its length
/// (null = no payload; plain UTF-8 text in both wire formats).
#[no_mangle]
pub unsafe extern "C" fn se_docs_writer_commit(writer: *mut DocWriter, payload: *const u8, payload_len: usize) -> i32 {
    guard(-1, || {
        let writer = writer.as_mut().ok_or("null writer")?;
        let payload = if payload.is_null() { None } else { Some(str_arg(payload, payload_len)?) };
        writer.commit(payload).map_err(err)?;
        Ok(0)
    })
}

/// Drops everything added or deleted since the last commit. 0 / -1.
///
/// # Safety
/// `writer` must be a live documents writer.
#[no_mangle]
pub unsafe extern "C" fn se_docs_writer_rollback(writer: *mut DocWriter) -> i32 {
    guard(-1, || {
        writer.as_mut().ok_or("null writer")?.rollback().map_err(err)?;
        Ok(0)
    })
}

/// Merges the committed segments into one, purging deleted documents. 0 / -1.
///
/// # Safety
/// `writer` must be a live documents writer.
#[no_mangle]
pub unsafe extern "C" fn se_docs_writer_merge(writer: *mut DocWriter) -> i32 {
    guard(-1, || {
        writer.as_mut().ok_or("null writer")?.merge_all().map_err(err)?;
        Ok(0)
    })
}

/// Closes the writer (uncommitted changes are dropped).
///
/// # Safety
/// `writer` must come from `se_docs_writer_open`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_docs_writer_close(writer: *mut DocWriter) {
    if !writer.is_null() {
        drop(Box::from_raw(writer));
    }
}

/// Runs a query tree and returns EVERY match (no cap), in index order
/// (segment, then document: the sort key's order inside a segment).
///
/// `query_json` nodes, by `"type"`: `all`; `term {field, value}`; `terms
/// {field, values}`; `prefix {field, value}`; `wildcard {field, pattern}` (`*`,
/// `?`, `\` escapes); `regex {field, pattern}`; `fuzzy {field, value, distance,
/// transposition, prefix, max_expansions, expansion_rank}` (the last two
/// optional: one cap over the whole index (0 = none; refused in a delete), `"edits"` or Lucene's
/// `"relative_similarity"` order, which also drops terms of similarity <= 0); `range {field, min, max}` (inclusive, one may be
/// absent); `bool {must, should, must_not}`; `const {query, score}`; `boost
/// {query, boost}`. A text value is one term as the dictionary holds it.
///
/// `request_json` (may be empty): `{"fast": [field], "positions": [{"field",
/// "value"}], "scores": bool}`: the columns, the terms whose positions are
/// read per match, and whether scores are computed.
///
/// `cancel` (may be null, from `se_cancel_token_new`): cancelling it stops the
/// search, which then returns null with a cancelled error.
///
/// # Safety
/// `index` must be a live documents index; pointers valid for their lengths;
/// `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_docs_search(
    index: *const DocIndex,
    query_json: *const u8,
    query_len: usize,
    request_json: *const u8,
    request_len: usize,
    cancel: *const CancelToken,
) -> *mut Matches {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let query: DocQuery = in_value(query_json, query_len)?;
        let request: MatchRequest = in_value_or_default(request_json, request_len)?;
        Ok(Box::into_raw(Box::new(index.search_cancellable(&query, &request, cancel.as_ref()).map_err(err)?)))
    })
}

/// Frees a search's matches.
///
/// # Safety
/// `matches` must come from `se_docs_search`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_free(matches: *mut Matches) {
    if !matches.is_null() {
        drop(Box::from_raw(matches));
    }
}

/// How many matches.
///
/// # Safety
/// `matches` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_count(matches: *const Matches) -> u64 {
    guard(0, || Ok(matches.as_ref().ok_or("null matches")?.addresses.len() as u64))
}

/// Copies every match's address (for `se_docs_matches_document`). Returns the count.
///
/// # Safety
/// `out` must hold `se_docs_matches_count` u64.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_addresses(matches: *const Matches, out: *mut u64) -> u64 {
    guard(0, || {
        let m = matches.as_ref().ok_or("null matches")?;
        copy(&m.addresses, out)
    })
}

/// Copies every match's score. Returns the count: 0 when the search ran
/// without `"scores": true`.
///
/// # Safety
/// `out` must hold `se_docs_matches_count` f32.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_scores(matches: *const Matches, out: *mut f32) -> u64 {
    guard(0, || {
        let m = matches.as_ref().ok_or("null matches")?;
        copy(&m.scores, out)
    })
}

unsafe fn copy<T: Copy>(from: &[T], out: *mut T) -> Result<u64, String> {
    if from.is_empty() {
        return Ok(0);
    }
    if out.is_null() {
        return Err("null output buffer".into());
    }
    std::slice::from_raw_parts_mut(out, from.len()).copy_from_slice(from);
    Ok(from.len() as u64)
}

fn column(m: &Matches, column: u32) -> Result<&ColumnValues, String> {
    m.columns.get(column as usize).ok_or_else(|| format!("no column {column} (the request named {})", m.columns.len()))
}

/// The size of requested fast field number `column` (its index in the
/// request's `fast`): `out_values` = values over all matches, `out_bytes` =
/// their total bytes (0 for a numeric column). 0 / -1.
///
/// # Safety
/// `matches` must be live; the out pointers valid.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_column_size(
    matches: *const Matches,
    column_index: u32,
    out_values: *mut u64,
    out_bytes: *mut u64,
) -> i32 {
    guard(-1, || {
        let m = matches.as_ref().ok_or("null matches")?;
        let (values, bytes) = match column(m, column_index)? {
            ColumnValues::Numbers(v) => (v.values.len(), 0),
            ColumnValues::Strings(v) => (v.iter().map(Vec::len).sum(), v.iter().flatten().map(String::len).sum()),
            ColumnValues::Bytes(v) => (v.iter().map(Vec::len).sum(), v.iter().flatten().map(Vec::len).sum()),
        };
        *out_values.as_mut().ok_or("null out_values")? = values as u64;
        *out_bytes.as_mut().ok_or("null out_bytes")? = bytes as u64;
        Ok(0)
    })
}

/// Copies a numeric column: `counts[i]` = how many values match `i` has (0 =
/// none), `values` = all the values in match order (u64 as is, i64 as its
/// two's complement bits, f64 as its IEEE bits). 0 / -1.
///
/// # Safety
/// `counts` must hold `se_docs_matches_count` u32 and `values` the column's
/// value count (`se_docs_matches_column_size`).
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_numbers(
    matches: *const Matches,
    column_index: u32,
    counts: *mut u32,
    values: *mut u64,
) -> i32 {
    guard(-1, || {
        let m = matches.as_ref().ok_or("null matches")?;
        let ColumnValues::Numbers(v) = column(m, column_index)? else {
            return Err(format!("column {column_index} is not numeric"));
        };
        copy(&v.counts, counts)?;
        copy(&v.values, values)?;
        Ok(0)
    })
}

/// Copies a text or bytes column: `counts[i]` = how many values match `i`
/// has, `lengths[j]` = value `j`'s byte length, `bytes` = the values one after
/// another (text as UTF-8). 0 / -1.
///
/// # Safety
/// `counts` must hold `se_docs_matches_count` u32, `lengths` the column's
/// value count and `bytes` its byte count (`se_docs_matches_column_size`).
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_blobs(
    matches: *const Matches,
    column_index: u32,
    counts: *mut u32,
    lengths: *mut u32,
    bytes: *mut u8,
) -> i32 {
    guard(-1, || {
        let m = matches.as_ref().ok_or("null matches")?;
        let (c, l, b): (Vec<u32>, Vec<u32>, Vec<u8>) = match column(m, column_index)? {
            ColumnValues::Numbers(_) => return Err(format!("column {column_index} is numeric")),
            ColumnValues::Strings(v) => (
                v.iter().map(|x| x.len() as u32).collect(),
                v.iter().flatten().map(|s| s.len() as u32).collect(),
                v.iter().flatten().flat_map(|s| s.as_bytes().iter().copied()).collect(),
            ),
            ColumnValues::Bytes(v) => (
                v.iter().map(|x| x.len() as u32).collect(),
                v.iter().flatten().map(|s| s.len() as u32).collect(),
                v.iter().flatten().flatten().copied().collect(),
            ),
        };
        copy(&c, counts)?;
        copy(&l, lengths)?;
        copy(&b, bytes)?;
        Ok(0)
    })
}

/// How many positions requested term number `term` (its index in the
/// request's `positions`) has over all matches.
///
/// # Safety
/// `matches` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_positions_size(matches: *const Matches, term: u32) -> u64 {
    guard(0, || {
        let m = matches.as_ref().ok_or("null matches")?;
        let p = m.positions.get(term as usize).ok_or_else(|| format!("no term {term}"))?;
        Ok(p.values.len() as u64)
    })
}

/// Copies a requested term's positions: `counts[i]` = how many times match
/// `i` holds the term (0 = it does not), `values` = the positions in match
/// order, ascending per match. On a field without positions a match holding
/// the term has the one position 0. 0 / -1.
///
/// # Safety
/// `counts` must hold `se_docs_matches_count` u32 and `values`
/// `se_docs_matches_positions_size` u32.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_positions(matches: *const Matches, term: u32, counts: *mut u32, values: *mut u32) -> i32 {
    guard(-1, || {
        let m = matches.as_ref().ok_or("null matches")?;
        let p = m.positions.get(term as usize).ok_or_else(|| format!("no term {term}"))?;
        copy(&p.counts, counts)?;
        copy(&p.values, values)?;
        Ok(0)
    })
}

/// u64 words per match of the requested `presence` bit sets: ceil(terms / 64),
/// 0 when the request listed no presence terms.
///
/// # Safety
/// `matches` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_presence_words(matches: *const Matches) -> u64 {
    guard(0, || {
        let m = matches.as_ref().ok_or("null matches")?;
        Ok(m.presence_words as u64)
    })
}

/// Copies the presence bit sets: `se_docs_matches_presence_words` u64 per
/// match, in match order; presence term `i` is bit `i % 64` of the match's
/// word `i / 64`. 0 / -1.
///
/// # Safety
/// `out` must hold `se_docs_matches_count` * `se_docs_matches_presence_words` u64.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_presence(matches: *const Matches, out: *mut u64) -> i32 {
    guard(-1, || {
        let m = matches.as_ref().ok_or("null matches")?;
        copy(&m.presence, out)?;
        Ok(0)
    })
}

/// u64 words per match of the requested `flags` bit sets: ceil(queries / 64),
/// 0 when the request listed no flag queries.
///
/// # Safety
/// `matches` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_flag_words(matches: *const Matches) -> u64 {
    guard(0, || {
        let m = matches.as_ref().ok_or("null matches")?;
        Ok(m.flag_words as u64)
    })
}

/// Copies the flag bit sets: `se_docs_matches_flag_words` u64 per match, in
/// match order; flag query `i` is bit `i % 64` of the match's word `i / 64`.
/// 0 / -1.
///
/// # Safety
/// `out` must hold `se_docs_matches_count` * `se_docs_matches_flag_words` u64.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_flags(matches: *const Matches, out: *mut u64) -> i32 {
    guard(-1, || {
        let m = matches.as_ref().ok_or("null matches")?;
        copy(&m.flags, out)?;
        Ok(0)
    })
}

/// The stored fields of the match at `address`, as `{field: [values]}`, read
/// from the view of the index its search ran on.
///
/// # Safety
/// `index` and `matches` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_docs_matches_document(index: *const DocIndex, matches: *const Matches, address: u64) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let m = matches.as_ref().ok_or("null matches")?;
        out_value(&index.document(m, address).map_err(err)?)
    })
}

/// A text field's terms starting with `prefix`, in dictionary order, as
/// `[[term, documents], ...]` (documents summed over segments; a deleted
/// document counts until a merge). `limit` 0 = all.
///
/// # Safety
/// `index` must be live; pointers valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_docs_terms(
    index: *const DocIndex,
    field: *const u8,
    field_len: usize,
    prefix: *const u8,
    prefix_len: usize,
    limit: u64,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let terms = index.terms(str_arg(field, field_len)?, str_arg(prefix, prefix_len)?, limit as usize).map_err(err)?;
        out_value(&terms)
    })
}
}
pub use documents::*;

// SeforimSemanticSearch (submodule engine/SeforimSemanticSearch) as se_sss_*.
mod sss {
//! C ABI over SeforimSemanticSearch (the submodule `engine/SeforimSemanticSearch`, crate
//! `seforim-semantic`): every public capability of its host API as `se_sss_*`.
//! Part of the engine's native library; kept in its own file,
//! apart from the full-text C ABI. Requests and results are the API's own types in the wire
//! format (`se_set_wire_format`: JSON or MessagePack), as the rest of the ABI.
//!
//! Errors: the usual null / -1 with `se_last_error()`; `se_sss_last_error()` gives the same
//! error as `{"kind", "message", ...}` (kinds: invalid, not_found, engine, update, io,
//! network, rate_limited (+ `reset_at_unix`), insufficient_space (+ `needed`, `available`),
//! busy, onnx_runtime_unavailable, model_missing, cancelled).

use std::cell::RefCell;
use std::ffi::{c_char, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use otzaria_semantic_search::semantic::{keyed_set, segment_set};
use seforim_semantic::{
    CancellationToken, CompactPolicy, Engine, Error, HighlightRequest, NearestRequest,
    OpenRequest, ReleaseSource, SearchRequest, SimilarRequest, Update, UpdateRequest,
    VectorsInfo,
};

use super::{guard, in_value, in_value_or_default, out_value, str_arg};

thread_local! {
    static SSS_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

/// Runs `f` like engine-ffi's `guard`, keeping the API error's kind for `se_sss_last_error`.
fn sss_guard<T>(fallback: T, f: impl FnOnce() -> Result<T, Failure>) -> T {
    SSS_ERROR.with(|e| *e.borrow_mut() = None);
    let mut detail = None;
    let out = guard(fallback, || {
        f().map_err(|failure| {
            let message = failure.message();
            detail = Some(failure.json());
            message
        })
    });
    if let Some(json) = detail {
        SSS_ERROR.with(|e| *e.borrow_mut() = CString::new(json).ok());
    }
    out
}

/// A failure of a call: the API's error, or a bad argument at the boundary.
enum Failure {
    Api(Error),
    Arg(String),
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Failure::Api(e)
    }
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Failure::Arg(e)
    }
}

impl From<&str> for Failure {
    fn from(e: &str) -> Self {
        Failure::Arg(e.to_owned())
    }
}

impl Failure {
    fn message(&self) -> String {
        match self {
            Failure::Api(e) => e.to_string(),
            Failure::Arg(m) => m.clone(),
        }
    }

    fn json(&self) -> String {
        let message = self.message();
        let mut v = serde_json::json!({ "kind": "invalid", "message": message });
        if let Failure::Api(e) = self {
            v["kind"] = match e {
                Error::Invalid(_) => "invalid",
                Error::NotFound(_) => "not_found",
                Error::Engine(_) => "engine",
                Error::Update(_) => "update",
                Error::Io(_) => "io",
                Error::Network(_) => "network",
                Error::RateLimited { .. } => "rate_limited",
                Error::InsufficientSpace { .. } => "insufficient_space",
                Error::Busy(_) => "busy",
                Error::OnnxRuntimeUnavailable(_) => "onnx_runtime_unavailable",
                Error::ModelMissing(_) => "model_missing",
                Error::Cancelled => "cancelled",
            }
            .into();
            match e {
                Error::RateLimited { reset_at, .. } => {
                    v["reset_at_unix"] = reset_at
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .into();
                }
                Error::InsufficientSpace { needed, available } => {
                    v["needed"] = (*needed).into();
                    v["available"] = (*available).into();
                }
                _ => {}
            }
        }
        v.to_string()
    }
}

fn out<T: serde::Serialize + ?Sized>(v: &T) -> Result<*mut c_char, Failure> {
    out_value(v).map_err(Failure::Arg)
}

unsafe fn path_arg(p: *const u8, len: usize) -> Result<PathBuf, Failure> {
    Ok(PathBuf::from(str_arg(p, len)?))
}

/// `cancel` may be null (the call cannot be cancelled).
unsafe fn token(cancel: *const CancellationToken) -> CancellationToken {
    cancel.as_ref().cloned().unwrap_or_default()
}

unsafe fn engine<'a>(e: *const Engine) -> Result<&'a Engine, Failure> {
    e.as_ref().ok_or_else(|| "null engine".into())
}

/// The last `se_sss_*` error as JSON (`{"kind", "message", ...}`), or null when the last
/// `se_sss_*` call on this thread did not fail. Owned by the thread: do not free.
#[no_mangle]
pub extern "C" fn se_sss_last_error() -> *const c_char {
    SSS_ERROR.with(|e| e.borrow().as_ref().map_or(ptr::null(), |s| s.as_ptr()))
}

// ── Cancellation ────────────────────────────────────────────────────────

/// A cancellation token for the calls that take one. Free with `se_sss_cancel_free`.
#[no_mangle]
pub extern "C" fn se_sss_cancel_new() -> *mut CancellationToken {
    Box::into_raw(Box::new(CancellationToken::new()))
}

/// Cancels from any thread; a running call stops with kind `cancelled`.
///
/// # Safety
/// `cancel` from `se_sss_cancel_new`, live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_cancel(cancel: *const CancellationToken) {
    if let Some(c) = cancel.as_ref() {
        c.cancel();
    }
}

/// # Safety
/// `cancel` from `se_sss_cancel_new`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_sss_cancel_free(cancel: *mut CancellationToken) {
    if !cancel.is_null() {
        drop(Box::from_raw(cancel));
    }
}

// ── Opening ─────────────────────────────────────────────────────────────

/// Opens an installed set: `{"vectors_dir", "onnx_runtime"?, "scan_threads"?}`. Null on error.
///
/// # Safety
/// `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_open(request: *const u8, request_len: usize) -> *mut Engine {
    sss_guard(ptr::null_mut(), || {
        let r: OpenRequest = in_value(request, request_len)?;
        let engine = Engine::open(r)?;
        Ok(Box::into_raw(Box::new(engine)))
    })
}

/// # Safety
/// `engine` from `se_sss_open`, no call running on it, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_sss_close(engine: *mut Engine) {
    if !engine.is_null() {
        drop(Box::from_raw(engine));
    }
}

/// `VectorsInfo` and the set's format.
#[derive(serde::Serialize)]
struct VectorsInfoOut {
    /// `"keyed"`: the set this engine opens; `"oxv"`: Otzaria's earlier segment set, which it
    /// does not open (`models_installed` empty; an update replaces it).
    format: &'static str,
    generation: u64,
    library_version: u32,
    library_release_tag: String,
    segments: usize,
    slots_live: u64,
    bytes_on_disk: u64,
    needs_compaction: bool,
    model_family: String,
    models_installed: Vec<String>,
}

impl VectorsInfoOut {
    fn keyed(i: VectorsInfo) -> Self {
        Self {
            format: "keyed",
            generation: i.generation,
            library_version: i.library_version,
            library_release_tag: i.library_release_tag,
            segments: i.segments,
            slots_live: i.slots_live,
            bytes_on_disk: i.bytes_on_disk,
            needs_compaction: i.needs_compaction,
            model_family: i.model_family,
            models_installed: i.models_installed,
        }
    }
}

/// What `vectors_dir` holds without opening it: `VectorsInfo` with `format` (`"keyed"`, or
/// `"oxv"` for Otzaria's earlier format, read as such, not as a damaged set), or `null`
/// (the JSON value) when nothing is installed. Null pointer on error (a damaged set).
///
/// # Safety
/// `dir` valid for `dir_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_vectors_info(dir: *const u8, dir_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let dir = path_arg(dir, dir_len)?;
        if !keyed_set::is_keyed(&dir) {
            if let Ok(Some(old)) = segment_set::info(&dir) {
                return out(&VectorsInfoOut {
                    format: "oxv",
                    generation: old.generation,
                    library_version: old.library_version,
                    library_release_tag: old.library_release_tag,
                    segments: old.segments.len(),
                    slots_live: old.slots_live,
                    bytes_on_disk: old.bytes_on_disk,
                    needs_compaction: old.needs_compaction,
                    model_family: old.identity.model.family_id,
                    models_installed: Vec::new(),
                });
            }
        }
        out(&Engine::vectors_info(&dir)?.map(VectorsInfoOut::keyed))
    })
}

/// Coverage of the installed set at `dir` against its key file (`Coverage`).
///
/// # Safety
/// `dir` valid for `dir_len`; `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_coverage(dir: *const u8, dir_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&Engine::coverage(&path_arg(dir, dir_len)?, &token(cancel))?))
}

/// The books the set at `dir` covers (`CoveredBooks`).
///
/// # Safety
/// `dir` valid for `dir_len`; `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_covered_books(dir: *const u8, dir_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&Engine::covered_books(&path_arg(dir, dir_len)?, &token(cancel))?))
}

/// A cheap stamp of what `se_sss_covered_books` would return (a string or `null`).
///
/// # Safety
/// `dir` valid for `dir_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_covered_books_stamp(dir: *const u8, dir_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&Engine::covered_books_stamp(&path_arg(dir, dir_len)?)?))
}

/// The span of window `window` of `text` in UTF-16 units (`{"start", "end"}`), or `null`.
///
/// # Safety
/// `text` valid for `text_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_window_span(text: *const u8, text_len: usize, window: u8) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let span = seforim_semantic::window_span(str_arg(text, text_len)?, window);
        out(&span.map(|r| serde_json::json!({ "start": r.start, "end": r.end })))
    })
}

// ── An open engine ──────────────────────────────────────────────────────

/// The library version the open set is for; -1 on error.
///
/// # Safety
/// `engine` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_library_version(engine_: *const Engine) -> i64 {
    sss_guard(-1, || Ok(engine(engine_)?.library_version()? as i64))
}

/// `Info` of the open set.
///
/// # Safety
/// `engine` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_info(engine_: *const Engine) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.info()?))
}

/// `ModelInfo` of the query model.
///
/// # Safety
/// `engine` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_model_info(engine_: *const Engine) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.model_info()))
}

/// Takes up a newer installed generation (`ReloadResult`).
///
/// # Safety
/// `engine` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_reload(engine_: *const Engine) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.reload()?))
}

/// Search by text: `SearchRequest` `{"query", "k", "offset", "books"?}` → `SearchResult`.
///
/// # Safety
/// `engine` live, `request` valid for `request_len`, `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_search(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: SearchRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.search(&r, &token(cancel))?)
    })
}

/// Lines like a line: `SimilarRequest` `{"book_id", "line_index", "k", "books"?}` → `SearchResult`.
///
/// # Safety
/// As `se_sss_search`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_similar(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: SimilarRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.similar(&r, &token(cancel))?)
    })
}

/// Nearest lines to points (texts or vectors): `NearestRequest` → `NearestResponse`.
///
/// # Safety
/// As `se_sss_search`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_nearest(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: NearestRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.nearest(&r, &token(cancel))?)
    })
}

#[derive(serde::Deserialize)]
struct Texts {
    texts: Vec<String>,
    #[serde(default)]
    as_passage: bool,
}

/// Embeds texts: `{"texts": [...], "as_passage": false}` → `[[f32...]...]`.
///
/// # Safety
/// As `se_sss_search`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_embed(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: Texts = in_value(request, request_len)?;
        let texts: Vec<&str> = r.texts.iter().map(String::as_str).collect();
        out(&engine(engine_)?.embed(&texts, r.as_passage, &token(cancel))?)
    })
}

/// Each text's length as a query in model tokens: `{"texts": [...]}` → `QueryTokens`.
///
/// # Safety
/// `engine` live, `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_query_tokens(engine_: *const Engine, request: *const u8, request_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: Texts = in_value(request, request_len)?;
        let texts: Vec<&str> = r.texts.iter().map(String::as_str).collect();
        out(&engine(engine_)?.query_tokens(&texts)?)
    })
}

/// Highlights: `{"query", "texts": [...]}` → `[{"start", "end", "score"} | null, ...]`.
///
/// # Safety
/// As `se_sss_search`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_highlights(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: HighlightRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.highlights(&r, &token(cancel))?)
    })
}

/// The highlights ready now (cached), and which are pending: `QuickHighlights`.
///
/// # Safety
/// `engine` live, `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_highlights_now(engine_: *const Engine, request: *const u8, request_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: HighlightRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.highlights_now(&r)?)
    })
}

/// Compacts the set when the policy says so: `CompactPolicy` (all optional) → `CompactResult`.
///
/// # Safety
/// `engine` live, `policy` valid for `policy_len` (empty = defaults), `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_compact(engine_: *const Engine, policy: *const u8, policy_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let p: CompactPolicy = in_value_or_default(policy, policy_len)?;
        out(&engine(engine_)?.compact(&p, &token(cancel))?)
    })
}

/// Checks every byte of the set: `VerifyResult`.
///
/// # Safety
/// `engine` live, `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_verify(engine_: *const Engine, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.verify(&token(cancel))?))
}

/// Removes the generation before the open one: `RetireResult`.
///
/// # Safety
/// `engine` live, `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_retire_previous(engine_: *const Engine, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.retire_previous(&token(cancel))?))
}

// ── Updates ─────────────────────────────────────────────────────────────

#[derive(serde::Deserialize)]
struct UpdateIn {
    vectors_dir: PathBuf,
    library_version: u32,
    #[serde(default)]
    library_tag: Option<String>,
    catalog_url: String,
    api_base: String,
    #[serde(default)]
    web_base: Option<String>,
    #[serde(default)]
    cached_releases: Option<String>,
    /// Waits before each retry of a cut download, in milliseconds; absent = the defaults.
    #[serde(default)]
    network_retry_delays_ms: Option<Vec<u64>>,
    /// Retry while another install holds the set, after this many ms; absent = the
    /// default; negative = fail with kind `busy` instead.
    #[serde(default)]
    busy_retry_delay_ms: Option<i64>,
    /// The host sends every request (`se_sss_http_next` ...): its own HTTP stack, proxy,
    /// certificates, or a mirror. Absent = the engine's own HTTPS.
    #[serde(default)]
    host_http: bool,
    /// With `host_http`: the host answers from a local source (a mirror folder, a drive):
    /// no page probe, no cached release list, no timeouts, no retries (Otzaria's
    /// `LocalSourceClient`).
    #[serde(default)]
    local_source: bool,
    /// Plan only: stop before the first download; the outcome's `plan` says what the update
    /// would fetch (releases, bytes), for a consent step.
    #[serde(default)]
    check_only: bool,
    /// Update from a mirror folder instead of the network: Otzaria's update mirror
    /// (`otzaria-mirror-api.json`: the releases lists and a file for each download URL), on a
    /// drive or a folder the user filled. A local source; not with `host_http`.
    #[serde(default)]
    mirror_dir: Option<PathBuf>,
}

/// An update started by `se_sss_update_start`: the check itself, and the host's HTTP queue
/// when the host sends the requests.
pub struct SssUpdate {
    update: Update,
    http: Option<Arc<host_http::HostHttp>>,
}

impl SssUpdate {
    fn cancel(&self) {
        self.update.cancel();
        if let Some(http) = &self.http {
            http.close();
        }
    }

    fn http(&self) -> Result<&host_http::HostHttp, Failure> {
        self.http
            .as_deref()
            .ok_or_else(|| "this update does not use the host's HTTP (start it with host_http)".into())
    }
}

/// Starts an update on its own thread (`Engine::check_for_updates`):
/// `{"vectors_dir", "library_version", "library_tag"?, "catalog_url", "api_base",
/// "web_base"?, "cached_releases"?, "network_retry_delays_ms"?, "busy_retry_delay_ms"?,
/// "host_http"?, "local_source"?, "check_only"?, "mirror_dir"?}`.
/// Poll `se_sss_update_progress`, `se_sss_update_cancel`, then `se_sss_update_wait`; free
/// with `se_sss_update_free` (cancels and waits). With `host_http` the host answers the
/// update's requests (`se_sss_http_next`, `_head`, `_body`, `_end`). Null on error.
///
/// # Safety
/// `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_start(request: *const u8, request_len: usize) -> *mut SssUpdate {
    sss_guard(ptr::null_mut(), || {
        let r: UpdateIn = in_value(request, request_len)?;
        if r.local_source && !r.host_http {
            return Err("local_source needs host_http: the host answers from its local source".into());
        }
        if r.mirror_dir.is_some() && r.host_http {
            return Err("mirror_dir and host_http exclude each other: the mirror answers every request".into());
        }
        let mut u = UpdateRequest::new(
            r.vectors_dir,
            r.library_version,
            r.catalog_url,
            ReleaseSource { api_base: r.api_base, web_base: r.web_base, cached_releases: r.cached_releases },
        );
        u.library_tag = r.library_tag;
        if let Some(d) = r.network_retry_delays_ms {
            u.network_retry_delays = d.into_iter().map(Duration::from_millis).collect();
        }
        match r.busy_retry_delay_ms {
            Some(ms) if ms < 0 => u.busy_retry_delay = None,
            Some(ms) => u.busy_retry_delay = Some(Duration::from_millis(ms as u64)),
            None => {}
        }
        let http = r.host_http.then(|| Arc::new(host_http::HostHttp::new(r.local_source)));
        if let Some(http) = &http {
            u.client = Some(Arc::new(host_http::HostClient(http.clone())));
        }
        if let Some(dir) = &r.mirror_dir {
            u.client = Some(Arc::new(mirror::MirrorClient::open(dir).map_err(Error::NotFound)?));
        }
        u.check_only = r.check_only;
        Ok(Box::into_raw(Box::new(SssUpdate { update: Engine::check_for_updates(u), http })))
    })
}

/// The update's `Progress` now.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_progress(update: *const SssUpdate) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&update.as_ref().ok_or("null update")?.update.progress()))
}

/// Asks the update to stop; a request the host is answering is dropped.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_cancel(update: *const SssUpdate) {
    if let Some(u) = update.as_ref() {
        u.cancel();
    }
}

/// Blocks until the update ends: its `UpdateOutcome` once (with `check_only`, its `plan`:
/// `{"releases": [{"release_tag", "from", "to", "bytes", "retrain"}...], "bytes",
/// "model_bytes", "model_label"}`, or null when nothing would be downloaded); or null with the
/// error. With `host_http`, keep answering requests on another thread until the progress
/// leaves `running`.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_wait(update: *const SssUpdate) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let u = update.as_ref().ok_or("null update")?;
        let result = u.update.wait().map_err(Failure::from).and_then(|o| out(&o));
        if let Some(http) = &u.http {
            http.close();
        }
        result
    })
}

/// Cancels the update if it runs, waits, frees.
///
/// # Safety
/// `update` from `se_sss_update_start`, not freed twice, no `se_sss_http_*` call running on it.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_free(update: *mut SssUpdate) {
    if !update.is_null() {
        let u = Box::from_raw(update);
        u.cancel();
        drop(u);
    }
}

// ── Hybrid search ───────────────────────────────────────────────────────

/// Hybrid search (`seforim_engine::search::_hybrid`): the full-text search on `index` and the
/// semantic search on `engine` (null = no vector set: the full-text lines alone, ranked the
/// same way), one ranked page of both. `request`: a `HybridSearchRequest`
/// `{"full_text" | "full_text_request", "semantic": {"query", "k", "offset", "books", "mode",
/// "grouping", "profile", "ranking", "votes"}, "columns"?: {"line_index"?, "section"?, "line_hash"?,
/// "text"?}, "lexical_pool"?, "order"?, "book_order"?}` → a `HybridSearchResult` (wire format:
/// JSON or MessagePack). A line's index in its book is its position less its book's first
/// position unless `columns.line_index` names a u64 column. The list stops at 10,000 lines
/// (`truncated` when it was longer; `has_more` is false at the cap), except a full-text-only
/// search (`mode: lexical`) in books order with no grouping: the regular search in that order,
/// no cap, no scores (`HybridSearchRequest::plain_route`). Null on error
/// (`se_last_error`; a cancellation sets `se_last_error_cancelled`).
///
/// # Safety
/// `index` live, `engine` null or live (`se_sss_open`), `request` valid for `request_len`,
/// `token` null or live (`se_cancel_token_new`).
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_search(
    index: *const seforim_engine::LineIndex,
    engine: *const Engine,
    request: *const u8,
    request_len: usize,
    token: *const seforim_engine::CancelToken,
) -> *mut c_char {
    super::guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let r: seforim_engine::HybridSearchRequest = in_value(request, request_len)?;
        let result = index.hybrid_search(&r, engine.as_ref(), token.as_ref().cloned()).map_err(|e| e.to_string())?;
        out_value(&result)
    })
}

// ── The host's HTTP ─────────────────────────────────────────────────────

/// The next request the update needs the host to send, waiting up to `wait_ms` for one:
/// `{"id", "method": "GET" | "HEAD", "url", "headers": [[name, value]...],
/// "follow_redirects", "timeout_ms"}` (`timeout_ms` null: a download, no ceiling), or
/// `null` (the JSON value) when none came. The host sends it with its own HTTP stack (a
/// mirror maps the URL to its own source), then answers with `se_sss_http_head`, the body
/// with `se_sss_http_body`, and `se_sss_http_end`; or only `se_sss_http_end` with an error.
/// An HTTP error status is a response, not an error. Requests may come several at a time.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_http_next(update: *const SssUpdate, wait_ms: u32) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let http = update.as_ref().ok_or("null update")?.http()?;
        out(&http.next(Duration::from_millis(u64::from(wait_ms))))
    })
}

/// The response to request `id`: its status and headers (`[[name, value]...]`, empty = none).
/// 0: go on with the body; 1: the update no longer wants it (stop sending); -1 on error.
///
/// # Safety
/// `update` live, `headers` valid for `headers_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_http_head(update: *const SssUpdate, id: u64, status: u16, headers: *const u8, headers_len: usize) -> i32 {
    sss_guard(-1, || {
        let http = update.as_ref().ok_or("null update")?.http()?;
        let headers: Vec<(String, String)> = in_value_or_default(headers, headers_len)?;
        Ok(http.head(id, status, headers)?)
    })
}

/// The next bytes of request `id`'s body, in order. 0: taken; 1: the update no longer wants
/// the body (stop sending); 2: the update's buffer is full and stayed full for `wait_ms`
/// (send the same bytes again); -1 on error.
///
/// # Safety
/// `update` live, `data` valid for `len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_http_body(update: *const SssUpdate, id: u64, data: *const u8, len: usize, wait_ms: u32) -> i32 {
    sss_guard(-1, || {
        let http = update.as_ref().ok_or("null update")?.http()?;
        let bytes = if len == 0 {
            &[][..]
        } else if data.is_null() {
            return Err("null data".into());
        } else {
            std::slice::from_raw_parts(data, len)
        };
        Ok(http.body(id, bytes, Duration::from_millis(u64::from(wait_ms)))?)
    })
}

/// Ends request `id`: `error` empty (null, 0) when the body is complete; else why the call
/// failed (no connection, refused certificate, cut off), before the head or within the body.
/// 0: done; 1: the update no longer wanted it; -1 on error.
///
/// # Safety
/// `update` live, `error` valid for `error_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_http_end(update: *const SssUpdate, id: u64, error: *const u8, error_len: usize) -> i32 {
    sss_guard(-1, || {
        let http = update.as_ref().ok_or("null update")?.http()?;
        let error = str_arg(error, error_len)?;
        Ok(http.end(id, (!error.is_empty()).then(|| error.to_string()))?)
    })
}

mod host_http {
    //! The update's requests sent by the host: `HostClient` puts each on a queue the host
    //! takes from (`se_sss_http_next`), and reads the answer the host feeds back, the body
    //! through a bounded buffer, so a download never sits in memory whole.

    use seforim_semantic::http::Method;
    use seforim_semantic::{HttpClient, HttpRequest, HttpResponse};
    use std::collections::{HashMap, VecDeque};
    use std::io::{self, Read};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    /// How long the engine waits for a host that went quiet (a response head with no ceiling
    /// of its own, or the next bytes of a body), as the built-in client's stall timeout; a
    /// local source has none.
    const STALL: Duration = Duration::from_secs(30);
    /// Body bytes the host may send ahead of the update's reads.
    const BUFFER: usize = 8 << 20;

    /// A request's answer: `head` once the host gave it, then the body.
    #[derive(Default)]
    struct Call {
        head: Option<Result<(u16, Vec<(String, String)>), String>>,
        chunks: VecDeque<Vec<u8>>,
        /// Bytes of the first chunk read already.
        read: usize,
        buffered: usize,
        /// `Some(None)`: the body is complete; `Some(Some(e))`: it was cut off.
        end: Option<Option<String>>,
    }

    #[derive(Default)]
    struct State {
        closed: bool,
        next_id: u64,
        queue: VecDeque<serde_json::Value>,
        calls: HashMap<u64, Call>,
    }

    pub struct HostHttp {
        local: bool,
        state: Mutex<State>,
        changed: Condvar,
    }

    /// Not `Interrupted`, which readers retry for ever.
    fn stopped() -> io::Error {
        io::Error::other("the update was stopped")
    }

    impl HostHttp {
        pub fn new(local: bool) -> Self {
            Self { local, state: Mutex::default(), changed: Condvar::new() }
        }

        fn lock(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Waits for a change until `deadline` (none: for ever); `false` once it has passed.
        fn wait<'a>(&self, guard: MutexGuard<'a, State>, deadline: Option<Instant>) -> (MutexGuard<'a, State>, bool) {
            match deadline {
                None => (self.changed.wait(guard).unwrap_or_else(|e| e.into_inner()), true),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return (guard, false);
                    }
                    let (guard, _) = self.changed.wait_timeout(guard, deadline - now).unwrap_or_else(|e| e.into_inner());
                    (guard, true)
                }
            }
        }

        /// No more requests or answers: every wait ends.
        pub fn close(&self) {
            let mut state = self.lock();
            state.closed = true;
            state.queue.clear();
            state.calls.clear();
            drop(state);
            self.changed.notify_all();
        }

        pub fn next(&self, wait: Duration) -> Option<serde_json::Value> {
            let deadline = Some(Instant::now() + wait);
            let mut state = self.lock();
            loop {
                if let Some(request) = state.queue.pop_front() {
                    return Some(request);
                }
                if state.closed {
                    return None;
                }
                let (s, more) = self.wait(state, deadline);
                state = s;
                if !more {
                    return None;
                }
            }
        }

        pub fn head(&self, id: u64, status: u16, headers: Vec<(String, String)>) -> Result<i32, String> {
            let mut state = self.lock();
            let Some(call) = state.calls.get_mut(&id) else { return Ok(1) };
            if call.head.is_some() {
                return Err(format!("request {id} has its head already"));
            }
            call.head = Some(Ok((status, headers)));
            drop(state);
            self.changed.notify_all();
            Ok(0)
        }

        pub fn body(&self, id: u64, bytes: &[u8], wait: Duration) -> Result<i32, String> {
            let deadline = Some(Instant::now() + wait);
            let mut state = self.lock();
            loop {
                let Some(call) = state.calls.get_mut(&id) else { return Ok(1) };
                match (&call.head, &call.end) {
                    (None, _) => return Err(format!("request {id}: body before its head")),
                    (_, Some(_)) => return Err(format!("request {id}: body after its end")),
                    _ => {}
                }
                if bytes.is_empty() {
                    return Ok(0);
                }
                if call.buffered < BUFFER {
                    call.buffered += bytes.len();
                    call.chunks.push_back(bytes.to_vec());
                    drop(state);
                    self.changed.notify_all();
                    return Ok(0);
                }
                let (s, more) = self.wait(state, deadline);
                state = s;
                if !more {
                    return Ok(2);
                }
            }
        }

        pub fn end(&self, id: u64, error: Option<String>) -> Result<i32, String> {
            let mut state = self.lock();
            let Some(call) = state.calls.get_mut(&id) else { return Ok(1) };
            if call.end.is_some() {
                return Err(format!("request {id} has ended already"));
            }
            match (&call.head, error) {
                (None, error) => {
                    call.head = Some(Err(error.unwrap_or_else(|| "the host gave no response".into())));
                }
                (Some(_), error) => call.end = Some(error),
            }
            drop(state);
            self.changed.notify_all();
            Ok(0)
        }

        fn forget(&self, id: u64) {
            let mut state = self.lock();
            state.calls.remove(&id);
            state.queue.retain(|r| r["id"] != id);
            drop(state);
            self.changed.notify_all();
        }
    }

    /// The update's client: every request goes to the host.
    pub struct HostClient(pub Arc<HostHttp>);

    impl HttpClient for HostClient {
        fn send(&self, request: &HttpRequest) -> io::Result<HttpResponse> {
            let http = &self.0;
            let mut state = http.lock();
            if state.closed {
                return Err(stopped());
            }
            let id = state.next_id;
            state.next_id += 1;
            state.queue.push_back(serde_json::json!({
                "id": id,
                "method": match request.method { Method::Get => "GET", Method::Head => "HEAD" },
                "url": request.url,
                "headers": request.headers,
                "follow_redirects": request.follow_redirects,
                "timeout_ms": request.timeout.map(|t| t.as_millis() as u64),
            }));
            state.calls.insert(id, Call::default());
            http.changed.notify_all();
            let deadline = (!http.local).then(|| Instant::now() + request.timeout.unwrap_or(STALL));
            loop {
                if state.closed {
                    return Err(stopped());
                }
                match state.calls.get(&id).and_then(|c| c.head.clone()) {
                    Some(Ok((status, headers))) => {
                        drop(state);
                        let body = Body { http: http.clone(), id };
                        return Ok(HttpResponse { status, headers, body: Box::new(body) });
                    }
                    Some(Err(error)) => {
                        drop(state);
                        http.forget(id);
                        return Err(io::Error::new(io::ErrorKind::ConnectionAborted, error));
                    }
                    None => {}
                }
                let (s, more) = http.wait(state, deadline);
                state = s;
                if !more {
                    drop(state);
                    http.forget(id);
                    return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{}: the host did not answer", request.url)));
                }
            }
        }

        fn is_local_source(&self) -> bool {
            self.0.local
        }
    }

    /// A response's body, as the host sends it.
    struct Body {
        http: Arc<HostHttp>,
        id: u64,
    }

    impl Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let http = &self.http;
            let deadline = (!http.local).then(|| Instant::now() + STALL);
            let mut state = http.lock();
            loop {
                if state.closed {
                    return Err(stopped());
                }
                let call = state.calls.get_mut(&self.id).ok_or_else(stopped)?;
                if let Some(front) = call.chunks.front() {
                    let rest = &front[call.read..];
                    let n = buf.len().min(rest.len());
                    buf[..n].copy_from_slice(&rest[..n]);
                    if n == rest.len() {
                        call.chunks.pop_front();
                        call.read = 0;
                    } else {
                        call.read += n;
                    }
                    call.buffered -= n;
                    drop(state);
                    http.changed.notify_all();
                    return Ok(n);
                }
                match &call.end {
                    Some(None) => return Ok(0),
                    Some(Some(error)) => return Err(io::Error::new(io::ErrorKind::ConnectionAborted, error.clone())),
                    None => {}
                }
                let (s, more) = http.wait(state, deadline);
                state = s;
                if !more {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "the host sent no bytes for 30 s"));
                }
            }
        }
    }

    impl Drop for Body {
        fn drop(&mut self) {
            self.http.forget(self.id);
        }
    }
}

mod mirror {
    //! Updates from a mirror folder (a drive, a folder the user filled), never the network:
    //! Otzaria's update mirror (`otzaria-mirror-api.json`, format 1, its `LibraryMirror` and
    //! `LibraryMirrorHttpClient`): the index lists each mirrored GitHub repository's release
    //! list (GitHub's JSON, newest first, `latest` optional) and maps each download URL to a
    //! file (`path` relative to the folder, `size`, `sha256` optional). This client answers
    //! the update's URLs from it as GitHub would: the releases API (pages, `latest`, `tags/`),
    //! the files with `Range`; anything else is 404. A local source: no page probe, no
    //! timeouts, no retries.

    use seforim_semantic::http::Method;
    use seforim_semantic::{HttpClient, HttpRequest, HttpResponse};
    use serde_json::Value;
    use std::collections::HashMap;
    use std::fs::File;
    use std::io::{self, Read, Seek, SeekFrom};
    use std::path::{Component, Path, PathBuf};
    use std::sync::Mutex;

    /// The index file at the mirror's root.
    pub const INDEX: &str = "otzaria-mirror-api.json";
    /// The index format read.
    const FORMAT: u64 = 1;
    const API_HOST: &str = "api.github.com";
    const DEFAULT_PER_PAGE: usize = 30;
    const MAX_PER_PAGE: usize = 100;

    struct Repository {
        releases: PathBuf,
        latest: Option<String>,
    }

    struct MirrorFile {
        path: PathBuf,
        size: u64,
        sha256: Option<String>,
    }

    pub struct MirrorClient {
        root: PathBuf,
        repositories: HashMap<String, Repository>,
        files: HashMap<String, MirrorFile>,
        releases: Mutex<HashMap<PathBuf, Vec<Value>>>,
    }

    fn invalid(what: impl std::fmt::Display) -> String {
        format!("the mirror's index {INDEX} is not valid: {what}")
    }

    /// A URL's key: scheme and host in lower case, the path's segments decoded; no query.
    fn url_key(url: &str) -> Option<String> {
        let url = url::Url::parse(url).ok()?;
        let host = url.host_str()?.to_ascii_lowercase();
        let segments: Vec<String> = url
            .path_segments()
            .map(|s| s.map(|x| percent_encoding::percent_decode_str(x).decode_utf8_lossy().into_owned()).collect())
            .unwrap_or_default();
        Some(format!("{}://{host}/{}", url.scheme().to_ascii_lowercase(), segments.join("/")))
    }

    /// `relative` (`a/b/c`) under `root`; refused when it could leave it.
    fn resolve(root: &Path, relative: &Value) -> Result<PathBuf, String> {
        let relative = relative.as_str().filter(|r| !r.is_empty()).ok_or_else(|| invalid("a path is missing"))?;
        let bad = relative.starts_with('/')
            || relative.contains('\\')
            || relative.contains(':')
            || relative
                .split('/')
                .any(|s| s.is_empty() || s == "." || s == ".." || (cfg!(windows) && (s.ends_with('.') || s.ends_with(' '))));
        if bad {
            return Err(invalid(format!("the path {relative} leaves the mirror")));
        }
        Ok(relative.split('/').fold(root.to_path_buf(), |p, s| p.join(s)))
    }

    /// `path` opened only as a regular file reached through directories, no link on the way.
    fn open_plain(root: &Path, path: &Path) -> io::Result<File> {
        let relative = path.strip_prefix(root).map_err(|_| io::Error::other("the file is outside the mirror"))?;
        let mut current = root.to_path_buf();
        let parts: Vec<_> = relative.components().collect();
        for (i, part) in parts.iter().enumerate() {
            let Component::Normal(name) = part else {
                return Err(io::Error::other("the file is outside the mirror"));
            };
            current.push(name);
            let kind = std::fs::symlink_metadata(&current)?.file_type();
            let fits = if i + 1 == parts.len() { kind.is_file() } else { kind.is_dir() };
            if !fits {
                return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} is not a plain file of the mirror", current.display())));
            }
        }
        File::open(path)
    }

    fn response(status: u16, headers: Vec<(String, String)>, body: Box<dyn Read + Send>) -> HttpResponse {
        HttpResponse { status, headers, body }
    }

    fn json(value: &Value, head: bool) -> HttpResponse {
        let bytes = if head { Vec::new() } else { value.to_string().into_bytes() };
        response(200, vec![("content-type".into(), "application/json; charset=utf-8".into())], Box::new(io::Cursor::new(bytes)))
    }

    fn status(code: u16) -> HttpResponse {
        let body = br#"{"message":"Not available offline"}"#.to_vec();
        response(code, vec![("content-type".into(), "application/json; charset=utf-8".into())], Box::new(io::Cursor::new(body)))
    }

    /// `Range: bytes=a-b` read as an HTTP server does: `None` the whole file, `Some(None)`
    /// unsatisfiable, `Some(Some((start, end_inclusive)))`.
    fn range(header: Option<&str>, length: u64) -> Option<Option<(u64, u64)>> {
        let spec = header?.trim().strip_prefix("bytes=")?;
        let (first, last) = spec.split_once('-')?;
        let (first, last) = (first.trim(), last.trim());
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if (!first.is_empty() && !digits(first)) || (!last.is_empty() && !digits(last)) {
            return None;
        }
        let (first, last) = (first.parse::<u64>().ok(), last.parse::<u64>().ok());
        match first {
            None => {
                let n = last?;
                if n == 0 || length == 0 {
                    return Some(None);
                }
                Some(Some((length.saturating_sub(n), length - 1)))
            }
            Some(first) => {
                if last.is_some_and(|l| l < first) {
                    return None;
                }
                if first >= length {
                    return Some(None);
                }
                Some(Some((first, last.unwrap_or(length - 1).min(length - 1))))
            }
        }
    }

    impl MirrorClient {
        /// Reads and checks the index at `root`.
        pub fn open(root: &Path) -> Result<Self, String> {
            let root = std::path::absolute(root).map_err(|e| format!("{}: {e}", root.display()))?;
            let index = root.join(INDEX);
            let mut text = String::new();
            open_plain(&root, &index)
                .and_then(|mut f| f.read_to_string(&mut text))
                .map_err(|e| format!("the mirror at {} has no readable {INDEX}: {e}", root.display()))?;
            let json: Value = serde_json::from_str(&text).map_err(invalid)?;
            let version = json["formatVersion"].as_u64().ok_or_else(|| invalid("formatVersion"))?;
            if version > FORMAT {
                return Err(format!("the mirror's index is format {version}; this engine reads format {FORMAT}"));
            }
            let (Some(repositories_json), Some(files_json)) = (json["repositories"].as_object(), json["files"].as_object()) else {
                return Err(invalid("repositories / files"));
            };
            let mut repositories = HashMap::new();
            for (key, value) in repositories_json {
                let parts: Vec<&str> = key.split('/').collect();
                if parts.len() != 2 || parts.iter().any(|p| p.is_empty()) || !value.is_object() {
                    return Err(invalid(format!("repository {key}")));
                }
                let latest = match &value["latest"] {
                    Value::Null => None,
                    Value::String(tag) => Some(tag.clone()),
                    _ => return Err(invalid(format!("repository {key}: latest"))),
                };
                repositories.insert(key.to_ascii_lowercase(), Repository { releases: resolve(&root, &value["releases"])?, latest });
            }
            let mut files = HashMap::new();
            for (url, value) in files_json {
                let key = url_key(url).ok_or_else(|| invalid(format!("the URL {url}")))?;
                let size = value["size"].as_u64().ok_or_else(|| invalid(format!("{url}: size")))?;
                let sha256 = match &value["sha256"] {
                    Value::Null => None,
                    Value::String(s) if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => Some(s.to_ascii_lowercase()),
                    _ => return Err(invalid(format!("{url}: sha256"))),
                };
                files.insert(key, MirrorFile { path: resolve(&root, &value["path"])?, size, sha256 });
            }
            Ok(Self { root, repositories, files, releases: Mutex::default() })
        }

        /// A repository's release list, each asset without a `digest` given the file's
        /// SHA-256 from the index, as GitHub reports it.
        fn releases(&self, repository: &Repository) -> io::Result<Vec<Value>> {
            let mut cache = self.releases.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(list) = cache.get(&repository.releases) {
                return Ok(list.clone());
            }
            let mut text = String::new();
            open_plain(&self.root, &repository.releases)?.read_to_string(&mut text)?;
            let Ok(Value::Array(mut list)) = serde_json::from_str::<Value>(&text) else {
                return Err(io::Error::new(io::ErrorKind::InvalidData, invalid("a release list is not GitHub's JSON")));
            };
            if !list.iter().all(Value::is_object) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, invalid("a release list is not GitHub's JSON")));
            }
            for release in &mut list {
                if let Some(assets) = release["assets"].as_array_mut() {
                    for asset in assets.iter_mut().filter(|a| a.is_object() && !a["digest"].is_string()) {
                        let sha = asset["browser_download_url"]
                            .as_str()
                            .and_then(url_key)
                            .and_then(|k| self.files.get(&k))
                            .and_then(|f| f.sha256.clone());
                        if let Some(sha) = sha {
                            asset["digest"] = format!("sha256:{sha}").into();
                        }
                    }
                }
            }
            cache.insert(repository.releases.clone(), list.clone());
            Ok(list)
        }

        fn api(&self, url: &url::Url, head: bool) -> io::Result<HttpResponse> {
            let segments: Vec<String> = url
                .path_segments()
                .map(|s| s.filter(|x| !x.is_empty()).map(|x| percent_encoding::percent_decode_str(x).decode_utf8_lossy().into_owned()).collect())
                .unwrap_or_default();
            if segments.len() < 4 || segments[0] != "repos" || segments[3] != "releases" {
                return Ok(status(404));
            }
            let key = format!("{}/{}", segments[1], segments[2]).to_ascii_lowercase();
            let Some(repository) = self.repositories.get(&key) else { return Ok(status(404)) };
            let releases = self.releases(repository)?;
            let by_tag = |tag: &str| releases.iter().find(|r| r["tag_name"] == tag).cloned();
            let body = match &segments[4..] {
                [] => {
                    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).and_then(|(_, v)| v.parse::<i64>().ok());
                    let per_page = param("per_page").unwrap_or(DEFAULT_PER_PAGE as i64).clamp(1, MAX_PER_PAGE as i64) as usize;
                    let page = param("page").unwrap_or(1).max(1) as usize;
                    Some(Value::Array(releases.iter().skip((page - 1).saturating_mul(per_page)).take(per_page).cloned().collect()))
                }
                [latest] if latest == "latest" => match &repository.latest {
                    Some(tag) => by_tag(tag),
                    None => releases.iter().find(|r| r["draft"] != true && r["prerelease"] != true).cloned(),
                },
                [tags, tag] if tags == "tags" => by_tag(tag),
                _ => None,
            };
            Ok(body.map_or_else(|| status(404), |b| json(&b, head)))
        }

        fn file(&self, file: &MirrorFile, request: &HttpRequest, head: bool) -> io::Result<HttpResponse> {
            let mut source = open_plain(&self.root, &file.path)?;
            let length = source.metadata()?.len();
            // A cut file counts as missing: a download would resume from it and fail only at
            // the final check.
            if length != file.size {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} in the mirror is {length} bytes, its index says {}", file.path.display(), file.size),
                ));
            }
            let mut headers: Vec<(String, String)> =
                vec![("accept-ranges".into(), "bytes".into()), ("content-type".into(), "application/octet-stream".into())];
            if let Some(sha) = &file.sha256 {
                headers.push(("etag".into(), format!("\"{sha}\"")));
            }
            let asked = request.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("range")).map(|(_, v)| v.as_str());
            let (status, start, end) = match range(asked, length) {
                None => (200, 0, length),
                Some(None) => {
                    headers.push(("content-range".into(), format!("bytes */{length}")));
                    return Ok(response(416, headers, Box::new(io::empty())));
                }
                Some(Some((start, last))) => {
                    headers.push(("content-range".into(), format!("bytes {start}-{last}/{length}")));
                    (206, start, last + 1)
                }
            };
            headers.push(("content-length".into(), (end - start).to_string()));
            if head {
                return Ok(response(status, headers, Box::new(io::empty())));
            }
            source.seek(SeekFrom::Start(start))?;
            Ok(response(status, headers, Box::new(source.take(end - start))))
        }
    }

    impl HttpClient for MirrorClient {
        fn send(&self, request: &HttpRequest) -> io::Result<HttpResponse> {
            let head = request.method == Method::Head;
            let Ok(url) = url::Url::parse(&request.url) else { return Ok(status(404)) };
            if url.host_str().is_some_and(|h| h.eq_ignore_ascii_case(API_HOST)) {
                return self.api(&url, head);
            }
            match url_key(&request.url).and_then(|k| self.files.get(&k)) {
                Some(file) => self.file(file, request, head),
                None => Ok(status(404)),
            }
        }

        fn is_local_source(&self) -> bool {
            true
        }
    }
}

// ── Without a set ───────────────────────────────────────────────────────

/// The format of what `vectors_dir` holds, without opening it: `"keyed"` (the set this
/// engine opens), `"oxv"` (Otzaria's earlier segment set, which it does not; an update
/// replaces it), `"unknown"` (something it cannot read: damaged, or a newer format), or
/// `null` (the JSON value) when nothing is installed.
///
/// # Safety
/// `dir` valid for `dir_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_vectors_format(dir: *const u8, dir_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let dir = path_arg(dir, dir_len)?;
        out(&set_format(&dir))
    })
}

fn set_format(dir: &Path) -> Option<&'static str> {
    if keyed_set::is_keyed(dir) {
        return Some("keyed");
    }
    match segment_set::info(dir) {
        Ok(Some(_)) => return Some("oxv"),
        Ok(None) if matches!(keyed_set::info(dir), Ok(None)) => return None,
        _ => {}
    }
    Some("unknown")
}

#[derive(serde::Deserialize)]
struct ModelCheckIn {
    model_dir: PathBuf,
    /// The ONNX graph's file name in `model_dir`; absent: the installed model's own
    /// (`package.json`), else the one `.onnx` file there.
    #[serde(default)]
    graph: Option<String>,
    #[serde(default)]
    onnx_runtime: Option<PathBuf>,
    /// The text embedded as a query; absent: a short Hebrew word.
    #[serde(default)]
    text: Option<String>,
}

/// What `se_sss_model_check` loaded and ran.
#[derive(serde::Serialize)]
struct ModelCheck {
    family_id: String,
    checksum: String,
    quantization: String,
    tokenizer_checksum: String,
    embedding_dim: u32,
    graph: PathBuf,
    /// The embedding backend that ran (`onnx`; the test build's stand-in otherwise).
    backend: Option<String>,
    /// The query vector's norm: 1 for a vector the engine accepted (it normalizes each).
    norm: f32,
    load_ms: u64,
    embed_ms: u64,
}

/// The graph in `dir`: the installed model's (`package.json`), else the one `.onnx` file.
fn model_graph(dir: &Path) -> Result<PathBuf, Failure> {
    if let Ok(bytes) = std::fs::read(dir.join("package.json")) {
        if let Some(graph) = serde_json::from_slice::<serde_json::Value>(&bytes).ok().and_then(|v| v["graph"].as_str().map(str::to_owned)) {
            return Ok(dir.join(graph));
        }
    }
    let entries = std::fs::read_dir(dir).map_err(|e| Error::NotFound(format!("cannot read {}: {e}", dir.display())))?;
    let graphs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "onnx"))
        .collect();
    match graphs.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(Error::ModelMissing(format!("{} holds no .onnx graph", dir.display())).into()),
        _ => Err(format!("{} holds several .onnx graphs: name one (`graph`)", dir.display()).into()),
    }
}

fn model_check(r: ModelCheckIn, cancel: &CancellationToken) -> Result<ModelCheck, Failure> {
    use otzaria_semantic_search::errors::SemanticSearchError;
    use otzaria_semantic_search::semantic::backend::Pooling;
    use otzaria_semantic_search::semantic::embedding::{EmbeddingConfig, EmbeddingDeployment, EmbeddingRuntime};
    use otzaria_semantic_search::semantic::model_package::validate_model;
    use otzaria_semantic_search::semantic::recipe::{query_input, EmbeddingTextRecipe, TextNormalizationRecipe};
    use otzaria_semantic_search::semantic::versioning::ModelIdentity;
    let engine_error = |e: SemanticSearchError| Failure::Api(Error::from(e));
    let identity_path = r.model_dir.join("model.json");
    let bytes = std::fs::read(&identity_path)
        .map_err(|e| Error::ModelMissing(format!("cannot read {}: {e}", identity_path.display())))?;
    let family: ModelIdentity = serde_json::from_slice(&bytes)
        .map_err(|e| Error::Invalid(format!("{} is not a model identity: {e}", identity_path.display())))?;
    let graph = match &r.graph {
        Some(name) => r.model_dir.join(name),
        None => model_graph(&r.model_dir)?,
    };
    let checksum = validate_model(&graph)
        .map_err(|e| engine_error(e.into()))?
        .checksum()
        .to_string();
    let package = family
        .query_packages
        .iter()
        .find(|p| p.checksum == checksum)
        .cloned()
        .ok_or_else(|| {
            Error::Invalid(format!(
                "the graph {} (package {checksum}) is not one of the query packages of family {}",
                graph.display(),
                family.family_id
            ))
        })?;
    let text_recipe = EmbeddingTextRecipe::from_version(family.embedding_text_version).map_err(|e| engine_error(e.into()))?;
    let normalization = TextNormalizationRecipe::from_version(family.normalization_version).map_err(|e| engine_error(e.into()))?;
    let pooling = Pooling::parse(&family.pooling).map_err(|e| engine_error(e.into()))?;
    let deployment = EmbeddingDeployment { onnx_runtime: r.onnx_runtime.clone(), ..Default::default() }
        .for_text_recipe(family.embedding_text_version);
    let mut runtime = EmbeddingRuntime::with_deployment(
        EmbeddingConfig {
            model_path: graph.clone(),
            embedding_dim: family.embedding_dim,
            pooling,
            max_tokens: family.max_tokens,
            batch_size: 1,
        },
        deployment,
    );
    if cancel.is_cancelled() {
        return Err(Error::Cancelled.into());
    }
    let started = std::time::Instant::now();
    runtime.load().map_err(|e| engine_error(e.into()))?;
    let load_ms = started.elapsed().as_millis() as u64;
    if runtime.tokenizer_checksum() != Some(family.tokenizer_checksum.as_str()) {
        return Err(Error::Invalid(format!(
            "the model's tokenizer is not the one family {} declares ({})",
            family.family_id, family.tokenizer_checksum
        ))
        .into());
    }
    if cancel.is_cancelled() {
        return Err(Error::Cancelled.into());
    }
    let text = query_input(text_recipe, normalization, r.text.as_deref().unwrap_or("בדיקה"))
        .map_err(|e| engine_error(e.into()))?;
    let started = std::time::Instant::now();
    let vector = runtime
        .embed_one_capped(&text, family.query_max_tokens.unwrap_or(family.max_tokens))
        .map_err(|e| engine_error(e.into()))?;
    let embed_ms = started.elapsed().as_millis() as u64;
    if vector.len() != family.embedding_dim as usize {
        return Err(Error::Invalid(format!(
            "the model gave a vector of {} values, and family {} declares {}",
            vector.len(),
            family.family_id,
            family.embedding_dim
        ))
        .into());
    }
    Ok(ModelCheck {
        family_id: family.family_id,
        checksum,
        quantization: package.quantization,
        tokenizer_checksum: family.tokenizer_checksum,
        embedding_dim: family.embedding_dim,
        graph,
        backend: runtime.backend_id().map(str::to_owned),
        norm: vector.iter().map(|x| x * x).sum::<f32>().sqrt(),
        load_ms,
        embed_ms,
    })
}

/// Loads a query model with no vector set and embeds one text with it, as a search would:
/// `{"model_dir", "graph"?, "onnx_runtime"?, "text"?}` → `{"family_id", "checksum",
/// "quantization", "tokenizer_checksum", "embedding_dim", "graph", "backend", "norm",
/// "load_ms", "embed_ms"}`. `model_dir` holds the model's files and its `model.json` (a
/// catalogue download, or an installed `models/<checksum>/`); `onnx_runtime` is the host's
/// ONNX Runtime library, so a host proves its own runtime against the real model. Refused
/// (kinds `model_missing`, `onnx_runtime_unavailable`, `invalid`, `engine`) when it does not
/// load or run. ONNX Runtime stays loaded in the process: a later call or open with another
/// runtime path is refused.
///
/// # Safety
/// `request` valid for `request_len`; `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_model_check(request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: ModelCheckIn = in_value(request, request_len)?;
        out(&model_check(r, &token(cancel))?)
    })
}

/// A combined result list paged in order (`seforim_engine::HybridSession`, Otzaria's pagination
/// session): `request` as for [`se_hybrid_search`] (its `k` / `offset` unused). Free with
/// `se_hybrid_session_free`. Null on error.
///
/// # Safety
/// `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_session_new(request: *const u8, request_len: usize) -> *mut seforim_engine::HybridSession {
    super::guard(ptr::null_mut(), || {
        let r: seforim_engine::HybridSearchRequest = in_value(request, request_len)?;
        Ok(Box::into_raw(Box::new(seforim_engine::HybridSession::new(r))))
    })
}

/// The page `offset .. offset + k` of `session` (a `HybridSearchResult`, with `has_more`), on
/// `index` and `engine` (null = no vector set); the pages continue the lines shown (under
/// grouping no line shows twice). A page asked after the index or the vector set changed since
/// the session's first window fails, when it needs a wider window, with an error naming a stale
/// session: start a new one (pages served from the lines held never fail so). Null
/// on error (`se_last_error`; a cancellation sets `se_last_error_cancelled`).
///
/// # Safety
/// `index` live, `engine` null or live, `session` live and used by one thread at a time,
/// `token` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_session_page(
    index: *const seforim_engine::LineIndex,
    engine: *const Engine,
    session: *mut seforim_engine::HybridSession,
    offset: usize,
    k: usize,
    token: *const seforim_engine::CancelToken,
) -> *mut c_char {
    super::guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let session = session.as_mut().ok_or("null session")?;
        let result = index
            .hybrid_page(session, offset, k, engine.as_ref(), token.as_ref().cloned())
            .map_err(|e| e.to_string())?;
        out_value(&result)
    })
}

/// Replaces the session's votes (`[{"text", "relevant"}...]`): the lines not yet shown are
/// ranked again at the next page. 0, or -1 on error.
///
/// # Safety
/// `session` live; `votes` valid for `votes_len`.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_session_set_votes(
    session: *mut seforim_engine::HybridSession,
    votes: *const u8,
    votes_len: usize,
) -> i32 {
    super::guard(-1, || {
        let session = session.as_mut().ok_or("null session")?;
        let votes: Vec<seforim_engine::search::_hybrid::Vote> = in_value(votes, votes_len)?;
        session.set_votes(votes);
        Ok(0)
    })
}

/// `host_texts`: gives the session the texts of lines a page asked for (its `need_texts`):
/// `count` line ids and their UTF-8 texts as parallel pointer and length arrays (a null text of
/// length 0 is empty). Ask for the page again after. 0, or -1 on error.
///
/// # Safety
/// `session` live and used by one thread at a time; `ids`, `texts` and `lens` valid for `count`.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_session_add_texts(
    session: *mut seforim_engine::HybridSession,
    ids: *const u64,
    texts: *const *const u8,
    lens: *const usize,
    count: usize,
) -> i32 {
    super::guard(-1, || {
        let session = session.as_mut().ok_or("null session")?;
        if count == 0 {
            return Ok(0);
        }
        if ids.is_null() || texts.is_null() || lens.is_null() {
            return Err("null array".into());
        }
        let ids = std::slice::from_raw_parts(ids, count);
        let texts = std::slice::from_raw_parts(texts, count);
        let lens = std::slice::from_raw_parts(lens, count);
        let mut given = Vec::with_capacity(count);
        for i in 0..count {
            let text = if texts[i].is_null() {
                if lens[i] != 0 {
                    return Err("null text".into());
                }
                String::new()
            } else {
                String::from_utf8(std::slice::from_raw_parts(texts[i], lens[i]).to_vec())
                    .map_err(|_| "a text is not valid UTF-8")?
            };
            given.push((ids[i], text));
        }
        session.add_texts(given);
        Ok(0)
    })
}

/// Frees a session (null is ignored).
///
/// # Safety
/// `session` null or from `se_hybrid_session_new`, not used after.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_session_free(session: *mut seforim_engine::HybridSession) {
    if !session.is_null() {
        drop(Box::from_raw(session));
    }
}
}
pub use sss::*;

// The user-regex plan and matchers (se_regex_plan, se_term_regex_*, se_line_regex_*).
mod regex_text {
//! C ABI of the engine's user-regex analysis and matchers, for a host that shows a
//! `/.../` query's matches in a line's text: the query's plan (its kind and folded
//! patterns, `seforim_engine::search::_regex::plan`), a whole-term matcher of one word
//! pattern (`regex::WholeTermRegex`) and the line matcher of a pattern that spans
//! spaces (`regex::parse_line` + `line::LineView`).

use std::ffi::c_char;
use std::ptr;

use seforim_engine::search::_regex::line::{LinePlan, LineView};
use seforim_engine::search::_regex::{self as regex, UserRegexKind, WholeTermRegex};

use super::{guard, out_value, str_arg};

/// The plan of a user regex query (`/.../`, as the engine reads it in search): JSON
/// `{kind, pattern, words, reason}`. `kind`: `invalid` (`reason` says why), `word` (one
/// word, `words` = its pattern), `words` (several words, each a word pattern) or `line`
/// (spans spaces: match it on a line's text with `se_line_regex_open`). `pattern` is
/// the whole folded pattern (Rust regex syntax; an edge `^` / `$` printed `\A` / `\z`).
/// Returns a JSON string (free with `se_string_free`), null on error.
///
/// # Safety
/// `query` must be valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_regex_plan(query: *const u8, len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let plan = regex::plan(str_arg(query, len)?);
        let kind = match plan.kind {
            UserRegexKind::Invalid => "invalid",
            UserRegexKind::SingleWord => "word",
            UserRegexKind::WordSequence => "words",
            UserRegexKind::CrossSpace => "line",
        };
        #[derive(serde::Serialize)]
        struct Plan {
            kind: &'static str,
            pattern: String,
            words: Vec<String>,
            reason: Option<String>,
        }
        out_value(&Plan { kind, pattern: plan.pattern, words: plan.words, reason: plan.reason })
    })
}

/// The line matcher of a user regex query of kind `line` (see `se_regex_plan`). Null
/// (with `se_last_error`) for any other kind or a pattern that cannot compile. Free
/// with `se_line_regex_free`.
///
/// # Safety
/// `query` must be valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_line_regex_open(query: *const u8, len: usize) -> *mut LinePlan {
    guard(ptr::null_mut(), || {
        let plan = regex::parse_line(str_arg(query, len)?).map_err(|e| e.to_string())?;
        Ok(Box::into_raw(Box::new(plan)))
    })
}

/// The matches of a line matcher in `text` (a line's text, markup included): JSON
/// `[[start, end], ...]`, UTF-16 offsets into `text`. Returns a JSON string (free with
/// `se_string_free`), null on error.
///
/// # Safety
/// `matcher` must come from `se_line_regex_open`; `text` valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_line_regex_find(matcher: *const LinePlan, text: *const u8, len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let plan = matcher.as_ref().ok_or("null matcher")?;
        let view = LineView::of(str_arg(text, len)?, true);
        let found: Vec<(u32, u32)> = plan.find(&view.text).iter().map(|r| view.source_range(r)).collect();
        out_value(&found)
    })
}

/// Frees a line matcher (null is ignored).
///
/// # Safety
/// `matcher` must come from `se_line_regex_open` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn se_line_regex_free(matcher: *mut LinePlan) {
    if !matcher.is_null() {
        drop(Box::from_raw(matcher));
    }
}

/// A whole-term matcher of one word pattern of a plan (`se_regex_plan` `words`):
/// a term matches only as a whole, case-insensitively, in linear time. Null (with
/// `se_last_error`) when the pattern does not compile. Free with `se_term_regex_free`.
///
/// # Safety
/// `pattern` must be valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_term_regex_open(pattern: *const u8, len: usize) -> *mut WholeTermRegex {
    guard(ptr::null_mut(), || {
        let regex = WholeTermRegex::new(str_arg(pattern, len)?)?;
        Ok(Box::into_raw(Box::new(regex)))
    })
}

/// 1 when the whole `term` matches, 0 when not, -1 on error.
///
/// # Safety
/// `matcher` must come from `se_term_regex_open`; `term` valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_term_regex_is_match(matcher: *const WholeTermRegex, term: *const u8, len: usize) -> i32 {
    guard(-1, || {
        let regex = matcher.as_ref().ok_or("null matcher")?;
        Ok(i32::from(regex.is_match(str_arg(term, len)?)))
    })
}

/// Frees a whole-term matcher (null is ignored).
///
/// # Safety
/// `matcher` must come from `se_term_regex_open` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn se_term_regex_free(matcher: *mut WholeTermRegex) {
    if !matcher.is_null() {
        drop(Box::from_raw(matcher));
    }
}
}
pub use regex_text::*;

// zstd frames decoded with a database's dictionaries (se_zstd_decoder_*).
mod zstd_dict {
//! C ABI of a zstd decoder over a database's dictionaries (seforim.db `zstd_dict`: each
//! line's content is one zstd frame naming its dictionary id). The engine links zstd
//! already (static), so a host reading seforim.db needs no system libzstd: the Dart
//! package's ready-made sqlite data source decodes through these calls by default.
//! One decoder per thread (it is not shared).

use std::collections::HashMap;
use std::ptr;

use zstd_safe::{DCtx, DDict};

use super::guard;

/// A frame that declares more content than this is refused (the largest line of the
/// library today is ~1.3 MB; Otzaria's own decoder has the same cap).
const MAX_CONTENT_BYTES: u64 = 16 * 1024 * 1024;

const DICT_MAGIC: u32 = 0xEC30_A437;

/// A zstd decompression context and the dictionaries added to it, by dictionary id.
pub struct ZstdDictDecoder {
    dctx: DCtx<'static>,
    dicts: HashMap<u32, DDict<'static>>,
    out: Vec<u8>,
}

/// A decoder with no dictionary yet (`se_zstd_decoder_add_dict`). Free with
/// `se_zstd_decoder_free`. Null (with `se_last_error`) when zstd cannot allocate.
#[no_mangle]
pub extern "C" fn se_zstd_decoder_open() -> *mut ZstdDictDecoder {
    guard(ptr::null_mut(), || {
        let dctx = DCtx::try_create().ok_or("ZSTD_createDCtx failed")?;
        Ok(Box::into_raw(Box::new(ZstdDictDecoder { dctx, dicts: HashMap::new(), out: Vec::new() })))
    })
}

/// Adds one dictionary (a `zstd_dict.dict` row: a zstd dictionary with its magic and the
/// id zstd stamped into it). Returns that id (a dictionary whose id is already loaded is
/// kept as it was), -1 on error (no dictionary magic, too short).
///
/// # Safety
/// `decoder` must come from `se_zstd_decoder_open`; `dict` valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_zstd_decoder_add_dict(decoder: *mut ZstdDictDecoder, dict: *const u8, len: usize) -> i64 {
    guard(-1, || {
        let decoder = decoder.as_mut().ok_or("null decoder")?;
        if dict.is_null() || len < 8 {
            return Err("zstd_dict row too short".into());
        }
        let bytes = std::slice::from_raw_parts(dict, len);
        if u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) != DICT_MAGIC {
            return Err("zstd_dict row lacks dictionary magic".into());
        }
        let id = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        if !decoder.dicts.contains_key(&id) {
            // copies the dictionary
            let ddict = DDict::try_create(bytes).ok_or_else(|| format!("zstd dictionary {id} could not be loaded"))?;
            decoder.dicts.insert(id, ddict);
        }
        Ok(i64::from(id))
    })
}

/// Decodes one frame with the dictionary its header names. Returns the decoded bytes
/// (owned by the decoder, valid until its next call; `*out_len` their length; never
/// null on success), null (with `se_last_error`) when the frame is not a zstd frame with
/// a dictionary id, its dictionary was not added, its content size is unknown or over
/// 16 MiB, or it does not decode.
///
/// # Safety
/// `decoder` must come from `se_zstd_decoder_open`; `frame` valid for `len` bytes;
/// `out_len` writable.
#[no_mangle]
pub unsafe extern "C" fn se_zstd_decode(decoder: *mut ZstdDictDecoder, frame: *const u8, len: usize, out_len: *mut usize) -> *const u8 {
    guard(ptr::null(), || {
        let decoder = decoder.as_mut().ok_or("null decoder")?;
        if out_len.is_null() {
            return Err("null out_len".into());
        }
        let src: &[u8] = if frame.is_null() { &[] } else { std::slice::from_raw_parts(frame, len) };
        if src.len() < 4 || u32::from_le_bytes([src[0], src[1], src[2], src[3]]) != 0xFD2F_B528 {
            return Err("not a zstd frame".into());
        }
        let id = zstd_safe::get_dict_id_from_frame(src).ok_or("zstd frame carries no dictionary id")?.get();
        let ddict = decoder.dicts.get(&id).ok_or_else(|| format!("dictionary {id} not in zstd_dict"))?;
        let size = match zstd_safe::get_frame_content_size(src) {
            Ok(Some(n)) if n <= MAX_CONTENT_BYTES => n as usize,
            Ok(Some(n)) => return Err(format!("bad zstd content size {n}")),
            _ => return Err("bad zstd content size (unknown)".into()),
        };
        decoder.out.clear();
        decoder.out.reserve(size.max(1));
        let n = decoder.dctx.decompress_using_ddict(&mut decoder.out, src, ddict).map_err(|code| format!("zstd: {}", zstd_safe::get_error_name(code)))?;
        if n != size {
            return Err(format!("zstd: {n} bytes decoded, the frame declares {size}"));
        }
        *out_len = n;
        Ok(if n == 0 { ptr::NonNull::<u8>::dangling().as_ptr() as *const u8 } else { decoder.out.as_ptr() })
    })
}

/// Frees a decoder and its dictionaries (null is ignored).
///
/// # Safety
/// `decoder` must come from `se_zstd_decoder_open` and not be used afterwards.
#[no_mangle]
pub unsafe extern "C" fn se_zstd_decoder_free(decoder: *mut ZstdDictDecoder) {
    if !decoder.is_null() {
        drop(Box::from_raw(decoder));
    }
}
}
pub use zstd_dict::*;

use std::cell::RefCell;
use std::ffi::{c_char, CString};
use std::path::PathBuf;
use std::ptr;

use seforim_engine::{
    CancelToken, ExtraKind, ExtraValue, CompletionOptions, CompletionSession, HitLines, LineDoc, LineIndex, LineWriter, SearchOptions, SearchRequest, SearchResult, Snippet, WordWindow,
};

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
    static LAST_CANCELLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn set_error(message: impl std::fmt::Display) {
    let cancelled = message.to_string() == seforim_engine::Error::Cancelled.to_string();
    LAST_CANCELLED.with(|c| c.set(cancelled));
    let text = message.to_string().replace('\0', " ");
    LAST_ERROR.with(|e| *e.borrow_mut() = CString::new(text).unwrap_or_default());
}

/// The calling thread's last error message ("" when none).
#[no_mangle]
pub extern "C" fn se_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

/// Frees a string returned by the engine.
///
/// # Safety
/// `s` must come from this library and not be freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_string_free(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}

/// Library version, for diagnostics. Static; do not free.
#[no_mangle]
pub extern "C" fn se_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}

/// Build information, for diagnostics (crash reports, "which build is this"): a JSON object
/// `{"version", "abi", "git_sha", "target", "profile", "features": {"onnx", "faiss", "semantic_test"}}`.
/// `git_sha` is the commit the library was built from (empty when the build knew none; see
/// build.rs). Always JSON text, whatever the wire format. Static; do not free.
#[no_mangle]
pub extern "C" fn se_build_info() -> *const c_char {
    static INFO: std::sync::OnceLock<CString> = std::sync::OnceLock::new();
    INFO.get_or_init(|| {
        let info = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "abi": SE_ABI_VERSION,
            "git_sha": env!("SEFORIM_BUILD_SHA"),
            "target": env!("SEFORIM_BUILD_TARGET"),
            "profile": env!("SEFORIM_BUILD_PROFILE"),
            "features": {
                "onnx": cfg!(feature = "onnx"),
                "faiss": cfg!(feature = "faiss"),
                "semantic_test": cfg!(feature = "semantic-test"),
            },
        });
        CString::new(info.to_string()).expect("JSON has no NUL")
    })
    .as_ptr()
}

/// The C ABI version. Bump it on EVERY change to the C ABI (a function
/// added, removed or renamed, a signature, a struct layout, a JSON shape or
/// an enum / flag value the hosts read). The C# and Dart packages carry the
/// value they were built for (`NativeAbi.Expected` / `seforimAbiVersion`) and
/// refuse to load a library with another value. `dev/release/check_sync.py`
/// fails CI when the three disagree.
pub const SE_ABI_VERSION: u32 = 89; // 89: se_index_close_wait / se_shared_index_close_wait (close and join the index's FM sidecar repair, background merge, page warmer and search stream producers; the shared one waits only as the last holder); 88: combined search: a full-text-only search (`mode: lexical`) in books order with no grouping is the regular search in that order (no fusion, no 10,000-line cap: offsets and `has_more` past it, hits with no scores); a `host_texts` session asks for texts only when the resolved ranking has a phrase / rare-word bonus or identical-text grouping keys by text; `otzaria_relevance` scores only an unexpanded word by BM25 alone (an expanded one in the tiers), `typed_phrase` applies in an adjacent phrase with an expanded word; 87: combined search request `otzaria_ranking` (Otzaria 7.6.2's default ranking: rank fusion k 60, no text bonuses, and its lexical order: each word once per line, adjacent words as its exact phrase); 86: se_search_count (a search's totals without its hits, Otzaria's count / countByBook), se_index_first_values (a u64 column's first value per line id); search options `divine_name_spellings` (false: a divine name's other spellings not searched), `alternatives_as_phrases` (a word's alternative of several words is an adjacent ordered phrase in its place), `cap_in_scope` (the expansion cap counts only terms in the book / range filter), exclude `same_section_adjacent` (a negative phrase drops only a section holding it adjacent), relevance_params `typed_phrase` (bonus for the typed words adjacent); 85: lines built of parts, opt-in per schema: the text field's tokenizer `hebrew_parts` / `hebrew_marked_parts` reads a text whose parts are joined by U+001F (each part's words 1024 positions after the previous part's, the cross-line edges the first part's, a line regex's candidates from its fixed words), index info `text_parts`; 84: se_build_info (version, ABI, git commit, target, profile and features of the library, JSON); 83: open flag SE_OPEN_NO_MERGE (se_index_open_ex / se_shared_index_open_ex: no background merge restart, writers without automatic merges, no page warmer), se_writer_close_wait (close and wait for running merges), se_index_format (the engine's index format number), se_set_search_threads (search thread limit), a caught panic's error names its reason and location; 82: 82: combined search request `host_texts` (the host gives the full-text pool lines' texts: a session page answers `need_texts`, the host calls se_hybrid_session_add_texts and asks again; the texts feed the phrase / rare-word bonuses and, without a vector set, the identical-text key), a full-text line's identical-text key is the semantic side's (its first window's key) when a vector set is open, se_hybrid_search refuses `host_texts`; 81: se_zstd_decoder_open / _add_dict / _free and se_zstd_decode (zstd frames decoded with a database's dictionaries, seforim.db `zstd_dict`: the engine's own zstd, no system libzstd); 80: se_search_count_batch_passing (se_search_count_batch plus which texts passed and were counted: the host locates only those); 79: combined search: the full-text side is the regular search held open (best BM25 score first, sorted as read): a session reads on in it for a wider window instead of searching again; it holds at most 10,001 full-text lines; `fulltext_total` is every full-text line when the new `fulltext_total_exact` (plain words: always), else the lines read so far (a phrase or distance whose list was cut); 78: combined search: grouped lines (`merged`) carry `semantic_score` / `window` when the semantic side found them, a promoted lead its own scores and source (`both` when both sides found it), a semantic-only search the semantic side can serve no line of (`sources: user`, ranges covering no library book) returns no hits with `fallback_reason` (no longer the full-text hits); 77: se_find_in_texts: each text its own document (`break_at` gone, cross-line / same-section matching, books, catalog places, resume, sources and order do not apply; matches in the given order); se_search_count_batch / _pairs on a line regex keep at most 100,000 matching lines (Otzaria's MAX_LINE_HITS): the count that meets one more drops it and the hits after it (se_search_hit_count shrinks), ends the stream and sets info `truncated`; a line regex's stream waits for the host (bounded) and a cancelled one ends without delivering a batch (pull reads the cancel); 76: combined search: the filters hold for grouped lines too (a lead out of them gives its place to its first grouped line in them), `position_ranges` narrow the semantic side to the books they cover, a session page served from the lines held never fails as stale (only one that needs a wider window); 75: combined search result field `order_truncated` renamed `truncated` (any list cut at 10,000 lines; `has_more` false at the cap), the semantic side's lines pass the full-text side's `position_ranges` / `skip_positions` (none for `sources: user`), a session page after the index or the vector set changed fails (stale session), session pages under grouping never repeat a line; 74: combined search paging session (se_hybrid_session_new / _page / _set_votes / _free: the pages continue the lines shown, Otzaria's pagination session), result field `has_more`; 73: semantic updates through the host (update options `host_http` with se_sss_http_next / _head / _body / _end, `local_source`, `check_only` with the outcome's `plan`: releases, bytes, model_bytes, model_label; `mirror_dir`: an Otzaria update mirror folder the user has), se_sss_vectors_format (keyed / oxv / unknown), vectors_info `format` (an oxv set reads as format oxv, not as damage), se_sss_model_check (a query model and ONNX Runtime checked with no set); 72: se_hybrid_search (one call: the full-text search on an index and the semantic search on an se_sss engine, ranked as one list by SeforimSemanticSearch's coordinator; votes, grouping, books order, paging); 71: library search runs a line regex (search option `line_regex`, Otzaria's line kind: candidates from the pattern's fixed words, decided by the host's texts through se_search_locate_batch / se_search_count_batch, count_needs_text true); se_find_in_texts (the library search's words + flags on texts with no index, all matches marked); 70: one index directory, several processes (index/locks.rs): se_index_open_ex / se_shared_index_open_ex / se_docs_open_ex (flag SE_OPEN_READ_ONLY), se_index_changed / _reload_if_changed, se_docs_changed / _reload_if_changed, se_update_lock_take / _free, se_update_owner; writers, the background merge and the FM sidecar repair take the directory's update lock (busy across processes: an error starting with `busy: `), a create over an index open elsewhere replaces it in place when the schema is the same (busy otherwise); 69: the user documents layer leaves the engine (app usage): se_user_id_base, se_user_index_create / _open / _handle / _close, se_index_attach_user / _users, se_writer_put_document, se_writer_doc_begin / _lines / _end, se_writer_delete_documents, se_index_documents, se_index_line_sources, se_index_line_texts, index info `user_index` and search option `path_prefixes` removed, ids from 2^62 no longer refused; generic se_shared_index_create / _open / _handle / _close, se_index_attach_peers, se_index_set_rules, se_writer_add_lines_values (values of the schema's own columns), se_index_stored_texts; 68: Otzaria's text helpers leave the engine (they are Dart in otzaria/lib): se_text_helper, se_matcher_open / _find / _free and se_book_content_fingerprint removed, feature `otzaria` gone; se_regex_plan (a user regex query's kind and folded patterns), se_term_regex_open / _is_match / _free (a whole-term matcher of one word pattern) and se_line_regex_open / _find / _free (the line matcher of a pattern that spans spaces, UTF-16 ranges) added; 67: the old semantic C ABI removed (its code lives on branch old-semantic): se_vectors_*, se_semantic_search / _nearest / _moved_query / _artifact_check, se_hybrid_*, se_knn_*, se_query_*, se_oxv_*, se_passage_*, se_live_keys_*, se_writer_book_chunk_keys, se_index_line_hashes; writers no longer write the chunk-recipe columns; 66: SeforimSemanticSearch C ABI (se_sss_*, src/sss.rs): open / close, vectors_info, coverage, covered_books (+ stamp), window_span, library_version, info, model_info, reload, search, similar, nearest, embed, query_tokens, highlights, highlights_now, compact, verify, retire_previous, update_start / _progress / _cancel / _wait / _free, cancel tokens, se_sss_last_error (kind JSON); 65: se_vectors_verify (Otzaria verifySemanticVectors, the sidecar scrub: a failing segment condemned by its verdict file `segments/<id>.corrupt`; opens, dir info and installs pass a condemned generation over; installs and compactions settle verdicts; a compaction condemns a damaged source); 64: autocomplete session (se_completion_open / _set_text / _add_texts / _next / _close); 63: hybrid page / window meta `group_count` (Otzaria 7.6.1: under grouping the groups, `total_count` their lines) and `timings` (Otzaria SemanticTimings: expansions, lexical_ms, semantic_ms, embed_ms, scan_ms, resolve_ms, fuse_ms, hydrate_ms, page_ms, total_ms; absent in the fallback without a vector set); 62: Otzaria 7.6.1 hybrid `grouping` (same_section / identical_text; hit `merged_count`, `merged`), `order` (relevance / catalogue / generation with `book_ranks`), `metadata_bonus` per book, se_hybrid_set_lexical_count (a later page turns the lexical count on); 61: Otzaria semanticCoveredBooks (se_vectors_covered_books, se_vectors_coverage_add_named_book_rows, coverage book JSON `name`; coverage counts live vectors only, alias rows through a live vector), retirePreviousSemanticGeneration / retirePreviousOpenedSemanticGeneration (se_vectors_retire_previous), se_vectors_compact refuses a policy out of range (`invalid`, policy.<option>); 60: se_semantic_nearest (Otzaria semanticNearest: points, top_k, books, exclude, min_score, best / per-point pools, max_candidates, rescore), se_hybrid_set_vector (Otzaria votes on a session: unshown results ranked again), se_semantic_moved_query (Otzaria's Rocchio vote vector), hybrid option `lexical_count` and meta `lexical_count_skipped`; 59: se_semantic_artifact_check (Otzaria openSemanticArtifact identity check: model.json vs the set identity, the graph package checksum among query_packages, tokenizer checksum, dims); 58: se_query_embed_batch (texts as a query or a stored passage, Otzaria semanticEmbed(texts, asPassage)), se_query_tokens_batch, se_query_token_counts (Otzaria semanticQueryTokens); Otzaria embedding_text_version 4; 57: semantic query model (se_query_runtime_init, se_query_model_open / _close / _dims, se_query_embed, se_query_tokens: Otzaria model.json and Pardes pardes-model.json); 56: se_docs_writer_add_batch (a compact binary batch of documents: strings once, field names once, varint numbers; indexed exactly as se_docs_writer_add); 55: streamed user document put (se_writer_doc_begin / se_writer_doc_lines / se_writer_doc_end: a document's lines fed in batches, one open document per writer, a commit while one is open fails); 54: se_search_hit_positions (lazy matched-token positions of chosen hits, from the index positions); 53: Lucene byte-vector index searched as Lucene 10.5 does (se_knn_open / _close / _info / _search / _prefetch; Pardes's pardes.vec.lucene); 52: se_docs_search takes a cancel token (null = none); documents query `fuzzy` takes optional `max_expansions` (one cap over the whole index) and `expansion_rank` (`edits` | `relative_similarity`: Lucene's order, terms of similarity <= 0 dropped); 51: documents search request `presence` (terms whose presence is read per match as a bit set), se_docs_matches_presence_words / se_docs_matches_presence; request `flags` (sub-queries whose match is read per match as a bit set), se_docs_matches_flag_words / se_docs_matches_flags; 50: search option `relevance_params` (the relevance order's scoring parameters `tier_boosts`, `fuzzy_exact`, `fuzzy_exact_bm25`, `fuzzy_lexical`, `fuzzy_edit`, `fuzzy_phrase`, each optional; unset = the previous ranking); 49: se_writer_put_document lines take `scope_key` (the index within the document of the line opening the line's scope, the host's value; absent = the line's own scope) instead of `section_id`, unknown line fields are refused; the engine no longer applies the heading rule to user documents (hosts apply ScopeKeys); 48: the library takes words + flags only (appendix H step 5): search options `query`, `user_regex`, `words` and `exclude.query` / `exclude.words` removed, phrase alternatives take `terms` (words) instead of `query`, a string alternative / form is a plain word (no syntax read), a request is the SearchOptions form when it has `terms`; se_user_regex_kind removed (the app decides a regex's kind); 47: search option `terms` (appendix H: the words with their flags, no query syntax; beside the transitional `query`, never both) with word flags `wildcard`, `ftslib_grammar`, `regex`, `exclude`, `phrase`, `gap_to_next`, alternatives / forms as a string or a word object, and `line_regex`; a request with `terms` is the SearchOptions form; 46: a user regex of several words is AND-ed word walks (distance / order only from the distance options, no longer Otzaria's adjacent ordered Sequence): se_user_regex_kind returns "words" instead of "sequence"; 45: the line kind of user regex is rejected in library search (an unsupported error; it runs in one book's text): se_search_line_status, se_search_line_match_batch, se_search_line_scan_batch and se_search_copy_line_hits removed (se_user_regex_kind still returns "line"); 44: a line's scope key is the host's value: se_writer_add_line parameter `section_of` -> `scope_key`, SE_LINE_HAS_SECTION_OF -> SE_LINE_HAS_SCOPE_KEY (2, the value itself, no longer an anchor line), SeLineRecord.section_of -> scope_key (layout unchanged); the engine no longer computes sections (no heading rule: without the flag a line is its own scope); se_index_scope_of / se_index_scope_before (as searches see the index) and se_writer_scope_of / se_writer_scope_before (the last commit only) read stored scope values back; 43: the line index runs on a host-declared schema: se_index_create / se_user_index_create options are `{"schema": <schema spec>}` (required; `positions` / `keep_marks` keys removed, read from the text field), roles `marked`, `first_word`, `last_word` in the schema spec, an index without a stored schema spec does not open (rebuild); 42: the generic documents index over a host-declared schema (se_docs_create / _open / _close / _info / _reload, se_docs_writer_open / _add / _delete / _commit / _rollback / _merge / _close, se_docs_search, se_docs_matches_free / _count / _addresses / _scores / _column_size / _numbers / _blobs / _positions_size / _positions / _document, se_docs_terms); 41: se_writer_refresh (the lines added so far become searchable on this handle without a commit: near-real-time search during a build; C# LineWriter.Refresh, Dart IndexWriter.refresh); 40: search option `skip_positions` (base64 bitmap of catalog positions the caller holds: such lines are no hits; FtsLib's skipPositions); 39: optional MessagePack wire format (se_set_wire_format / se_wire_format, SE_WIRE_JSON 0 default, SE_WIRE_MSGPACK 1, process-wide): every JSON result becomes a length-prefixed MessagePack blob (8-byte LE length, then rmp-serde named maps with the JSON keys) freed with se_msgpack_free, and every JSON request is read as MessagePack; nothing goes through JSON on that path; 38: opt-in per-hit BM25 score over the union's global statistics (search option `with_scores`, se_search_copy_scores; not with order "relevance"); 37: user indexes as a SET (issue #44): se_index_attach_users (any number, one search over their union, a user index may lead the set so no library is needed), documents carry their PATH (JSON `key` is now `path`; `key` still read by se_writer_put_document), path-prefix filter `path_prefixes` in the search options, se_writer_put_document `store_text` (false = the host supplies the text), `stored` in documents / line sources, se_user_id_base is 2^62 and ids are 2^62 + (hash of the path << 22) + line (unique across every user index), se_index_attach_user replaces the whole set; 36: se_writer_add_line / SeLineRecord field `section_id` becomes `section_of` (flag 2 `SE_LINE_HAS_SECTION_OF`: the line whose section a footnote line takes); the engine computes each line's section by Otzaria's rule (a new section at each heading line), hosts no longer feed TOC entries; 35: Otzaria-compat option `otzaria_compat` of se_semantic_search / se_hybrid_open options (default off; re-check of column hits, search plans, line hash uses, moved windows), result fields `unverified` / `stale`, hit field `stale`, hybrid meta `unverified`, se_vectors_library_changed; 34: host rows' notes (se_vectors_add_rows / se_hybrid_add_rows) carry `row` (index in the call) and `line_index` = the database lineIndex; the resolver reads a line from its whole book's rows (Otzaria's whole-book read); 33: se_index_line_hashes (index columns `line_hash` per line and `text_hash` per book, Otzaria's lineHash / textHash; identical-text grouping from the index); 32: lazy semantic resolver like Otzaria (issue #18): index column `chunk_key` (se_writer_book_chunk_keys at build and per-book update), se_vectors_add_rows / se_hybrid_add_rows (`need_rows` of se_semantic_search / se_hybrid_page / se_hybrid_window), se_vectors_map_book / se_vectors_map_book_rows / se_vectors_set_mapping removed, info `books_mapped` = set books the index holds; 31: se_vectors_coverage_add_book_rows (a coverage book from its raw rows + notes, Otzaria semantic_coverage), se_passage_window_texts (a semantic hit's embedded window text, Otzaria embedded_window_texts), se_vectors_book_lines (a book's lines and heading-count sections as Otzaria indexes them), live keys for compaction (se_live_keys_open / _add_book_rows / _free, se_vectors_compact takes `live`: Otzaria's live_library_version re-anchoring), issue #18; 30: search word option `fuzzy_distance` (0..=2, 0 = Otzaria's distance-0 fuzzy word), hybrid `fuzzy_max_distance` 0 accepted (Otzaria's smart search; several words on an index without positions: the adjacency boost from the line texts); 29: hybrid session options `retrieval`, `lexical_mode`, `fuzzy_max_distance`, `match_nikud`, `match_teamim`; page fields `lexical_truncated`, `total_count`, `counts_are_exact`, `requested_mode`, `executed_mode`, `semantic_available`, `fallback_reason`, `fallback_kind`, `candidate_window_truncated`, `stale_dropped`; hit fields `matched_window`, `section_id`; no vector set = Otzaria's lexical fallback; se_hybrid_window (otzaria_search_engine 7.2.0 search_semantic port, issue #18); 28: se_vectors_coverage_add_book requires one section per line, a passage target's missing section means no context window (Otzaria context_window); 27: semantic passage highlights (se_passage_plan, se_passage_mark), vector set directory info and coverage (se_vectors_dir_info, se_vectors_coverage_open / _add_book / _result / _free; vector install error kind `missing`), otzaria_search_engine 7.2.0 port (issue #18); 26: search request fuzzy group field `exact_quotes` (default off: Otzaria's quote-transparent fuzzy rule); 25: se_search_group_terms, index highlight matchers (se_matcher_open kinds index_highlight / index_fuzzy / index_smart, se_text_helper ops fuzzy_index_highlight_tokens / smart_index_highlight_words); 24: Otzaria's text / query helpers (se_text_helper, se_matcher_open / _find / _free, se_book_content_fingerprint, otzaria_search_engine 7.2.0 port); 23: se_vectors_compact (vector set compaction, Otzaria sidecar port, issue #18); 22: se_hybrid_open options `ranking` (Otzaria's RankingProfile) and `foundational_books` replace `fusion` / the penalties (issue #18); 21: Otzaria's hybrid search session (se_hybrid_open, se_hybrid_page, se_hybrid_add_texts, se_hybrid_close; se_search_fuse_semantic removed, issue #18); 20: se_vectors_install report `needs_compaction` (Otzaria sidecar compaction policy, issue #18); 19: user index (se_user_index_create / _open / _handle / _close, se_index_attach_user, se_writer_put_document, se_writer_delete_documents, se_index_documents, se_index_line_sources, se_index_line_texts, se_user_id_base), search option `sources`, info `user_index` (issue #44); 18: se_oxv_verify and se_vectors_install take a cancel token, se_vectors_install the query model's model.json (issue #18); 17: se_oxv_verify, se_vectors_install (vector set install, Otzaria sidecar port, issue #18); 16: se_vectors_map_book_rows (Otzaria's text check + newline-row split, issue #18); 15: semantic search like Otzaria over its own vector set (se_vectors_open, se_vectors_close, se_vectors_map_book, se_vectors_set_mapping; se_vectors_info / se_semantic_search JSON changed; se_vectors_update and se_vectors_import_oxv removed, issue #18); 14: search options `position_ranges`, `decline_over_cap`, `substring`, info `declined` (issue G-K1); 13: Otzaria vector import (se_oxv_expand, se_oxv_info, se_vectors_import_oxv), several vectors (chunks) per line (se_vectors_update `chunks`, hit `chunk`, info `vectors`, option `chunk_penalty`, issue #18); 12: se_index_release_memory (issue #40); 11: semantic search (se_vectors_update, se_vectors_info, se_semantic_search, se_search_fuse_semantic)

/// The C ABI version of this library (see [`SE_ABI_VERSION`]).
#[no_mangle]
pub extern "C" fn se_abi_version() -> u32 {
    SE_ABI_VERSION
}

/// The file path this library was loaded from (UTF-8, null-terminated;
/// static, do not free; "" when the OS cannot tell). Hosts that load the
/// library through a packaging layer (Dart native assets) open it again by
/// this path, and name it in load errors.
#[no_mangle]
pub extern "C" fn se_native_library_path() -> *const c_char {
    static PATH: std::sync::OnceLock<CString> = std::sync::OnceLock::new();
    PATH.get_or_init(|| CString::new(module_path::own_path().unwrap_or_default().replace('\0', " ")).unwrap_or_default())
        .as_ptr()
}

mod module_path {
    #[cfg(windows)]
    pub fn own_path() -> Option<String> {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetModuleHandleExW(flags: u32, address: *const u16, module: *mut *mut c_void) -> i32;
            fn GetModuleFileNameW(module: *mut c_void, name: *mut u16, size: u32) -> u32;
        }
        const FROM_ADDRESS: u32 = 0x4;
        const UNCHANGED_REFCOUNT: u32 = 0x2;
        let mut module = std::ptr::null_mut();
        let anchor = super::se_abi_version as *const u16;
        // SAFETY: plain Win32 calls with valid out pointers and a buffer of the size passed.
        unsafe {
            if GetModuleHandleExW(FROM_ADDRESS | UNCHANGED_REFCOUNT, anchor, &mut module) == 0 {
                return None;
            }
            let mut buf = vec![0u16; 32768];
            let n = GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) as usize;
            if n == 0 || n >= buf.len() {
                return None;
            }
            Some(String::from_utf16_lossy(&buf[..n]))
        }
    }

    #[cfg(unix)]
    pub fn own_path() -> Option<String> {
        use std::ffi::{c_char, c_void, CStr};
        #[repr(C)]
        struct DlInfo {
            fname: *const c_char,
            fbase: *mut c_void,
            sname: *const c_char,
            saddr: *mut c_void,
        }
        extern "C" {
            fn dladdr(addr: *const c_void, info: *mut DlInfo) -> i32;
        }
        let mut info = DlInfo { fname: std::ptr::null(), fbase: std::ptr::null_mut(), sname: std::ptr::null(), saddr: std::ptr::null_mut() };
        // SAFETY: dladdr fills `info`; fname points into the loader's static data.
        unsafe {
            if dladdr(super::se_abi_version as *const c_void, &mut info) == 0 || info.fname.is_null() {
                return None;
            }
            Some(CStr::from_ptr(info.fname).to_string_lossy().into_owned())
        }
    }

    #[cfg(not(any(windows, unix)))]
    pub fn own_path() -> Option<String> {
        None
    }
}

/// Otzaria's query sanitizer step `keep_second_of_paired_readings`: every
/// paired reading `(X) [Y]` (ketiv and qere) in `query` becomes ` Y `, as the
/// engine's query parser does. A host that numbers the query's words itself
/// (per-word options, per-pair spacing) runs it first, so its words are the
/// engine's. Free the result (`ptr + out_len`) with `se_bytes_free`; null on error.
///
/// # Safety
/// `query` must be valid for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_reduce_paired_readings(query: *const u8, len: usize, out_len: *mut usize) -> *mut u8 {
    guard(ptr::null_mut(), || {
        let q = str_arg(query, len)?;
        if out_len.is_null() {
            return Err("null out_len".into());
        }
        Ok(out_bytes(seforim_engine::reduce_paired_readings(q).into_owned(), out_len))
    })
}

/// Frees bytes returned by the engine with their length (`ptr + out_len`
/// outputs such as `se_reduce_paired_readings`).
///
/// # Safety
/// `data` / `len` must come from this library and not be freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_bytes_free(data: *mut u8, len: usize) {
    if !data.is_null() {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(data, len)));
    }
}

/// Owned bytes for a `ptr + out_len` output. Never null on success: an
/// empty text is a dangling, non-null pointer with length 0 (still freed).
unsafe fn out_bytes(s: String, out_len: *mut usize) -> *mut u8 {
    let bytes = s.into_bytes().into_boxed_slice();
    *out_len = bytes.len();
    Box::into_raw(bytes) as *mut u8
}

/// Ids cross the ABI as u64 but live in 0..=i64::MAX (see the module docs).
fn check_id(name: &str, value: u64) -> Result<u64, String> {
    if value > i64::MAX as u64 {
        Err(format!("{name} {value} is out of range: ids are 0..=9223372036854775807 (i64::MAX)"))
    } else {
        Ok(value)
    }
}

#[doc(hidden)]
pub unsafe fn str_arg<'a>(ptr: *const u8, len: usize) -> Result<&'a str, String> {
    if ptr.is_null() {
        return if len == 0 { Ok("") } else { Err("null string".into()) };
    }
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len))
        .map_err(|_| "string is not valid UTF-8".to_string())
}

fn out_string(s: String) -> *mut c_char {
    CString::new(s.replace('\0', " "))
        .map(CString::into_raw)
        .unwrap_or(ptr::null_mut())
}

// ── Wire format (ABI 39) ────────────────────────────────────────────────

/// Wire format 0: JSON text (the default). Every structured result is a
/// NUL-terminated UTF-8 JSON string (free with `se_string_free`) and every
/// structured request is UTF-8 JSON.
pub const SE_WIRE_JSON: u32 = 0;
/// Wire format 1: MessagePack. Every structured result (every function whose
/// docs say "JSON", with the same map keys and shapes) is a MessagePack blob
/// instead: the pointer returned points at an 8-byte little-endian length N,
/// then N bytes of MessagePack (maps with string keys; free with
/// `se_msgpack_free`, never `se_string_free`). Every structured request (search
/// options / request, index options, documents, keys, notes, helper requests)
/// is read as MessagePack bytes of the same shape (empty = the default where
/// the JSON form allows empty). Plain-text results (`se_last_error`,
/// `se_version`, `se_index_fm_sidecar_problem`) and the static JSON of `se_build_info` stay
/// NUL-terminated strings.
/// Values are serialized straight to MessagePack (rmp-serde): no JSON text is
/// built or parsed on this path.
pub const SE_WIRE_MSGPACK: u32 = 1;

static WIRE_FORMAT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(SE_WIRE_JSON);

/// Sets the process-wide wire format (`SE_WIRE_JSON` = 0, the default, or
/// `SE_WIRE_MSGPACK` = 1). Call it once at startup, before any other call that
/// returns or takes structured data, and do not change it while results are
/// alive: the host frees each result by the format it was made in. 0 on success,
/// -1 on an unknown format.
#[no_mangle]
pub extern "C" fn se_set_wire_format(format: u32) -> i32 {
    guard(-1, || match format {
        SE_WIRE_JSON | SE_WIRE_MSGPACK => {
            WIRE_FORMAT.store(format, std::sync::atomic::Ordering::SeqCst);
            Ok(0)
        }
        other => Err(format!("unknown wire format {other}")),
    })
}

/// The process-wide wire format (see `se_set_wire_format`).
#[no_mangle]
pub extern "C" fn se_wire_format() -> u32 {
    WIRE_FORMAT.load(std::sync::atomic::Ordering::SeqCst)
}

fn msgpack() -> bool {
    se_wire_format() == SE_WIRE_MSGPACK
}

/// A structured result in the wire format: JSON text, or a length-prefixed
/// MessagePack blob (named map keys = the JSON keys).
#[doc(hidden)]
pub fn out_value<T: serde::Serialize + ?Sized>(v: &T) -> Result<*mut c_char, String> {
    if msgpack() {
        let mut blob = vec![0u8; 8];
        rmp_serde::encode::write_named(&mut blob, v).map_err(err)?;
        let n = (blob.len() - 8) as u64;
        blob[..8].copy_from_slice(&n.to_le_bytes());
        Ok(Box::into_raw(blob.into_boxed_slice()) as *mut u8 as *mut c_char)
    } else {
        Ok(out_string(serde_json::to_string(v).map_err(err)?))
    }
}

/// Frees a MessagePack result (wire format 1; see `SE_WIRE_MSGPACK`).
///
/// # Safety
/// `blob` must come from this library in wire format 1 and not be freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_msgpack_free(blob: *mut c_char) {
    if !blob.is_null() {
        let p = blob as *mut u8;
        let mut n = [0u8; 8];
        ptr::copy_nonoverlapping(p, n.as_mut_ptr(), 8);
        let total = u64::from_le_bytes(n) as usize + 8;
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, total)));
    }
}

/// A structured request in the wire format.
///
/// # Safety
/// `ptr` valid for `len` bytes (null with 0).
#[doc(hidden)]
pub unsafe fn in_value<T: serde::de::DeserializeOwned>(ptr: *const u8, len: usize) -> Result<T, String> {
    if msgpack() {
        let bytes: &[u8] = if ptr.is_null() || len == 0 { &[] } else { std::slice::from_raw_parts(ptr, len) };
        rmp_serde::from_slice(bytes).map_err(err)
    } else {
        serde_json::from_str(str_arg(ptr, len)?).map_err(err)
    }
}

/// As [`in_value`], an empty request (no bytes, or blank JSON) = the default.
///
/// # Safety
/// As [`in_value`].
#[doc(hidden)]
pub unsafe fn in_value_or_default<T: serde::de::DeserializeOwned + Default>(ptr: *const u8, len: usize) -> Result<T, String> {
    let empty = if msgpack() { ptr.is_null() || len == 0 } else { str_arg(ptr, len)?.trim().is_empty() };
    if empty {
        Ok(T::default())
    } else {
        in_value(ptr, len)
    }
}

/// Whether a search request carries `"terms"` (the
/// [`SearchOptions`] form) or neither (the low-level [`SearchRequest`]); read
/// in the wire format, no value tree built.
fn has_query_key<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    <serde::de::IgnoredAny as serde::Deserialize>::deserialize(d)?;
    Ok(true)
}

/// Whether a request has `"terms"` (the [`SearchOptions`] form); public for its wire test.
#[doc(hidden)]
#[derive(serde::Deserialize)]
pub struct QueryProbe {
    #[serde(default, deserialize_with = "has_query_key")]
    pub terms: bool,
}

/// A search request read in the wire format (`se_search*`): the
/// [`SearchOptions`] form (with `"terms"`) or the low-level [`SearchRequest`].
enum SearchInput {
    Options(SearchOptions),
    Request(SearchRequest),
}

/// # Safety
/// `ptr` valid for `len` bytes.
unsafe fn search_input(ptr: *const u8, len: usize) -> Result<SearchInput, String> {
    let probe: QueryProbe = in_value(ptr, len)?;
    Ok(if probe.terms { SearchInput::Options(in_value(ptr, len)?) } else { SearchInput::Request(in_value(ptr, len)?) })
}

/// Runs `f`, catching panics and recording errors. Returns `fallback` on error.
/// Clears the thread's last error first, so a non-empty `se_last_error`
/// after a call always belongs to that call.
#[doc(hidden)]
pub fn guard<T>(fallback: T, f: impl FnOnce() -> Result<T, String>) -> T {
    LAST_ERROR.with(|e| *e.borrow_mut() = CString::default());
    LAST_CANCELLED.with(|c| c.set(false));
    record_panics();
    LAST_PANIC.with(|p| *p.borrow_mut() = None);
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            set_error(e);
            fallback
        }
        Err(payload) => {
            set_error(panic_message(payload.as_ref()));
            fallback
        }
    }
}

thread_local! {
    /// The last panic on this thread: its reason and where it happened
    /// (recorded by the panic hook [`record_panics`] installs).
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The reason a panic payload carries (a panic's `&str` or `String`).
fn panic_reason(payload: &(dyn std::any::Any + Send)) -> Option<String> {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
}

/// Installs, once, a panic hook that records each panic's reason and
/// location for [`guard`] (then runs the hook that was there before, so
/// the usual report still goes to stderr).
fn record_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let reason = panic_reason(info.payload()).unwrap_or_else(|| "unknown reason".into());
            let text = match info.location() {
                Some(l) => format!("{reason} (at {}:{}:{})", l.file(), l.line(), l.column()),
                None => reason,
            };
            let _ = LAST_PANIC.try_with(|p| *p.borrow_mut() = Some(text));
            previous(info);
        }));
    });
}

/// The error text of a caught panic: `internal panic in seforim engine: `
/// + its reason and location (the location when the panic happened on the
/// calling thread; a panic carried over from a worker thread gives its
/// reason only).
#[doc(hidden)]
pub fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    let recorded = LAST_PANIC.with(|p| p.borrow_mut().take());
    let reason = panic_reason(payload);
    // the recorded panic is this one only when it carries the same reason
    // (an earlier panic handled inside the call left its own)
    let recorded = recorded.filter(|r| reason.as_ref().is_none_or(|reason| r.starts_with(reason.as_str())));
    let detail = recorded.or(reason).unwrap_or_else(|| "unknown reason".into());
    format!("internal panic in seforim engine: {detail}")
}

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}


// ── Index ───────────────────────────────────────────────────────────────

/// Creates a fresh index in `dir` (wiping it). `options_json`:
/// `{"schema":{"fields":[...],"roles":{...}}}`: the host's schema spec (as
/// `se_docs_create` takes it). The line index reads its fields through the
/// roles: `key` (the line's id), `sort` (its place in the host's order),
/// `group` (what a search filters and counts by), `text` (tokenized by the
/// engine's `hebrew` or mark-keeping `hebrew_marked` tokenizer; its
/// `positions` flag is the index's) are required; `first_word`, `last_word`
/// and `flags` turn cross-line phrases on, `scope` the same-scope search,
/// `marked` vocalized search. The JSON is strict: malformed JSON, a
/// non-object, an unknown key or a missing schema fails with an error.
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_index_create(
    dir: *const u8,
    dir_len: usize,
    options_json: *const u8,
    options_len: usize,
) -> *mut LineIndex {
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let spec = se_index_schema(options_json, options_len)?;
        let index = LineIndex::create(&dir, &spec).map_err(err)?;
        Ok(Box::into_raw(Box::new(index)))
    })
}

/// The schema in the index options of `se_index_create` / `se_shared_index_create`.
unsafe fn se_index_schema(ptr: *const u8, len: usize) -> Result<seforim_engine::index::schema::SchemaSpec, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Opts {
        schema: seforim_engine::index::schema::SchemaSpec,
    }
    let o: Opts = if msgpack() {
        in_value(ptr, len).map_err(|e| format!("invalid index options: {e}"))?
    } else {
        let json = str_arg(ptr, len)?;
        // a JSON object only (serde would also take an array for a struct)
        if !json.trim_start().starts_with('{') {
            return Err("invalid index options: expected a JSON object with the schema".into());
        }
        serde_json::from_str(json).map_err(|e| format!("invalid index options: {e}"))?
    };
    o.schema.validate().map_err(err)?;
    Ok(o.schema)
}

/// Opens an existing index.
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_index_open(dir: *const u8, dir_len: usize) -> *mut LineIndex {
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let index = LineIndex::open(&dir).map_err(err)?;
        Ok(Box::into_raw(Box::new(index)))
    })
}

/// 1 when `dir` holds an index, else 0.
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_index_exists(dir: *const u8, dir_len: usize) -> i32 {
    guard(0, || Ok(LineIndex::exists(&PathBuf::from(str_arg(dir, dir_len)?)) as i32))
}

/// Closes an index.
///
/// # Safety
/// `index` must come from `se_index_create/open` and not be closed twice.
#[no_mangle]
pub unsafe extern "C" fn se_index_close(index: *mut LineIndex) {
    if !index.is_null() {
        // the searches closed before it are freed (their snapshots release the index files)
        freed_later::wait();
        drop(Box::from_raw(index));
    }
}

/// Closes an index and WAITS until nothing of it runs on (its FM sidecar
/// repair, background merge, page warmer and search stream producers are
/// cancelled and joined; `se_index_close` only cancels them). Use it before
/// deleting or replacing the index directory. It may block (a plain merge
/// already running finishes first): call it off a UI thread. Searches of the
/// index still open end as cancelled (close them first).
///
/// # Safety
/// `index` must come from `se_index_create/open` and not be closed twice.
#[no_mangle]
pub unsafe extern "C" fn se_index_close_wait(index: *mut LineIndex) {
    if !index.is_null() {
        freed_later::wait();
        let index = Box::from_raw(index);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || index.close_wait()));
    }
}

/// JSON: `{"num_lines":N,"positions":bool,"keep_marks":bool,"text_parts":bool,"line_data":bool,"payload":string|null}`
/// (`text_parts`: the schema reads lines built of parts, see `LineFields::text_parts`)
/// (`line_data`: the per-line content edges, flags and section key exist, for
/// cross-line matching and the same-section scope).
/// The payload is what the host committed with its last commit.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_info(index: *const LineIndex) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let options = index.options();
        #[derive(serde::Serialize)]
        struct Info {
            num_lines: u64,
            positions: bool,
            keep_marks: bool,
            text_parts: bool,
            line_data: bool,
            payload: Option<String>,
        }
        let info = Info {
            num_lines: index.num_lines().map_err(err)? as u64,
            positions: options.positions,
            keep_marks: options.keep_marks,
            text_parts: index.fields().text_parts,
            line_data: index.has_line_data(),
            payload: index.committed_payload().map_err(err)?,
        };
        out_value(&info)
    })
}

/// Builds the FM-index sidecar over the term dictionary (FtsLib's
/// `BuildFmSidecar`), which serves leading-`*` wildcards and fuzzy words
/// without walking the whole dictionary. Needs a single segment: call after
/// `se_writer_merge_and_close`. Idempotent. Returns 1 when a sidecar is in
/// place, 0 when the index has several segments or no terms (searches then
/// use the walk), -1 on error, a sidecar that cannot be built included
/// (`se_last_error` holds the reason).
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_build_fm_sidecar(index: *const LineIndex) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        Ok(index.build_fm_sidecar().map_err(err)? as i32)
    })
}

/// 1 when a sidecar matching the index's current single segment exists.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_has_fm_sidecar(index: *const LineIndex) -> i32 {
    guard(0, || {
        let index = index.as_ref().ok_or("null index")?;
        Ok(index.has_fm_sidecar() as i32)
    })
}

/// Turns the engine's automatic FM sidecar rebuild on (`on` != 0, the
/// default) or off. 0 on success, -1 on error.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_set_fm_auto_repair(index: *const LineIndex, on: i32) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        index.set_fm_auto_repair(on != 0);
        Ok(0)
    })
}

/// 1 while the engine's background FM sidecar rebuild runs, 0 otherwise.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_fm_sidecar_rebuilding(index: *const LineIndex) -> i32 {
    guard(0, || {
        let index = index.as_ref().ok_or("null index")?;
        Ok(index.fm_sidecar_rebuilding() as i32)
    })
}

/// Why the index's FM sidecar file cannot be used (the reason behind the
/// search notice `fm_sidecar_unusable`), `rebuilding: <reason>` while the
/// engine's background rebuild runs, `FM sidecar rebuild failed: ...` after it
/// failed, or "" when it is usable or absent with nothing tried.
/// Free with `se_string_free`; null on error.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_fm_sidecar_problem(index: *const LineIndex) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        Ok(out_string(index.fm_sidecar_problem().unwrap_or_default()))
    })
}

/// Number of lines in the index, from the index's shared reader (as of the
/// last commit this engine made or the last `se_index_reload`). No JSON, no
/// payload: a cheap count. -1 on error.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_num_lines(index: *const LineIndex) -> i64 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        Ok(index.num_lines().map_err(err)? as i64)
    })
}

/// The scope value (the scope role's field) of the document with this key,
/// in the index as searches see it now (deleted documents skipped). 1 = found
/// (written to `out`), 0 = none (the index has no scope role or holds no such
/// document; `out` untouched), -1 on error.
///
/// # Safety
/// `index` must be a live index; `out` valid for one u64.
#[no_mangle]
pub unsafe extern "C" fn se_index_scope_of(index: *const LineIndex, key: u64, out: *mut u64) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        let out = out.as_mut().ok_or("null out")?;
        Ok(found_u64(index.scope_of(key).map_err(err)?, out))
    })
}

/// The scope value of the document of `group` with the greatest sort value
/// below `sort`, in the index as searches see it now (deleted documents
/// skipped). 1 = found (written to `out`), 0 = none (no scope role, or the
/// group has no document below `sort`; `out` untouched), -1 on error. Reads
/// two columns of every document: for a few calls, not one per document.
///
/// # Safety
/// `index` must be a live index; `out` valid for one u64.
#[no_mangle]
pub unsafe extern "C" fn se_index_scope_before(index: *const LineIndex, group: u64, sort: u64, out: *mut u64) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        let out = out.as_mut().ok_or("null out")?;
        Ok(found_u64(index.scope_before(group, sort).map_err(err)?, out))
    })
}

/// `se_index_scope_of` as of the LAST COMMIT: documents this writer queued
/// or deleted since are not seen, also while a refreshed view
/// (`se_writer_refresh`) shows them to searches. What a host derives from it
/// while feeding (its scope rule) so does not depend on refreshes.
///
/// # Safety
/// `writer` must be live; `out` valid for one u64.
#[no_mangle]
pub unsafe extern "C" fn se_writer_scope_of(writer: *const LineWriter, key: u64, out: *mut u64) -> i32 {
    guard(-1, || {
        let writer = writer.as_ref().ok_or("null writer")?;
        let out = out.as_mut().ok_or("null out")?;
        Ok(found_u64(writer.scope_of(key).map_err(err)?, out))
    })
}

/// `se_index_scope_before` as of the LAST COMMIT (see `se_writer_scope_of`).
///
/// # Safety
/// `writer` must be live; `out` valid for one u64.
#[no_mangle]
pub unsafe extern "C" fn se_writer_scope_before(writer: *const LineWriter, group: u64, sort: u64, out: *mut u64) -> i32 {
    guard(-1, || {
        let writer = writer.as_ref().ok_or("null writer")?;
        let out = out.as_mut().ok_or("null out")?;
        Ok(found_u64(writer.scope_before(group, sort).map_err(err)?, out))
    })
}

/// 1 with the value written to `out`, or 0.
fn found_u64(value: Option<u64>, out: &mut u64) -> i32 {
    match value {
        Some(v) => {
            *out = v;
            1
        }
        None => 0,
    }
}

/// Reloads the index's shared reader to the last commit on disk. Needed
/// only when ANOTHER process (or another index handle on the same dir)
/// wrote the index; writes through this handle's writers reload it
/// themselves. Running searches keep their snapshot. 0 = ok, -1 on error.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_reload(index: *const LineIndex) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        index.reload().map_err(err)?;
        Ok(0)
    })
}

/// Drops the index's rebuildable caches without closing it (issue #40): the
/// FM sidecar mapping, compiled user-regex words, the line-search cache and
/// the reader's segment readers, each reopened
/// lazily. Safe while searches run (they keep what they hold); open sessions
/// stay valid. 0 = ok, -1 on error.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_release_memory(index: *const LineIndex) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        index.release_memory().map_err(err)?;
        Ok(0)
    })
}

/// Starts the background full merge after an update (issue #29): on its own
/// thread at background priority, merging every segment into one and
/// rebuilding the FM sidecar; searches go on meanwhile and switch to the
/// merged segment when it is published (atomically). `book_ids` null: a
/// plain merge (the lines keep their positions; nothing to do on one
/// segment). Not null (`count` ids, may be 0): a REPACK in that book order
/// (the re-sort's rules; every position renumbered densely), needed after an
/// update that changed a book's line count or added / removed a book. A
/// recorded unfinished repack is kept when a plain merge is asked. The
/// request is recorded beside the index; `se_index_open` restarts an
/// unfinished one (or merges an index with several segments). Opening a
/// writer stops a running merge first (a repack at once, a plain merge is
/// waited for). `flags` bit 0 = RECORD only, do not start (a host about to
/// write an update that needs a repack records it first, so a process that
/// ends mid-update still repacks at the next open or start; returns 0).
/// Returns 1 when started, 0 when there is nothing to do, -1 on error.
///
/// # Safety
/// `index` must be live; `book_ids` valid for `count` u64 or null.
#[no_mangle]
pub unsafe extern "C" fn se_index_start_background_merge(
    index: *const LineIndex,
    book_ids: *const u64,
    count: usize,
    flags: u32,
) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        let order = if book_ids.is_null() {
            None
        } else if count == 0 {
            Some(Vec::new())
        } else {
            Some(std::slice::from_raw_parts(book_ids, count).to_vec())
        };
        if flags & 1 != 0 {
            index.record_background_merge(order).map_err(err)?;
            return Ok(0);
        }
        Ok(index.start_background_merge(order).map_err(err)? as i32)
    })
}

/// The background merge's state: bit 0 = running, bit 1 = pending (recorded
/// and not finished: running, stopped, failed or interrupted). -1 on error.
///
/// # Safety
/// `index` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_index_background_merge_state(index: *const LineIndex) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        Ok(index.background_merge_running() as i32 | (index.background_merge_pending() as i32) << 1)
    })
}

/// Waits for the background merge (blocking; call it off the UI thread).
/// 0 = finished (or none ran), -1 = it failed (`se_last_error`).
///
/// # Safety
/// `index` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_index_wait_background_merge(index: *const LineIndex) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        index.wait_background_merge().map_err(err)?;
        Ok(0)
    })
}

/// Stops the background merge (a repack at its next check; a plain merge
/// already running is waited for). Its record stays, so the next open or
/// start restarts it. 0 = ok, -1 on error.
///
/// # Safety
/// `index` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_index_stop_background_merge(index: *const LineIndex) -> i32 {
    guard(-1, || {
        index.as_ref().ok_or("null index")?.stop_background_merge();
        Ok(0)
    })
}

// ── Writer ──────────────────────────────────────────────────────────────

/// Starts a writer. `heap_bytes` is the total budget (≥15 MB per thread).
///
/// # Safety
/// `index` must be a live index; it must outlive the writer.
#[no_mangle]
pub unsafe extern "C" fn se_writer_open(
    index: *const LineIndex,
    heap_bytes: usize,
    num_threads: usize,
) -> *mut LineWriter {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let writer = index.writer(heap_bytes, num_threads).map_err(err)?;
        Ok(Box::into_raw(Box::new(writer)))
    })
}

/// Flag of [`se_writer_open_ex`]: the indexing threads and the background
/// merges run in the OS background mode (best effort per OS).
pub const SE_WRITER_LOW_PRIORITY: u32 = 1;

/// Flag of [`se_writer_open_ex`]: the auto mode (issue #19). One thread per
/// core in the OS background mode, and a memory budget that follows the
/// machine: large while idle, the minimum under memory pressure or while the
/// user is active (the workers flush their segments to free the buffer).
/// `heap_bytes` and `num_threads` must be 0.
pub const SE_WRITER_AUTO: u32 = 2;

/// [`se_writer_open`] with `flags` (`SE_WRITER_LOW_PRIORITY`,
/// `SE_WRITER_AUTO`; other bits must be 0).
///
/// # Safety
/// `index` must be a live index; it must outlive the writer.
#[no_mangle]
pub unsafe extern "C" fn se_writer_open_ex(
    index: *const LineIndex,
    heap_bytes: usize,
    num_threads: usize,
    flags: u32,
) -> *mut LineWriter {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        if flags & !(SE_WRITER_LOW_PRIORITY | SE_WRITER_AUTO) != 0 {
            return Err(format!("unknown writer flags {flags:#x}"));
        }
        let writer = if flags & SE_WRITER_AUTO != 0 {
            if heap_bytes != 0 || num_threads != 0 {
                return Err("SE_WRITER_AUTO needs heap_bytes = 0 and num_threads = 0".into());
            }
            index.writer_auto().map_err(err)?
        } else {
            let low = flags & SE_WRITER_LOW_PRIORITY != 0;
            index.writer_with(heap_bytes, num_threads, low).map_err(err)?
        };
        Ok(Box::into_raw(Box::new(writer)))
    })
}

/// The writer's current memory budget per indexing thread, in bytes (it
/// moves in the auto mode); 0 on error.
///
/// # Safety
/// `writer` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_writer_memory_budget(writer: *const LineWriter) -> u64 {
    guard(0, || {
        let writer = writer.as_ref().ok_or("null writer")?;
        Ok(writer.memory_budget_per_thread() as u64)
    })
}

/// Puts the CALLING thread into the OS background mode (low CPU, and where
/// the OS supports it disk and memory priority), e.g. the host thread that
/// reads the corpus and feeds the writer. Nesting-safe; pair every call with
/// [`se_thread_background_end`] on the SAME thread. Commits and the FM
/// sidecar build leave the mode for their duration by themselves.
#[no_mangle]
pub extern "C" fn se_thread_background_begin() {
    guard((), || {
        seforim_engine::throttle::begin_background();
        Ok(())
    })
}

/// Ends what the matching [`se_thread_background_begin`] began on this thread.
#[no_mangle]
pub extern "C" fn se_thread_background_end() {
    guard((), || {
        seforim_engine::throttle::end_background();
        Ok(())
    })
}

/// Queues one line (its own scope: the scope key is `line_id`). Not visible
/// until commit.
///
/// # Safety
/// `writer` must be live; `text` valid for `text_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_writer_add(
    writer: *mut LineWriter,
    line_id: u64,
    position: u64,
    book_id: u64,
    text: *const u8,
    text_len: usize,
) -> i32 {
    guard(-1, || {
        let writer = writer.as_mut().ok_or("null writer")?;
        let doc = LineDoc {
            line_id: check_id("line_id", line_id)?,
            position: check_id("position", position)?,
            book_id: check_id("book_id", book_id)?,
            text: str_arg(text, text_len)?.to_string(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        };
        writer.add(&doc).map_err(err)?;
        Ok(0)
    })
}

/// Line flag for `se_writer_add_line`: no phrase continues into or out of
/// the line (a heading).
pub const SE_LINE_NO_CROSS: u32 = 1;
/// Line flag for `se_writer_add_line`: `scope_key` is set.
pub const SE_LINE_HAS_SCOPE_KEY: u32 = 2;

/// `se_writer_add` with the host's per-line data: `flags` =
/// `SE_LINE_NO_CROSS` (1) for a line no phrase may continue into or out of
/// (a heading), `SE_LINE_HAS_SCOPE_KEY` (2) when `scope_key` is the line's
/// scope key: the value stored in the scope role's field (same-scope search:
/// the lines sharing a value form one scope). The host decides it; the
/// engine computes no sections. Without the flag `scope_key` is not read and
/// the line is its own scope (its key is `line_id`), as with `se_writer_add`.
/// The line's content edges (cross-line) are computed by the engine.
///
/// # Safety
/// As `se_writer_add`.
#[no_mangle]
pub unsafe extern "C" fn se_writer_add_line(
    writer: *mut LineWriter,
    line_id: u64,
    position: u64,
    book_id: u64,
    scope_key: u64,
    flags: u32,
    text: *const u8,
    text_len: usize,
) -> i32 {
    guard(-1, || {
        let writer = writer.as_mut().ok_or("null writer")?;
        let doc = LineDoc {
            line_id: check_id("line_id", line_id)?,
            position: check_id("position", position)?,
            book_id: check_id("book_id", book_id)?,
            text: str_arg(text, text_len)?.to_string(),
            scope_key: if flags & SE_LINE_HAS_SCOPE_KEY != 0 {
                Some(check_id("scope_key", scope_key)?)
            } else {
                None
            },
            no_cross: flags & SE_LINE_NO_CROSS != 0,
            extra: Vec::new(),
        };
        writer.add(&doc).map_err(err)?;
        Ok(0)
    })
}

/// One line of a `se_writer_add_lines` batch: the fields of
/// `se_writer_add_line`, its text being the next `text_len` bytes of the
/// batch's text buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SeLineRecord {
    pub line_id: u64,
    pub position: u64,
    pub book_id: u64,
    pub scope_key: u64,
    pub text_len: u64,
    pub flags: u32,
    pub reserved: u32,
}

// The layout hosts declare: 5 u64 + 2 u32 = 48 bytes on every target.
const _: () = assert!(std::mem::size_of::<SeLineRecord>() == 48);

/// Queues `count` lines in one call (`se_writer_add_line` per record); the
/// texts are concatenated in `texts` (UTF-8, `texts_len` bytes in all, each
/// record taking its `text_len` bytes in order). Returns the number of lines
/// queued (= `count`), or -1: the error starts with `record N: ` (N = the failing record's index;
/// part of the contract, hosts read it), and the
/// records before it stay queued (roll back to drop them); lengths that do
/// not add up to `texts_len` fail before any record is queued. Little-endian
/// layout on every supported target.
///
/// # Safety
/// `writer` must be live; `records` valid for `count` records and `texts`
/// for `texts_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_writer_add_lines(
    writer: *mut LineWriter,
    records: *const SeLineRecord,
    count: usize,
    texts: *const u8,
    texts_len: usize,
) -> i64 {
    guard(-1, || {
        let writer = writer.as_mut().ok_or("null writer")?;
        if count == 0 {
            return Ok(0);
        }
        if records.is_null() {
            return Err("null records".into());
        }
        let records = std::slice::from_raw_parts(records, count);
        let texts: &[u8] = if texts.is_null() {
            if texts_len != 0 {
                return Err("null texts".into());
            }
            &[]
        } else {
            std::slice::from_raw_parts(texts, texts_len)
        };
        // the lengths must add up to the buffer before anything is queued
        let need = records.iter().try_fold(0u64, |a, r| a.checked_add(r.text_len));
        if need != Some(texts.len() as u64) {
            return Err(format!("texts_len {} but the records take {need:?} bytes", texts.len()));
        }
        let mut at = 0usize;
        for (i, r) in records.iter().enumerate() {
            let fail = |e: String| format!("record {i}: {e}");
            let len = usize::try_from(r.text_len).map_err(|_| fail("text_len out of range".into()))?;
            let end = at
                .checked_add(len)
                .filter(|&e| e <= texts.len())
                .ok_or_else(|| fail("text runs past texts_len".into()))?;
            let text = std::str::from_utf8(&texts[at..end]).map_err(|_| fail("text is not valid UTF-8".into()))?;
            at = end;
            let doc = LineDoc {
                line_id: check_id("line_id", r.line_id).map_err(fail)?,
                position: check_id("position", r.position).map_err(fail)?,
                book_id: check_id("book_id", r.book_id).map_err(fail)?,
                text: text.to_string(),
                scope_key: if r.flags & SE_LINE_HAS_SCOPE_KEY != 0 {
                    Some(check_id("scope_key", r.scope_key).map_err(fail)?)
                } else {
                    None
                },
                no_cross: r.flags & SE_LINE_NO_CROSS != 0,
                extra: Vec::new(),
            };
            writer.add(&doc).map_err(|e| fail(err(e)))?;
        }
        Ok(count as i64)
    })
}


/// Queues deletion of a line id (an update = delete + add).
///
/// # Safety
/// `writer` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_writer_delete(writer: *mut LineWriter, line_id: u64) -> i32 {
    guard(-1, || {
        let line_id = check_id("line_id", line_id)?;
        writer.as_mut().ok_or("null writer")?.delete(line_id);
        Ok(0)
    })
}

/// Queues the deletion of every line of a book (issue #29, a per-book
/// update): delete the book, add its new lines, then ONE commit (issue #32;
/// never a commit in between). Lines added after this call are kept. 0 = ok,
/// -1 on error.
///
/// # Safety
/// `writer` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_writer_delete_book(writer: *mut LineWriter, book_id: u64) -> i32 {
    guard(-1, || {
        let book_id = check_id("book_id", book_id)?;
        writer.as_mut().ok_or("null writer")?.delete_book(book_id).map_err(err)?;
        Ok(0)
    })
}

/// Commits, storing `payload` (may be null) atomically with the documents.
///
/// Book updates (issue #32, host policy): delete the book's lines, add its
/// new lines, then ONE commit; never commit or `se_writer_merge_and_close` in
/// between. A crash before that commit leaves the old book whole; the payload
/// is the host's pending/done record to resume from.
/// 0 means the commit is durable. The index's shared reader reloads right
/// after; if that reload fails the commit still returns 0, searches keep the
/// previous snapshot and the next search or count retries the reload
/// (`se_index_reload` forces it and reports its error).
///
/// # Safety
/// `writer` must be live; `payload` valid for `payload_len` bytes or null.
#[no_mangle]
pub unsafe extern "C" fn se_writer_commit(
    writer: *mut LineWriter,
    payload: *const u8,
    payload_len: usize,
) -> i32 {
    guard(-1, || {
        let writer = writer.as_mut().ok_or("null writer")?;
        let payload = if payload.is_null() {
            None
        } else {
            Some(str_arg(payload, payload_len)?)
        };
        writer.commit(payload).map_err(err)?;
        Ok(0)
    })
}

/// Makes the lines added so far searchable on this index handle WITHOUT
/// committing them (near-real-time search during a build): they are written
/// to segments and the handle's reader shows the last commit plus them.
/// Nothing becomes durable; the payload and the resume point stay those of
/// the last commit, and a rollback, a crash or closing the writer without a
/// commit leaves exactly that commit. Not for a user index (-1).
///
/// # Safety
/// `writer` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_writer_refresh(writer: *mut LineWriter) -> i32 {
    guard(-1, || {
        writer.as_mut().ok_or("null writer")?.refresh().map_err(err)?;
        Ok(0)
    })
}

/// Drops everything queued since the last commit.
///
/// # Safety
/// `writer` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_writer_rollback(writer: *mut LineWriter) -> i32 {
    guard(-1, || {
        writer.as_mut().ok_or("null writer")?.rollback().map_err(err)?;
        Ok(0)
    })
}

/// Commits pending adds and deletes (keeping the last committed payload),
/// merges all segments into one, waits, and CLOSES the writer (it must not
/// be used or closed afterwards).
///
/// # Safety
/// `writer` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_writer_merge_and_close(writer: *mut LineWriter) -> i32 {
    if writer.is_null() {
        set_error("null writer");
        return -1;
    }
    let writer = Box::from_raw(writer);
    guard(-1, || {
        writer.merge_all().map_err(err)?;
        Ok(0)
    })
}

/// Progress of a re-sort (`se_writer_resort_and_close`), read by the host
/// from any thread while the re-sort runs.
#[derive(Default)]
pub struct ResortProgress {
    stage: std::sync::atomic::AtomicU32,
    done: std::sync::atomic::AtomicU64,
    total: std::sync::atomic::AtomicU64,
}

/// A new progress object for `se_writer_resort_and_close`. Free with
/// `se_resort_progress_free` after the re-sort returned.
#[no_mangle]
pub extern "C" fn se_resort_progress_new() -> *mut ResortProgress {
    Box::into_raw(Box::default())
}

/// Reads a re-sort's progress (any thread): `stage` = 0 not started,
/// 1 plan, 2 postings (`done` / `total` terms), 3 store, 4 per-line fields,
/// 5 publish, 6 FM sidecar, 7 done (`done` = lines). Returns 0, or -1 for a
/// null pointer.
///
/// # Safety
/// `progress` must be live; the out pointers valid or null.
#[no_mangle]
pub unsafe extern "C" fn se_resort_progress_get(
    progress: *const ResortProgress,
    stage: *mut u32,
    done: *mut u64,
    total: *mut u64,
) -> i32 {
    use std::sync::atomic::Ordering;
    let Some(p) = progress.as_ref() else { return -1 };
    if !stage.is_null() {
        *stage = p.stage.load(Ordering::Acquire);
    }
    if !done.is_null() {
        *done = p.done.load(Ordering::Relaxed);
    }
    if !total.is_null() {
        *total = p.total.load(Ordering::Relaxed);
    }
    0
}

/// Frees a progress object.
///
/// # Safety
/// `progress` must come from `se_resort_progress_new`, not be freed twice,
/// and no re-sort may still be using it.
#[no_mangle]
pub unsafe extern "C" fn se_resort_progress_free(progress: *mut ResortProgress) {
    if !progress.is_null() {
        drop(Box::from_raw(progress));
    }
}

/// Re-sorts the index into a new catalog order and CLOSES the writer (it
/// must not be used or closed afterwards; optional, a build never needs
/// it). `book_ids` = every indexed book id in the new catalog order
/// (`count` ids; books without lines may appear; indexed books not listed
/// go last in their old order; a book listed twice is an error). Each book keeps its lines in their order
/// and spacing; books are packed from position 0 in the new order. One
/// reordering merge, published atomically (the order stamp changes, so a
/// resume from an old page fails as stale); the FM sidecar is rebuilt.
/// `token` (null = not cancellable) stops it before the publish, leaving
/// the old index (`se_last_error_cancelled() == 1`); `progress` (null =
/// none) is updated as it runs. Runs at background priority when the writer
/// does. Blocking: call it off the UI thread. Returns the number of lines,
/// or -1 on error (`se_last_error`).
///
/// # Safety
/// `writer` must be live; `book_ids` valid for `count` u64 (or null with
/// count 0); `token` and `progress` live or null for the whole call.
#[no_mangle]
pub unsafe extern "C" fn se_writer_resort_and_close(
    writer: *mut LineWriter,
    book_ids: *const u64,
    count: usize,
    token: *const CancelToken,
    progress: *const ResortProgress,
) -> i64 {
    if writer.is_null() {
        set_error("null writer");
        return -1;
    }
    let writer = Box::from_raw(writer);
    guard(-1, || {
        let order: &[u64] = if count == 0 {
            &[]
        } else if book_ids.is_null() {
            return Err("null book_ids".to_string());
        } else {
            std::slice::from_raw_parts(book_ids, count)
        };
        let cancel = token.as_ref().cloned();
        // the host keeps `progress` alive for the call; the callback runs
        // only during it (the merge thread is joined before returning)
        let cell = progress as usize;
        let report: Option<seforim_engine::ResortProgressFn> = (!progress.is_null()).then(|| {
            let f: seforim_engine::ResortProgressFn = std::sync::Arc::new(move |stage, done, total| {
                use std::sync::atomic::Ordering;
                let p = &*(cell as *const ResortProgress);
                p.done.store(done, Ordering::Relaxed);
                p.total.store(total, Ordering::Relaxed);
                p.stage.store(stage as u32, Ordering::Release);
            });
            f
        });
        let lines = writer.resort_and_close(order, cancel, report).map_err(err)?;
        Ok(lines as i64)
    })
}

/// Closes a writer, discarding anything uncommitted.
///
/// # Safety
/// `writer` must come from `se_writer_open` and not be closed twice.
#[no_mangle]
pub unsafe extern "C" fn se_writer_close(writer: *mut LineWriter) {
    if !writer.is_null() {
        drop(Box::from_raw(writer));
    }
}

/// Closes a writer as `se_writer_close` does (anything uncommitted is
/// discarded) and WAITS for its merges still running, so their files are
/// released when it returns (on Windows a file a merge holds cannot be
/// deleted or replaced). Blocking: call it off the UI thread. 0 = closed,
/// -1 = a merge failed (`se_last_error`; the writer is closed either way).
/// Null is a no-op (0).
///
/// # Safety
/// `writer` must come from `se_writer_open` and not be closed twice.
#[no_mangle]
pub unsafe extern "C" fn se_writer_close_wait(writer: *mut LineWriter) -> i32 {
    if writer.is_null() {
        return 0;
    }
    let writer = Box::from_raw(writer);
    guard(-1, || {
        writer.close_wait().map_err(err)?;
        Ok(0)
    })
}

/// The engine's index format ([`seforim_engine::INDEX_FORMAT`]): the version
/// of what it writes into a line index (the tokenizer's terms, the columns).
/// A host that keeps a built index stores the value it was built with and
/// rebuilds when this differs. Read-only information.
#[no_mangle]
pub extern "C" fn se_index_format() -> u32 {
    seforim_engine::INDEX_FORMAT
}

/// Limits the search's worker threads to `threads` (0 = one per core, the
/// default; more than the cores = the cores), e.g. on a phone.
/// Process-wide. Set it before the first search: the pool is built then.
/// 0 = set, -1 = the pool already runs with another count (`se_last_error`).
#[no_mangle]
pub extern "C" fn se_set_search_threads(threads: u32) -> i32 {
    guard(-1, || {
        if seforim_engine::search::searcher::pool::set_search_threads(threads as usize) {
            Ok(0)
        } else {
            Err("the search threads are already running with another count: set the limit before the first search".into())
        }
    })
}

// ── Search ──────────────────────────────────────────────────────────────

/// Runs a search. `request_json` is the public [`SearchOptions`] object
/// (recognised by its `"terms"` key: the words with their flags; every
/// other field optional):
/// ```json
/// {"terms":[{"text":"<word 1>"},{"text":"<word 2>","grammar_prefixes":false,"alternatives":["<word 3>"]}],
///  "grammar_prefixes":true,"proximity":{"mode":"any_order","distance":3},"context_words":8}
/// ```
/// or, without `"terms"`, the low-level [`SearchRequest`] (slots built by
/// the caller):
/// ```json
/// {"groups":[{"kind":"word","word":"תורה","options":{"grammar_prefixes":true}},
///            {"kind":"wildcard","pattern":"שלו*"}],
///  "max_word_distance":5,"require_ordered":false,"context_words":8}
/// ```
/// Both take `"after_position":N` (resume, FtsLib's `afterPosition`): only
/// lines at catalog positions after N.
/// Both take `"max_expanded_terms":N`: the expansion cap per query word,
/// one cap across all segments, shortest first, the exact word typed always
/// kept (default 2000, FtsLib's; 0 = uncapped).
/// Returns a search object holding every matching line (in the requested order, catalog by default) and
/// the snippet session.
///
/// # Safety
/// `index` must be live; the request valid for its length.
#[no_mangle]
pub unsafe extern "C" fn se_search(
    index: *const LineIndex,
    request_json: *const u8,
    request_len: usize,
) -> *mut SearchResult {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let result = match search_input(request_json, request_len)? {
            SearchInput::Options(options) => index.search_options(&options).map_err(err)?,
            SearchInput::Request(request) => index.search(&request).map_err(err)?,
        };
        Ok(Box::into_raw(Box::new(result)))
    })
}

/// 1 when the calling thread's last error was a cancellation (the search's
/// cancel token was cancelled), else 0.
#[no_mangle]
pub extern "C" fn se_last_error_cancelled() -> i32 {
    LAST_CANCELLED.with(|c| c.get() as i32)
}

/// A new cancel token (Otzaria's cancellation token): pass it to
/// `se_search_cancellable`; `se_cancel_token_cancel` from any thread stops
/// that search and its later locate / count calls (they fail with
/// `se_last_error_cancelled() == 1`). Free with `se_cancel_token_free`.
#[no_mangle]
pub extern "C" fn se_cancel_token_new() -> *mut CancelToken {
    Box::into_raw(Box::new(CancelToken::new()))
}

/// Cancels `token` (any thread; returns at once). Cannot be undone.
///
/// # Safety
/// `token` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_cancel_token_cancel(token: *const CancelToken) {
    if let Some(t) = token.as_ref() {
        t.cancel();
    }
}

/// Frees a token. A search that holds it keeps its own reference.
///
/// # Safety
/// `token` must come from `se_cancel_token_new` and not be freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_cancel_token_free(token: *mut CancelToken) {
    if !token.is_null() {
        drop(Box::from_raw(token));
    }
}

/// `se_search` with a cancel token (null = not cancellable): the search
/// checks it before the walks, per segment and every 4096 collected docs;
/// the returned session's locate / count batches check it per chunk.
///
/// # Safety
/// As `se_search`; `token` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_search_cancellable(
    index: *const LineIndex,
    request_json: *const u8,
    request_len: usize,
    token: *const CancelToken,
) -> *mut SearchResult {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let cancel = token.as_ref().cloned();
        let result = match search_input(request_json, request_len)? {
            SearchInput::Options(options) => index.search_options_cancellable(&options, cancel).map_err(err)?,
            SearchInput::Request(request) => index.search_cancellable(&request, cancel).map_err(err)?,
        };
        Ok(Box::into_raw(Box::new(result)))
    })
}

/// The totals of a search request (the `se_search` JSON) without its hits
/// (`LineIndex::count`): JSON `{"total":N,"books":[[book_id,lines],..],
/// "exact":bool,"truncated":bool,"declined":bool,"notices":[..]}`. The
/// request's order, scores and word windows are ignored. Counted as the
/// query yields its lines when nothing but the query decides them; otherwise
/// the search runs to its end first. `exact` false (an index without
/// positions whose distance / order / phrase / negative rule the texts check,
/// or a line regex): `total` / `books` count every candidate, an upper bound
/// (count through `se_search_count_batch` then). `token`: null = not
/// cancellable. Free with `se_string_free`; null on error.
///
/// # Safety
/// As `se_search`; `token` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_search_count(
    index: *const LineIndex,
    request_json: *const u8,
    request_len: usize,
    token: *const CancelToken,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let cancel = token.as_ref().cloned();
        let counted = match search_input(request_json, request_len)? {
            SearchInput::Options(options) => index.count_options(&options, cancel).map_err(err)?,
            SearchInput::Request(request) => index.count(&request, cancel).map_err(err)?,
        };
        Ok(out_value(&counted)?)
    })
}

/// `se_search_cancellable` that returns as soon as the first hits are
/// decided (issue #21): on an index with positions the rest stream in, in
/// the search's order, while the host reads them; `se_search_stream_pull`
/// takes them in. Every other `se_search_*` call works on the hits taken in
/// so far (`se_search_hit_count`, the copies, locates and counts: the
/// counts' `exact` is true once the stream is complete). Cancelling
/// `token` stops the stream. On an index without positions (or with
/// cross-line matching) the result is complete at once.
///
/// # Safety
/// As `se_search_cancellable`.
#[no_mangle]
pub unsafe extern "C" fn se_search_stream(
    index: *const LineIndex,
    request_json: *const u8,
    request_len: usize,
    token: *const CancelToken,
) -> *mut SearchResult {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let cancel = token.as_ref().cloned();
        let result = match search_input(request_json, request_len)? {
            SearchInput::Options(options) => index.search_options_streaming(&options, cancel).map_err(err)?,
            SearchInput::Request(request) => index.search_streaming(&request, cancel).map_err(err)?,
        };
        Ok(Box::into_raw(Box::new(result)))
    })
}

/// Takes in the streamed hits decided so far (see `se_search_stream`),
/// waiting until at least `min_hits` hits are in, the search is complete,
/// or `timeout_ms` passes (negative: no limit; 0: only what has arrived).
/// Returns 1 when every hit is in (complete), 0 when more are coming, -1 on
/// error (`se_last_error`; a cancelled search: `se_last_error_cancelled`).
/// A search that does not stream returns 1 at once.
///
/// After its first batch the search decides nothing more until the host asks
/// for more than it holds (the host's first page has the cores): a pull
/// waiting for more hits than are in, or the second pull that finds nothing
/// new (the first is the host's own call right after `se_search_stream`). A
/// host polling `pull(0, 0)` until it returns 1 so gets every hit.
///
/// # Safety
/// `search` must be live and not used by another thread during the call.
#[no_mangle]
pub unsafe extern "C" fn se_search_stream_pull(search: *mut SearchResult, min_hits: u64, timeout_ms: i64) -> i32 {
    guard(-1, || {
        let search = search.as_mut().ok_or("null search")?;
        let timeout = (timeout_ms >= 0).then(|| std::time::Duration::from_millis(timeout_ms as u64));
        let min = usize::try_from(min_hits).unwrap_or(usize::MAX);
        Ok(search.pull(min, timeout).map_err(err)? as i32)
    })
}

/// Number of matching lines (taken in so far, for a streamed search).
///
/// # Safety
/// `search` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_search_hit_count(search: *const SearchResult) -> u64 {
    guard(0, || Ok(search.as_ref().ok_or("null search")?.hits.len() as u64))
}

/// Copies hits `[offset, offset+count)` into `out` as 3 u64 each:
/// position, line_id, book_id (the only ids the index keeps; any other
/// placement the host reads from SQLite by line id). Returns how many hits
/// were copied.
///
/// # Safety
/// `out` must hold `count * 3` u64.
#[no_mangle]
pub unsafe extern "C" fn se_search_copy_hits(
    search: *const SearchResult,
    offset: u64,
    count: u64,
    out: *mut u64,
) -> u64 {
    guard(0, || {
        let search = search.as_ref().ok_or("null search")?;
        let start = (offset as usize).min(search.hits.len());
        let end = start.saturating_add(count as usize).min(search.hits.len());
        let out = std::slice::from_raw_parts_mut(out, (end - start) * 3);
        for (i, h) in search.hits[start..end].iter().enumerate() {
            out[i * 3] = h.position;
            out[i * 3 + 1] = h.line_id;
            out[i * 3 + 2] = h.book_id;
        }
        Ok((end - start) as u64)
    })
}

/// Copies the scores of hits `[offset, offset+count)` into `out`, one f32 per
/// hit, when the search ran with the option `with_scores` (BM25 over the
/// whole union's statistics, as one combined index) or ordered by relevance
/// (Otzaria's score). Returns how many were copied: 0 when the search has no
/// scores (the option off).
///
/// # Safety
/// `out` must hold `count` f32.
#[no_mangle]
pub unsafe extern "C" fn se_search_copy_scores(
    search: *const SearchResult,
    offset: u64,
    count: u64,
    out: *mut f32,
) -> u64 {
    guard(0, || {
        let search = search.as_ref().ok_or("null search")?;
        let Some(scores) = search.scores() else { return Ok(0) };
        let start = (offset as usize).min(scores.len());
        let end = start.saturating_add(count as usize).min(scores.len());
        if end == start || out.is_null() {
            return Ok(0);
        }
        std::slice::from_raw_parts_mut(out, end - start).copy_from_slice(&scores[start..end]);
        Ok((end - start) as u64)
    })
}

/// Copies the next line ids of hits `[offset, offset+count)` into `out`, one
/// u64 per hit: the next line's id when the hit's match may continue onto
/// it (cross-line matching; locate it with `se_search_locate_pairs`),
/// `u64::MAX` otherwise. Returns how many were copied.
///
/// # Safety
/// `out` must hold `count` u64.
#[no_mangle]
pub unsafe extern "C" fn se_search_copy_next_lines(
    search: *const SearchResult,
    offset: u64,
    count: u64,
    out: *mut u64,
) -> u64 {
    guard(0, || {
        let search = search.as_ref().ok_or("null search")?;
        let start = (offset as usize).min(search.hits.len());
        let end = start.saturating_add(count as usize).min(search.hits.len());
        if end == start || out.is_null() {
            return Ok(0);
        }
        let out = std::slice::from_raw_parts_mut(out, end - start);
        for (o, h) in out.iter_mut().zip(&search.hits[start..end]) {
            *o = h.next_line_id.unwrap_or(u64::MAX);
        }
        Ok((end - start) as u64)
    })
}

/// Copies the word-level descriptors of hits `[offset, offset+count)` into
/// `out`, three u32 per hit: matcher, left, right (the best window decided
/// from the index positions during the search, as the word positions of its
/// first and last matched words; `u32::MAX` x3 = none, a cross-line pair).
/// Kept only when the request asked (`"word_windows": true`) on an index
/// with positions. Returns how many hits were copied (0: none kept).
///
/// # Safety
/// `out` must hold `3 * count` u32.
#[no_mangle]
pub unsafe extern "C" fn se_search_copy_windows(
    search: *const SearchResult,
    offset: u64,
    count: u64,
    out: *mut u32,
) -> u64 {
    guard(0, || {
        let search = search.as_ref().ok_or("null search")?;
        let windows = search.word_windows(offset as usize, count as usize);
        if windows.is_empty() || out.is_null() {
            return Ok(0);
        }
        let out = std::slice::from_raw_parts_mut(out, windows.len() * 3);
        for (o, w) in out.chunks_exact_mut(3).zip(windows) {
            o[0] = w.matcher;
            o[1] = w.left;
            o[2] = w.right;
        }
        Ok(windows.len() as u64)
    })
}

/// Number of u32 a located snippet occupies in the flat form, beyond its marks:
/// score, word_distance, window_word_count, start, end, flags, mark_count.
pub const SNIPPET_HEADER_U32: usize = 7;

fn write_snippet(s: &Snippet, out: &mut Vec<u32>) {
    out.push(s.score.min(u32::MAX as usize) as u32);
    out.push(s.word_distance.min(u32::MAX as usize) as u32);
    out.push(s.window_word_count as u32);
    out.push(s.start as u32);
    out.push(s.end as u32);
    out.push(s.flags);
    out.push((s.marks.len() / 3) as u32);
    out.extend_from_slice(&s.marks);
}

/// A flat u32 buffer the engine owns; read it, then free it with
/// `se_buffer_free`.
#[repr(C)]
pub struct SeBuffer {
    pub data: *mut u32,
    pub len: usize,
    cap: usize,
}

// The layout hosts declare (C# `SeBuffer`, Dart `SeBuffer`): three
// pointer-sized words, on 32-bit targets (ARM32) as on 64-bit.
const _: () = assert!(std::mem::size_of::<SeBuffer>() == 3 * std::mem::size_of::<usize>());
const _: () = assert!(std::mem::align_of::<SeBuffer>() == std::mem::align_of::<usize>());

impl SeBuffer {
    fn from_vec(mut v: Vec<u32>) -> SeBuffer {
        let b = SeBuffer {
            data: v.as_mut_ptr(),
            len: v.len(),
            cap: v.capacity(),
        };
        std::mem::forget(v);
        b
    }
}

/// Frees a buffer returned by the engine.
///
/// # Safety
/// `buffer` must come from this library and not be freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_buffer_free(buffer: SeBuffer) {
    if !buffer.data.is_null() {
        drop(Vec::from_raw_parts(buffer.data, buffer.len, buffer.cap));
    }
}

/// `count` texts given as parallel pointer and length arrays. Texts are NOT
/// re-validated: the contract is that the host passes UTF-8 it just encoded
/// (C# Encoding.UTF8, Dart utf8.encode). Re-validating 1.8 GB of text cost
/// 3.8 s on an 800k-hit search. Null pointers are still rejected.
unsafe fn text_args<'a>(
    texts: *const *const u8,
    lens: *const usize,
    count: usize,
) -> std::result::Result<Vec<&'a str>, String> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if texts.is_null() || lens.is_null() {
        return Err("null text array".into());
    }
    let texts = std::slice::from_raw_parts(texts, count);
    let lens = std::slice::from_raw_parts(lens, count);
    let mut strs = Vec::with_capacity(count);
    for i in 0..count {
        if texts[i].is_null() {
            if lens[i] != 0 {
                return Err("null text".into());
            }
            strs.push("");
        } else {
            strs.push(std::str::from_utf8_unchecked(std::slice::from_raw_parts(texts[i], lens[i])));
        }
    }
    Ok(strs)
}

/// Locates the snippets of a batch of matched lines. `texts` is `count`
/// UTF-8 strings given as parallel pointer and length arrays. Output, per
/// text: `[0]` when the line does not pass (filters), else `[1]` followed by
/// the snippet (SNIPPET_HEADER_U32 values, then mark_count × (start, length,
/// term_id)). Offsets are UTF-16 units into each text.
///
/// # Safety
/// Arrays must hold `count` entries; each text valid for its length and
/// VALID UTF-8 (not re-checked, for speed: hosts pass text they just encoded).
#[no_mangle]
pub unsafe extern "C" fn se_search_locate_batch(
    search: *mut SearchResult,
    texts: *const *const u8,
    lens: *const usize,
    count: usize,
) -> SeBuffer {
    let empty = SeBuffer {
        data: ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    guard(empty, || {
        let search = search.as_mut().ok_or("null search")?;
        let timing = crate::engine_timing();
        let t0 = std::time::Instant::now();
        let strs = text_args(texts, lens, count)?;
        let t1 = std::time::Instant::now();
        let located = search.session.try_locate_many(&strs).map_err(err)?;
        let t2 = std::time::Instant::now();
        let mut out = Vec::with_capacity(count * 16);
        for snippet in located {
            match snippet {
                Some(s) => {
                    out.push(1);
                    write_snippet(&s, &mut out);
                }
                None => out.push(0),
            }
        }
        if timing {
            let bytes: usize = strs.iter().map(|s| s.len()).sum();
            eprintln!(
                "  [ffi] locate_batch {count} texts ({bytes} bytes): utf8 check {:.2} ms, locate {:.2} ms, pack {:.2} ms",
                (t1 - t0).as_secs_f64() * 1000.0,
                (t2 - t1).as_secs_f64() * 1000.0,
                t2.elapsed().as_secs_f64() * 1000.0
            );
        }
        Ok(SeBuffer::from_vec(out))
    })
}

/// Match mode of a search's locate calls (`se_search_locate_batch` /
/// `_lines` / `_pairs`; issues #14 / #23): 0 = best window (the default),
/// 1 = all matches (the whole text, start 0, end its UTF-16 length, a mark
/// for every token of the text that is a query term; which hits pass does
/// not change). Returns 0, or -1 on error.
///
/// # Safety
/// `search` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_search_set_match_mode(search: *mut SearchResult, mode: u32) -> i32 {
    guard(-1, || {
        let search = search.as_mut().ok_or("null search")?;
        let mode = match mode {
            0 => seforim_engine::MatchMode::BestWindow,
            1 => seforim_engine::MatchMode::AllMatches,
            m => return Err(format!("unknown match mode {m}")),
        };
        search.session.set_match_mode(mode);
        Ok(0)
    })
}

/// `se_find_all_matches` flag: only runs of the words in order at
/// consecutive positions (a phrase); else every word anywhere.
pub const SE_FIND_PHRASE: u32 = 1;
/// `se_find_all_matches` flag: quotes (geresh / gershayim) ignored.
pub const SE_FIND_IGNORE_QUOTES: u32 = 2;
/// `se_find_all_matches` flag: nikud / te'amim must match as typed (the
/// default ignores them on both sides).
pub const SE_FIND_MATCH_MARKS: u32 = 4;

thread_local! {
    /// Find-in-text locators, one per thread: [plain, marks kept].
    static FIND_LOCATORS: RefCell<[seforim_engine::SnippetWindowLocator; 2]> = RefCell::new([
        seforim_engine::SnippetWindowLocator::new(seforim_engine::DEFAULT_CONTEXT_WORDS),
        seforim_engine::SnippetWindowLocator::keeping_marks(seforim_engine::DEFAULT_CONTEXT_WORDS),
    ]);
}

/// Find in texts with no index (`unindexed_search`): the library
/// search's whole request (`request` in the wire format, as `se_search`
/// takes it: words + flags with word signs, distance, order, proximity,
/// phrases, negative words) run on `count` UTF-8 texts given as pointer /
/// length arrays, each text its OWN document (a match never runs from one
/// text into the next; cross-line matching, same-section matching, books,
/// catalog places, resume and the order option do not apply), with the SAME code as the library
/// search over an index of these texts held in memory, so the answer equals
/// the indexed search's. Result (wire format):
/// `{"matches":[{"text":i,"marks":[start,length,term,...]}],
/// "terms":["..."],"truncated":false,"declined":false}`: the matching texts
/// in the given order, every occurrence marked (all-matches mode), UTF-16
/// offsets into the text, term ids into `terms`. `token` (null = none)
/// cancels it.
/// Null on error (`se_last_error`; cancelled: `se_last_error_cancelled`).
///
/// # Safety
/// `request` valid for `request_len` bytes; the text arrays hold `count`
/// entries, each VALID UTF-8 (not re-checked); `token` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_find_in_texts(
    request: *const u8,
    request_len: usize,
    texts: *const *const u8,
    lens: *const usize,
    count: usize,
    token: *const CancelToken,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let strs = text_args(texts, lens, count)?;
        let cancel = token.as_ref().cloned();
        let found = match search_input(request, request_len)? {
            SearchInput::Options(options) => seforim_engine::find_in_texts(&options, &strs, cancel),
            SearchInput::Request(request) => seforim_engine::find_in_texts_request(&request, &strs, cancel),
        }
        .map_err(err)?;
        out_value(&found)
    })
}

/// Find in an open text, no session or index (issues #14 / #23): every
/// occurrence of `words` (`word_count` UTF-8 strings as pointer / length
/// arrays; each is normalized by the line scanner, its words in order) in
/// `text` (UTF-8, `text_len` bytes), with the locator's word rules (HTML,
/// entities, marks, quotes). `flags`: `SE_FIND_*`. Output: flat u32
/// triples (start, length, term ordinal = first-seen distinct word),
/// UTF-16 offsets into `text`, document order; an empty buffer when none.
/// Free with `se_buffer_free`.
///
/// # Safety
/// `text` valid for `text_len` bytes; the word arrays hold `word_count`
/// entries. All UTF-8 (not re-checked).
#[no_mangle]
pub unsafe extern "C" fn se_find_all_matches(
    text: *const u8,
    text_len: usize,
    words: *const *const u8,
    word_lens: *const usize,
    word_count: usize,
    flags: u32,
) -> SeBuffer {
    let empty = SeBuffer {
        data: ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    guard(empty, || {
        let text = text_args(&text, &text_len, 1)?[0];
        let words = text_args(words, word_lens, word_count)?;
        let (phrase, quotes, marks) =
            (flags & SE_FIND_PHRASE != 0, flags & SE_FIND_IGNORE_QUOTES != 0, flags & SE_FIND_MATCH_MARKS != 0);
        let prepared = seforim_engine::PreparedQueryGroups::from_text_words(&words, marks, quotes);
        let out: Vec<u32> = FIND_LOCATORS.with(|l| {
            let mut l = l.borrow_mut();
            let locator = &mut l[usize::from(marks)];
            locator.find_all_matches(text, &prepared, phrase, quotes).iter().map(|&v| v as u32).collect()
        });
        Ok(SeBuffer::from_vec(out))
    })
}

/// Locates a batch of hits given as their LINES (`SnippetSession::try_locate_lines`):
/// hit `h` is `line_counts[h]` consecutive entries of the flat `line_ids` /
/// `texts` / `lens` arrays (the matched line, and for a short window its
/// neighbour lines, in document order), located over the non-empty texts
/// joined by single spaces (offsets into that joined text). `hit_indexes[h]`
/// is the hit's index in the search's hits, or -1 (null array: all -1).
/// On an index with positions the matched words come from the postings
/// (no word of the text is hashed); otherwise, and for a line the index
/// does not hold, the text is searched as by `se_search_locate_batch`. Same
/// output as `se_search_locate_batch`, one entry per hit.
///
/// # Safety
/// `hit_indexes` (if not null) and `line_counts` hold `hit_count` entries;
/// `line_ids`, `texts` and `lens` hold the sum of `line_counts`; texts as
/// for `se_search_locate_batch` (valid UTF-8).
#[no_mangle]
pub unsafe extern "C" fn se_search_locate_lines(
    search: *mut SearchResult,
    hit_indexes: *const i64,
    line_counts: *const usize,
    hit_count: usize,
    line_ids: *const u64,
    texts: *const *const u8,
    lens: *const usize,
) -> SeBuffer {
    let empty = SeBuffer {
        data: ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    guard(empty, || {
        let search = search.as_mut().ok_or("null search")?;
        if hit_count > 0 && line_counts.is_null() {
            return Err("null line_counts".into());
        }
        let counts: &[usize] = if hit_count == 0 { &[] } else { std::slice::from_raw_parts(line_counts, hit_count) };
        let total: usize = counts.iter().sum();
        if total > 0 && line_ids.is_null() {
            return Err("null line_ids".into());
        }
        let strs = text_args(texts, lens, total)?;
        let ids: &[u64] = if total == 0 { &[] } else { std::slice::from_raw_parts(line_ids, total) };
        let lines: Vec<(u64, &str)> = ids.iter().copied().zip(strs).collect();
        let hit_of = |h: usize| -> Option<usize> {
            if hit_indexes.is_null() {
                return None;
            }
            let v = *hit_indexes.add(h);
            (v >= 0).then_some(v as usize)
        };
        let mut items = Vec::with_capacity(hit_count);
        let mut at = 0;
        for (h, &n) in counts.iter().enumerate() {
            items.push(HitLines { hit: hit_of(h), lines: &lines[at..at + n] });
            at += n;
        }
        let located = search.session.try_locate_lines(&items).map_err(err)?;
        let mut out = Vec::with_capacity(hit_count * 16);
        for snippet in located {
            match snippet {
                Some(s) => {
                    out.push(1);
                    write_snippet(&s, &mut out);
                }
                None => out.push(0),
            }
        }
        Ok(SeBuffer::from_vec(out))
    })
}

/// The token positions of the matched words forming each listed line's match
/// (`SnippetSession::try_hit_positions`), read from the index positions with
/// no text. A position is the 0-based ordinal of a token in the line's indexed
/// text as the index tokenizer counts them. Output, per line in order: a u32
/// count (`u32::MAX`: none, the line is not in the index or has no in-line
/// match), then that many sorted distinct positions. An index without
/// positions is an error (empty buffer, see `se_last_error`).
///
/// # Safety
/// `line_ids` holds `count` entries.
#[no_mangle]
pub unsafe extern "C" fn se_search_hit_positions(search: *mut SearchResult, line_ids: *const u64, count: usize) -> SeBuffer {
    let empty = SeBuffer {
        data: ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    guard(empty, || {
        let search = search.as_mut().ok_or("null search")?;
        if count > 0 && line_ids.is_null() {
            return Err("null line_ids".into());
        }
        let ids: &[u64] = if count == 0 { &[] } else { std::slice::from_raw_parts(line_ids, count) };
        let got = search.session.try_hit_positions(ids).map_err(err)?;
        let mut out: Vec<u32> = Vec::with_capacity(count * 4);
        for p in got {
            match p {
                Some(p) => {
                    out.push(p.len() as u32);
                    out.extend(p);
                }
                None => out.push(u32::MAX),
            }
        }
        Ok(SeBuffer::from_vec(out))
    })
}

/// Hits with their next line's text: `texts` as for `se_search_locate_batch`,
/// `next_texts` / `next_lens` parallel to them, a null pointer for a hit
/// with no next line. Pairs of texts as `(line, next)`.
unsafe fn pair_args<'a>(
    texts: *const *const u8,
    lens: *const usize,
    next_texts: *const *const u8,
    next_lens: *const usize,
    count: usize,
) -> std::result::Result<Vec<(&'a str, Option<&'a str>)>, String> {
    let lines = text_args(texts, lens, count)?;
    if count == 0 || next_texts.is_null() || next_lens.is_null() {
        return Ok(lines.into_iter().map(|t| (t, None)).collect());
    }
    let ptrs = std::slice::from_raw_parts(next_texts, count);
    let nlens = std::slice::from_raw_parts(next_lens, count);
    Ok(lines
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            let next = (!ptrs[i].is_null())
                .then(|| std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptrs[i], nlens[i])));
            (t, next)
        })
        .collect())
}

/// `se_search_locate_batch` for hits given with their next line's text
/// (cross-line matching): the line alone is tried first. Output per hit:
/// `[0]` (no pass), `[1, snippet...]` (in-line, offsets into the line) or
/// `[2, break, snippet...]` (cross-line: offsets into `line + "\n" + next`,
/// `break` = the UTF-16 offset of that `\n`).
///
/// # Safety
/// As `se_search_locate_batch`; `next_texts` / `next_lens` hold `count`
/// entries (or are null: no next lines).
#[no_mangle]
pub unsafe extern "C" fn se_search_locate_pairs(
    search: *mut SearchResult,
    texts: *const *const u8,
    lens: *const usize,
    next_texts: *const *const u8,
    next_lens: *const usize,
    count: usize,
) -> SeBuffer {
    let empty = SeBuffer {
        data: ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    guard(empty, || {
        let search = search.as_mut().ok_or("null search")?;
        let items = pair_args(texts, lens, next_texts, next_lens, count)?;
        let located = search.session.try_locate_pairs(&items).map_err(err)?;
        let mut out = Vec::with_capacity(count * 16);
        for snippet in located {
            match snippet {
                Some(s) => {
                    match s.break_at {
                        Some(at) => {
                            out.push(2);
                            out.push(at as u32);
                        }
                        None => out.push(1),
                    }
                    write_snippet(&s, &mut out);
                }
                None => out.push(0),
            }
        }
        Ok(SeBuffer::from_vec(out))
    })
}

/// Turns word-level descriptors (`se_search_copy_windows`) plus the hits'
/// texts into final snippets without searching for the window again: per
/// hit, `windows` holds its three u32 (matcher, left, right), `texts` its
/// line and `next_texts` its next line (cross-line, or null). A hit whose
/// descriptor is none (`u32::MAX`) is located as `se_search_locate_pairs`
/// does. Output as `se_search_locate_pairs`.
///
/// # Safety
/// As `se_search_locate_pairs`; `windows` holds `3 * count` u32.
#[no_mangle]
pub unsafe extern "C" fn se_search_finish_windows(
    search: *mut SearchResult,
    windows: *const u32,
    texts: *const *const u8,
    lens: *const usize,
    next_texts: *const *const u8,
    next_lens: *const usize,
    count: usize,
) -> SeBuffer {
    let empty = SeBuffer {
        data: ptr::null_mut(),
        len: 0,
        cap: 0,
    };
    guard(empty, || {
        let search = search.as_mut().ok_or("null search")?;
        if count > 0 && windows.is_null() {
            return Err("null windows".into());
        }
        let items = pair_args(texts, lens, next_texts, next_lens, count)?;
        let w = if count == 0 { &[][..] } else { std::slice::from_raw_parts(windows, count * 3) };
        let items: Vec<(WordWindow, &str, Option<&str>)> = items
            .into_iter()
            .enumerate()
            .map(|(i, (t, n))| (WordWindow { matcher: w[3 * i], left: w[3 * i + 1], right: w[3 * i + 2] }, t, n))
            .collect();
        let located = search.finish_windows(&items).map_err(err)?;
        let mut out = Vec::with_capacity(count * 16);
        for snippet in located {
            match snippet {
                Some(s) => {
                    match s.break_at {
                        Some(at) => {
                            out.push(2);
                            out.push(at as u32);
                        }
                        None => out.push(1),
                    }
                    write_snippet(&s, &mut out);
                }
                None => out.push(0),
            }
        }
        Ok(SeBuffer::from_vec(out))
    })
}

/// `se_search_count_batch` for hits given with their next line's text (as
/// `se_search_locate_pairs` takes them).
///
/// # Safety
/// As `se_search_locate_pairs`.
#[no_mangle]
pub unsafe extern "C" fn se_search_count_batch_pairs(
    search: *mut SearchResult,
    texts: *const *const u8,
    lens: *const usize,
    next_texts: *const *const u8,
    next_lens: *const usize,
    count: usize,
) -> i64 {
    guard(-1, || {
        let search = search.as_mut().ok_or("null search")?;
        let items = pair_args(texts, lens, next_texts, next_lens, count)?;
        Ok(search.count_batch_pairs(&items).map_err(err)? as i64)
    })
}

/// True (1) when the exact count needs the hits' texts (fed in hit
/// order with `se_search_count_batch`), 0 when every hit passes and
/// `se_search_counts` is exact at once; -1 on error.
///
/// # Safety
/// `search` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_search_count_needs_text(search: *const SearchResult) -> i32 {
    guard(-1, || Ok(search.as_ref().ok_or("null search")?.count_needs_text() as i32))
}

/// Counts the next `count` hits (hit order, continuing from the
/// previous call) given their texts, as `se_search_locate_batch` takes
/// them: the passing lines are added to the exact totals. Returns how many
/// passed, or -1 on error (more texts than hits left).
///
/// # Safety
/// As `se_search_locate_batch`.
#[no_mangle]
pub unsafe extern "C" fn se_search_count_batch(
    search: *mut SearchResult,
    texts: *const *const u8,
    lens: *const usize,
    count: usize,
) -> i64 {
    guard(-1, || {
        let search = search.as_mut().ok_or("null search")?;
        let strs = text_args(texts, lens, count)?;
        Ok(search.count_batch(&strs).map_err(err)? as i64)
    })
}

/// `se_search_count_batch`, also writing `passing[i]` = 1 when text `i`
/// passed and was counted, else 0 (0 past a line regex's 100,000-line
/// cap): the host locates only the passing texts (the same test as
/// `se_search_locate_batch`'s, so the others would locate to nothing).
///
/// # Safety
/// As `se_search_count_batch`; `passing` holds `count` bytes (not null
/// when `count` > 0).
#[no_mangle]
pub unsafe extern "C" fn se_search_count_batch_passing(
    search: *mut SearchResult,
    texts: *const *const u8,
    lens: *const usize,
    count: usize,
    passing: *mut u8,
) -> i64 {
    guard(-1, || {
        let search = search.as_mut().ok_or("null search")?;
        if count > 0 && passing.is_null() {
            return Err("null passing".into());
        }
        let strs = text_args(texts, lens, count)?;
        let (passed, flags) = search.count_batch_passing(&strs).map_err(err)?;
        if count > 0 {
            let out = std::slice::from_raw_parts_mut(passing, count);
            for (o, f) in out.iter_mut().zip(flags) {
                *o = u8::from(f);
            }
        }
        Ok(passed as i64)
    })
}

/// The exact totals so far as JSON:
/// `{"total":N,"books":[[book_id,lines],...],"validated":K,"exact":true}`
/// (books ascending; `exact` once every hit is counted). Free with
/// `se_string_free`.
///
/// # Safety
/// `search` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_search_counts(search: *const SearchResult) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let search = search.as_ref().ok_or("null search")?;
        Ok(out_value(&search.counts())?)
    })
}

/// How the search was served, as JSON:
/// `{"notices":["..."],"truncated":false,"declined":false,"order_stamp":"..."}`.
/// `declined`: the index could not answer exactly and gave no hit (options
/// `decline_over_cap` / `substring`, issue G-K1); the host reads the lines itself.
/// `notices` are not errors: `"relevance_needs_positions"` = relevance order
/// was asked for a phrase / proximity / multi-word fuzzy query on an index
/// without positions, so the hits are in catalog order; `"fm_sidecar_unusable"` =
/// the FM sidecar file is corrupt or stale, so leading-`*` and fuzzy words ran
/// as walks (same hits, slower; rebuild it). `truncated`: a walk
/// hit its expansion cap (`max_expanded_terms`, default 2000, one cap
/// across all segments), so terms beyond it were not
/// searched. Free with `se_string_free`.
///
/// # Safety
/// `search` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_search_info(search: *const SearchResult) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let search = search.as_ref().ok_or("null search")?;
        Ok(out_value(&search.info())?)
    })
}

/// Terms added to the search's term table since the previous call, as a
/// JSON array of strings in id order (ids continue from the previous call).
///
/// # Safety
/// `search` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_search_take_new_terms(search: *mut SearchResult) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let search = search.as_mut().ok_or("null search")?;
        let terms = search.session.take_new_terms();
        Ok(out_value(&terms)?)
    })
}

/// Each of the request's word groups' matched index terms (the walks' matched
/// terms), aligned with the search request's `groups` (one per query word): JSON `[[term, ...], ...]`, a group that
/// was not searched or matched nothing empty. Free with `se_string_free`; null on error.
///
/// # Safety
/// `search` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_search_group_terms(search: *const SearchResult) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let search = search.as_ref().ok_or("null search")?;
        Ok(out_value(search.session.group_terms())?)
    })
}

/// Closes a search: it is freed on the engine's freeing thread, off the caller's path (see `freed_later`).
///
/// # Safety
/// `search` must come from `se_search` and not be closed twice.
#[no_mangle]
pub unsafe extern "C" fn se_search_close(search: *mut SearchResult) {
    if !search.is_null() {
        freed_later::free(Box::from_raw(search));
    }
}

/// A closed search freed off the caller's thread: a wide search's session holds
/// thousands of matched terms in several maps (a fuzzy word's 12,861 forms), and
/// freeing them took the host's close call, which C# times inside its search
/// (`using`) and the Dart worker runs before the next search. One thread frees
/// the closed searches in turn; `se_index_close` / `se_shared_index_close` wait
/// for it, so no closed search still holds index files once its index is closed
/// (a host may then replace the directory).
mod freed_later {
use std::sync::mpsc::{channel, Sender};
use std::sync::{Condvar, Mutex, OnceLock};

type Item = Box<dyn Send>;

struct Queue {
    /// None when the thread could not start: freed on the caller's thread.
    tx: Option<Mutex<Sender<Item>>>,
    /// Searches handed over and not freed yet.
    pending: Mutex<usize>,
    idle: Condvar,
}

fn queue() -> &'static Queue {
    static Q: OnceLock<Queue> = OnceLock::new();
    Q.get_or_init(|| {
        let (tx, rx) = channel::<Item>();
        let started = std::thread::Builder::new().name("se-free".into()).spawn(move || {
            let timing = crate::engine_timing();
            for item in rx {
                let t = std::time::Instant::now();
                // a panicking drop must not stop the thread (the count below still drops)
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(item)));
                if timing {
                    eprintln!("  [timing] search freed: {:.1} ms (off the caller's thread)", t.elapsed().as_secs_f64() * 1000.0);
                }
                let q = queue();
                let mut n = q.pending.lock().unwrap_or_else(|e| e.into_inner());
                *n -= 1;
                if *n == 0 {
                    q.idle.notify_all();
                }
            }
        });
        Queue { tx: started.ok().map(|_| Mutex::new(tx)), pending: Mutex::new(0), idle: Condvar::new() }
    })
}

/// Frees `item` on the freeing thread (on the caller's when it cannot start).
pub(super) fn free<T: Send + 'static>(item: Box<T>) {
    let q = queue();
    let Some(tx) = &q.tx else {
        drop(item);
        return;
    };
    *q.pending.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    let sent = tx.lock().unwrap_or_else(|e| e.into_inner()).send(item as Item);
    if let Err(back) = sent {
        drop(back.0);
        let mut n = q.pending.lock().unwrap_or_else(|e| e.into_inner());
        *n -= 1;
        if *n == 0 {
            q.idle.notify_all();
        }
    }
}

/// Waits until every search handed to [`free`] so far is freed.
pub(super) fn wait() {
    let q = queue();
    let mut n = q.pending.lock().unwrap_or_else(|e| e.into_inner());
    while *n > 0 {
        n = q.idle.wait(n).unwrap_or_else(|e| e.into_inner());
    }
}
}

// ---------------------------------------------------------------------------
// inline suggest (seforim_engine::inline_suggest)

/// Opens an autocomplete session (`seforim_engine::inline_suggest`): the words
/// that follow what the user is typing, offered when one continuation is
/// left. `options_json` (may be empty): `{"ranks":[{"books":[..]|null,
/// "position_ranges":[[a,b],..]|null},..],"line_limit":50,"min_words":2,
/// "max_words":8,"work_limit":2000000}` (ranks: the places to look, in
/// order; the first holding the phrase decides; both null = everywhere).
/// It keeps the index as it is now. Free with `se_completion_close`. Null
/// on error.
///
/// # Safety
/// `index` live; `options_json` valid for `options_len`.
#[no_mangle]
pub unsafe extern "C" fn se_completion_open(index: *const LineIndex, options_json: *const u8, options_len: usize) -> *mut CompletionSession {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let options: CompletionOptions = in_value_or_default(options_json, options_len)?;
        Ok(Box::into_raw(Box::new(index.completion(options))))
    })
}

/// The text before the caret (from the paragraph's or the last sentence's
/// start): a text ending inside a word leaves that word half typed. 0, or
/// -1 on error.
///
/// # Safety
/// `session` from `se_completion_open`; `text` valid UTF-8 for `text_len`.
#[no_mangle]
pub unsafe extern "C" fn se_completion_set_text(session: *mut CompletionSession, text: *const u8, text_len: usize) -> i32 {
    guard(-1, || {
        let session = session.as_mut().ok_or("null session")?;
        session.set_text(str_arg(text, text_len)?);
        Ok(0)
    })
}

/// Gives the session the texts it asked for (`need_texts`): `count` lines,
/// `line_ids[i]`'s text at `content[offsets[i] .. offsets[i + 1]]`, and
/// `missing_count` ids in `missing` that are no longer in the library. A
/// line given neither way is asked for again. 0, or -1 on error.
///
/// # Safety
/// `session` from `se_completion_open`; `line_ids` valid for `count`,
/// `offsets` for `count + 1`, `content` for `content_len`, `missing` for
/// `missing_count` (null when 0).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn se_completion_add_texts(
    session: *mut CompletionSession,
    line_ids: *const u64,
    count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
    missing: *const u64,
    missing_count: usize,
) -> i32 {
    guard(-1, || {
        let session = session.as_mut().ok_or("null session")?;
        let ids = completion_slice(line_ids, count, "line_ids")?;
        let bytes = completion_slice(content, content_len, "content")?;
        let cuts = completion_slice(offsets, count + 1, "offsets")?;
        let gone = completion_slice(missing, missing_count, "missing")?;
        let mut texts = Vec::with_capacity(count + gone.len());
        for (i, w) in cuts.windows(2).enumerate() {
            let (a, b) = (w[0] as usize, w[1] as usize);
            if a > b || b > bytes.len() {
                return Err("offsets out of order or past content".into());
            }
            texts.push((ids[i], Some(String::from_utf8_lossy(&bytes[a..b]).into_owned())));
        }
        texts.extend(gone.iter().map(|&id| (id, None)));
        session.add_texts(texts);
        Ok(0)
    })
}

/// Goes on until texts are needed or the answer is known; `index` is the
/// one the session was opened on. JSON `{"kind":"need_texts","line_ids":[..]}`
/// (give them with `se_completion_add_texts`, ask again) | `{"kind":"found",
/// "completion":{"line_id","rank","utf16_start","utf16_end","words":[..],
/// "places"}}` | `{"kind":"too_many"}` (too common yet: type on) |
/// `{"kind":"paused"}` (the work limit: call again, or set new text) |
/// `{"kind":"open"}` (more than one continuation) | `{"kind":"none"}`. Null
/// on error (a cancel too).
///
/// # Safety
/// `session` from `se_completion_open`; `index` live; `token` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_completion_next(session: *mut CompletionSession, index: *const LineIndex, token: *const CancelToken) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let session = session.as_mut().ok_or("null session")?;
        let index = index.as_ref().ok_or("null index")?;
        out_value(&session.next(index, token.as_ref()).map_err(err)?)
    })
}

/// Frees an autocomplete session and all it holds (null is a no-op).
///
/// # Safety
/// `session` from `se_completion_open`, not used after.
#[no_mangle]
pub unsafe extern "C" fn se_completion_close(session: *mut CompletionSession) {
    if !session.is_null() {
        drop(Box::from_raw(session));
    }
}

/// A host array of `len` items (`&[]` when 0); an error names `name` when null.
unsafe fn completion_slice<'a, T>(ptr: *const T, len: usize, name: &str) -> Result<&'a [T], String> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err(format!("null {name}"));
    }
    Ok(std::slice::from_raw_parts(ptr, len))
}



// ── Shared indexes, peers, rules, host-valued columns ──────────────────

/// An index handle that can be shared: attached to other indexes as a peer
/// (`se_index_attach_peers`) and used through `se_shared_index_handle`. The
/// index lives while this handle or any index it is attached to does.
pub struct SharedIndex(std::sync::Arc<LineIndex>);

/// Creates a fresh index in `dir` (options as `se_index_create`) as a
/// shareable handle. Null on error (`se_last_error`).
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_shared_index_create(
    dir: *const u8,
    dir_len: usize,
    options_json: *const u8,
    options_len: usize,
) -> *mut SharedIndex {
    guard(ptr::null_mut(), || {
        let spec = se_index_schema(options_json, options_len)?;
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let index = LineIndex::create(&dir, &spec).map_err(err)?;
        Ok(Box::into_raw(Box::new(SharedIndex(std::sync::Arc::new(index)))))
    })
}

/// Opens an existing index as a shareable handle. Null on error.
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_shared_index_open(dir: *const u8, dir_len: usize) -> *mut SharedIndex {
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let index = LineIndex::open(&dir).map_err(err)?;
        Ok(Box::into_raw(Box::new(SharedIndex(std::sync::Arc::new(index)))))
    })
}

/// The shared index as an index handle for every `se_index_*` / writer /
/// search call (valid while `shared` is open; never `se_index_close` it).
///
/// # Safety
/// `shared` must be a live shared index or null.
#[no_mangle]
pub unsafe extern "C" fn se_shared_index_handle(shared: *const SharedIndex) -> *const LineIndex {
    match shared.as_ref() {
        Some(u) => std::sync::Arc::as_ptr(&u.0),
        None => ptr::null(),
    }
}

/// Frees the handle (indexes it is attached to keep the index).
///
/// # Safety
/// `shared` must be a live shared index or null; not used afterwards.
#[no_mangle]
pub unsafe extern "C" fn se_shared_index_close(shared: *mut SharedIndex) {
    if !shared.is_null() {
        freed_later::wait();
        drop(Box::from_raw(shared));
    }
}

/// `se_shared_index_close` that waits as `se_index_close_wait` when this
/// handle held the index last (an index it is attached to, or another
/// handle, keeps it: then it only frees the handle, as the plain close).
/// Use it before deleting or replacing the index directory; call it off a UI
/// thread.
///
/// # Safety
/// `shared` must be a live shared index or null; not used afterwards.
#[no_mangle]
pub unsafe extern "C" fn se_shared_index_close_wait(shared: *mut SharedIndex) {
    if !shared.is_null() {
        freed_later::wait();
        let shared = Box::from_raw(shared);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            if let Ok(index) = std::sync::Arc::try_unwrap(shared.0) {
                index.close_wait();
            }
        }));
    }
}

/// Attaches a SET of peers to `index`, replacing the earlier set (count 0
/// detaches): a search with sources `all` (default) then reads `index` and
/// every peer as ONE index (one union of segments: every cap, count and
/// statistic is global); `user` reads the peers alone (with `index` too
/// when its rules say it is a peer). Every peer must have `index`'s options
/// and extend its fields. Ids must be unique across the set (the host's).
///
/// # Safety
/// `index` must be live; `peers` must hold `count` live shared indexes.
#[no_mangle]
pub unsafe extern "C" fn se_index_attach_peers(index: *const LineIndex, peers: *const *const SharedIndex, count: usize) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        let list = if count == 0 { &[][..] } else { std::slice::from_raw_parts(peers, count) };
        let mut set = Vec::with_capacity(count);
        for u in list {
            set.push(u.as_ref().ok_or("null peer index")?.0.clone());
        }
        index.attach_peers(set).map_err(err)?;
        Ok(0)
    })
}

/// Sets the index's rules (kept while the handle is open; set them again
/// after every open), JSON `{"full_build":bool,"refresh":bool,"resort":bool,
/// "peer":bool}`, each optional (absent = unchanged; the defaults allow the
/// full build, refresh and re-sort, and the index is not a peer).
/// `full_build` false: the auto writer never runs the one-feed full build;
/// `refresh` / `resort` false: those calls are refused; `peer` true: a
/// search with sources `user` reads this index too.
///
/// # Safety
/// `index` must be live; `json` valid for `json_len`.
#[no_mangle]
pub unsafe extern "C" fn se_index_set_rules(index: *const LineIndex, json: *const u8, json_len: usize) -> i32 {
    guard(-1, || {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Rules {
            full_build: Option<bool>,
            refresh: Option<bool>,
            resort: Option<bool>,
            peer: Option<bool>,
        }
        let index = index.as_ref().ok_or("null index")?;
        let r: Rules = in_value(json, json_len).map_err(|e| format!("invalid rules: {e}"))?;
        let mut rules = index.rules();
        rules.full_build = r.full_build.unwrap_or(rules.full_build);
        rules.refresh = r.refresh.unwrap_or(rules.refresh);
        rules.resort = r.resort.unwrap_or(rules.resort);
        rules.peer = r.peer.unwrap_or(rules.peer);
        index.set_rules(rules);
        Ok(0)
    })
}

/// Queues lines with values of the schema's host columns (fields outside
/// the roles): JSON array of `{"line_id","position","book_id","text",
/// "scope_key"?,"no_cross"?,"values"?:{"<field>": value}}`; a value is a
/// string for a text or facet field (a facet as `/a/b`) and an array of
/// numbers for a u64 field. Lines are checked whole before any is queued
/// (an unknown field or a wrong value type adds none). Returns the number of
/// lines queued, -1 on error.
///
/// # Safety
/// `writer` must be live; `json` valid for `json_len`.
#[no_mangle]
pub unsafe extern "C" fn se_writer_add_lines_values(writer: *mut LineWriter, json: *const u8, json_len: usize) -> i64 {
    guard(-1, || {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Line {
            line_id: u64,
            position: u64,
            book_id: u64,
            #[serde(default)]
            text: String,
            #[serde(default)]
            scope_key: Option<u64>,
            #[serde(default)]
            no_cross: bool,
            #[serde(default)]
            values: std::collections::BTreeMap<String, serde_json::Value>,
        }
        let lines: Vec<Line> = in_value(json, json_len).map_err(|e| format!("invalid lines: {e}"))?;
        let w = writer.as_mut().ok_or("null writer")?;
        let mut docs = Vec::with_capacity(lines.len());
        for (i, l) in lines.into_iter().enumerate() {
            let fail = |e: String| format!("line {i}: {e}");
            let mut extra = Vec::with_capacity(l.values.len());
            for (name, v) in l.values {
                let value = match v {
                    serde_json::Value::String(s) => {
                        if let Some(f) = w.extra_field(&name, ExtraKind::Text).ok().flatten() {
                            (f, ExtraValue::Text(s))
                        } else if let Some(f) = w.extra_field(&name, ExtraKind::Facet).ok().flatten() {
                            (f, ExtraValue::Facet(s))
                        } else {
                            return Err(fail(format!("{name} is not a text or facet column of the schema")));
                        }
                    }
                    serde_json::Value::Array(a) => {
                        let f = w
                            .extra_field(&name, ExtraKind::U64)
                            .map_err(err)
                            .map_err(fail)?
                            .ok_or_else(|| fail(format!("{name} is not a u64 column of the schema")))?;
                        let n = a.iter().map(|x| x.as_u64().ok_or_else(|| fail(format!("{name}: numbers only")))).collect::<Result<Vec<_>, _>>()?;
                        (f, ExtraValue::U64s(n))
                    }
                    _ => return Err(fail(format!("{name}: a string or an array of numbers"))),
                };
                extra.push(value);
            }
            docs.push(LineDoc {
                line_id: check_id("line_id", l.line_id).map_err(fail)?,
                position: check_id("position", l.position).map_err(fail)?,
                book_id: check_id("book_id", l.book_id).map_err(fail)?,
                text: l.text,
                scope_key: l.scope_key.map(|k| check_id("scope_key", k)).transpose().map_err(fail)?,
                no_cross: l.no_cross,
                extra,
            });
        }
        for d in &docs {
            w.add(d).map_err(err)?;
        }
        Ok(docs.len() as i64)
    })
}

/// The stored values of text column `field` for these line ids (as
/// searches see the index; the peers are not read): JSON array, one string
/// or null (no such line, no value) per id.
///
/// # Safety
/// `index` must be live; pointers valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_index_stored_texts(
    index: *const LineIndex,
    field: *const u8,
    field_len: usize,
    ids: *const u64,
    count: usize,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let field = str_arg(field, field_len)?;
        let ids = if count == 0 { &[][..] } else { std::slice::from_raw_parts(ids, count) };
        Ok(out_value(&index.stored_text(field, ids).map_err(err)?)?)
    })
}

/// Each key's first value of the u64 column `field` (`LineIndex::first_values`,
/// e.g. a section or identical-text key per hit, for grouping): written to
/// `out[i]` for `keys[i]`, 0 when the key is not in the index, has no value,
/// or the schema has no such column. The attached peers are read too (as
/// searches see the index). 0 = done, -1 on error.
///
/// # Safety
/// `index` must be live; `field` valid for `field_len` bytes; `keys` and `out`
/// valid for `count` u64 each.
#[no_mangle]
pub unsafe extern "C" fn se_index_first_values(
    index: *const LineIndex,
    field: *const u8,
    field_len: usize,
    keys: *const u64,
    count: usize,
    out: *mut u64,
) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        let field = str_arg(field, field_len)?;
        if count == 0 {
            return Ok(0);
        }
        if keys.is_null() || out.is_null() {
            return Err("null keys or out".into());
        }
        let keys = std::slice::from_raw_parts(keys, count);
        let values = index.first_values(field, keys).map_err(err)?;
        std::slice::from_raw_parts_mut(out, count).copy_from_slice(&values);
        Ok(0)
    })
}


// ── One index directory, several processes (index/locks.rs) ────────────

/// Flag of `se_index_open_ex` / `se_shared_index_open_ex` /
/// `se_docs_open_ex`: open READ-ONLY, for a directory that belongs to another
/// program. No writer (it fails), no background merge (restart included), no
/// FM sidecar build, no garbage collection, no lock file created; searches
/// and reloads work.
pub const SE_OPEN_READ_ONLY: u32 = 1;

/// Flag of `se_index_open_ex` / `se_shared_index_open_ex`: open for writing
/// with the host deciding every merge. No unfinished background merge
/// restarts at the open (its record stays for `se_index_start_background_merge`),
/// the writers of this handle never merge segments on their own (only
/// `se_writer_merge_all`, the background merge the host starts and a full
/// build's own merges do), and no page warmer runs after opens and reloads.
pub const SE_OPEN_NO_MERGE: u32 = 2;

fn open_flags(flags: u32) -> Result<seforim_engine::OpenFlags, String> {
    if flags & !(SE_OPEN_READ_ONLY | SE_OPEN_NO_MERGE) != 0 {
        return Err(format!("unknown open flags {flags:#x}"));
    }
    Ok(seforim_engine::OpenFlags { read_only: flags & SE_OPEN_READ_ONLY != 0, no_merge: flags & SE_OPEN_NO_MERGE != 0 })
}

/// `se_index_open` with `flags` (`SE_OPEN_READ_ONLY`, `SE_OPEN_NO_MERGE`;
/// other bits must be 0). Null on error; an index being replaced elsewhere
/// fails with a busy error (`se_last_error` starts with `busy: `).
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_index_open_ex(dir: *const u8, dir_len: usize, flags: u32) -> *mut LineIndex {
    guard(ptr::null_mut(), || {
        let flags = open_flags(flags)?;
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let index = LineIndex::open_ex(&dir, flags).map_err(err)?;
        Ok(Box::into_raw(Box::new(index)))
    })
}

/// `se_shared_index_open` with `flags` (as `se_index_open_ex`).
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_shared_index_open_ex(dir: *const u8, dir_len: usize, flags: u32) -> *mut SharedIndex {
    guard(ptr::null_mut(), || {
        let flags = open_flags(flags)?;
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let index = LineIndex::open_ex(&dir, flags).map_err(err)?;
        Ok(Box::into_raw(Box::new(SharedIndex(std::sync::Arc::new(index)))))
    })
}

/// `se_docs_open` with `flags` (`SE_OPEN_READ_ONLY`; a documents index has
/// no background merge or warmer, so `SE_OPEN_NO_MERGE` is refused).
///
/// # Safety
/// `dir` must be valid for `dir_len`.
#[no_mangle]
pub unsafe extern "C" fn se_docs_open_ex(dir: *const u8, dir_len: usize, flags: u32) -> *mut seforim_engine::index::documents::DocIndex {
    guard(ptr::null_mut(), || {
        let flags = open_flags(flags)?;
        if flags.no_merge {
            return Err("SE_OPEN_NO_MERGE is for line indexes (se_index_open_ex / se_shared_index_open_ex)".into());
        }
        let read_only = flags.read_only;
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let index = if read_only { seforim_engine::index::documents::DocIndex::open_read_only(&dir) } else { seforim_engine::index::documents::DocIndex::open(&dir) }.map_err(err)?;
        Ok(Box::into_raw(Box::new(index)))
    })
}

/// 1 when the last commit on disk is not the index's snapshot (another
/// process or handle committed, merged or deleted since; attached peers
/// included), 0 when it is, -1 on error. Cheap (reads meta.json); reloads
/// nothing.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_changed(index: *const LineIndex) -> i32 {
    guard(-1, || Ok(index.as_ref().ok_or("null index")?.changed().map_err(err)? as i32))
}

/// Reloads the index (and its attached peers) only when `se_index_changed`:
/// 1 reloaded, 0 nothing changed, -1 on error. The way to follow another
/// process's updates: call it before a search (throttled).
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_index_reload_if_changed(index: *const LineIndex) -> i32 {
    guard(-1, || Ok(index.as_ref().ok_or("null index")?.reload_if_changed().map_err(err)? as i32))
}

/// `se_index_changed` for a documents index.
///
/// # Safety
/// `index` must be a live documents index.
#[no_mangle]
pub unsafe extern "C" fn se_docs_changed(index: *const seforim_engine::index::documents::DocIndex) -> i32 {
    guard(-1, || Ok(index.as_ref().ok_or("null index")?.changed().map_err(err)? as i32))
}

/// `se_index_reload_if_changed` for a documents index.
///
/// # Safety
/// `index` must be a live documents index.
#[no_mangle]
pub unsafe extern "C" fn se_docs_reload_if_changed(index: *const seforim_engine::index::documents::DocIndex) -> i32 {
    guard(-1, || Ok(index.as_ref().ok_or("null index")?.reload_if_changed().map_err(err)? as i32))
}

/// A held update lock of an index directory (`se_update_lock_take`).
pub struct UpdateLockHandle(#[allow(dead_code)] seforim_engine::index::locks::update::UpdateLock);

/// Takes the update lock of `dir` (the directory is created if missing):
/// ONE updater per index directory across processes, for a whole update
/// (many writers, commits, the background merge). Writers, the background
/// merge and the sidecar repair take it themselves; a host takes it to keep
/// a multi-step update its own. `owner`: plain UTF-8 text naming the host
/// (e.g. the program's name; empty = none), shown by `se_update_owner`.
/// Joins this process's hold. Another process holding it: the engine's
/// own sidecar repair there is asked to stop and waited for (up to 2 s);
/// otherwise null with a busy error (`se_last_error` starts with `busy: `
/// and holds the owner JSON). Free with `se_update_lock_free`.
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_update_lock_take(
    dir: *const u8,
    dir_len: usize,
    owner: *const u8,
    owner_len: usize,
) -> *mut UpdateLockHandle {
    use seforim_engine::index::locks::update;
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let owner = str_arg(owner, owner_len)?;
        let host = (!owner.is_empty()).then_some(owner);
        let lock = update::take(&dir, update::Phase::Writing, host).map_err(err)?;
        Ok(Box::into_raw(Box::new(UpdateLockHandle(lock))))
    })
}

/// Releases a lock from `se_update_lock_take` (the directory's lock is
/// released when this process's last holder, a writer or the background
/// merge included, lets go).
///
/// # Safety
/// `lock` must come from `se_update_lock_take`, not freed twice (null is ignored).
#[no_mangle]
pub unsafe extern "C" fn se_update_lock_free(lock: *mut UpdateLockHandle) {
    if !lock.is_null() {
        drop(Box::from_raw(lock));
    }
}

/// Who holds the update lock of `dir`: `null` when it is free, else
/// `{"pid", "started_ms", "phase", "host", "here"}` (phase `writing`,
/// `merging` or `sidecar`; `host` the holder's owner text; `here` true for
/// this process). Null pointer on error.
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_update_owner(dir: *const u8, dir_len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        out_value(&seforim_engine::index::locks::update::owner(&dir).map_err(err)?)
    })
}
