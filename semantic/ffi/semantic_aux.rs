//! C ABI of the semantic helpers around the vector set (otzaria_search_engine 7.2.0):
//! passage highlights (`semantic_passage_highlights`, the model in the host), the set's
//! directory info (`semantic_vectors_info`) and its coverage of the host's library
//! (`semantic_coverage`, the host feeding book by book).

use std::ffi::c_char;
use std::path::Path;
use std::ptr;

use otzaria_semantic::semantic_highlight::{self, PASSAGE_SNIPPET_BYTES};
use seforim_vectors::chunker::{Chunker, ChunkerConfig, LineRef};
use seforim_vectors::coverage::{CoverageCounter, HostLiveKeys};
use seforim_vectors::install::{retire, scrub};

use crate::semantic_vectors::install_err;
use crate::{book_notes_arg, book_rows_arg, guard, in_value, out_value, str_arg, CancelToken};

/// A short line's context: its book's lines around it, with their sections.
#[derive(serde::Deserialize)]
pub(crate) struct PassageContext {
    lines: Vec<String>,
    #[serde(default)]
    sections: Vec<u64>,
    index: usize,
}

#[derive(serde::Deserialize)]
pub(crate) struct PassageTarget {
    text: String,
    #[serde(default)]
    window: u8,
    #[serde(default)]
    context: Option<PassageContext>,
}

#[derive(serde::Deserialize)]
pub(crate) struct PlanRequest {
    query: String,
    targets: Vec<PassageTarget>,
    #[serde(default)]
    forms: Vec<String>,
    /// The set's chunking identity (0 / absent: the production recipe).
    #[serde(default)]
    chunking_identity: u64,
}

/// The text a target's highlight is computed on: its window text, else its line.
fn display_text(chunker: &Chunker, target: &PassageTarget) -> String {
    window_text(chunker, target).unwrap_or_else(|| target.text.clone())
}

/// A target's embedded window text (`embedded_window_texts`), `None` when its line is shown.
fn window_text(chunker: &Chunker, target: &PassageTarget) -> Option<String> {
    match &target.context {
        // A section not given is unknown: as Otzaria's `context_window`, a window that needs
        // it is not formed and the line's own text is shown.
        Some(c) if c.index < c.lines.len() => {
            let texts: Vec<&str> = c.lines.iter().map(String::as_str).collect();
            chunker.display_window_text_with(&texts, |i| c.sections.get(i).copied(), c.index, target.window)
        }
        _ => chunker.display_window_text_with(&[target.text.as_str()], |_| None, 0, target.window),
    }
}

/// The chunker of a request's `chunking_identity` (0: the production recipe).
fn chunker_of(identity: u64) -> Result<Chunker, String> {
    let config = if identity == 0 {
        ChunkerConfig::production()
    } else {
        ChunkerConfig::by_identity(identity).ok_or_else(|| format!("chunking identity {identity} is not a recipe this build implements"))?
    };
    Chunker::new(config).map_err(|e| e.0)
}

/// Semantic passage highlights, step 1 (otzaria_search_engine 7.2.0
/// `semantic_passage_highlights` up to its embeddings). `request` JSON:
/// `{"query", "targets": [{"text", "window", "context": {"lines", "sections", "index"}}],
/// "forms": [..], "chunking_identity"}`: each target's line text, its matched window
/// (`SemanticHit` chunk) and, for a short line, its book's lines around it with their
/// sections (`index` = the line's place in them); `forms` = the host dictionary's highlight
/// forms of the query words. Returns `{"query_text", "needs_query_vector", "lines": [{"text",
/// "chosen", "clauses", "out_of_budget"}]}`: the host embeds `query_text` as a query and each
/// line's `clauses` as passages, then calls [`se_passage_mark`]. Null on error.
///
/// # Safety
/// `request` valid UTF-8 for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_passage_plan(request: *const u8, len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let r: PlanRequest = in_value(request, len)?;
        passage_plan_with(&r, |p| out_value(p))?
    })
}

