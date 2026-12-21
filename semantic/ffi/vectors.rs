//! Semantic search C ABI (issue #18): Otzaria's vector set, the host's line mapping, the hybrid session,
//! install / compaction, the chunk-recipe columns. Kept in `semantic/` with the rest of the semantic code
//! (to move to its own repo later) and compiled into engine-ffi as its module `semantic_vectors`.

use super::*;

/// A vector install error; a cancellation as the engine's (`se_last_error_cancelled`).
/// An install / verify error for the host: cancelled as every cancelled call, else the
/// message tagged with its kind (`vector install [<kind>]: ...`, seforim-vectors
/// `install::Kind`), which the hosts map onto their own error kinds.
pub(crate) fn install_err(e: seforim_vectors::Error) -> String {
    use seforim_vectors::install::error_kind;
    match error_kind(&e) {
        None => err(seforim_engine::Error::Cancelled),
        Some(kind) => {
            let text = e.to_string();
            if text.contains(&format!("vector install [{}]", kind.tag())) {
                err(e)
            } else {
                err(format!("vector install [{}]: {text}", kind.tag()))
            }
        }
    }
}

/// One book's semantic chunk keys (Otzaria's `chunkKey` column, issue #18):
/// its raw rows (`lineIndex, id` order; content as stored, zstd decoded, NULL as
/// empty) at `content[offsets[i] .. offsets[i + 1]]`, `row_line_ids[i]` the line
/// id of row `i`, and its `line_note` rows as `notes_json` (may be empty;
/// `line_index` = the row's `lineIndex`, as `se_vectors_coverage_add_book_rows`).
/// The engine rebuilds the book's lines as Otzaria indexes them and keys each by
/// the production recipe. Call before the book's lines are added (build and
/// per-book update). 0, or -1 on error.
///
/// # Safety
/// `writer` live; `row_line_ids` valid for `row_count`, `offsets` for
/// `row_count + 1`, `content` for `content_len`; `notes_json` null with 0 or
/// valid UTF-8.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn se_writer_book_chunk_keys(
    writer: *mut LineWriter,
    row_line_ids: *const u64,
    row_count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
    notes_json: *const u8,
    notes_len: usize,
) -> i32 {
    guard(-1, || {
        let writer = writer.as_mut().ok_or("null writer")?;
        let ids = slice_arg(row_line_ids, row_count, "row_line_ids")?;
        for &l in ids {
            check_id("line_id", l)?;
        }
        let rows = book_rows_arg(content, content_len, offsets, row_count)?;
        let notes = book_notes_arg(notes_json, notes_len)?;
        #[cfg(feature = "otzaria")]
        otzaria_semantic::set_book_chunk_keys(writer, ids, &rows, &notes).map_err(err)?;
        #[cfg(not(feature = "otzaria"))]
        return Err(format!("built without the otzaria feature ({} rows, {} notes, {:p})", rows.len(), notes.len(), writer));
        #[cfg(feature = "otzaria")]
        Ok(0)
    })
}

// ---------------------------------------------------------------------------
// semantic search (issue #18): an exact scan over Otzaria's own vector set
// (read-only), the host's line mapping, hybrid fusion. The library runs no model.

unsafe fn slice_arg<'a, T>(ptr: *const T, len: usize, name: &str) -> Result<&'a [T], String> {
    if len == 0 {
        return Ok(&[]);
    }
    if ptr.is_null() {
        return Err(format!("null {name}"));
    }
    Ok(std::slice::from_raw_parts(ptr, len))
}

/// Opens Otzaria's vector set read-only for the index's semantic search: a
/// set directory as Otzaria installs it (`CURRENT`, `gen-NNNNNN/set.json`,
/// `.del` bitmaps, `segments/*.oxv`; e.g. `%APPDATA%\otzaria\vectors`) or
/// one base `.oxv`. Nothing is converted or written. Replaces a set opened
/// before; the line mapping stays. Returns the set info JSON (see
/// `se_vectors_info`), null on error.
///
/// # Safety
/// `index` live; `path` valid UTF-8 for `path_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_open(index: *const LineIndex, path: *const u8, path_len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let path = str_arg(path, path_len)?;
        let info = index.open_vectors(std::path::Path::new(path)).map_err(err)?;
        Ok(out_value(&info)?)
    })
}

/// Forgets the index's vector set (the line mapping stays). 0, or -1 on error.
///
/// # Safety
/// `index` live.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_close(index: *const LineIndex) -> i32 {
    guard(-1, || {
        index.as_ref().ok_or("null index")?.close_vectors();
        Ok(0)
    })
}

