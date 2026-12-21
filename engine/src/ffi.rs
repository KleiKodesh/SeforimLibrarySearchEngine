//! The engine's C ABI: the exports of the native library `seforim_search_native` (this crate
//! built as a cdylib), which the C# and Dart bindings call.
//!
//! Conventions (stable for C#, Dart, C):
//! - Objects are opaque pointers: `se_*_open/create` returns one (null on
//!   error), `se_*_close` frees it. Never use one after closing it.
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
//! C ABI of the generic documents index (`seforim_engine::index_documents`): an
//! index over a schema the host declares, a query tree that names its fields,
//! and every match with the columns, term positions and scores asked for.

use std::ffi::c_char;
use std::path::PathBuf;
use std::ptr;

use seforim_engine::CancelToken;
use seforim_engine::index_documents::{ColumnValues, DocIndex, DocQuery, DocWriter, InputDoc, MatchRequest, Matches};
use seforim_engine::index_schema::SchemaSpec;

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
use std::path::PathBuf;
use std::ptr;
use std::time::{Duration, UNIX_EPOCH};

use seforim_semantic::{
    CancellationToken, CompactPolicy, Engine, Error, HighlightRequest, NearestRequest,
    OpenRequest, ReleaseSource, SearchRequest, SimilarRequest, Update, UpdateRequest,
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

/// What `vectors_dir` holds without opening it (`VectorsInfo`), or `null` (the JSON value)
/// when nothing is installed. Null pointer on error.
///
/// # Safety
/// `dir` valid for `dir_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_vectors_info(dir: *const u8, dir_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&Engine::vectors_info(&path_arg(dir, dir_len)?)?))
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
}

/// Starts an update check on its own thread (`Engine::check_for_updates`):
/// `{"vectors_dir", "library_version", "library_tag"?, "catalog_url", "api_base",
/// "web_base"?, "cached_releases"?, "network_retry_delays_ms"?, "busy_retry_delay_ms"?}`.
/// Poll `se_sss_update_progress`, `se_sss_update_cancel`, then `se_sss_update_wait`; free
/// with `se_sss_update_free` (cancels and waits). Null on error.
///
/// # Safety
/// `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_start(request: *const u8, request_len: usize) -> *mut Update {
    sss_guard(ptr::null_mut(), || {
        let r: UpdateIn = in_value(request, request_len)?;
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
        Ok(Box::into_raw(Box::new(Engine::check_for_updates(u))))
    })
}

/// The check's `Progress` now.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_progress(update: *const Update) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&update.as_ref().ok_or("null update")?.progress()))
}

/// Asks the check to stop.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_cancel(update: *const Update) {
    if let Some(u) = update.as_ref() {
        u.cancel();
    }
}

/// Blocks until the check ends: its `UpdateOutcome` (once), or null with the error.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_wait(update: *const Update) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&update.as_ref().ok_or("null update")?.wait()?))
}

/// Cancels the check if it runs, waits, frees.
///
/// # Safety
/// `update` from `se_sss_update_start`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_free(update: *mut Update) {
    if !update.is_null() {
        drop(Box::from_raw(update));
    }
}
}
pub use sss::*;

