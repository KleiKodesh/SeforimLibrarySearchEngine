//! C ABI of the generic documents index (`seforim_engine::documents`): an
//! index over a schema the host declares, a query tree that names its fields,
//! and every match with the columns, term positions and scores asked for.

use std::ffi::c_char;
use std::path::PathBuf;
use std::ptr;

use seforim_engine::CancelToken;
use seforim_engine::documents::{ColumnValues, DocIndex, DocQuery, DocWriter, InputDoc, MatchRequest, Matches};
use seforim_engine::schema::SchemaSpec;

use crate::{err, guard, in_value, in_value_or_default, out_value, str_arg};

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

#[derive(serde::Serialize)]
pub(crate) struct DocsInfo<'a> {
    spec: &'a SchemaSpec,
    num_docs: u64,
    payload: Option<String>,
}

pub(crate) fn docs_info(index: &DocIndex) -> Result<DocsInfo<'_>, String> {
    Ok(DocsInfo { spec: index.spec(), num_docs: index.num_docs(), payload: index.committed_payload().map_err(err)? })
}

/// `{"spec": <the schema spec>, "num_docs": n, "payload": <last commit's payload or null>}`.
///
/// # Safety
/// `index` must be a live documents index.
#[no_mangle]
pub unsafe extern "C" fn se_docs_info(index: *const DocIndex) -> *mut c_char {
    guard(ptr::null_mut(), || {
        out_value(&docs_info(index.as_ref().ok_or("null index")?)?)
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

pub(crate) fn column(m: &Matches, column: u32) -> Result<&ColumnValues, String> {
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