/// Otzaria's `openSemanticArtifact` identity check, before the set is opened: the vector
/// set directory `set_dir` (as `se_vectors_open`), the model identity `model_json` (the
/// model's `model.json` text, Otzaria's `modelIdentityJson`), the ONNX graph `graph_path`
/// the query model loaded (`tokenizer.json` beside it) and that model's vector length
/// `dims` (`se_query_model_dims`). Every identity field of model.json must equal the
/// set's; the graph's `otzaria-onnx-package-v1` checksum must be in both `query_packages`
/// lists; tokenizer.json's SHA-256 must be `tokenizer_checksum`; `dims` must be
/// `embedding_dim` and the set's width; the recipe fields of the model.json beside the
/// graph must equal model_json's. 0, or -1 with the error (`vector install
/// [incompatible]: model identity mismatch (<field>): ...`, `[invalid]` for bad input,
/// a single `.oxv`, or an unreadable package).
///
/// # Safety
/// The strings valid UTF-8 for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_semantic_artifact_check(
    set_dir: *const u8,
    set_dir_len: usize,
    model_json: *const u8,
    model_json_len: usize,
    graph_path: *const u8,
    graph_path_len: usize,
    dims: u64,
) -> i32 {
    guard(-1, || {
        let dir = str_arg(set_dir, set_dir_len)?;
        let model = str_arg(model_json, model_json_len)?;
        let graph = str_arg(graph_path, graph_path_len)?;
        let set = seforim_vectors::set::SegmentSet::open(std::path::Path::new(dir)).map_err(install_err)?;
        seforim_vectors::model_package::check_artifact(&set, model, std::path::Path::new(graph), dims as usize).map_err(install_err)?;
        Ok(0)
    })
}

/// The host's library database changed (call after every write to it): the
/// semantic resolver lets go of every text it read from it (Otzaria keys
/// those per state of the library database). 0, or -1 on error.
///
/// # Safety
/// `index` live.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_library_changed(index: *const LineIndex) -> i32 {
    guard(-1, || {
        index.as_ref().ok_or("null index")?.semantic_library_changed();
        Ok(0)
    })
}

/// Host rows a semantic resolution asked for (`need_rows` of
/// `se_semantic_search`): `line_ids[i]`'s raw content (as stored, zstd decoded,
/// NULL as empty) at `content[offsets[i] .. offsets[i + 1]]`, and the rows'
/// `line_note` rows as `notes_json` (may be empty): `row` = the row's index in
/// this call, `line_index` = the row's database `lineIndex`. The resolver asks
/// for every row of a book it reads (Otzaria reads a line's text from its
/// whole book). Kept for the index's current generation; search again.
/// Needs an open set. 0, or -1 on error.
///
/// # Safety
/// `index` live; `line_ids` valid for `count`, `offsets` for `count + 1`,
/// `content` for `content_len`; `notes_json` null with 0 or valid UTF-8.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn se_vectors_add_rows(
    index: *const LineIndex,
    line_ids: *const u64,
    count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
    notes_json: *const u8,
    notes_len: usize,
) -> i32 {
    guard(-1, || {
        let index = index.as_ref().ok_or("null index")?;
        let rows = host_rows_arg(line_ids, count, content, content_len, offsets, notes_json, notes_len)?;
        index.add_semantic_rows(rows).map_err(err)?;
        Ok(0)
    })
}

/// Rows by line id with their own notes (`row` = the row's index in the
/// call, `line_index` = its database `lineIndex`), as `se_vectors_add_rows`
/// takes them.
///
/// # Safety
/// As `se_vectors_add_rows`.
unsafe fn host_rows_arg(
    line_ids: *const u64,
    count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
    notes_json: *const u8,
    notes_len: usize,
) -> Result<Vec<HostRow>, String> {
    let ids = slice_arg(line_ids, count, "line_ids")?;
    let raw = book_rows_arg(content, content_len, offsets, count)?;
    #[derive(serde::Deserialize)]
    struct Row {
        row: i64,
    }
    let owners: Vec<Row> = in_value_or_default(notes_json, notes_len)?;
    let notes = book_notes_arg(notes_json, notes_len)?;
    let mut rows: Vec<HostRow> =
        ids.iter().zip(raw).map(|(&line_id, r)| HostRow { line_id, raw: r.to_vec(), notes: Vec::new() }).collect();
    for (owner, n) in owners.into_iter().zip(notes) {
        let row = usize::try_from(owner.row).ok().filter(|&r| r < rows.len()).ok_or_else(|| format!("note row {} is not a row of the call", owner.row))?;
        rows[row].notes.push(n);
    }
    Ok(rows)
}