// The user-regex plan and matchers (se_regex_plan, se_term_regex_*, se_line_regex_*).
mod regex_text {
//! C ABI of the engine's user-regex analysis and matchers, for a host that shows a
//! `/.../` query's matches in a line's text: the query's plan (its kind and folded
//! patterns, `seforim_engine::search_regex::plan`), a whole-term matcher of one word
//! pattern (`search_regex::WholeTermRegex`) and the line matcher of a pattern that spans
//! spaces (`search_regex::parse_line` + `search_regex_line::LineView`).

use std::ffi::c_char;
use std::ptr;

use seforim_engine::search_regex_line::{LinePlan, LineView};
use seforim_engine::search_regex::{self, UserRegexKind, WholeTermRegex};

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
        let plan = search_regex::plan(str_arg(query, len)?);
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
        let plan = search_regex::parse_line(str_arg(query, len)?).map_err(|e| e.to_string())?;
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

use std::cell::RefCell;
use std::ffi::{c_char, CString};
use std::path::PathBuf;
use std::ptr;

use crate::index_user_documents as user_docs;
use user_docs::{UserDocsIndex, UserDocsWriter};

use seforim_engine::{
    CancelToken, CompletionOptions, CompletionSession, HitLines, LineDoc, LineIndex, LineWriter, SearchOptions, SearchRequest, SearchResult, Snippet, WordWindow,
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

/// The C ABI version. Bump it on EVERY change to the C ABI (a function
/// added, removed or renamed, a signature, a struct layout, a JSON shape or
/// an enum / flag value the hosts read). The C# and Dart packages carry the
/// value they were built for (`NativeAbi.Expected` / `seforimAbiVersion`) and
/// refuse to load a library with another value. `dev/release/check_sync.py`
/// fails CI when the three disagree.
pub const SE_ABI_VERSION: u32 = 68; // 68: Otzaria's text helpers leave the engine (they are Dart in otzaria/lib): se_text_helper, se_matcher_open / _find / _free and se_book_content_fingerprint removed, feature `otzaria` gone; se_regex_plan (a user regex query's kind and folded patterns), se_term_regex_open / _is_match / _free (a whole-term matcher of one word pattern) and se_line_regex_open / _find / _free (the line matcher of a pattern that spans spaces, UTF-16 ranges) added; 67: the old semantic C ABI removed (its code lives on branch old-semantic): se_vectors_*, se_semantic_search / _nearest / _moved_query / _artifact_check, se_hybrid_*, se_knn_*, se_query_*, se_oxv_*, se_passage_*, se_live_keys_*, se_writer_book_chunk_keys, se_index_line_hashes; writers no longer write the chunk-recipe columns; 66: SeforimSemanticSearch C ABI (se_sss_*, src/sss.rs): open / close, vectors_info, coverage, covered_books (+ stamp), window_span, library_version, info, model_info, reload, search, similar, nearest, embed, query_tokens, highlights, highlights_now, compact, verify, retire_previous, update_start / _progress / _cancel / _wait / _free, cancel tokens, se_sss_last_error (kind JSON); 65: se_vectors_verify (Otzaria verifySemanticVectors, the sidecar scrub: a failing segment condemned by its verdict file `segments/<id>.corrupt`; opens, dir info and installs pass a condemned generation over; installs and compactions settle verdicts; a compaction condemns a damaged source); 64: autocomplete session (se_completion_open / _set_text / _add_texts / _next / _close); 63: hybrid page / window meta `group_count` (Otzaria 7.6.1: under grouping the groups, `total_count` their lines) and `timings` (Otzaria SemanticTimings: expansions, lexical_ms, semantic_ms, embed_ms, scan_ms, resolve_ms, fuse_ms, hydrate_ms, page_ms, total_ms; absent in the fallback without a vector set); 62: Otzaria 7.6.1 hybrid `grouping` (same_section / identical_text; hit `merged_count`, `merged`), `order` (relevance / catalogue / generation with `book_ranks`), `metadata_bonus` per book, se_hybrid_set_lexical_count (a later page turns the lexical count on); 61: Otzaria semanticCoveredBooks (se_vectors_covered_books, se_vectors_coverage_add_named_book_rows, coverage book JSON `name`; coverage counts live vectors only, alias rows through a live vector), retirePreviousSemanticGeneration / retirePreviousOpenedSemanticGeneration (se_vectors_retire_previous), se_vectors_compact refuses a policy out of range (`invalid`, policy.<option>); 60: se_semantic_nearest (Otzaria semanticNearest: points, top_k, books, exclude, min_score, best / per-point pools, max_candidates, rescore), se_hybrid_set_vector (Otzaria votes on a session: unshown results ranked again), se_semantic_moved_query (Otzaria's Rocchio vote vector), hybrid option `lexical_count` and meta `lexical_count_skipped`; 59: se_semantic_artifact_check (Otzaria openSemanticArtifact identity check: model.json vs the set identity, the graph package checksum among query_packages, tokenizer checksum, dims); 58: se_query_embed_batch (texts as a query or a stored passage, Otzaria semanticEmbed(texts, asPassage)), se_query_tokens_batch, se_query_token_counts (Otzaria semanticQueryTokens); Otzaria embedding_text_version 4; 57: semantic query model (se_query_runtime_init, se_query_model_open / _close / _dims, se_query_embed, se_query_tokens: Otzaria model.json and Pardes pardes-model.json); 56: se_docs_writer_add_batch (a compact binary batch of documents: strings once, field names once, varint numbers; indexed exactly as se_docs_writer_add); 55: streamed user document put (se_writer_doc_begin / se_writer_doc_lines / se_writer_doc_end: a document's lines fed in batches, one open document per writer, a commit while one is open fails); 54: se_search_hit_positions (lazy matched-token positions of chosen hits, from the index positions); 53: Lucene byte-vector index searched as Lucene 10.5 does (se_knn_open / _close / _info / _search / _prefetch; Pardes's pardes.vec.lucene); 52: se_docs_search takes a cancel token (null = none); documents query `fuzzy` takes optional `max_expansions` (one cap over the whole index) and `expansion_rank` (`edits` | `relative_similarity`: Lucene's order, terms of similarity <= 0 dropped); 51: documents search request `presence` (terms whose presence is read per match as a bit set), se_docs_matches_presence_words / se_docs_matches_presence; request `flags` (sub-queries whose match is read per match as a bit set), se_docs_matches_flag_words / se_docs_matches_flags; 50: search option `relevance_params` (the relevance order's scoring parameters `tier_boosts`, `fuzzy_exact`, `fuzzy_exact_bm25`, `fuzzy_lexical`, `fuzzy_edit`, `fuzzy_phrase`, each optional; unset = the previous ranking); 49: se_writer_put_document lines take `scope_key` (the index within the document of the line opening the line's scope, the host's value; absent = the line's own scope) instead of `section_id`, unknown line fields are refused; the engine no longer applies the heading rule to user documents (hosts apply ScopeKeys); 48: the library takes words + flags only (appendix H step 5): search options `query`, `user_regex`, `words` and `exclude.query` / `exclude.words` removed, phrase alternatives take `terms` (words) instead of `query`, a string alternative / form is a plain word (no syntax read), a request is the SearchOptions form when it has `terms`; se_user_regex_kind removed (the app decides a regex's kind); 47: search option `terms` (appendix H: the words with their flags, no query syntax; beside the transitional `query`, never both) with word flags `wildcard`, `ftslib_grammar`, `regex`, `exclude`, `phrase`, `gap_to_next`, alternatives / forms as a string or a word object, and `line_regex`; a request with `terms` is the SearchOptions form; 46: a user regex of several words is AND-ed word walks (distance / order only from the distance options, no longer Otzaria's adjacent ordered Sequence): se_user_regex_kind returns "words" instead of "sequence"; 45: the line kind of user regex is rejected in library search (an unsupported error; it runs in one book's text): se_search_line_status, se_search_line_match_batch, se_search_line_scan_batch and se_search_copy_line_hits removed (se_user_regex_kind still returns "line"); 44: a line's scope key is the host's value: se_writer_add_line parameter `section_of` -> `scope_key`, SE_LINE_HAS_SECTION_OF -> SE_LINE_HAS_SCOPE_KEY (2, the value itself, no longer an anchor line), SeLineRecord.section_of -> scope_key (layout unchanged); the engine no longer computes sections (no heading rule: without the flag a line is its own scope); se_index_scope_of / se_index_scope_before (as searches see the index) and se_writer_scope_of / se_writer_scope_before (the last commit only) read stored scope values back; 43: the line index runs on a host-declared schema: se_index_create / se_user_index_create options are `{"schema": <schema spec>}` (required; `positions` / `keep_marks` keys removed, read from the text field), roles `marked`, `first_word`, `last_word` in the schema spec, an index without a stored schema spec does not open (rebuild); 42: the generic documents index over a host-declared schema (se_docs_create / _open / _close / _info / _reload, se_docs_writer_open / _add / _delete / _commit / _rollback / _merge / _close, se_docs_search, se_docs_matches_free / _count / _addresses / _scores / _column_size / _numbers / _blobs / _positions_size / _positions / _document, se_docs_terms); 41: se_writer_refresh (the lines added so far become searchable on this handle without a commit: near-real-time search during a build; C# LineWriter.Refresh, Dart IndexWriter.refresh); 40: search option `skip_positions` (base64 bitmap of catalog positions the caller holds: such lines are no hits; FtsLib's skipPositions); 39: optional MessagePack wire format (se_set_wire_format / se_wire_format, SE_WIRE_JSON 0 default, SE_WIRE_MSGPACK 1, process-wide): every JSON result becomes a length-prefixed MessagePack blob (8-byte LE length, then rmp-serde named maps with the JSON keys) freed with se_msgpack_free, and every JSON request is read as MessagePack; nothing goes through JSON on that path; 38: opt-in per-hit BM25 score over the union's global statistics (search option `with_scores`, se_search_copy_scores; not with order "relevance"); 37: user indexes as a SET (issue #44): se_index_attach_users (any number, one search over their union, a user index may lead the set so no library is needed), documents carry their PATH (JSON `key` is now `path`; `key` still read by se_writer_put_document), path-prefix filter `path_prefixes` in the search options, se_writer_put_document `store_text` (false = the host supplies the text), `stored` in documents / line sources, se_user_id_base is 2^62 and ids are 2^62 + (hash of the path << 22) + line (unique across every user index), se_index_attach_user replaces the whole set; 36: se_writer_add_line / SeLineRecord field `section_id` becomes `section_of` (flag 2 `SE_LINE_HAS_SECTION_OF`: the line whose section a footnote line takes); the engine computes each line's section by Otzaria's rule (a new section at each heading line), hosts no longer feed TOC entries; 35: Otzaria-compat option `otzaria_compat` of se_semantic_search / se_hybrid_open options (default off; re-check of column hits, search plans, line hash uses, moved windows), result fields `unverified` / `stale`, hit field `stale`, hybrid meta `unverified`, se_vectors_library_changed; 34: host rows' notes (se_vectors_add_rows / se_hybrid_add_rows) carry `row` (index in the call) and `line_index` = the database lineIndex; the resolver reads a line from its whole book's rows (Otzaria's whole-book read); 33: se_index_line_hashes (index columns `line_hash` per line and `text_hash` per book, Otzaria's lineHash / textHash; identical-text grouping from the index); 32: lazy semantic resolver like Otzaria (issue #18): index column `chunk_key` (se_writer_book_chunk_keys at build and per-book update), se_vectors_add_rows / se_hybrid_add_rows (`need_rows` of se_semantic_search / se_hybrid_page / se_hybrid_window), se_vectors_map_book / se_vectors_map_book_rows / se_vectors_set_mapping removed, info `books_mapped` = set books the index holds; 31: se_vectors_coverage_add_book_rows (a coverage book from its raw rows + notes, Otzaria semantic_coverage), se_passage_window_texts (a semantic hit's embedded window text, Otzaria embedded_window_texts), se_vectors_book_lines (a book's lines and heading-count sections as Otzaria indexes them), live keys for compaction (se_live_keys_open / _add_book_rows / _free, se_vectors_compact takes `live`: Otzaria's live_library_version re-anchoring), issue #18; 30: search word option `fuzzy_distance` (0..=2, 0 = Otzaria's distance-0 fuzzy word), hybrid `fuzzy_max_distance` 0 accepted (Otzaria's smart search; several words on an index without positions: the adjacency boost from the line texts); 29: hybrid session options `retrieval`, `lexical_mode`, `fuzzy_max_distance`, `match_nikud`, `match_teamim`; page fields `lexical_truncated`, `total_count`, `counts_are_exact`, `requested_mode`, `executed_mode`, `semantic_available`, `fallback_reason`, `fallback_kind`, `candidate_window_truncated`, `stale_dropped`; hit fields `matched_window`, `section_id`; no vector set = Otzaria's lexical fallback; se_hybrid_window (otzaria_search_engine 7.2.0 search_semantic port, issue #18); 28: se_vectors_coverage_add_book requires one section per line, a passage target's missing section means no context window (Otzaria context_window); 27: semantic passage highlights (se_passage_plan, se_passage_mark), vector set directory info and coverage (se_vectors_dir_info, se_vectors_coverage_open / _add_book / _result / _free; vector install error kind `missing`), otzaria_search_engine 7.2.0 port (issue #18); 26: search request fuzzy group field `exact_quotes` (default off: Otzaria's quote-transparent fuzzy rule); 25: se_search_group_terms, index highlight matchers (se_matcher_open kinds index_highlight / index_fuzzy / index_smart, se_text_helper ops fuzzy_index_highlight_tokens / smart_index_highlight_words); 24: Otzaria's text / query helpers (se_text_helper, se_matcher_open / _find / _free, se_book_content_fingerprint, otzaria_search_engine 7.2.0 port); 23: se_vectors_compact (vector set compaction, Otzaria sidecar port, issue #18); 22: se_hybrid_open options `ranking` (Otzaria's RankingProfile) and `foundational_books` replace `fusion` / the penalties (issue #18); 21: Otzaria's hybrid search session (se_hybrid_open, se_hybrid_page, se_hybrid_add_texts, se_hybrid_close; se_search_fuse_semantic removed, issue #18); 20: se_vectors_install report `needs_compaction` (Otzaria sidecar compaction policy, issue #18); 19: user index (se_user_index_create / _open / _handle / _close, se_index_attach_user, se_writer_put_document, se_writer_delete_documents, se_index_documents, se_index_line_sources, se_index_line_texts, se_user_id_base), search option `sources`, info `user_index` (issue #44); 18: se_oxv_verify and se_vectors_install take a cancel token, se_vectors_install the query model's model.json (issue #18); 17: se_oxv_verify, se_vectors_install (vector set install, Otzaria sidecar port, issue #18); 16: se_vectors_map_book_rows (Otzaria's text check + newline-row split, issue #18); 15: semantic search like Otzaria over its own vector set (se_vectors_open, se_vectors_close, se_vectors_map_book, se_vectors_set_mapping; se_vectors_info / se_semantic_search JSON changed; se_vectors_update and se_vectors_import_oxv removed, issue #18); 14: search options `position_ranges`, `decline_over_cap`, `substring`, info `declined` (issue G-K1); 13: Otzaria vector import (se_oxv_expand, se_oxv_info, se_vectors_import_oxv), several vectors (chunks) per line (se_vectors_update `chunks`, hit `chunk`, info `vectors`, option `chunk_penalty`, issue #18); 12: se_index_release_memory (issue #40); 11: semantic search (se_vectors_update, se_vectors_info, se_semantic_search, se_search_fuse_semantic)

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

/// A line added directly (not through `se_writer_put_document`) keeps below
/// the user documents' id range.
fn check_line_ids(line: &LineDoc) -> Result<(), String> {
    if user_docs::is_user_id(line.line_id) || user_docs::is_user_id(line.book_id) {
        return Err(format!(
            "line {} / book {}: ids from 2^62 to 2^63 are the user indexes' (put_document)",
            line.line_id, line.book_id
        ));
    }
    Ok(())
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
/// `se_version`, `se_index_fm_sidecar_problem`) stay NUL-terminated strings.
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
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            set_error(e);
            fallback
        }
        Err(_) => {
            set_error("internal panic in seforim engine");
            fallback
        }
    }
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

/// The schema in the index options of `se_index_create` / `se_user_index_create`.
unsafe fn se_index_schema(ptr: *const u8, len: usize) -> Result<seforim_engine::index_schema::SchemaSpec, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Opts {
        schema: seforim_engine::index_schema::SchemaSpec,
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
        // a user index opened as a plain index keeps its rules and resolver
        user_docs::init(&index).map_err(err)?;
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
        drop(Box::from_raw(index));
    }
}