/// [`se_passage_plan`]'s plan, handed to `f` (to encode it).
pub(crate) fn passage_plan_with<R>(r: &PlanRequest, f: impl FnOnce(&PlanOut<'_>) -> R) -> Result<R, String> {
    {
        let chunker = chunker_of(r.chunking_identity)?;
        let texts: Vec<String> = r.targets.iter().map(|t| display_text(&chunker, t)).collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let plan = semantic_highlight::passage_plan(&r.query, &refs, &r.forms);
        let lines: Vec<_> = plan
            .lines
            .iter()
            .zip(&texts)
            .map(|(l, text)| PlanLine { text, chosen: &l.chosen, clauses: &l.clauses, out_of_budget: l.out_of_budget })
            .collect();
        Ok(f(&PlanOut { query_text: &plan.query_text, needs_query_vector: plan.needs_query_vector, lines }))
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct WindowTextsRequest {
    targets: Vec<PassageTarget>,
    #[serde(default)]
    chunking_identity: u64,
}

/// The embedded window text of each semantic hit, as otzaria_search_engine 7.2.0 shows it
/// in place of the line (`embedded_window_texts`: a short line's capped context, a long
/// line's matched window past its first). `request` JSON `{"targets": [..], "chunking_identity"}`,
/// targets as [`se_passage_plan`] takes them. Returns a JSON array, one entry per target:
/// the window text, or null when the line's own text is shown. Null on error.
///
/// # Safety
/// `request` valid UTF-8 for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_passage_window_texts(request: *const u8, len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let r: WindowTextsRequest = in_value(request, len)?;
        out_value(&window_texts_of(&r)?)
    })
}

/// [`se_passage_window_texts`]'s texts.
pub(crate) fn window_texts_of(r: &WindowTextsRequest) -> Result<Vec<Option<String>>, String> {
    let chunker = chunker_of(r.chunking_identity)?;
    Ok(r.targets.iter().map(|t| window_text(&chunker, t)).collect())
}

#[derive(serde::Deserialize)]
pub(crate) struct MarkLine {
    text: String,
    #[serde(default)]
    chosen: Vec<usize>,
    #[serde(default)]
    vectors: Vec<Vec<f32>>,
}

#[derive(serde::Deserialize)]
pub(crate) struct MarkRequest {
    query: String,
    #[serde(default)]
    query_vector: Vec<f32>,
    lines: Vec<MarkLine>,
    #[serde(default)]
    max_chars: Option<usize>,
}

/// Semantic passage highlights, step 2: `request` JSON `{"query", "query_vector", "lines":
/// [{"text", "chosen", "vectors"}], "max_chars"}` (each line's `text` / `chosen` as
/// [`se_passage_plan`] returned them, `vectors` the host's passage vectors of its clauses in
/// order; `max_chars` default 800). Returns `[{"snippet_html", "is_highlighted",
/// "span_score"}]`, one per line. Null on error.
///
/// # Safety
/// `request` valid UTF-8 for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_passage_mark(request: *const u8, len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let r: MarkRequest = in_value(request, len)?;
        out_value(&passage_mark_of(&r))
    })
}

/// [`se_passage_mark`]'s marks.
pub(crate) fn passage_mark_of(r: &MarkRequest) -> Vec<MarkOut> {
    {
        let budget = r.max_chars.unwrap_or(PASSAGE_SNIPPET_BYTES);
        let out: Vec<_> = r
            .lines
            .iter()
            .map(|l| {
                let h = if l.chosen.is_empty() || l.vectors.len() != l.chosen.len() {
                    Default::default()
                } else {
                    semantic_highlight::passage_mark(&r.query, &l.text, &l.chosen, &l.vectors, &r.query_vector, budget)
                };
                MarkOut { is_highlighted: !h.snippet_html.is_empty(), snippet_html: h.snippet_html, span_score: h.span_score }
            })
            .collect();
        out
    }
}

/// What a vector set's directory holds, from its small files alone (Otzaria
/// `semantic_vectors_info`): JSON `{"present", "identity_digest", "model_family_id",
/// "library_version", "library_release_tag", "generation", "segments": [{"id", "kind",
/// "from_library_version", "to_library_version", "slots", "slots_dead",
/// "foreign_unresolved", "size"}], "slots_live", "slots_dead", "bytes_on_disk",
/// "needs_compaction", "recovered_from_previous", "chunking_identity"}`; `present: false`
/// when nothing is installed. Null on error (`vector install [corrupt|incompatible]`).
///
/// # Safety
/// `dir` valid UTF-8 for `dir_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_dir_info(dir: *const u8, dir_len: usize) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let dir = str_arg(dir, dir_len)?;
        let info = seforim_vectors::coverage::dir_info(Path::new(dir)).map_err(install_err)?;
        Ok(out_value(&info)?)
    })
}