/// A book's raw rows: `content` (`content_len` bytes) cut at `offsets[0..=row_count]`
/// (row `i` = `offsets[i]..offsets[i+1]`).
///
/// # Safety
/// `offsets` valid for `row_count + 1`; `content` for `content_len`.
pub(crate) unsafe fn book_rows_arg<'a>(content: *const u8, content_len: usize, offsets: *const u64, row_count: usize) -> Result<Vec<&'a [u8]>, String> {
    let bytes = slice_arg(content, content_len, "content")?;
    let cuts = slice_arg(offsets, row_count + 1, "offsets")?;
    let mut rows: Vec<&[u8]> = Vec::with_capacity(row_count);
    for w in cuts.windows(2) {
        let (a, b) = (w[0] as usize, w[1] as usize);
        if a > b || b > bytes.len() {
            return Err("offsets out of order or past content".into());
        }
        rows.push(&bytes[a..b]);
    }
    Ok(rows)
}

/// A book's `line_note` rows as JSON `[{"line_index":N,"char_pos":N,"has_marker":bool,
/// "body":".."}]` (empty = none).
///
/// # Safety
/// `notes_json` null with 0 or valid UTF-8 for `notes_len`.
pub(crate) unsafe fn book_notes_arg(notes_json: *const u8, notes_len: usize) -> Result<Vec<seforim_vectors::chunker::BookNote>, String> {
    let notes: Vec<NoteIn> = in_value_or_default(notes_json, notes_len)?;
    Ok(notes.into_iter().map(NoteIn::into_note).collect())
}

/// A host `line_note` row as the calls take it (`row` = the row of the call it belongs to,
/// for host rows).
#[derive(serde::Deserialize)]
pub(crate) struct NoteIn {
    #[serde(default)]
    pub row: Option<i64>,
    line_index: i64,
    #[serde(default = "minus_one")]
    char_pos: i64,
    #[serde(default)]
    has_marker: bool,
    body: String,
}

fn minus_one() -> i64 {
    -1
}

impl NoteIn {
    pub(crate) fn into_note(self) -> seforim_vectors::chunker::BookNote {
        seforim_vectors::chunker::BookNote { line_index: self.line_index, char_pos: self.char_pos, has_marker: self.has_marker, body: self.body }
    }
}

/// The open vector set: JSON `{"path","generation":N,"recovered_from_previous":bool,
/// "dims":N,"codec":"i8-sym-vec"|"rot192-i8i4"|..,"library_version":N,
/// "library_release_tag":"..","segments":[{"file","kind","from_library_version",
/// "to_library_version","slots","slots_dead","foreign","foreign_unresolved","size"}],
/// "slots_live":N,"slots_dead":N,"books":N,"books_mapped":N (books of the set the
/// index holds),"books_unmapped":N,
/// "bytes_on_disk":N}`, or `null` (the JSON literal) when no set is open.
/// Free with `se_string_free`; a null pointer on error.
///
/// # Safety
/// `index` must be a live index.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_info(index: *const LineIndex) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        Ok(out_value(&index.vector_info().map_err(err)?)?)
    })
}

/// Semantic search like Otzaria: an exact scan of every live vector of the
/// set against the host's query vector (`query`, `dims` floats from
/// Otzaria's query model; normalized if not unit length) with Otzaria's
/// integer kernels, the best `k` vectors resolved to live lines by the index's
/// `chunk_key` column (Otzaria's resolver; nothing mapped at open).
/// `options_json` (may be empty): `{"k":10,"books":[..]|null,"threads":0,
/// "window_penalty":0.04,"alias_penalty":0.04}`: `books` = the lexical
/// search's filter (scans those books' slot ranges); `threads` 0 = half the
/// cores, at most 8. Returns JSON `{"hits":[{"line_id","book_id","score",
/// "chunk"}],"vectors":N,"records":N,"unmapped":N,"scanned":N,"threads":N,
/// "generation":N}` (plus `"need_rows":[line ids]` with no hits: the host rows a
/// text check needs first, see `se_vectors_add_rows`): one hit per line (its best occurrence: `chunk` 0 its
/// first window, n its n-th, bit 31 found through a neighbour's vector),
/// best first; no set: no hits. Null on error. `token` null or live.
///
/// # Safety
/// `index` live; `query` valid for `dims` floats; `options_json` valid
/// for `options_len` bytes; `token` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_semantic_search(
    index: *const LineIndex,
    query: *const f32,
    dims: usize,
    options_json: *const u8,
    options_len: usize,
    token: *const CancelToken,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let query = slice_arg(query, dims, "query")?;
        let options: SemanticOptions = in_value_or_default(options_json, options_len)?;
        let result = index.semantic_search(query, &options, token.as_ref()).map_err(err)?;
        Ok(out_value(&result)?)
    })
}

