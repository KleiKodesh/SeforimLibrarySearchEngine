//! Find in texts with no index (a book view, a PDF page, a folder's files):
//! the library search's whole request (words + flags: word signs, wildcards,
//! grammar, fuzzy, spelling variants, alternatives, phrases, distance,
//! order, proximity, word match, negative words) run on texts
//! the host gives, with the SAME code as the library search, so the answer
//! is the indexed search's on the same texts by construction.
//!
//! The texts become a small index in memory (never on disk): each text one
//! line, in the given order, each its OWN document (a match never runs from
//! one text into the next: cross-line matching does not apply), with word
//! positions; the request runs on it, and each
//! matching text is located in all-matches mode: every occurrence marked as
//! UTF-16 `(start, length, term id)` into the text, term ids into
//! [`TextMatches::terms`]. The FM sidecar is not built (a leading-`*` word
//! walks the dictionary, same terms); a substring request is declined. An
//! index that keeps marks is built only when the request matches nikud /
//! te'amim as typed.

use serde::{Deserialize, Serialize};

use crate::index::lines::{LineFields, LineIndex, LineWriter};
use crate::search::searcher::CancelToken;
use crate::{Error, LineDoc, MatchMode, Result, SearchOptions, SearchRequest};

/// The memory budget of the in-memory index's one writer thread (tantivy's
/// minimum is 15 MB): the texts of one call are indexed in one segment.
const WRITER_HEAP: usize = 50_000_000;

/// The matches of one text ([`find_in_texts`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMatch {
    /// The text's index in the call.
    pub text: usize,
    /// `(start, length, term id)` triples, UTF-16 units, document order.
    pub marks: Vec<u32>,
}

/// What [`find_in_texts`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextMatches {
    /// The matching texts, in the given order.
    pub matches: Vec<TextMatch>,
    /// The terms the marks name (term id = index).
    pub terms: Vec<String>,
    /// A walk hit its expansion cap (as the library search's flag).
    pub truncated: bool,
    /// The request cannot be answered without an index sidecar (substring).
    pub declined: bool,
}

/// Runs `options` on `texts` (see the module docs). Cancellable.
pub fn find_in_texts(options: &SearchOptions, texts: &[&str], cancel: Option<CancelToken>) -> Result<TextMatches> {
    let plain = options.to_request(false)?;
    let request = if wants_marks(&plain) { options.to_request(true)? } else { plain };
    find_in_texts_request(&request, texts, cancel)
}

/// [`find_in_texts`] for the low-level request form.
pub fn find_in_texts_request(request: &SearchRequest, texts: &[&str], cancel: Option<CancelToken>) -> Result<TextMatches> {
    if request.line_regex.is_some() {
        return Err(Error::Unsupported("a line regex runs on a text with the line matcher (se_line_regex_*)".into()));
    }
    if texts.is_empty() {
        return Ok(TextMatches::default());
    }
    CancelToken::check(cancel.as_ref())?;
    let request = &own_texts_only(request);
    let index = memory_index(texts, wants_marks(request), cancel.as_ref())?;
    let mut result = index.search_cancellable(request, cancel)?;
    if result.declined() {
        return Ok(TextMatches { declined: true, truncated: result.truncated(), ..Default::default() });
    }
    result.session.set_match_mode(MatchMode::AllMatches);
    let lines: Vec<&str> = result.hits.iter().map(|h| texts[h.line_id as usize]).collect();
    let located = result.session.try_locate_many(&lines)?;
    let mut matches = Vec::with_capacity(located.len());
    for (hit, snippet) in result.hits.iter().zip(located) {
        if let Some(s) = snippet {
            matches.push(TextMatch { text: hit.line_id as usize, marks: s.marks });
        }
    }
    Ok(TextMatches {
        matches,
        terms: result.session.all_terms().iter().map(|t| t.to_string()).collect(),
        truncated: result.truncated(),
        declined: false,
    })
}

/// `request` without what names the library (books, catalog places, resume,
/// sources, same-section matching and its negative scope) or another order: the texts are their own documents, in the
/// given order, and no match crosses from one into the next.
fn own_texts_only(request: &SearchRequest) -> SearchRequest {
    SearchRequest {
        books: None,
        position_ranges: None,
        skip_positions: None,
        after_position: None,
        resume_stamp: None,
        order: crate::ResultsOrder::Catalog,
        book_generations: Vec::new(),
        cross_line: false,
        // sections are the library's (each text is its own scope anyway)
        same_section: false,
        exclude: request.exclude.clone().map(|e| crate::search::options::ExcludeSpec { same_section: false, ..e }),
        sources: Default::default(),
        ..request.clone()
    }
}

/// True when the request matches nikud / te'amim as typed (an index that
/// keeps marks).
fn wants_marks(request: &SearchRequest) -> bool {
    crate::search::searcher::is_vocalized(request)
}

/// `texts` as an index in memory: line `i` = text `i`, position `i`, book `i`.
fn memory_index(texts: &[&str], keep_marks: bool, cancel: Option<&CancelToken>) -> Result<LineIndex> {
    let spec = crate::index::schema::sample_line_spec(true, keep_marks);
    let (schema, mut settings) = spec.build()?;
    // one segment written on this thread: no indexing, segment-updater or
    // merge threads, no docstore compression thread for one in-memory commit
    // (issue #55 item 78)
    settings.docstore_compress_dedicated_thread = false;
    let tokenizers = tantivy::tokenizer::TokenizerManager::default();
    crate::register_hebrew_tokenizer(&tokenizers);
    let fields: LineFields = crate::index::lines::line_fields(&spec, &schema)?;
    let index = {
        let mut writer = tantivy::Index::builder()
            .schema(schema.clone())
            .settings(settings)
            .tokenizers(tokenizers)
            .single_segment_index_writer::<tantivy::TantivyDocument>(tantivy::directory::RamDirectory::create(), WRITER_HEAP)?;
        for (i, text) in texts.iter().enumerate() {
            if i % 4096 == 0 {
                CancelToken::check(cancel)?;
            }
            let line = LineDoc {
                line_id: i as u64,
                position: i as u64,
                // each text its own document
                book_id: i as u64,
                text: (*text).to_string(),
                scope_key: None,
                no_cross: false,
                extra: Vec::new(),
            };
            writer.add_document(LineWriter::build_document(fields, &line, i as u64))?;
        }
        writer.finalize()?
    };
    let index = LineIndex::in_memory(index, fields, crate::index::lines::options_of(&spec)?)?;
    index.set_search_paths(crate::SearchPaths { fm_sidecar: false, ..index.search_paths() });
    Ok(index)
}