/// Opens a coverage count of the set at `dir` (Otzaria `semantic_coverage`): every key the
/// set holds is read. Feed every live book with [`se_vectors_coverage_add_book`] (its lines) or
/// [`se_vectors_coverage_add_book_rows`] (its raw rows + notes), read the
/// result with [`se_vectors_coverage_result`], free with [`se_vectors_coverage_free`]. Null on
/// error (`vector install [missing]` when nothing is installed; cancelled by `token`).
///
/// # Safety
/// `dir` valid UTF-8 for `dir_len` bytes; `token` null or a live cancel token.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_coverage_open(dir: *const u8, dir_len: usize, token: *const CancelToken) -> *mut CoverageCounter {
    guard(ptr::null_mut(), || {
        let dir = str_arg(dir, dir_len)?;
        let flag = token.as_ref().map(|t| t.flag());
        let counter = CoverageCounter::open(Path::new(dir), flag.as_deref()).map_err(install_err)?;
        Ok(Box::into_raw(Box::new(counter)))
    })
}

#[derive(serde::Deserialize)]
pub(crate) struct CoverageBook {
    lines: Vec<String>,
    sections: Vec<u64>,
    #[serde(default)]
    name: Option<String>,
}

/// One book's lines in order, `{"lines": [..], "sections": [..], "name": ".."}` (one section
/// per line, required: Otzaria's heading-count sections; `name` optional: the book's name
/// (Otzaria: its index `filePath`), listed by [`se_vectors_covered_books`] when a line is
/// covered). 0, -1 on error.
///
/// # Safety
/// `counter` from [`se_vectors_coverage_open`]; `book_json` valid UTF-8 for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_coverage_add_book(counter: *mut CoverageCounter, book_json: *const u8, len: usize) -> i32 {
    guard(-1, || {
        let counter = counter.as_mut().ok_or_else(|| "null coverage counter".to_string())?;
        let book: CoverageBook = in_value(book_json, len)?;
        coverage_add_book_of(counter, &book)?;
        Ok(0)
    })
}

/// [`se_vectors_coverage_add_book`] on a decoded book.
pub(crate) fn coverage_add_book_of(counter: &mut CoverageCounter, book: &CoverageBook) -> Result<(), String> {
    {
        // Every line has its section, as every Otzaria document has its sectionId (its key
        // recomputation fails on one without).
        if book.sections.len() != book.lines.len() {
            return Err(format!("coverage book: {} section(s) for {} line(s); every line needs its section", book.sections.len(), book.lines.len()));
        }
        let lines: Vec<LineRef<'_>> = book.lines.iter().zip(&book.sections).map(|(text, &section)| LineRef { text, section }).collect();
        match &book.name {
            Some(name) => counter.add_named_book(name, &lines),
            None => counter.add_book(&lines),
        };
        Ok(())
    }
}

/// One book from its raw rows and `line_note` rows, as [`crate::se_writer_book_chunk_keys`]
/// takes them (`content` cut at `offsets[0..=row_count]`, `notes_json` may be empty): the
/// engine rebuilds the book's lines as Otzaria indexes them (chunker `book_lines`: a row
/// holding a newline gives several lines, notes rehydrated, heading-count sections) and
/// counts them as [`se_vectors_coverage_add_book`]. 0, -1 on error.
///
/// # Safety
/// `counter` from [`se_vectors_coverage_open`]; `offsets` valid for `row_count + 1`;
/// `content` for `content_len`; `notes_json` null with 0 or valid UTF-8 for `notes_len`.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_coverage_add_book_rows(
    counter: *mut CoverageCounter,
    row_count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
    notes_json: *const u8,
    notes_len: usize,
) -> i32 {
    guard(-1, || {
        let counter = counter.as_mut().ok_or_else(|| "null coverage counter".to_string())?;
        let rows = book_rows_arg(content, content_len, offsets, row_count)?;
        let notes = book_notes_arg(notes_json, notes_len)?;
        counter.add_book_rows(None, &rows, &notes);
        Ok(0)
    })
}

/// [`se_vectors_coverage_add_book_rows`] for the book named `name` (Otzaria: its index
/// `filePath`), listed by [`se_vectors_covered_books`] when a line is covered. 0, -1 on error.
///
/// # Safety
/// As [`se_vectors_coverage_add_book_rows`]; `name` valid UTF-8 for `name_len`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn se_vectors_coverage_add_named_book_rows(
    counter: *mut CoverageCounter,
    name: *const u8,
    name_len: usize,
    row_count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
    notes_json: *const u8,
    notes_len: usize,
) -> i32 {
    guard(-1, || {
        let counter = counter.as_mut().ok_or_else(|| "null coverage counter".to_string())?;
        let name = str_arg(name, name_len)?;
        let rows = book_rows_arg(content, content_len, offsets, row_count)?;
        let notes = book_notes_arg(notes_json, notes_len)?;
        counter.add_book_rows(Some(name), &rows, &notes);
        Ok(0)
    })
}