/// Opens Otzaria's hybrid search session (issue #18): `query` (the lexical
/// text) and `vector` (`dims` floats: the query's embedding by the host's
/// query model; 0 dims with a set open = a failed semantic side, served as
/// Otzaria degrades; no open vector set = Otzaria's lexical fallback).
/// `options_json` (may be empty): `{"books":[..]|null,"foundational_books":[..]|null,
/// "threads":0,"retrieval":"hybrid"|"semantic_only"|"lexical_only",
/// "lexical_mode":"exact"|"fuzzy","fuzzy_max_distance":1|2,"match_nikud":bool,
/// "match_teamim":bool,"ranking":{..}}` (Otzaria's `search_semantic` options;
/// defaults hybrid, exact, 1, false, false; match_nikud / match_teamim need a
/// keep_marks index): `ranking` = Otzaria's `RankingProfile` (every field
/// optional, defaults = otzaria_search_engine's): `"fusion_strategy":{"strategy":"rrf",
/// "k":60}|{"strategy":"weighted"}|{"strategy":"adaptive"}`, `"alpha_override"`,
/// `"alpha_by_query_type":{"quoted_phrase","exact_reference","short","mixed",
/// "conceptual","unknown"}`, `"bm25_saturation_k"`, `"semantic_threshold"`,
/// `"agreement_bonus"`, `"phrase_match_bonus"`, `"rare_term_bonus"`,
/// `"section_coverage_bonus"`, `"duplicate_penalty"`, `"metadata_ranking_enabled"`,
/// `"candidate_window_multiplier"`, `"foundational_bonus"`,
/// `"foundational_candidate_share"`, `"window_penalty"`, `"alias_penalty"` (out of
/// range: an error, as Otzaria's `validate`). Otzaria 7.6.1's `grouping`:
/// `"grouping":"same_section"|"identical_text"|null` (one result per book + section, or
/// per line text: the index's `line_hash` column, else the line texts via `need_texts`;
/// a page hit then carries `merged_count` and `merged` = up to 10 `{"line_id","book_id"}`);
/// `"order":"relevance"|"catalogue"|"generation"` with `"book_ranks":[[book_id, rank],..]`
/// (required by the last two: the whole result set is collected, then ordered by book
/// rank, book, line); `"metadata_bonus":[[book_id, bonus],..]` (Otzaria's metadata
/// ranker's signal per book, added to semantic candidates under the profile's
/// `metadata_ranking_enabled` with weighted fusion); `"lexical_count"` (ABI 60; a later
/// page turns it on with `se_hybrid_set_lexical_count`). Pages come from
/// `se_hybrid_page`; free with `se_hybrid_close`. Null on error.
///
/// # Safety
/// `index` live; `query` valid UTF-8 for `query_len`; `vector` valid for
/// `dims` floats; `options_json` valid for `options_len`; `token` null or
/// live (ABI 71: cancels the open's lexical search, e.g. the fuzzy side's
/// walks; cancelled: null and last error code 2).
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_open(
    index: *const LineIndex,
    query: *const u8,
    query_len: usize,
    vector: *const f32,
    dims: usize,
    options_json: *const u8,
    options_len: usize,
    token: *const CancelToken,
) -> *mut HybridSession {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let query = str_arg(query, query_len)?;
        let vector = slice_arg(vector, dims, "vector")?;
        let options: HybridOptions = in_value_or_default(options_json, options_len)?;
        let session = index.hybrid_cancellable(query, vector, options, token.as_ref()).map_err(err)?;
        Ok(Box::into_raw(Box::new(session)))
    })
}