/// JSON: `{"num_lines":N,"positions":bool,"keep_marks":bool,"line_data":bool,"user_index":bool,"payload":string|null}`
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
            line_data: bool,
            user_index: bool,
            payload: Option<String>,
        }
        let info = Info {
            num_lines: index.num_lines().map_err(err)? as u64,
            positions: options.positions,
            keep_marks: options.keep_marks,
            line_data: index.has_line_data(),
            user_index: index.is_user_index(),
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
        seforim_engine::index_writer_auto_resources::begin_background();
        Ok(())
    })
}

/// Ends what the matching [`se_thread_background_begin`] began on this thread.
#[no_mangle]
pub extern "C" fn se_thread_background_end() {
    guard((), || {
        seforim_engine::index_writer_auto_resources::end_background();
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
        check_line_ids(&doc)?;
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
        check_line_ids(&doc)?;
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
            check_line_ids(&doc).map_err(fail)?;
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
        let timing = std::env::var_os("SEFORIM_ENGINE_TIMING").is_some();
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

/// Closes a search.
///
/// # Safety
/// `search` must come from `se_search` and not be closed twice.
#[no_mangle]
pub unsafe extern "C" fn se_search_close(search: *mut SearchResult) {
    if !search.is_null() {
        drop(Box::from_raw(search));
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


#[cfg(test)]
mod tests {
    use super::*;

    /// Index options with the engine's sample line schema.
    fn sample_options() -> String {
        let spec = seforim_engine::index_schema::sample_line_spec(true, false);
        format!(r#"{{"schema":{}}}"#, spec.to_json())
    }
    use std::ffi::CStr;

    #[test]
    fn user_index_through_c_abi() {
        let base = std::env::temp_dir().join(format!("se_ffi_user_{}", std::process::id()));
        let (l, u) = (base.join("lib").to_string_lossy().into_owned(), base.join("user").to_string_lossy().into_owned());
        let s = |p: *mut c_char| -> String {
            assert!(!p.is_null(), "{:?}", unsafe { CStr::from_ptr(se_last_error()) });
            let v = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
            unsafe { se_string_free(p) };
            v
        };
        unsafe {
            let sample = sample_options();
            let lib = se_index_create(l.as_ptr(), l.len(), sample.as_ptr(), sample.len());
            let w = se_writer_open(lib, 30_000_000, 1);
            let text = "alpha beta";
            assert_eq!(se_writer_add(w, 1, 0, 1, text.as_ptr(), text.len()), 0);
            assert_eq!(se_writer_put_document(w, b"{}".as_ptr(), 2), -1); // a library takes no documents
            assert_eq!(se_writer_commit(w, ptr::null(), 0), 0);
            se_writer_close(w);
            let sample = sample_options();
            let user = se_user_index_create(u.as_ptr(), u.len(), sample.as_ptr(), sample.len());
            assert!(!user.is_null());
            let uh = se_user_index_handle(user);
            let w = se_writer_open(uh, 30_000_000, 1);
            let doc = r#"{"path":"c:\\a.pdf","stamp":"h1","lines":[{"text":"gamma","locator":1},{"text":"alpha","locator":2}]}"#;
            let book = se_writer_put_document(w, doc.as_ptr(), doc.len());
            assert!(book as u64 >= se_user_id_base());
            let line = |n: u64| ((book as u64 - se_user_id_base()) << 22) + se_user_id_base() + n;
            // a second document streamed in two batches
            assert_eq!(se_writer_doc_lines(w, b"[]".as_ptr(), 2), -1); // no open document
            let begin = r#"{"path":"c:/s.pdf","stamp":"h2"}"#;
            let sbook = se_writer_doc_begin(w, begin.as_ptr(), begin.len());
            assert!(sbook as u64 >= se_user_id_base(), "{:?}", CStr::from_ptr(se_last_error()));
            assert_eq!(se_writer_commit(w, ptr::null(), 0), -1); // one is open
            let b1 = r#"[{"text":"delta","locator":1}]"#;
            let b2 = r#"[{"text":"epsilon","locator":2,"scope_key":0}]"#;
            assert_eq!(se_writer_doc_lines(w, b1.as_ptr(), b1.len()), 1);
            assert_eq!(se_writer_doc_lines(w, b2.as_ptr(), b2.len()), 2);
            assert_eq!(se_writer_doc_end(w), 2);
            assert_eq!(se_writer_doc_end(w), -1);
            assert_eq!(se_writer_commit(w, ptr::null(), 0), 0);
            se_writer_close(w);
            assert_eq!(se_index_attach_user(lib, user), 0);
            se_user_index_close(user); // the library keeps it
            let docs = s(se_index_documents(lib));
            assert!(docs.contains(r#""path":"c:/s.pdf","stamp":"h2","book_id":"#) && docs.contains(r#""lines":2,"stored":true"#), "{docs}");
            assert!(docs.contains("\"path\":\"c:/a.pdf\"") && docs.contains("\"stamp\":\"h1\"") && docs.contains("\"stored\":true"), "{docs}");
            for (sources, want, prefix) in [
                ("all", vec![1, line(1)], "null"),
                ("user", vec![line(1)], "null"),
                ("library", vec![1], "null"),
                ("all", vec![line(1)], r#"["c:/"]"#),
                ("all", vec![], r#"["c:/b"]"#),
            ] {
                let q = format!(r#"{{"terms":[{{"text":"alpha"}}],"sources":"{sources}","path_prefixes":{prefix}}}"#);
                let r = se_search(lib, q.as_ptr(), q.len());
                assert!(!r.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
                let n = se_search_hit_count(r);
                let mut out = vec![0u64; n as usize * 3];
                se_search_copy_hits(r, 0, n, out.as_mut_ptr());
                let ids: Vec<u64> = out.chunks(3).map(|c| c[1]).collect();
                assert_eq!(ids, want, "{sources}");
                se_search_close(r);
            }
            let ids = [line(1), 1];
            let src = s(se_index_line_sources(lib, ids.as_ptr(), 2));
            assert_eq!(src, r#"[{"path":"c:/a.pdf","locator":2,"line":1,"stored":true},null]"#);
            assert_eq!(s(se_index_line_texts(lib, ids.as_ptr(), 2)), r#"["alpha",null]"#);
            se_index_close(lib);
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn roundtrip_through_c_abi() {
        let dir = std::env::temp_dir().join(format!("se_ffi_{}", std::process::id()));
        let d = dir.to_string_lossy().into_owned();
        unsafe {
            let sample = sample_options();
            let index = se_index_create(d.as_ptr(), d.len(), sample.as_ptr(), sample.len());
            assert!(!index.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
            let writer = se_writer_open(index, 30_000_000, 1);
            let text = "והתורה ניתנה למשה";
            assert_eq!(se_writer_add(writer, 7, 0, 1, text.as_ptr(), text.len()), 0);
            let payload = "done=1";
            assert_eq!(se_writer_commit(writer, payload.as_ptr(), payload.len()), 0);
            se_writer_close(writer);

            let info = se_index_info(index);
            let info_s = CStr::from_ptr(info).to_str().unwrap().to_string();
            se_string_free(info);
            assert!(info_s.contains("\"payload\":\"done=1\""), "{info_s}");

            let req = r#"{"groups":[{"kind":"word","word":"תורה","options":{"grammar_prefixes":true}}]}"#;
            let search = se_search(index, req.as_ptr(), req.len());
            assert!(!search.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
            assert_eq!(se_search_hit_count(search), 1);
            let mut hits = [0u64; 3];
            assert_eq!(se_search_copy_hits(search, 0, 1, hits.as_mut_ptr()), 1);
            assert_eq!(hits[1], 7);

            let ptrs = [text.as_ptr()];
            let lens = [text.len()];
            let buf = se_search_locate_batch(search, ptrs.as_ptr(), lens.as_ptr(), 1);
            let data = std::slice::from_raw_parts(buf.data, buf.len).to_vec();
            se_buffer_free(buf);
            assert_eq!(data[0], 1); // passed
            assert_eq!(data[7], 1); // one mark
            assert_eq!(&data[8..10], &[0, 6]); // והתורה at 0, length 6

            let terms = se_search_take_new_terms(search);
            assert_eq!(CStr::from_ptr(terms).to_str().unwrap(), r#"["והתורה"]"#);
            se_string_free(terms);

            // exact counts: no text-level filter, so exact without texts
            assert_eq!(se_search_count_needs_text(search), 0);
            let c = se_search_counts(search);
            assert_eq!(
                CStr::from_ptr(c).to_str().unwrap(),
                r#"{"total":1,"books":[[1,1]],"validated":1,"exact":true}"#
            );
            se_string_free(c);
            assert_eq!(se_search_count_batch(search, ptrs.as_ptr(), lens.as_ptr(), 1), 1);
            assert_eq!(se_search_count_batch(search, ptrs.as_ptr(), lens.as_ptr(), 1), -1);
            assert_eq!(se_last_error_cancelled(), 0);
            se_search_close(search);

            // resume: the one line is at position 0, so after it nothing is left
            let resumed = req.replacen('{', r#"{"after_position":0,"#, 1);
            let search = se_search(index, resumed.as_ptr(), resumed.len());
            assert!(!search.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
            assert_eq!(se_search_hit_count(search), 0);
            se_search_close(search);

            // cancellation: a cancelled token stops the session's locates and
            // counts, and a search started with it fails at once
            let token = se_cancel_token_new();
            let search = se_search_cancellable(index, req.as_ptr(), req.len(), token);
            assert!(!search.is_null());
            se_cancel_token_cancel(token);
            let buf = se_search_locate_batch(search, ptrs.as_ptr(), lens.as_ptr(), 1);
            assert!(buf.data.is_null());
            assert_eq!(se_last_error_cancelled(), 1);
            assert_eq!(se_search_count_batch(search, ptrs.as_ptr(), lens.as_ptr(), 1), -1);
            assert_eq!(se_last_error_cancelled(), 1);
            se_search_close(search);
            assert!(se_search_cancellable(index, req.as_ptr(), req.len(), token).is_null());
            assert_eq!(se_last_error_cancelled(), 1);
            se_cancel_token_free(token);

            // the public SearchOptions object: per-word override wins
            for (json, hits) in [
                (r#"{"terms":[{"text":"תורה"}],"grammar_prefixes":true}"#, 1),
                (r#"{"terms":[{"text":"תורה","grammar_prefixes":false}],"grammar_prefixes":true}"#, 0),
                (r#"{"terms":[{"text":"ספר","alternatives":[{"text":"תורה","ftslib_grammar":{"prefixes":true,"suffixes":false}}]}]}"#, 1),
                // a negative word: the global options are its default, its own override wins
                (r#"{"terms":[{"text":"ניתנה"},{"text":"תורה","exclude":true}]}"#, 1),
                (r#"{"terms":[{"text":"ניתנה"},{"text":"תורה","exclude":true}],"grammar_prefixes":true}"#, 0),
                (r#"{"terms":[{"text":"ניתנה"},{"text":"תורה","exclude":true,"grammar_prefixes":true}]}"#, 0),
                (r#"{"terms":[{"text":"ניתנה"},{"text":"תורה","exclude":true,"grammar_prefixes":false}],"grammar_prefixes":true}"#, 1),
                (r#"{"terms":[{"text":"ניתנה"},{"text":"ספר","exclude":true,"alternatives":["למשה"]}]}"#, 0),
                (r#"{"terms":[{"text":"ניתנה"}],"exclude":{"phrase_alternatives":[{"terms":[{"text":"ניתנה"},{"text":"למשה"}]}]}}"#, 0),
            ] {
                let search = se_search(index, json.as_ptr(), json.len());
                assert!(!search.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
                assert_eq!(se_search_hit_count(search), hits, "{json}");
                se_search_close(search);
            }
            // index options are strict: an unknown key or a wrong type is an error
            let other = format!("{d}_opts");
            for bad in [r#"{"positions":true}"#, r#"{"schema":1}"#, "{}", "", "[]", "null", "{"] {
                let i = se_index_create(other.as_ptr(), other.len(), bad.as_ptr(), bad.len());
                assert!(i.is_null(), "{bad}");
                let e = CStr::from_ptr(se_last_error()).to_str().unwrap().to_string();
                assert!(e.starts_with("invalid index options"), "{bad}: {e}");
            }
            let _ = std::fs::remove_dir_all(&other);

            // proximity gaps: u32::MAX is unbounded (no overflow, same hits as
            // MAX - 1); a value outside u32 is rejected with an error
            let gap = |g: &str| format!(r#"{{"terms":[{{"text":"והתורה"}},{{"text":"למשה"}}],"proximity":{{"mode":"ordered","gaps":[{g}]}}}}"#);
            let hits_of = |json: String| {
                let search = se_search(index, json.as_ptr(), json.len());
                assert!(!search.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
                let n = se_search_hit_count(search);
                se_search_close(search);
                n
            };
            assert_eq!(hits_of(gap("4294967295")), hits_of(gap("4294967294")));
            assert_eq!(hits_of(gap("4294967295")), 1);
            for bad in ["4294967296", "-1", "1.5"] {
                let json = gap(bad);
                assert!(se_search(index, json.as_ptr(), json.len()).is_null(), "{bad}");
                let e = CStr::from_ptr(se_last_error()).to_str().unwrap().to_string();
                assert!(e.contains("u32"), "{bad}: {e}");
            }
            se_index_close(index);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn abi_edges() {
        unsafe {
            // a helper's text output keeps an embedded NUL (ptr + length)
            let q = "a b";
            let mut n = usize::MAX;
            let out = se_reduce_paired_readings(q.as_ptr(), q.len(), &mut n);
            assert!(!out.is_null());
            assert_eq!(std::slice::from_raw_parts(out, n), b"a b");
            se_bytes_free(out, n);
            let out = se_reduce_paired_readings(ptr::null(), 0, &mut n);
            assert!(!out.is_null());
            assert_eq!(n, 0);
            se_bytes_free(out, n);
            assert!(se_reduce_paired_readings(q.as_ptr(), q.len(), ptr::null_mut()).is_null());

            // ids above i64::MAX are rejected at ingest; i64::MAX itself is fine
            let dir = std::env::temp_dir().join(format!("se_ffi_edges_{}", std::process::id()));
            let d = dir.to_string_lossy().into_owned();
            let sample = sample_options();
            let index = se_index_create(d.as_ptr(), d.len(), sample.as_ptr(), sample.len());
            assert!(!index.is_null());
            let writer = se_writer_open(index, 30_000_000, 1);
            let text = "abc";
            let big = i64::MAX as u64 + 1;
            for (id, pos, book) in [(big, 0, 0), (0, big, 0), (0, 0, big), (u64::MAX, 0, 0)] {
                assert_eq!(se_writer_add(writer, id, pos, book, text.as_ptr(), text.len()), -1);
                let e = CStr::from_ptr(se_last_error()).to_str().unwrap().to_string();
                assert!(e.contains("out of range"), "{e}");
            }
            assert_eq!(se_writer_add_line(writer, 1, 0, 0, big, SE_LINE_HAS_SCOPE_KEY, text.as_ptr(), text.len()), -1);
            // without the flag `scope_key` is not read
            assert_eq!(se_writer_add_line(writer, 1, 0, 0, big, 0, text.as_ptr(), text.len()), 0);
            assert_eq!(se_writer_delete(writer, big), -1);
            // the library's ids stay below the user range (2^62)
            assert_eq!(se_writer_add(writer, i64::MAX as u64, 0, 0, text.as_ptr(), text.len()), -1);
            let max = se_user_id_base() - 1;
            assert_eq!(se_writer_add(writer, max, max, max, text.as_ptr(), text.len()), 0);
            // a batch: texts concatenated, each record takes its text_len bytes
            let rec = |id: u64, len: u64, flags: u32| SeLineRecord {
                line_id: id,
                position: id,
                book_id: 1,
                scope_key: 9,
                text_len: len,
                flags,
                reserved: 0,
            };
            let texts = "abcde";
            let recs = [rec(10, 2, SE_LINE_HAS_SCOPE_KEY), rec(11, 0, SE_LINE_NO_CROSS), rec(12, 3, 0)];
            assert_eq!(se_writer_add_lines(writer, recs.as_ptr(), 3, texts.as_ptr(), texts.len()), 3);
            assert_eq!(se_writer_add_lines(writer, ptr::null(), 0, ptr::null(), 0), 0);
            // a text past the buffer, a leftover byte, an id out of range: -1 naming the record
            let over = [rec(13, 2, 0), rec(14, 9, 0)];
            assert_eq!(se_writer_add_lines(writer, over.as_ptr(), 2, texts.as_ptr(), texts.len()), -1);
            assert!(se_last_error_message().contains("take Some(11) bytes"), "{}", se_last_error_message());
            assert_eq!(se_writer_add_lines(writer, over.as_ptr(), 1, texts.as_ptr(), texts.len()), -1);
            assert!(se_last_error_message().contains("take Some(2) bytes"), "{}", se_last_error_message());
            let bad = [rec(big, 1, 0)];
            assert_eq!(se_writer_add_lines(writer, bad.as_ptr(), 1, texts.as_ptr(), 1), -1);
            assert!(se_last_error_message().contains("record 0: line_id"), "{}", se_last_error_message());
            // a good call clears the error
            assert_eq!(se_writer_add_lines(writer, ptr::null(), 0, ptr::null(), 0), 0);
            assert_eq!(se_last_error_message(), "");
            se_writer_close(writer);
            se_index_close(index);
            let _ = std::fs::remove_dir_all(dir);

            // the last error is per thread: an error on another thread is not seen here
            let null_str = se_reduce_paired_readings(ptr::null(), 1, &mut n);
            assert!(null_str.is_null());
            let here = se_last_error_message();
            assert!(!here.is_empty());
            let other = std::thread::spawn(|| {
                let before = se_last_error_message();
                let mut n = 0usize;
                se_reduce_paired_readings(ptr::null(), 0, &mut n);
                se_bytes_free(ptr::null_mut(), 0);
                (before, se_last_error_message())
            })
            .join()
            .unwrap();
            assert_eq!(other, (String::new(), String::new()));
            assert_eq!(se_last_error_message(), here);
        }
    }

    /// Issues #14 / #23: a session's all-matches mode and find in an open text.
    #[test]
    fn all_matches_through_c_abi() {
        let a = "\u{05d0}\u{05d1}";
        let text = format!("{a} \u{05d2}\u{05d3} <b>{a}</b> x {a}");
        let dir = std::env::temp_dir().join(format!("se_ffi_all_{}", std::process::id()));
        let d = dir.to_string_lossy().into_owned();
        unsafe {
            let sample = sample_options();
            let index = se_index_create(d.as_ptr(), d.len(), sample.as_ptr(), sample.len());
            assert!(!index.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
            let writer = se_writer_open(index, 30_000_000, 1);
            assert_eq!(se_writer_add(writer, 1, 0, 1, text.as_ptr(), text.len()), 0);
            assert_eq!(se_writer_commit(writer, ptr::null(), 0), 0);
            se_writer_close(writer);
            let req = format!(r#"{{"groups":[{{"kind":"word","word":"{a}"}}],"context_words":0}}"#);
            let search = se_search(index, req.as_ptr(), req.len());
            assert!(!search.is_null(), "{:?}", CStr::from_ptr(se_last_error()));
            let (ptrs, lens) = ([text.as_ptr()], [text.len()]);
            let locate = |search| {
                let buf = se_search_locate_batch(search, ptrs.as_ptr(), lens.as_ptr(), 1);
                let v = std::slice::from_raw_parts(buf.data, buf.len).to_vec();
                se_buffer_free(buf);
                v
            };
            let best = locate(search);
            assert_eq!(best[7], 1); // one mark in a 0-context window
            assert_eq!(se_search_set_match_mode(search, 1), 0);
            let all = locate(search);
            let len16 = text.encode_utf16().count() as u32;
            assert_eq!((all[4], all[5]), (0, len16)); // the whole text
            assert_eq!(all[7], 3);
            let starts: Vec<u32> = all[8..].chunks(3).map(|m| m[0]).collect();
            assert_eq!(starts, vec![0, 9, 18]);
            assert_eq!(se_search_set_match_mode(search, 0), 0);
            assert_eq!(locate(search), best);
            assert_eq!(se_search_set_match_mode(search, 7), -1);
            se_search_close(search);
            se_index_close(index);

            // no session
            let words = [a.as_ptr()];
            let wl = [a.len()];
            let buf = se_find_all_matches(text.as_ptr(), text.len(), words.as_ptr(), wl.as_ptr(), 1, 0);
            let v = std::slice::from_raw_parts(buf.data, buf.len).to_vec();
            se_buffer_free(buf);
            // a mark spans to the next visible char (closing tag included), as every locate
            assert_eq!(v, vec![0, 2, 0, 9, 6, 0, 18, 2, 0]);
            let buf = se_find_all_matches(text.as_ptr(), text.len(), words.as_ptr(), wl.as_ptr(), 0, 0);
            assert_eq!(buf.len, 0);
            se_buffer_free(buf);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Issue #31: a second writer on the same index (same handle, or another
    /// handle on the same directory) returns null with tantivy's lockfile
    /// error in `se_last_error()`; the first writer is untouched.
    #[test]
    fn second_writer_returns_lock_error() {
        let dir = std::env::temp_dir().join(format!("se_ffi_lock_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = dir.to_string_lossy().into_owned();
        unsafe {
            let sample = sample_options();
            let index = se_index_create(d.as_ptr(), d.len(), sample.as_ptr(), sample.len());
            assert!(!index.is_null(), "{}", se_last_error_message());
            let other = se_index_open(d.as_ptr(), d.len());
            assert!(!other.is_null(), "{}", se_last_error_message());
            let first = se_writer_open(index, 30_000_000, 1);
            assert!(!first.is_null(), "{}", se_last_error_message());
            for handle in [index as *const LineIndex, other as *const LineIndex] {
                assert!(se_writer_open(handle, 30_000_000, 1).is_null());
                let message = se_last_error_message();
                assert!(message.contains("LockBusy"), "{message}");
            }
            let text = "alpha";
            assert_eq!(se_writer_add(first, 1, 0, 1, text.as_ptr(), text.len()), 0);
            assert_eq!(se_writer_commit(first, ptr::null(), 0), 0);
            se_writer_close(first);
            let again = se_writer_open(other, 30_000_000, 1);
            assert!(!again.is_null(), "{}", se_last_error_message());
            se_writer_close(again);
            se_index_close(other);
            se_index_close(index);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn se_last_error_message() -> String {
        unsafe { CStr::from_ptr(se_last_error()).to_str().unwrap().to_string() }
    }

}

// ── User documents (issue #44) ──────────────────────────────────────────

/// A user index (host documents that are not in the library: text files,
/// PDFs, attached libraries) in its own directory. Its documents are
/// written with `se_writer_put_document` / `se_writer_delete_documents` on a
/// writer of `se_user_index_handle(user)`; every other index call (writer,
/// info, FM sidecar, background merge, search alone) takes that handle too.
/// Ids (internal, unique across every user index, nothing to choose): book
/// `2^62 + n`, line and position `2^62 + (n << 22) + line`, `n` = 40 bits of a
/// hash of the document's path; the library's ids stay below 2^62
/// (`se_user_id_base`). A document is identified by its PATH (`\` and `/`
/// alike, stored with `/`).
pub struct UserIndex(std::sync::Arc<LineIndex>);

/// The first id of the user range (2^62): a hit with a line id from here to
/// 2^63 is a user document's line.
#[no_mangle]
pub extern "C" fn se_user_id_base() -> u64 {
    user_docs::USER_ID_BASE
}

/// Creates a fresh user index in `dir` (wiping it). `options_json` as in
/// `se_index_create`: it must be the library's schema spec to be attached.
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_user_index_create(
    dir: *const u8,
    dir_len: usize,
    options_json: *const u8,
    options_len: usize,
) -> *mut UserIndex {
    guard(ptr::null_mut(), || {
        // the options are parsed (and checked) exactly as se_index_create does
        let spec = se_index_schema(options_json, options_len)?;
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let index = user_docs::create(&dir, &spec).map_err(err)?;
        Ok(Box::into_raw(Box::new(UserIndex(std::sync::Arc::new(index)))))
    })
}

/// Opens an existing user index (an error for a library index). A user
/// index of an older layout is not read: the error message then starts with
/// `index needs rebuild: ` (a contract, `user_docs::REBUILD_PREFIX`; also from
/// `se_index_open` on such an index): the host deletes the directory, creates
/// the index fresh and feeds its documents again.
///
/// # Safety
/// Pointers must be valid for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_user_index_open(dir: *const u8, dir_len: usize) -> *mut UserIndex {
    guard(ptr::null_mut(), || {
        let dir = PathBuf::from(str_arg(dir, dir_len)?);
        let index = LineIndex::open(&dir).map_err(err)?;
        if !index.is_user_index() {
            return Err(format!("{} is a library index, not a user index", dir.display()));
        }
        user_docs::init(&index).map_err(err)?;
        Ok(Box::into_raw(Box::new(UserIndex(std::sync::Arc::new(index)))))
    })
}

/// The user index as an index handle for every other index call. Valid
/// while `user` is open; never pass it to `se_index_close`.
///
/// # Safety
/// `user` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_user_index_handle(user: *const UserIndex) -> *const LineIndex {
    match user.as_ref() {
        Some(u) => std::sync::Arc::as_ptr(&u.0),
        None => ptr::null(),
    }
}

/// Closes the host's handle (an index it is attached to keeps it open until
/// detached or closed).
///
/// # Safety
/// `user` must come from `se_user_index_create/open`, closed once.
#[no_mangle]
pub unsafe extern "C" fn se_user_index_close(user: *mut UserIndex) {
    if !user.is_null() {
        drop(Box::from_raw(user));
    }
}

/// Attaches ONE user index to an index, replacing the whole attached set
/// (null `user` detaches all): see `se_index_attach_users`.
///
/// # Safety
/// `index` and `user` (or null) must be live.
#[no_mangle]
pub unsafe extern "C" fn se_index_attach_user(index: *const LineIndex, user: *const UserIndex) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        index.attach_user_index(user.as_ref().map(|u| u.0.clone())).map_err(err)?;
        Ok(0)
    })
}

/// Attaches a SET of user indexes (replaces the earlier set; count 0
/// detaches). A search with `"sources":"all"` (the default) reads the index
/// and every attached one as ONE index (the union of their segments: one
/// expansion cap, global BM25, exact counts); `"library"` reads the index
/// alone, `"user"` the user indexes of the set. With no library, lead with a
/// user index: attach the others to `se_user_index_handle(first)`. A
/// document may be in only one index of the set. Same options and fields
/// required. 0 = ok, -1 on error.
///
/// # Safety
/// `index` must be live; `users` valid for `count` live user indexes.
#[no_mangle]
pub unsafe extern "C" fn se_index_attach_users(index: *const LineIndex, users: *const *const UserIndex, count: usize) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        let list = if count == 0 { &[][..] } else { std::slice::from_raw_parts(users, count) };
        let mut set = Vec::with_capacity(count);
        for u in list {
            set.push(u.as_ref().ok_or("null user index")?.0.clone());
        }
        index.attach_user_indexes(set).map_err(err)?;
        Ok(0)
    })
}

/// Adds or replaces a user document (visible after `se_writer_commit`, which
/// writes the documents list atomically with the lines). JSON:
/// `{"path":"c:/a.pdf","stamp":"<host hash>","store_text":true,"lines":[{"text":"...",
/// "locator":3,"section_id":null,"no_cross":false}]}` (`locator`, e.g. a page or a
/// paragraph number, defaults to 0; `store_text` defaults to true: false indexes the
/// text without keeping it, the host reads it by locator; `key` is read as `path`).
/// Returns the document's book id (kept on a replace), -1 on error (a library
/// index's writer included).
///
/// # Safety
/// `writer` must be live; the JSON valid for its length.
#[no_mangle]
pub unsafe extern "C" fn se_writer_put_document(writer: *mut LineWriter, json: *const u8, json_len: usize) -> i64 {
    guard(-1, || {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Doc {
            #[serde(alias = "key")]
            path: String,
            #[serde(default)]
            stamp: String,
            #[serde(default = "store_by_default")]
            store_text: bool,
            lines: Vec<user_docs::DocLine>,
        }
        fn store_by_default() -> bool {
            true
        }
        let d: Doc = in_value(json, json_len).map_err(|e| format!("invalid document: {e}"))?;
        let w = writer.as_mut().ok_or("null writer")?;
        Ok(w.put_document_opts(&d.path, &d.stamp, &d.lines, d.store_text).map_err(err)? as i64)
    })
}

/// Begins a STREAMED put of a user document (same result as
/// `se_writer_put_document`, its lines fed by `se_writer_doc_lines` in batches
/// and closed by `se_writer_doc_end`). JSON:
/// `{"path":"c:/a.pdf","stamp":"<host hash>","store_text":true}` (defaults as
/// `se_writer_put_document`). The old lines of the path are deleted here.
/// One open document per writer: a begin, put, delete or commit while one is
/// open fails (`se_writer_rollback` drops it). Returns the book id, -1 on error.
///
/// # Safety
/// `writer` must be live; the JSON valid for its length.
#[no_mangle]
pub unsafe extern "C" fn se_writer_doc_begin(writer: *mut LineWriter, json: *const u8, json_len: usize) -> i64 {
    guard(-1, || {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Begin {
            #[serde(alias = "key")]
            path: String,
            #[serde(default)]
            stamp: String,
            #[serde(default = "store_by_default")]
            store_text: bool,
        }
        fn store_by_default() -> bool {
            true
        }
        let d: Begin = in_value(json, json_len).map_err(|e| format!("invalid document: {e}"))?;
        let w = writer.as_mut().ok_or("null writer")?;
        Ok(w.begin_document(&d.path, &d.stamp, d.store_text).map_err(err)? as i64)
    })
}

/// Adds the next lines of the open document: JSON array of lines as in
/// `se_writer_put_document` (`[{"text":"...","locator":3,"scope_key":0}]`); line
/// indexes continue across batches, `scope_key` is an index within the whole
/// document. A refused batch adds no line. Returns the document's line count
/// so far, -1 on error (no open document included).
///
/// # Safety
/// `writer` must be live; the JSON valid for its length.
#[no_mangle]
pub unsafe extern "C" fn se_writer_doc_lines(writer: *mut LineWriter, json: *const u8, json_len: usize) -> i64 {
    guard(-1, || {
        let lines: Vec<user_docs::DocLine> = in_value(json, json_len).map_err(|e| format!("invalid lines: {e}"))?;
        let w = writer.as_mut().ok_or("null writer")?;
        Ok(w.add_document_lines(&lines).map_err(err)? as i64)
    })
}

/// Ends the open document (visible after `se_writer_commit`). Returns its line
/// count, -1 on error (no open document included).
///
/// # Safety
/// `writer` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_writer_doc_end(writer: *mut LineWriter) -> i64 {
    guard(-1, || {
        let w = writer.as_mut().ok_or("null writer")?;
        Ok(w.end_document().map_err(err)? as i64)
    })
}

/// Deletes the user documents at these paths (JSON array of strings;
/// unknown paths skipped). Returns how many were indexed, -1 on error.
///
/// # Safety
/// `writer` must be live; the JSON valid for its length.
#[no_mangle]
pub unsafe extern "C" fn se_writer_delete_documents(writer: *mut LineWriter, keys_json: *const u8, keys_len: usize) -> i64 {
    guard(-1, || {
        let keys: Vec<String> = in_value(keys_json, keys_len).map_err(|e| format!("invalid keys: {e}"))?;
        let w = writer.as_mut().ok_or("null writer")?;
        Ok(w.delete_documents(&keys).map_err(err)? as i64)
    })
}

/// The user documents of a user index and of the user indexes attached to
/// it (none: `[]`), by book id: JSON
/// `[{"path":"...","stamp":"...","book_id":N,"lines":N,"stored":bool}]`.
///
/// # Safety
/// `index` must be live.
#[no_mangle]
pub unsafe extern "C" fn se_index_documents(index: *const LineIndex) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        Ok(out_value(&index.documents().map_err(err)?)?)
    })
}

/// Where each line comes from: JSON array, one entry per id,
/// `{"path":"...","locator":N,"line":N,"stored":bool}` for a user line, null for
/// a library line or an unknown id.
///
/// # Safety
/// `index` must be live; `ids` valid for `count` values.
#[no_mangle]
pub unsafe extern "C" fn se_index_line_sources(index: *const LineIndex, ids: *const u64, count: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let ids = if count == 0 { &[][..] } else { std::slice::from_raw_parts(ids, count) };
        Ok(out_value(&index.line_sources(ids).map_err(err)?)?)
    })
}


/// The stored texts of user lines (the user index keeps them; library
/// texts come from the host's database): JSON array of strings, null for a
/// line without one (a library line, an unknown id, or a document put with
/// `store_text` false, `stored` false in `se_index_line_sources`: the host
/// supplies that text, as for a library line).
///
/// # Safety
/// `index` must be live; `ids` valid for `count` values.
#[no_mangle]
pub unsafe extern "C" fn se_index_line_texts(index: *const LineIndex, ids: *const u64, count: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let ids = if count == 0 { &[][..] } else { std::slice::from_raw_parts(ids, count) };
        Ok(out_value(&index.line_texts(ids).map_err(err)?)?)
    })
}