/// Otzaria's `semanticCoveredBooks` from a coverage count: JSON `{"file_paths": [..] (the
/// named books fed so far with a covered line, sorted and distinct), "set_key" (opaque:
/// compare for equality; changes exactly when the vectors served change), "generation",
/// "vectors_library_version", "recovered_from_previous"}`. Null on error.
///
/// # Safety
/// `counter` from [`se_vectors_coverage_open`].
#[no_mangle]
pub unsafe extern "C" fn se_vectors_covered_books(counter: *const CoverageCounter) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let counter = counter.as_ref().ok_or_else(|| "null coverage counter".to_string())?;
        Ok(out_value(&counter.covered_books())?)
    })
}

/// Otzaria's `retirePreviousSemanticGeneration` (`opened_generation` < 0) and
/// `retirePreviousOpenedSemanticGeneration` (`opened_generation` = the generation the host's
/// session serves: only when `CURRENT` is that one): under the set's lock (waited for up to a
/// second), `CURRENT` is opened and every block verified, then `PREVIOUS` and the files only
/// it named are removed. JSON `{"generation", "retired", "retired_generation" (null when
/// none or unreadable), "bytes_freed"}`; null on error, tagged `vector install [missing]`
/// (nothing installed), `[corrupt]` (the live generation does not open: the fallback is
/// kept), `[busy]` (an install or compaction runs); `token` cancels before anything is
/// removed. An index that served `PREVIOUS` opens the set again (`se_vectors_open`).
///
/// # Safety
/// `dir` valid UTF-8 for `dir_len` bytes; `token` null or a live cancel token.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_retire_previous(dir: *const u8, dir_len: usize, opened_generation: i64, token: *const CancelToken) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let dir = Path::new(str_arg(dir, dir_len)?);
        let flag = token.as_ref().map(|t| t.flag());
        let r = match u64::try_from(opened_generation) {
            Ok(g) => retire::retire_previous_for_open_generation(dir, g, flag.as_deref()),
            Err(_) => retire::retire_previous(dir, flag.as_deref()),
        }
        .map_err(install_err)?;
        Ok(out_value(&r)?)
    })
}

/// Otzaria's `verifySemanticVectors` (the sidecar's `segment_set::scrub`): every block of every
/// segment of the generation the set opens checked against its CRC. JSON `{"generation",
/// "segments", "bytes_checked", "elapsed_ms", "superseded"}`; `superseded` true = an install
/// replaced bytes that failed while they were read, nothing was condemned (Otzaria's
/// `VectorsBusy`: verify again). Null on error, tagged `vector install [missing]` (nothing
/// installed) or `[corrupt]` (the set does not open, or a segment failed: it is condemned by
/// `segments/<id>.corrupt`, every later open passes its generation over until an install writes
/// the segment again); `token` cancels (nothing recorded).
///
/// # Safety
/// `dir` valid UTF-8 for `dir_len` bytes; `token` null or a live cancel token.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_verify(dir: *const u8, dir_len: usize, token: *const CancelToken) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let dir = Path::new(str_arg(dir, dir_len)?);
        let flag = token.as_ref().map(|t| t.flag());
        let r = scrub::scrub(dir, flag.as_deref()).map_err(install_err)?;
        Ok(out_value(&r)?)
    })
}

/// A book's lines as Otzaria indexes them (chunker `book_lines`), from its raw rows and
/// `line_note` rows as [`se_vectors_coverage_add_book_rows`] takes them: JSON
/// `[{"row", "sub", "text", "section"}]` (`row` = the row's index, `sub` = its
/// newline-separated piece, `section` = Otzaria's heading-count section). The host reads a
/// short semantic hit's context from it ([`se_passage_window_texts`], [`se_passage_plan`]).
/// Null on error.
///
/// # Safety
/// `offsets` valid for `row_count + 1`; `content` for `content_len`; `notes_json` null with
/// 0 or valid UTF-8 for `notes_len`.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_book_lines(
    row_count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
    notes_json: *const u8,
    notes_len: usize,
) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let rows = book_rows_arg(content, content_len, offsets, row_count)?;
        let notes = book_notes_arg(notes_json, notes_len)?;
        Ok(out_value(&book_lines_of(&rows, &notes))?)
    })
}