/// The results `offset .. offset + limit` of a hybrid session, as Otzaria
/// pages them (its candidate window grows to hold one result past the
/// page: `max(2 * (offset + limit) + 1, 2 * window)`, at most 10,000).
/// Returns JSON `{"hits":[{"line_id","book_id","position":N|null,"fused",
/// "lexical":x|null,"semantic":x|null,"source":"lexical"|"semantic"|"both",
/// "matched_window":N,"section_id":N,"merged_count":N,"merged":[..]}],"more":bool,"window":N,"exhausted":bool,
/// "lexical_total":N,"lexical_truncated":bool,"total_count":N,"counts_are_exact":bool,
/// "requested_mode":M,"executed_mode":M,"semantic_available":bool,
/// "fallback_reason":s|null,"fallback_kind":"not_configured"|"query_failed"|null,
/// "candidate_window_truncated":bool,"stale_dropped":N,"group_count":N|null,
/// "timings":{"expansions","lexical_ms","semantic_ms","embed_ms","scan_ms","resolve_ms",
/// "fuse_ms","hydrate_ms","page_ms","total_ms"}}` (`group_count`: under grouping the groups,
/// `total_count` then their lines; `timings`: Otzaria's SemanticTimings of this page, absent
/// in the fallback without a vector set, `embed_ms` / `resolve_ms` null) (M = a retrieval
/// mode; Otzaria's response fields; no vector set: its lexical fallback,
/// fused 1 / (rank on the page + 1), `window` 0), or (an index
/// without positions, a query of several words: the phrase is scored from
/// the line texts; or a profile whose text bonuses / duplicate penalty read
/// the lines) `{"need_texts":[line ids]}`: give them with
/// `se_hybrid_add_texts` and ask again, or `{"need_rows":[line ids]}` (the semantic
/// resolver checks a window from the row's text): give them with
/// `se_hybrid_add_rows` and ask again. Null on error. `token` null or live.
///
/// # Safety
/// `session` from `se_hybrid_open`; `token` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_page(session: *mut HybridSession, offset: u32, limit: u32, token: *const CancelToken) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let session = session.as_mut().ok_or("null session")?;
        match session.page(offset, limit, token.as_ref()).map_err(err)? {
            HybridStep::Page(p) => out_value(&p),
            HybridStep::NeedTexts(ids) => out_value(&NeedTexts { need_texts: ids }),
            HybridStep::NeedRows(ids) => out_value(&NeedRows { need_rows: ids }),
        }
    })
}

#[derive(serde::Serialize)]
pub(crate) struct NeedTexts {
    pub need_texts: Vec<u64>,
}

#[derive(serde::Serialize)]
pub(crate) struct NeedRows {
    pub need_rows: Vec<u64>,
}

/// One fused window of a hybrid session (`window` candidates, at most
/// 10,000), apart from its pages: for a host that groups results itself
/// (Otzaria's grouping counts the window in groups). JSON `{"hits":[..as
/// se_hybrid_page..],"window":N,"lexical_done":bool,"semantic_done":bool,
/// "fused_count":N, ..the page's meta fields..}` (stale lines left out,
/// counted in `stale_dropped`, this window's count; use either
/// `se_hybrid_window` or `se_hybrid_page` on one session), or `{"need_texts":[..]}` as `se_hybrid_page`.
/// Null on error.
///
/// # Safety
/// `session` from `se_hybrid_open`; `token` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_window(session: *mut HybridSession, window: u32, token: *const CancelToken) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let session = session.as_mut().ok_or("null session")?;
        match session.window(window, token.as_ref()).map_err(err)? {
            HybridWindowStep::Window(w) => out_value(&w),
            HybridWindowStep::NeedTexts(ids) => out_value(&NeedTexts { need_texts: ids }),
            HybridWindowStep::NeedRows(ids) => out_value(&NeedRows { need_rows: ids }),
        }
    })
}

/// Gives a hybrid session the texts it asked for (`need_texts`): `count`
/// lines, `line_ids[i]`'s text (UTF-8, as stored: the row's content) at
/// `content[offsets[i] .. offsets[i + 1]]`. 0, or -1 on error.
///
/// # Safety
/// `session` from `se_hybrid_open`; `line_ids` valid for `count`, `offsets`
/// for `count + 1`, `content` for `content_len`.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_add_texts(
    session: *mut HybridSession,
    line_ids: *const u64,
    count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
) -> i32 {
    guard(-1, || {
        let session = session.as_mut().ok_or("null session")?;
        let ids = slice_arg(line_ids, count, "line_ids")?;
        let bytes = slice_arg(content, content_len, "content")?;
        let cuts = slice_arg(offsets, count + 1, "offsets")?;
        let mut texts = Vec::with_capacity(count);
        for (i, w) in cuts.windows(2).enumerate() {
            let (a, b) = (w[0] as usize, w[1] as usize);
            if a > b || b > bytes.len() {
                return Err("offsets out of order or past content".into());
            }
            texts.push((ids[i], String::from_utf8_lossy(&bytes[a..b]).into_owned()));
        }
        session.add_texts(texts);
        Ok(0)
    })
}

/// Gives a hybrid session the rows it asked for (`need_rows`), as
/// `se_vectors_add_rows` takes them. 0, or -1 on error.
///
/// # Safety
/// `session` from `se_hybrid_open`; the rest as `se_vectors_add_rows`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn se_hybrid_add_rows(
    session: *mut HybridSession,
    line_ids: *const u64,
    count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
    notes_json: *const u8,
    notes_len: usize,
) -> i32 {
    guard(-1, || {
        let session = session.as_mut().ok_or("null session")?;
        let rows = host_rows_arg(line_ids, count, content, content_len, offsets, notes_json, notes_len)?;
        session.add_rows(rows).map_err(err)?;
        Ok(0)
    })
}

/// Otzaria's changed votes on a hybrid session: it searches on with `vector`
/// (`dims` floats, the query moved by the votes, `se_semantic_moved_query`; 0 dims = a
/// failed semantic side). Results already served by a page keep their places;
/// the rest are ranked again by the next page. The same vector: no change. 0, or -1.
///
/// # Safety
/// `session` from `se_hybrid_open`; `vector` valid for `dims` floats.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_set_vector(session: *mut HybridSession, vector: *const f32, dims: usize) -> i32 {
    guard(-1, || {
        let session = session.as_mut().ok_or("null session")?;
        let vector = slice_arg(vector, dims, "vector")?;
        session.set_vector(vector).map_err(err)?;
        Ok(0)
    })
}

/// Otzaria's per-page `lexicalCount` on a hybrid session: `on` != 0 lets the next page
/// of a semantic-only session that skipped its lexical count count it (once a session),
/// as a later page of Otzaria's `searchSemanticWithLexicalCount` does. 0, or -1.
///
/// # Safety
/// `session` from `se_hybrid_open`.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_set_lexical_count(session: *mut HybridSession, on: i32) -> i32 {
    guard(-1, || {
        let session = session.as_mut().ok_or("null session")?;
        session.set_lexical_count(on != 0);
        Ok(0)
    })
}

/// Otzaria's votes (Rocchio, `moved_query`): `query` (`dims` floats) plus 1.0 times the
/// mean of the `relevant_count` relevant vectors, minus 0.3 times the mean of the
/// `irrelevant_count` irrelevant ones (each `dims` floats, back to back: the voted
/// lines' passage embeddings), every vector at unit length, the sum at unit length,
/// written to `out` (`dims` floats). 1 written, 0 none (no votes, or the sum vanishes),
/// -1 on error.
///
/// # Safety
/// `query` and `out` valid for `dims` floats; `relevant` for `relevant_count * dims`,
/// `irrelevant` for `irrelevant_count * dims` (null with a count of 0).
#[no_mangle]
pub unsafe extern "C" fn se_semantic_moved_query(
    query: *const f32,
    dims: usize,
    relevant: *const f32,
    relevant_count: usize,
    irrelevant: *const f32,
    irrelevant_count: usize,
    out: *mut f32,
) -> i32 {
    guard(-1, || {
        if dims == 0 || out.is_null() {
            return Err("a query of 0 dims, or no output".into());
        }
        let query = slice_arg(query, dims, "query")?;
        let rel = slice_arg(relevant, relevant_count.checked_mul(dims).ok_or("too many votes")?, "relevant")?;
        let irr = slice_arg(irrelevant, irrelevant_count.checked_mul(dims).ok_or("too many votes")?, "irrelevant")?;
        let rel: Vec<&[f32]> = rel.chunks_exact(dims).collect();
        let irr: Vec<&[f32]> = irr.chunks_exact(dims).collect();
        match seforim_vectors::fusion::moved_query(query, &rel, &irr) {
            Some(moved) => {
                std::slice::from_raw_parts_mut(out, dims).copy_from_slice(&moved);
                Ok(1)
            }
            None => Ok(0),
        }
    })
}

/// Otzaria's `semanticNearest` over the open vector set: the lines nearest to `count`
/// points (`points`: `count * dims` floats back to back, each a vector of the set's
/// width, scaled to unit length here; the host embeds a text point with its query
/// model first). `options_json` (may be empty): `{"top_k":1..2000 (10),
/// "books":[..]|null (an empty list is refused),"exclude":[{"book_id","from_line",
/// "to_line"}] (host line ids, inclusive),"min_score":x|null,"pool":"best"|"per_point",
/// "max_candidates":1..5000 (1000; best only),"rescore":bool (best only),"threads":0,
/// "window_penalty":0.04,"alias_penalty":0.04,"otzaria_compat":false}`. Returns JSON
/// `{"hits":[{"line_id","book_id","score","point","matched_window","point_scores":[x|null]
/// (with rescore)}],"per_point":[[..hits..]],"generation":N,"unresolved":N,
/// "truncated":bool}` or `{"need_rows":[line ids],..}` (give them with
/// `se_vectors_add_rows` and ask again). Null on error (no set open, Otzaria's input
/// limits). `token` null or live.
///
/// # Safety
/// `index` live; `points` valid for `count * dims` floats; `options_json` valid for
/// `options_len`; `token` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_semantic_nearest(
    index: *const LineIndex,
    points: *const f32,
    count: usize,
    dims: usize,
    options_json: *const u8,
    options_len: usize,
    token: *const CancelToken,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        if dims == 0 {
            return Err("points of 0 dims".into());
        }
        let flat = slice_arg(points, count.checked_mul(dims).ok_or("too many points")?, "points")?;
        let points: Vec<Vec<f32>> = flat.chunks_exact(dims).map(<[f32]>::to_vec).collect();
        let options: NearestOptions = in_value_or_default(options_json, options_len)?;
        let result = index.semantic_nearest(&points, &options, token.as_ref()).map_err(err)?;
        Ok(out_value(&result)?)
    })
}