/// JSON `{"live_keyed_lines", "covered_lines", "books_live", "books_covered",
/// "vectors_library_version", "ratio"}`. Null on error.
///
/// # Safety
/// `counter` from [`se_vectors_coverage_open`].
#[no_mangle]
pub unsafe extern "C" fn se_vectors_coverage_result(counter: *const CoverageCounter) -> *mut c_char {
    guard(ptr::null_mut(), || {
        let counter = counter.as_ref().ok_or_else(|| "null coverage counter".to_string())?;
        Ok(out_value(&counter.result())?)
    })
}

/// Frees a coverage counter (null is ignored).
///
/// # Safety
/// `counter` from [`se_vectors_coverage_open`], not used afterwards.
#[no_mangle]
pub unsafe extern "C" fn se_vectors_coverage_free(counter: *mut CoverageCounter) {
    if !counter.is_null() {
        drop(Box::from_raw(counter));
    }
}

/// Opens the host's live library for a compaction of the set at `dir` (Otzaria's
/// `live_library_version` with its index's chunk keys): `library_version` = the library the
/// host holds. Feed every live book with [`se_live_keys_add_book_rows`], pass it to
/// `se_vectors_compact`, free with [`se_live_keys_free`]. Null on error (`vector install
/// [missing]` when nothing is installed, `[incompatible]` for a recipe this build lacks).
///
/// # Safety
/// `dir` valid UTF-8 for `dir_len` bytes.
#[no_mangle]
pub unsafe extern "C" fn se_live_keys_open(dir: *const u8, dir_len: usize, library_version: u32) -> *mut HostLiveKeys {
    guard(ptr::null_mut(), || {
        let dir = str_arg(dir, dir_len)?;
        let live = HostLiveKeys::open(Path::new(dir), library_version).map_err(install_err)?;
        Ok(Box::into_raw(Box::new(live)))
    })
}

/// One live book: `name` as the set names it (`id:<bookId>`), its raw rows and `line_note`
/// rows as [`se_vectors_coverage_add_book_rows`] takes them. 0, -1 on error.
///
/// # Safety
/// `live` from [`se_live_keys_open`]; `name` valid UTF-8 for `name_len`; `offsets` valid for
/// `row_count + 1`; `content` for `content_len`; `notes_json` null with 0 or valid UTF-8.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn se_live_keys_add_book_rows(
    live: *mut HostLiveKeys,
    name: *const u8,
    name_len: usize,
    row_count: usize,
    content: *const u8,
    content_len: usize,
    offsets: *const u64,
    notes_json: *const u8,
    notes_len: usize,
) -> i32 {
    guard(-1, || {
        let live = live.as_mut().ok_or_else(|| "null live keys".to_string())?;
        let name = str_arg(name, name_len)?;
        let rows = book_rows_arg(content, content_len, offsets, row_count)?;
        let notes = book_notes_arg(notes_json, notes_len)?;
        live.add_book_rows(name, &rows, &notes);
        Ok(0)
    })
}

/// Frees live keys (null is ignored).
///
/// # Safety
/// `live` from [`se_live_keys_open`], not used afterwards.
#[no_mangle]
pub unsafe extern "C" fn se_live_keys_free(live: *mut HostLiveKeys) {
    if !live.is_null() {
        drop(Box::from_raw(live));
    }
}

#[derive(serde::Serialize)]
pub(crate) struct PlanLine<'a> {
    text: &'a String,
    chosen: &'a Vec<usize>,
    clauses: &'a Vec<String>,
    out_of_budget: bool,
}

#[derive(serde::Serialize)]
pub(crate) struct PlanOut<'a> {
    query_text: &'a String,
    needs_query_vector: bool,
    lines: Vec<PlanLine<'a>>,
}

#[derive(serde::Serialize)]
pub(crate) struct MarkOut {
    snippet_html: String,
    is_highlighted: bool,
    span_score: Option<f32>,
}

#[derive(serde::Serialize)]
pub(crate) struct BookLineOut {
    row: usize,
    sub: usize,
    text: String,
    section: u64,
}

/// [`se_vectors_book_lines`]'s lines.
pub(crate) fn book_lines_of(rows: &[&[u8]], notes: &[seforim_vectors::chunker::BookNote]) -> Vec<BookLineOut> {
    seforim_vectors::chunker::book_lines(rows, notes)
        .into_iter()
        .map(|l| BookLineOut { row: l.row, sub: l.sub, text: l.text, section: l.section })
        .collect()
}