/// Frees a hybrid session (null is a no-op).
///
/// # Safety
/// `session` from `se_hybrid_open`, not used after.
#[no_mangle]
pub unsafe extern "C" fn se_hybrid_close(session: *mut HybridSession) {
    if !session.is_null() {
        drop(Box::from_raw(session));
    }
}

/// Expands Otzaria's downloaded vector file (`.oxv.zst`, zstd) to a plain
/// `.oxv` at `dst` (via `dst.tmp`). Returns the bytes written, -1 on error.
///
/// # Safety
/// Both paths valid UTF-8 for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_oxv_expand(src: *const u8, src_len: usize, dst: *const u8, dst_len: usize) -> i64 {
    guard(-1, || {
        let src = str_arg(src, src_len)?;
        let dst = str_arg(dst, dst_len)?;
        let n = seforim_vectors::oxv::expand_zst(std::path::Path::new(src), std::path::Path::new(dst)).map_err(err)?;
        Ok(n as i64)
    })
}

/// What an Otzaria vector file (`.oxv`, base segment, formats 2 / 3) holds:
/// JSON `{"format":N,"kind":"base","dims":N,"codec":"..","library_release_tag":"..",
/// "from_library_version":N,"to_library_version":N,"slots":N,"extras":N,
/// "occurrences":N,"books":[{"name":"id:123","records":N,"lines":N}]}`;
/// `lines` = highest line ordinal + 1, the line count the host's mapping
/// must cover. Null on error (a delta segment is refused).
///
/// # Safety
/// `path` valid UTF-8 for `path_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_oxv_info(path: *const u8, path_len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let path = str_arg(path, path_len)?;
        let file = seforim_vectors::oxv::OxvFile::open(std::path::Path::new(path)).map_err(err)?;
        Ok(out_value(&file.info())?)
    })
}

/// Verifies a plain `.oxv` (Otzaria's sidecar: header and directory, every
/// 1 MiB block CRC, and, with `manifest_json` (its release manifest; length 0 =
/// none), the header against the manifest). JSON `{"segment_id","kind",
/// "from_library_version","to_library_version","slots","blocks",
/// "manifest_checked"}`; null on error (the reason in `se_last_error`;
/// `se_last_error_cancelled` when `token`, may be null, was cancelled).
///
/// # Safety
/// The strings valid UTF-8 for their lengths; `token` null or a live cancel token.
#[no_mangle]
pub unsafe extern "C" fn se_oxv_verify(
    path: *const u8,
    path_len: usize,
    manifest: *const u8,
    manifest_len: usize,
    token: *const CancelToken,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let path = str_arg(path, path_len)?;
        let manifest = if manifest_len == 0 { None } else { Some(str_arg(manifest, manifest_len)?) };
        let flag = token.as_ref().map(|t| t.flag());
        let r = seforim_vectors::install::verify_segment_cancellable(std::path::Path::new(path), manifest, flag.as_deref())
            .map_err(install_err)?;
        Ok(out_value(&r)?)
    })
}

/// Installs a verified download into the vector set directory `set_dir`, as
/// Otzaria's sidecar does (`install_package`): a base starts a new generation, a
/// delta applies its tombstones, duplicates and foreign links to the current
/// one; `gen-NNNNNN/set.json`, `.del`, `.links`, `PREVIOUS`, `CURRENT`, garbage
/// collected. `segment`: the `.oxv`, or `.oxv.zst` (expanded into `incoming/` first, as
/// Otzaria's engine does; moved when it lies in
/// `<set_dir>/incoming/`, else copied); `manifest_json`: its release manifest;
/// `published_sha256` (length 0 = none): the manifest's published SHA-256;
/// `model_json` (length 0 = none): the query model's model.json, which the release
/// must be of (Otzaria's `InstallExpectation`); `token` (may be null): cancels the
/// install between blocks, hashed chunks and slot ranges, leaving the set as it was.
/// JSON `{"kind","library_version","generation","segments","slots_added",
/// "tombstones_applied","duplicates_removed","foreign_unresolved",
/// "bytes_on_disk","already_applied"}`; null on error.
///
/// # Safety
/// The strings valid UTF-8 for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_install(
    set_dir: *const u8,
    set_dir_len: usize,
    segment: *const u8,
    segment_len: usize,
    manifest: *const u8,
    manifest_len: usize,
    published_sha256: *const u8,
    published_sha256_len: usize,
    model_json: *const u8,
    model_json_len: usize,
    token: *const CancelToken,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let dir = str_arg(set_dir, set_dir_len)?;
        let segment = str_arg(segment, segment_len)?;
        let manifest = str_arg(manifest, manifest_len)?;
        let published = if published_sha256_len == 0 { None } else { Some(str_arg(published_sha256, published_sha256_len)?) };
        let model = if model_json_len == 0 { None } else { Some(str_arg(model_json, model_json_len)?) };
        let flag = token.as_ref().map(|t| t.flag());
        let opts = seforim_vectors::install::InstallOptions { published_sha256: published, expected_model_json: model, cancel: flag.as_deref() };
        let r = seforim_vectors::install::install_with(std::path::Path::new(dir), std::path::Path::new(segment), manifest, &opts)
            .map_err(install_err)?;
        Ok(out_value(&r)?)
    })
}

/// Compacts the vector set at `set_dir` into one segment when the policy asks, as
/// Otzaria's sidecar does (`segment_set::compact`): the live slots copied byte for byte
/// (every block of every source verified first), records gathered book by book from the
/// newest snapshot of each key, a new generation committed (`PREVIOUS` = the old one),
/// the old segments collected. `policy_json` (length 0 = the sidecar's defaults):
/// `{"max_delta_ratio","max_segments","max_dead_ratio","min_free_space_factor",
/// "refresh_hints","force"}`, any field optional. `live` (may be null): the host's live
/// library (`se_live_keys_open`, Otzaria's `live_library_version`); when it holds the set's
/// library version every record is re-anchored on the live line holding its text and records
/// whose book no longer holds it are pruned; null or another version: records are kept as
/// they are (Otzaria's behaviour without a live library version).
/// `token` (may be null): cancels it, leaving the set as it was. JSON
/// `{"compacted","reason","generation","bytes_before","bytes_after","slots_before",
/// "slots_after","records_pruned","hints_refreshed","elapsed_ms"}`; null on error
/// (tagged as an install error: `busy`, `no_space`, `corrupt`, ...). A session open on
/// the set keeps the old generation until it reopens.
///
/// # Safety
/// The strings valid UTF-8 for their lengths.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_compact(
    set_dir: *const u8,
    set_dir_len: usize,
    policy_json: *const u8,
    policy_json_len: usize,
    token: *const CancelToken,
    live: *const seforim_vectors::coverage::HostLiveKeys,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let dir = str_arg(set_dir, set_dir_len)?;
        let policy: seforim_vectors::install::compact::CompactionPolicy = if policy_json_len == 0 {
            Default::default()
        } else {
            in_value(policy_json, policy_json_len)?
        };
        let flag = token.as_ref().map(|t| t.flag());
        let r = seforim_vectors::install::compact::compact(std::path::Path::new(dir), &policy, live.as_ref().map(|l| l as &dyn seforim_vectors::install::compact::LiveKeySource), flag.as_deref()).map_err(install_err)?;
        Ok(out_value(&r)?)
    })
}

/// Each line's `lineHash` (Otzaria's `line_dedup_hash` of its first Otzaria line,
/// stored at build; 0 = no signature or not in the index), the attached user
/// index included: JSON array of numbers, one per id, each the u64 bit-cast to i64. Identical-text grouping
/// keys on it (no text read).
///
/// # Safety
/// `index` must be live; `ids` valid for `count` values.
#[no_mangle]
pub unsafe extern "C" fn se_index_line_hashes(index: *const LineIndex, ids: *const u64, count: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let index = index.as_ref().ok_or("null index")?;
        let ids = if count == 0 { &[][..] } else { std::slice::from_raw_parts(ids, count) };
        // i64 bit-cast: a JSON number past 2^63 does not decode as an integer in Dart
        let hashes: Vec<i64> = line_hashes(index, ids)?.into_iter().map(|h| h as i64).collect();
        Ok(out_value(&hashes)?)
    })
}
