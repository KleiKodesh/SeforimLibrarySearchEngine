//! Otzaria's hybrid search session (issue #18; moved out of the core in
//! stage 5 of CLAUDE.md "RUST = CAPABILITIES"): the fusion of a lexical
//! search with a semantic one (`seforim_vectors::fusion`). The semantic side
//! is a [`SemanticSide`] (the resolver over Otzaria's vector set,
//! [`crate::semantic`]); none: Otzaria's lexical fallback.
//!
//! [`hybrid_session`] = Otzaria's hybrid session: per page a doubling
//! candidate window of both sides, the lexical side the core's generic BM25
//! top window ([`Bm25Source::window`]) over Otzaria's smart exact query (its
//! words, each with its divine-name placeholder alternative,
//! [`placeholder_alternative`]) or the core search in relevance order for its
//! smart fuzzy query, fused by Otzaria's weighted (Balanced) or RRF (Fast)
//! profile.

use seforim_vectors::fusion;
pub use seforim_vectors::fusion::{FusionStrategy, QueryTypeAlphas, RankingProfile};
pub use seforim_vectors::set::{LineResult, LineSearch as SemanticOptions};
use serde::{Deserialize, Serialize};

use crate::engine::{Bm25Source, CancelToken, Candidate, Error, LineIndex, Result, SpellingPhrase};

/// One semantic hit, a line: the vector's similarity minus this
/// occurrence's penalty, best first.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SemanticHit {
    pub line_id: u64,
    pub book_id: u64,
    pub score: f32,
    /// The occurrence's window (0 = the line's first; n its n-th window; bit
    /// 31 = found through a neighbour's vector, Otzaria's alias).
    #[serde(default)]
    pub chunk: u32,
    /// Otzaria-compat: the line's current text is not the text it was
    /// indexed from (Otzaria's `TextStatus::Stale`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
}

/// One hybrid result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FusedHit {
    pub line_id: u64,
    pub book_id: u64,
    /// The lexical hit's catalog position (None: a semantic-only line; the
    /// host reads it from its catalog if it needs one).
    pub position: Option<u64>,
    pub fused: f32,
    /// The lexical score: the BM25 of Otzaria's exact query (None: the exact
    /// query does not match the line).
    pub lexical: Option<f32>,
    /// The cosine similarity.
    pub semantic: Option<f32>,
    /// "lexical", "semantic" or "both".
    pub source: &'static str,
    /// The semantic match's window (Otzaria's `matched_window`: 0 = the
    /// line's first; n its n-th window; bit 31 = found through a
    /// neighbour's vector) for the host's passage highlights; 0 for a line
    /// the semantic side did not find.
    #[serde(default)]
    pub matched_window: u32,
    /// The line's section (the `section_id` field; Otzaria's provenance
    /// section, its SameSection grouping key with the book).
    #[serde(default)]
    pub section_id: u64,
    /// Otzaria-compat: the semantic line's current text is not the text it
    /// was indexed from (Otzaria's `TextStatus::Stale`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    /// Under [`HybridOptions::grouping`]: the lines of the result's group
    /// (itself included; Otzaria's `merged_count`, the real size even when
    /// `merged` is cut) in the window that admitted it; lines of the group a
    /// wider window finds later are held, not added (as Otzaria's session).
    /// 1 without grouping.
    #[serde(default = "one")]
    pub merged_count: u32,
    /// The other lines of the group, best first, at most
    /// [`MAX_GROUP_SIBLINGS`] (Otzaria's `merged`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged: Vec<GroupSibling>,
}

/// A line grouped under a result ([`FusedHit::merged`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupSibling {
    pub line_id: u64,
    pub book_id: u64,
}

fn one() -> u32 {
    1
}

/// Otzaria's `MAX_SIBLINGS_PER_GROUP` (grouping.rs): the siblings a grouped
/// result lists.
pub const MAX_GROUP_SIBLINGS: usize = 10;

/// Otzaria's `SemanticGroupingMode`: JSON `"same_section"` / `"identical_text"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grouping {
    /// One result per (book, section): the best line, the others its siblings.
    SameSection,
    /// One result per line text (the index's `line_hash` column when it has
    /// one, else the hash of the line's plain text; a line without one is
    /// never grouped).
    IdenticalText,
}

/// Otzaria's `ResultsOrder` of a hybrid search: JSON `"relevance"`,
/// `"catalogue"`, `"generation"`. Catalogue and generation collect the whole
/// result set (every window up to exhaustion or [`MAX_HYBRID_WINDOW`]) before
/// a page is shown, then order it by the book's rank
/// ([`HybridOptions::book_ranks`], the host's catalogue or generation table)
/// and the line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridOrder {
    #[default]
    Relevance,
    Catalogue,
    Generation,
}

/// A result's group key (Otzaria's `GroupKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum GroupKey {
    Section(u64, u64),
    Text(u64),
}

fn map_err(e: seforim_vectors::Error) -> Error {
    match e {
        seforim_vectors::Error::Io(e) => Error::Io(e),
        seforim_vectors::Error::Cancelled => Error::Cancelled,
        other => Error::Unsupported(other.to_string()),
    }
}

/// Otzaria's `MAX_SEMANTIC_CANDIDATE_WINDOW` (api/search_engine.rs): the
/// largest window a hybrid session fuses.
pub const MAX_HYBRID_WINDOW: u32 = 10_000;

/// Otzaria's `SemanticRetrievalMode` (and its `SemanticExecutedMode`, the
/// mode that ran): JSON `"hybrid"`, `"semantic_only"`, `"lexical_only"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalMode {
    /// Both sides fused (default).
    #[default]
    Hybrid,
    /// The semantic side alone: the lexical candidates are discarded; the
    /// lexical side is only counted, once a session.
    SemanticOnly,
    /// The lexical side alone: no vector scan.
    LexicalOnly,
}

/// Otzaria's `SemanticLexicalMode`: JSON `"exact"` / `"fuzzy"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LexicalMode {
    /// Otzaria's smart exact query (default).
    #[default]
    Exact,
    /// Otzaria's smart fuzzy query (`build_smart_fuzzy_query`): every word
    /// within `fuzzy_max_distance` edits, a quoted phrase's words also
    /// literal and adjacent. A query that is one quotation is exact.
    Fuzzy,
}

/// A hybrid search request (JSON at the C ABI).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HybridOptions {
    /// Only these books (both sides). None = all.
    pub books: Option<Vec<u64>>,
    /// The foundational books (Otzaria's `/base` facet: the host's base
    /// books), for the profile's foundational bonus and foundational query.
    pub foundational_books: Option<Vec<u64>>,
    /// Otzaria's ranking profile (default: otzaria_search_engine's defaults).
    pub ranking: RankingProfile,
    /// Semantic scan threads (0 = Otzaria's default).
    pub threads: usize,
    /// Otzaria's retrieval mode (default hybrid).
    pub retrieval: RetrievalMode,
    /// Otzaria's lexical mode (default exact).
    pub lexical_mode: LexicalMode,
    /// The fuzzy lexical mode's edit distance (0 to 2; default 1). 0 is
    /// Otzaria's distance-0 fuzzy word: each word exact, quotes zero-width,
    /// or its quote-free form (the app's smart search).
    pub fuzzy_max_distance: u8,
    /// Otzaria's `match_nikud` on every lexical candidate and count: typed
    /// nikud required on its letter, other marks free, only lines carrying
    /// a mark. Needs an index built with `keep_marks`.
    pub match_nikud: bool,
    /// Otzaria's `match_taamim`: the same for te'amim.
    pub match_teamim: bool,
    /// The Otzaria-compat option of the semantic side (see
    /// [`SemanticOptions::otzaria_compat`]; default off). User's note: it slows
    /// search down and solves staleness that belongs to the update logic, not
    /// the search engine.
    pub otzaria_compat: bool,
    /// Otzaria's `lexical_count` (`search_semantic_with_lexical_count`, default true):
    /// false lets a semantic-only search skip its corpus-wide lexical count; the meta then
    /// has `lexical_count_skipped` and `lexical_total` 0. Other modes count regardless.
    /// A later page may turn it on ([`HybridSession::set_lexical_count`]).
    pub lexical_count: bool,
    /// Otzaria's `grouping` (None: every line its own result).
    pub grouping: Option<Grouping>,
    /// Otzaria's `order` (default relevance).
    pub order: HybridOrder,
    /// Each book's rank for [`HybridOrder::Catalogue`] / [`HybridOrder::Generation`]
    /// (`[[book_id, rank], ..]`, the host's table for that order; a book not listed
    /// comes after every listed one). Required by those orders.
    pub book_ranks: Option<Vec<(u64, u64)>>,
    /// Otzaria's metadata ranker's signal per book (`[[book_id, bonus], ..]`, see
    /// `fusion::Semantic::metadata_bonus`); added to a semantic candidate under the
    /// profile's `metadata_ranking_enabled` with weighted fusion. A book not listed: 0.
    pub metadata_bonus: Option<Vec<(u64, f32)>>,
}

impl Default for HybridOptions {
    fn default() -> Self {
        HybridOptions {
            books: None,
            foundational_books: None,
            ranking: RankingProfile::default(),
            threads: 0,
            retrieval: RetrievalMode::Hybrid,
            lexical_mode: LexicalMode::Exact,
            fuzzy_max_distance: 1,
            match_nikud: false,
            match_teamim: false,
            otzaria_compat: false,
            lexical_count: true,
            grouping: None,
            order: HybridOrder::Relevance,
            book_ranks: None,
            metadata_bonus: None,
        }
    }
}

/// How a hybrid session served its results (Otzaria's
/// `SemanticSearchResponse` fields beyond the results).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HybridMeta {
    /// Lines the lexical query matches (the whole index, the book filter).
    pub lexical_total: u64,
    /// The lexical side hit an expansion cap (Otzaria's `truncated`).
    pub lexical_truncated: bool,
    /// Candidates the last window fused (Otzaria's `total_count`; the
    /// fallback: the lexical total).
    pub total_count: u64,
    /// The counts are exact (only the fallback without a vector set).
    pub counts_are_exact: bool,
    pub requested_mode: RetrievalMode,
    /// The mode that ran (a hybrid search whose semantic side failed or was
    /// skipped ran lexical only).
    pub executed_mode: RetrievalMode,
    /// The semantic side answered.
    pub semantic_available: bool,
    /// Why the semantic side did not answer, and the session's notes (stale
    /// results dropped, window capped), joined by `"; "`.
    pub fallback_reason: Option<String>,
    /// `"not_configured"` (no vector set open: the lexical fallback) or
    /// `"query_failed"` (the semantic side failed); None with no failure.
    pub fallback_kind: Option<&'static str>,
    /// A window was capped at [`MAX_HYBRID_WINDOW`].
    pub candidate_window_truncated: bool,
    /// Semantic results dropped because their line is not in the index
    /// (Otzaria's `stale_primaries_dropped`).
    pub stale_dropped: u32,
    /// Otzaria-compat: semantic matches not shown as such because their line
    /// no longer holds the text the vector was embedded from.
    #[serde(default)]
    pub unverified: u32,
    /// Otzaria's `lexical_count_skipped`: a semantic-only search asked without
    /// [`HybridOptions::lexical_count`] has not counted its lexical side.
    #[serde(default)]
    pub lexical_count_skipped: bool,
    /// Otzaria's `group_count`: under [`HybridOptions::grouping`], the groups the
    /// last window fused (`total_count` then counts their lines); None without grouping.
    #[serde(default)]
    pub group_count: Option<u64>,
    /// Otzaria's `timings`: where the time of this page went (the expansions it
    /// ran summed); None for the fallback without a vector set, as Otzaria's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timings: Option<HybridTimings>,
}

/// Otzaria 7.6.1's `SemanticTimings` of one page, in milliseconds. The query
/// is embedded by the host (`embed_ms` is its to fill); `scan_ms` is the vector
/// search, `hydrate_ms` the existence / section lookup of the semantic lines in
/// the index, `resolve_ms` stays None (lines are resolved inside the scan).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HybridTimings {
    pub expansions: u32,
    pub lexical_ms: f64,
    pub semantic_ms: f64,
    pub embed_ms: Option<f64>,
    pub scan_ms: Option<f64>,
    pub resolve_ms: Option<f64>,
    pub fuse_ms: f64,
    pub hydrate_ms: f64,
    pub page_ms: f64,
    pub total_ms: f64,
}

fn ms_since(t: std::time::Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// One page of a hybrid session.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HybridPage {
    pub hits: Vec<FusedHit>,
    /// True when another page follows (Otzaria asks one past the page).
    pub more: bool,
    /// The window fused last (Otzaria's candidate window; 0 in the fallback).
    pub window: u32,
    /// True when no larger window can add a result.
    pub exhausted: bool,
    #[serde(flatten)]
    pub meta: HybridMeta,
}

/// One fused window ([`HybridSession::window`]): every result of the
/// window in fused order (up to `window`, stale lines left out), for a host
/// that groups results itself (Otzaria's grouping counts the window in
/// groups: the host grows the window and admits groups as Otzaria's
/// session does).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HybridWindow {
    pub hits: Vec<FusedHit>,
    /// The window fused (capped at [`MAX_HYBRID_WINDOW`]).
    pub window: u32,
    /// The lexical side returned less than the window (or was not asked).
    pub lexical_done: bool,
    /// The semantic side returned less than its top_k (or did not run).
    pub semantic_done: bool,
    /// Candidates the fusion produced before the cut to `window`.
    pub fused_count: u64,
    #[serde(flatten)]
    pub meta: HybridMeta,
}

/// A step of [`HybridSession::page`]: the page, or (an index without
/// positions, a query of several words) the line texts the lexical side
/// needs first ([`HybridSession::add_texts`], then ask again).
#[derive(Debug, Clone, PartialEq)]
pub enum HybridStep {
    Page(HybridPage),
    NeedTexts(Vec<u64>),
    /// The semantic side's resolver needs these host rows first
    /// ([`HybridSession::add_rows`], then ask again).
    NeedRows(Vec<u64>),
}

/// A step of [`HybridSession::window`] (see [`HybridStep`]).
#[derive(Debug, Clone, PartialEq)]
pub enum HybridWindowStep {
    Window(HybridWindow),
    NeedTexts(Vec<u64>),
    NeedRows(Vec<u64>),
}

/// What a window waits for.
enum Need {
    Texts(Vec<u64>),
    Rows(Vec<u64>),
}

/// The fuzzy lexical side: Otzaria's smart fuzzy query run once as the
/// engine's search in relevance order (its score is Otzaria's fuzzy-mode
/// score, [`crate::relevance`]), ranked once the texts it needs are in.
struct FuzzyLexical {
    result: Option<crate::engine::SearchResult>,
    ranked: Option<Vec<Candidate>>,
    truncated: bool,
}

/// The semantic side of a hybrid session: the best lines of a vector set for
/// a query vector (Otzaria's exact scan and line resolution), supplied by the
/// caller (otzaria-compat's resolver).
pub trait SemanticSide: Send {
    /// The lines for `vector` (a unit vector) under `opts`; `Err(rows)`: the
    /// host rows (line ids) needed first (the caller hands them to its side,
    /// then the session asks again).
    fn lines(
        &mut self,
        vector: &[f32],
        opts: &SemanticOptions,
        cancel: Option<&CancelToken>,
    ) -> std::result::Result<std::result::Result<LineResult, Vec<u64>>, seforim_vectors::Error>;
    /// `self` as `Any`, for the caller to reach its own type.
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
    /// The query vector changed: scans kept for an earlier vector are let go.
    fn forget_scans(&mut self) {}
}

/// Otzaria's hybrid search session (`search_semantic` with a session and
/// `expand_semantic_session`, api/search_engine.rs, otzaria_search_engine
/// 7.2.0): results come in pages; to serve a page the session fuses a
/// candidate window of both sides, the window growing as Otzaria grows it
/// (`max(2 * (offset + limit) + 1, 2 * window)`, at most
/// [`MAX_HYBRID_WINDOW`]) until it holds one result past the page or nothing
/// more can come. Each window: the lexical side's best `window` lines (exact:
/// [`crate::relevance`] `hybrid_lexical_window`, Otzaria's smart exact query,
/// BM25; fuzzy: Otzaria's smart fuzzy query; the book filter; vocalized with
/// match_nikud / match_teamim) and the semantic side's best vectors (the
/// exact scan, Otzaria's `top_k`), fused as the coordinator fuses them for
/// the retrieval mode (hybrid, semantic only: the lexical candidates
/// discarded and the lexical side counted once; lexical only: no scan) and
/// cut to `window`; the results the session does not hold yet are appended
/// in fused order (earlier results keep their place), a semantic line no
/// longer in the index dropped and counted. The window is exhausted when
/// both sides returned less than asked and the fusion fit the window, or at
/// the maximum window. No vector set open: Otzaria's lexical fallback
/// (`semantic_lexical_fallback_response`).
pub struct HybridSession {
    source: Bm25Source,
    /// The semantic side (None: no vector set, Otzaria's lexical fallback).
    semantic: Option<Box<dyn SemanticSide>>,
    query: String,
    vector: Vec<f32>,
    options: HybridOptions,
    window: u32,
    entries: Vec<FusedHit>,
    held: std::collections::HashSet<u64>,
    exhausted: bool,
    texts: std::collections::HashMap<u64, String>,
    /// The query as Otzaria's coordinator reads it: `smart_query::canonical`, normalized.
    features: fusion::QueryFeatures,
    alpha: f32,
    /// The lexical mode that runs (a whole-query quotation is exact).
    lexical_mode: LexicalMode,
    fuzzy: Option<FuzzyLexical>,
    /// The session's state (Otzaria's `SessionState`, absorbed per window).
    meta: HybridMeta,
    /// The semantic side's failure of the last window.
    failure: Option<String>,
    capped_request: Option<u64>,
    lexical_counted: bool,
    /// Timings of the page being served (summed over its expansions, kept across
    /// the host's NeedTexts / NeedRows round trips; taken when the page is served).
    timings: HybridTimings,
    /// The fallback's ranked lexical lines (no vector set), once computed.
    fallback: Option<(Vec<Candidate>, u64, bool)>,
    /// Results served by a page so far (Otzaria's `shown`): they keep their places.
    shown: usize,
    /// Lines dropped as stale, never shown (kept out of a re-ranking).
    dropped: std::collections::HashSet<u64>,
    /// The query vector changed ([`HybridSession::set_vector`]): the next page fuses the
    /// current window again before it grows.
    revote: bool,
    /// Groups of stale results (kept out of a re-ranking).
    dropped_groups: std::collections::HashSet<GroupKey>,
    /// Groups the session holds (grouping: a group is shown once).
    held_groups: std::collections::HashSet<GroupKey>,
    /// Each entry's group key (parallel to `entries`).
    entry_groups: Vec<Option<GroupKey>>,
    /// Catalogue / generation order: the whole set was collected and ordered.
    ordered: bool,
    /// The book ranks of the order.
    ranks: std::collections::HashMap<u64, u64>,
}

/// Otzaria's `smart_query::alternative` (the app's `holyNameForPlaceholderWord`):
/// a placeholder spelling of the divine name, a whole word with up to two
/// prefix letters (vav, bet, kaf, lamed, mem, shin, he, each with its marks),
/// gives the full name with the word's marks kept. Port of its regex
/// `^((?:[prefix]\p{Mn}*){0,2})yod(\p{Mn}*)([qof dalet])(\p{Mn}*)vav(\p{Mn}*)([qof dalet])(\p{Mn}*)$`
/// with the two placeholder letters equal.
pub fn placeholder_alternative(word: &str) -> Option<String> {
    use unicode_general_category::{get_general_category, GeneralCategory};
    let mn = |c: char| get_general_category(c) == GeneralCategory::NonspacingMark;
    let chars: Vec<char> = word.chars().collect();
    let marks = |mut i: usize| -> usize {
        while i < chars.len() && mn(chars[i]) {
            i += 1;
        }
        i
    };
    const PREFIX: [char; 7] = [
        '\u{05D5}', '\u{05D1}', '\u{05DB}', '\u{05DC}', '\u{05DE}', '\u{05E9}', '\u{05D4}',
    ];
    const PLACEHOLDER: [char; 2] = ['\u{05E7}', '\u{05D3}'];
    // the rest after `start`: yod marks X marks vav marks X marks end
    let tail = |start: usize| -> Option<String> {
        let mut i = start;
        if chars.get(i) != Some(&'\u{05D9}') {
            return None;
        }
        let m1 = (i + 1, marks(i + 1));
        i = m1.1;
        let x = *chars.get(i).filter(|c| PLACEHOLDER.contains(c))?;
        let m2 = (i + 1, marks(i + 1));
        i = m2.1;
        if chars.get(i) != Some(&'\u{05D5}') {
            return None;
        }
        let m3 = (i + 1, marks(i + 1));
        i = m3.1;
        if chars.get(i) != Some(&x) {
            return None;
        }
        let m4 = (i + 1, marks(i + 1));
        if m4.1 != chars.len() {
            return None;
        }
        let s = |r: (usize, usize)| chars[r.0..r.1].iter().collect::<String>();
        let prefix: String = chars[..start].iter().collect();
        Some(format!(
            "{prefix}\u{05D9}{}\u{05D4}{}\u{05D5}{}\u{05D4}{}",
            s(m1),
            s(m2),
            s(m3),
            s(m4)
        ))
    };
    // the prefix group: 0, 1 or 2 letters with marks (greedy, then shorter)
    let mut ends = vec![0usize];
    let mut i = 0;
    for _ in 0..2 {
        match chars.get(i) {
            Some(c) if PREFIX.contains(c) => {
                i = marks(i + 1);
                ends.push(i);
            }
            _ => break,
        }
    }
    ends.into_iter().rev().find_map(tail)
}

/// Otzaria's smart exact query (`build_smart_exact_query`) as the core's
/// spelling phrase: each word of the query (the index tokenizer's words;
/// marks kept under vocalized matching) with, when it is a placeholder
/// spelling of the divine name, its full spelling as a second form.
pub fn exact_phrase(query: &str, match_nikud: bool, match_teamim: bool) -> SpellingPhrase {
    let words = token_words(query, match_nikud || match_teamim)
        .into_iter()
        .map(|w| {
            let alt = placeholder_alternative(&w);
            std::iter::once(w).chain(alt).collect()
        })
        .collect();
    SpellingPhrase {
        words,
        match_nikud,
        match_teamim,
    }
}

/// otzaria_search_engine `smart_query::canonical`: each placeholder spelling
/// of the divine name in the query replaced by its full spelling (the copy
/// the semantic side scores; the lexical query keeps the input).
pub fn canonical_query(query: &str) -> String {
    let mut out = String::with_capacity(query.len());
    let mut last = 0;
    hebrew_fts::scanner::scan_with(query, true, |_, span| {
        if let Some(alt) = placeholder_alternative(&query[span.byte_start..span.byte_end]) {
            out.push_str(&query[last..span.byte_start]);
            out.push_str(&alt);
            last = span.byte_end;
        }
    });
    out.push_str(&query[last..]);
    out
}

/// The index tokenizer's words of `text` (Otzaria's `index_token_texts`).
fn token_words(text: &str, keep_marks: bool) -> Vec<String> {
    let mut words = Vec::new();
    hebrew_fts::scanner::scan_with(text, keep_marks, |w, span| {
        if span.term_bytes < hebrew_fts::chars::MAX_TERM_BYTES && !w.is_empty() {
            words.push(w.to_string());
        }
    });
    words
}

/// otzaria_search_engine `whole_query_quoted`: one quotation (the
/// coordinator's `quoted_phrases`) whose words are the whole query's.
pub fn whole_query_quoted(query: &str) -> bool {
    let phrases = fusion::quoted_phrases(query);
    if phrases.len() != 1 {
        return false;
    }
    let words = token_words(query, false);
    !words.is_empty() && words == token_words(&phrases[0], false)
}

/// The fallback reason with no vector set (Otzaria's `not_configured`).
pub const NOT_CONFIGURED: &str = "semantic sidecar has not been configured";

/// Opens Otzaria's hybrid search session for `query` (the lexical
/// string) and `vector` (its embedding by the host's query model). No
/// open vector set: Otzaria's lexical fallback. An empty vector with a
/// set open: the semantic side fails (Otzaria's failed query), the
/// search degrades as Otzaria's does.
pub fn hybrid_session(
    index: &LineIndex,
    query: &str,
    vector: &[f32],
    options: HybridOptions,
    semantic: Option<Box<dyn SemanticSide>>,
    cancel: Option<&CancelToken>,
) -> Result<HybridSession> {
    if cancel.is_some_and(|c| c.is_cancelled()) {
        return Err(Error::Cancelled);
    }
    options.ranking.validate().map_err(Error::Unsupported)?;
    let ranks: std::collections::HashMap<u64, u64> = match options.order {
        HybridOrder::Relevance => Default::default(),
        HybridOrder::Catalogue | HybridOrder::Generation => options
            .book_ranks
            .as_ref()
            .ok_or_else(|| {
                Error::Unsupported(
                    "the catalogue and generation orders need the books' ranks (book_ranks)"
                        .into(),
                )
            })?
            .iter()
            .copied()
            .collect(),
    };
    let vector = if vector.is_empty()
        || (vector
            .iter()
            .map(|x| f64::from(*x) * f64::from(*x))
            .sum::<f64>()
            .sqrt()
            - 1.0)
            .abs()
            <= 1e-4
    {
        vector.to_vec()
    } else {
        seforim_vectors::normalized(vector).map_err(map_err)?
    };
    // the lexical side reads the attached user index too (Otzaria's one
    // index holds the user documents); vocalized needs a keep_marks index
    let source = index.bm25_source(options.match_nikud || options.match_teamim)?;
    // only a quotation covering the whole query is one verbatim lookup
    let lexical_mode = if whole_query_quoted(query) {
        LexicalMode::Exact
    } else {
        options.lexical_mode
    };
    let fuzzy = match lexical_mode {
        LexicalMode::Fuzzy => Some(fuzzy_lexical(index, query, &options, cancel)?),
        LexicalMode::Exact => None,
    };
    let features = fusion::analyze_query(&fusion::normalize_query(&canonical_query(query)));
    let alpha = fusion::requested_alpha(&features, &options.ranking);
    let meta = HybridMeta {
        requested_mode: options.retrieval,
        ..Default::default()
    };
    Ok(HybridSession {
        features,
        alpha,
        source,
        semantic,
        query: query.to_string(),
        vector,
        options,
        window: 0,
        entries: Vec::new(),
        held: Default::default(),
        exhausted: false,
        texts: Default::default(),
        lexical_mode,
        fuzzy,
        meta,
        failure: None,
        capped_request: None,
        lexical_counted: false,
        timings: HybridTimings::default(),
        fallback: None,
        shown: 0,
        dropped: Default::default(),
        revote: false,
        dropped_groups: Default::default(),
        held_groups: Default::default(),
        entry_groups: Vec::new(),
        ordered: false,
        ranks,
    })
}

/// Otzaria's smart fuzzy query (`build_smart_fuzzy_query`) as the
/// engine's search: every word of the query (the index tokenizer's,
/// quoted ones included) a fuzzy word within the distance (a placeholder
/// spelling of the divine name also its full spelling, Otzaria's
/// `build_smart_fuzzy_alternatives`), each quoted phrase also literal and
/// adjacent, the book filter, match_nikud / match_teamim; relevance
/// order (Otzaria's fuzzy-mode score).
fn fuzzy_lexical(
    index: &LineIndex,
    query: &str,
    options: &HybridOptions,
    cancel: Option<&CancelToken>,
) -> Result<FuzzyLexical> {
    let d = options.fuzzy_max_distance;
    if d > 2 {
        return Err(Error::Unsupported(format!(
            "fuzzy distance is limited to 0..=2, got {d}"
        )));
    }
    let keep_marks = options.match_nikud || options.match_teamim;
    let words = token_words(query, keep_marks);
    if words.is_empty() {
        return Ok(FuzzyLexical {
            result: None,
            ranked: Some(Vec::new()),
            truncated: false,
        });
    }
    let mut terms: Vec<crate::engine::WordSpec> = Vec::new();
    for w in &words {
        // every word (and its alternative) a fuzzy word at distance d;
        // distance 0 is Otzaria's distance-0 automaton (the word, quotes
        // zero-width, or its quote-free form)
        let mut spec = crate::engine::WordSpec::new(w.as_str());
        spec.options.fuzzy_distance = Some(d);
        spec.options.alternatives = placeholder_alternative(w)
            .map(|alt| vec![crate::engine::WordForm::Text(alt)])
            .unwrap_or_default();
        terms.push(spec);
    }
    // each quoted phrase also literal and adjacent
    for (id, phrase) in fusion::quoted_phrases(query).iter().enumerate() {
        for w in token_words(phrase, keep_marks) {
            let mut spec = crate::engine::WordSpec::new(w);
            spec.options.phrase = Some(id as u32);
            terms.push(spec);
        }
    }
    let search = crate::engine::SearchOptions {
        terms,
        match_nikud: options.match_nikud,
        match_teamim: options.match_teamim,
        books: options.books.clone(),
        order: crate::engine::ResultsOrder::Relevance,
        ..Default::default()
    };
    // an index without positions: the adjacency boost of several words
    // is decided from the line texts (rank_fuzzy asks for them)
    let mut request = search.to_request(index.options().keep_marks)?;
    request.fuzzy_phrase_from_texts = true;
    let result = index.search_cancellable(&request, cancel.cloned())?;
    if result.scores().is_none() && !result.hits.is_empty() {
        return Err(Error::Unsupported(
            "the fuzzy lexical side of this query is ranked from positions: this index has none"
                .into(),
        ));
    }
    // above distance 0 the exact tier's BM25 reads term frequencies, which
    // an index without positions does not keep
    if d > 0 && result.text_phrase().is_some() {
        return Err(Error::Unsupported(
                "the fuzzy lexical side of several words above distance 0 is ranked from term frequencies: this index has none".into(),
            ));
    }
    let truncated = result.truncated();
    Ok(FuzzyLexical {
        result: Some(result),
        ranked: None,
        truncated,
    })
}

/// What one window of the session found (Otzaria's `Expanded` + the
/// fusion's results before admission).
struct RawWindow {
    hits: Vec<FusedHit>,
    /// Each hit's group key (grouping only; parallel to `hits`).
    groups: Vec<Option<GroupKey>>,
    stale: std::collections::HashSet<u64>,
    lexical_done: bool,
    semantic_done: bool,
    fused_count: u64,
    exhausted: bool,
}

impl HybridSession {
    /// Line texts the lexical side asked for ([`HybridStep::NeedTexts`]).
    pub fn add_texts(&mut self, texts: impl IntoIterator<Item = (u64, String)>) {
        self.texts.extend(texts);
    }

    /// Otzaria's changed votes (`search_semantic` with other `votes` on the same session):
    /// the session searches on with `vector` (the query moved by the votes,
    /// [`fusion::moved_query`]; normalized here; empty = the semantic side fails, as at
    /// open). The results pages showed keep their places; the ones not shown yet are
    /// ranked again: the next page fuses the current window anew, then grows it as needed.
    /// The same vector as before changes nothing.
    pub fn set_vector(&mut self, vector: &[f32]) -> Result<()> {
        let vector = if vector.is_empty() {
            Vec::new()
        } else {
            seforim_vectors::normalized(vector).map_err(map_err)?
        };
        if vector == self.vector {
            return Ok(());
        }
        self.vector = vector;
        // the semantic side's kept scans were of the old vector
        if let Some(side) = self.semantic.as_mut() {
            side.forget_scans();
        }
        if self.semantic.is_some() && self.options.order != HybridOrder::Relevance {
            // an ordered list restarts: a vote can change which lines belong to the whole
            // ordered set (Otzaria keys an ordered session by its votes)
            self.entries.clear();
            self.entry_groups.clear();
            self.held.clear();
            self.held_groups.clear();
            self.dropped.clear();
            self.dropped_groups.clear();
            self.meta.stale_dropped = 0;
            self.shown = 0;
            self.window = 0;
            self.exhausted = false;
            self.ordered = false;
            self.capped_request = None;
        } else if self.semantic.is_some() && self.window > 0 {
            self.entries.truncate(self.shown);
            self.entry_groups.truncate(self.shown);
            self.held = self
                .entries
                .iter()
                .flat_map(|f| std::iter::once(f.line_id).chain(f.merged.iter().map(|m| m.line_id)))
                .collect();
            self.held.extend(self.dropped.iter().copied());
            self.held_groups = self.entry_groups.iter().flatten().copied().collect();
            self.held_groups.extend(self.dropped_groups.iter().copied());
            self.exhausted = false;
            self.revote = true;
        }
        Ok(())
    }

    /// Otzaria's per-page `lexicalCount`: turned on by a later page of a semantic-only
    /// session that skipped its count, that page counts the lexical side (once a
    /// session). Turning it off after the count changes nothing.
    pub fn set_lexical_count(&mut self, on: bool) {
        self.options.lexical_count = on;
    }

    /// Takes a window's hit into the session unless it, a line grouped under it or its
    /// group is held already (Otzaria's `admits` + `take`); a stale hit is held and
    /// counted, never shown.
    fn admit(&mut self, f: FusedHit, group: Option<GroupKey>, stale: bool) {
        if self.held.contains(&f.line_id) || group.is_some_and(|g| self.held_groups.contains(&g)) {
            return;
        }
        self.held.insert(f.line_id);
        self.held.extend(f.merged.iter().map(|m| m.line_id));
        if let Some(g) = group {
            self.held_groups.insert(g);
        }
        if stale {
            self.meta.stale_dropped = self.meta.stale_dropped.saturating_add(1);
            self.dropped.insert(f.line_id);
            self.dropped.extend(f.merged.iter().map(|m| m.line_id));
            self.dropped_groups.extend(group);
            return;
        }
        self.entries.push(f);
        self.entry_groups.push(group);
    }

    /// The sort key of a result under the catalogue / generation order: its book's rank
    /// (a book not ranked last), the book, the line.
    fn order_key(&self, f: &FusedHit) -> (u64, u64, u64) {
        (
            self.ranks.get(&f.book_id).copied().unwrap_or(u64::MAX),
            f.book_id,
            f.line_id,
        )
    }

    /// The semantic side the session was opened with (for the host rows it
    /// asked for, [`HybridStep::NeedRows`]: the caller downcasts it to its own
    /// type, [`SemanticSide::as_any_mut`]).
    pub fn semantic_side_mut(&mut self) -> Option<&mut (dyn SemanticSide + 'static)> {
        self.semantic.as_deref_mut()
    }

    /// The semantic side's lines for `opts`.
    fn semantic_lines(
        &mut self,
        opts: &SemanticOptions,
        cancel: Option<&CancelToken>,
    ) -> std::result::Result<std::result::Result<LineResult, Vec<u64>>, seforim_vectors::Error>
    {
        let side = self.semantic.as_mut().expect("a semantic side");
        side.lines(&self.vector, opts, cancel)
    }

    /// The results `offset .. offset + limit` (Otzaria's page), growing the
    /// window as needed.
    pub fn page(
        &mut self,
        offset: u32,
        limit: u32,
        cancel: Option<&CancelToken>,
    ) -> Result<HybridStep> {
        if self.semantic.is_none() {
            return self.fallback_page(offset, limit, cancel);
        }
        let wanted = offset as usize + limit as usize + 1;
        if self.options.order != HybridOrder::Relevance && !self.ordered {
            // Otzaria's ordered session: no page before the whole set is collected; each
            // wider window replaces the last one's results, then the set is ordered once
            loop {
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return Err(Error::Cancelled);
                }
                let requested = (u64::from(offset) + u64::from(limit))
                    .saturating_mul(2)
                    .saturating_add(1)
                    .max(u64::from(self.window).saturating_mul(2));
                let window = requested.min(u64::from(MAX_HYBRID_WINDOW)) as u32;
                let raw = match self.expand(window, cancel)? {
                    Ok(raw) => raw,
                    Err(Need::Texts(need)) => return Ok(HybridStep::NeedTexts(need)),
                    Err(Need::Rows(need)) => return Ok(HybridStep::NeedRows(need)),
                };
                if requested > u64::from(MAX_HYBRID_WINDOW) {
                    self.capped_request = Some(requested);
                }
                self.entries.clear();
                self.entry_groups.clear();
                self.held.clear();
                self.held_groups.clear();
                self.dropped.clear();
                self.dropped_groups.clear();
                self.meta.stale_dropped = 0;
                let RawWindow {
                    hits,
                    groups,
                    stale,
                    exhausted,
                    ..
                } = raw;
                let mut groups = groups.into_iter();
                for f in hits {
                    let g = groups.next().flatten();
                    let is_stale = stale.contains(&f.line_id);
                    self.admit(f, g, is_stale);
                }
                self.window = window;
                self.exhausted = exhausted;
                if exhausted {
                    break;
                }
            }
            let mut order: Vec<usize> = (0..self.entries.len()).collect();
            order.sort_by_key(|&i| self.order_key(&self.entries[i]));
            let entries = std::mem::take(&mut self.entries);
            let groups = std::mem::take(&mut self.entry_groups);
            let mut slots: Vec<Option<(FusedHit, Option<GroupKey>)>> =
                entries.into_iter().zip(groups).map(Some).collect();
            for i in order {
                let (f, g) = slots[i].take().expect("each slot once");
                self.entries.push(f);
                self.entry_groups.push(g);
            }
            self.ordered = true;
        }
        while self.revote || (self.entries.len() < wanted && !self.exhausted) {
            if cancel.is_some_and(|c| c.is_cancelled()) {
                return Err(Error::Cancelled);
            }
            // after a vote, the fused depth first (Otzaria's `revote`); wider only when the
            // new ranking cannot fill the page there
            let requested = if self.revote {
                u64::from(self.window)
            } else {
                (u64::from(offset) + u64::from(limit))
                    .saturating_mul(2)
                    .saturating_add(1)
                    .max(u64::from(self.window).saturating_mul(2))
            };
            self.revote = false;
            let window = requested.min(u64::from(MAX_HYBRID_WINDOW)) as u32;
            let raw = match self.expand(window, cancel)? {
                Ok(raw) => raw,
                Err(Need::Texts(need)) => return Ok(HybridStep::NeedTexts(need)),
                Err(Need::Rows(need)) => return Ok(HybridStep::NeedRows(need)),
            };
            if requested > u64::from(MAX_HYBRID_WINDOW) {
                self.capped_request = Some(requested);
            }
            let RawWindow {
                hits,
                groups,
                stale,
                exhausted,
                ..
            } = raw;
            let mut groups = groups.into_iter();
            for f in hits {
                let g = groups.next().flatten();
                // stale: held, so it is counted once, never shown
                let is_stale = stale.contains(&f.line_id);
                self.admit(f, g, is_stale);
            }
            self.window = window;
            self.exhausted = exhausted;
        }
        // a later page turned the count on (Otzaria: a semantic-only page served from a
        // session whose earlier pages skipped it counts now)
        if self.options.retrieval == RetrievalMode::SemanticOnly
            && self.options.lexical_count
            && !self.lexical_counted
        {
            match self.lexical_window(1)? {
                Ok((_, total, truncated)) => {
                    self.meta.lexical_total = total;
                    self.meta.lexical_truncated = truncated;
                    self.lexical_counted = true;
                }
                Err(need) => return Ok(HybridStep::NeedTexts(need)),
            }
        }
        let page_started = std::time::Instant::now();
        let start = (offset as usize).min(self.entries.len());
        let end = (start + limit as usize).min(self.entries.len());
        if start < end {
            self.shown = self.shown.max(end);
        }
        let hits = self.entries[start..end].to_vec();
        let mut meta = self.output_meta();
        meta.timings = Some(self.take_timings(ms_since(page_started)));
        Ok(HybridStep::Page(HybridPage {
            hits,
            more: self.entries.len() > end,
            window: self.window,
            exhausted: self.exhausted,
            meta,
        }))
    }

    /// One fused window of `window` candidates (capped at
    /// [`MAX_HYBRID_WINDOW`]), independent of the pages: for a host that
    /// groups the results itself (Otzaria's grouping counts its window in
    /// groups; see [`HybridWindow`]). Without a vector set: the fallback's
    /// ranked lexical lines (fused = 1 / rank; no grouping or order there).
    /// With a set, the window is grouped under [`HybridOptions::grouping`]
    /// (fused_count counts groups); [`HybridOptions::order`] applies to pages
    /// only. It updates the session's
    /// state (counts, mode, the cap note) as a page's window does: use either
    /// `window` or `page` on one session, not both. Its `stale_dropped` is
    /// this window's count (a page's is the session's).
    pub fn window(
        &mut self,
        window: u32,
        cancel: Option<&CancelToken>,
    ) -> Result<HybridWindowStep> {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Cancelled);
        }
        let asked = window;
        let capped = window > MAX_HYBRID_WINDOW;
        let window = window.min(MAX_HYBRID_WINDOW);
        if self.semantic.is_none() && self.skipped_count() {
            return Ok(HybridWindowStep::Window(HybridWindow {
                hits: Vec::new(),
                window,
                lexical_done: true,
                semantic_done: true,
                fused_count: 0,
                meta: HybridMeta {
                    lexical_count_skipped: true,
                    ..self.fallback_meta(0, false)
                },
            }));
        }
        if self.semantic.is_none() {
            let (all, total, truncated) = match self.fallback_ranked(cancel)? {
                Ok(r) => r,
                Err(need) => return Ok(HybridWindowStep::NeedTexts(need)),
            };
            let hits: Vec<FusedHit> = all
                .iter()
                .take(window as usize)
                .enumerate()
                .map(|(rank, c)| fallback_hit(c, rank))
                .collect();
            let meta = self.fallback_meta(total, truncated);
            let done = self.options.retrieval == RetrievalMode::SemanticOnly
                || hits.len() < window as usize;
            let hits = if self.options.retrieval == RetrievalMode::SemanticOnly {
                Vec::new()
            } else {
                hits
            };
            return Ok(HybridWindowStep::Window(HybridWindow {
                fused_count: hits.len() as u64,
                hits,
                window,
                lexical_done: done,
                semantic_done: true,
                meta,
            }));
        }
        let raw = match self.expand(window, cancel)? {
            Ok(raw) => raw,
            Err(Need::Texts(need)) => return Ok(HybridWindowStep::NeedTexts(need)),
            Err(Need::Rows(need)) => return Ok(HybridWindowStep::NeedRows(need)),
        };
        if capped {
            self.capped_request = Some(u64::from(asked));
        }
        let stale = raw
            .hits
            .iter()
            .filter(|f| raw.stale.contains(&f.line_id))
            .count() as u32;
        let hits: Vec<FusedHit> = raw
            .hits
            .into_iter()
            .filter(|f| !raw.stale.contains(&f.line_id))
            .collect();
        let mut meta = self.output_meta();
        meta.stale_dropped = stale;
        meta.fallback_reason = self.reason_with_notes(stale);
        meta.timings = Some(self.take_timings(0.0));
        Ok(HybridWindowStep::Window(HybridWindow {
            hits,
            window,
            lexical_done: raw.lexical_done,
            semantic_done: raw.semantic_done,
            fused_count: raw.fused_count,
            meta,
        }))
    }

    /// The timings gathered since the last page, `page_ms` added and `total_ms` the
    /// stages' sum (a host that times the whole call, embedding included, sets its own).
    fn take_timings(&mut self, page_ms: f64) -> HybridTimings {
        let mut t = std::mem::take(&mut self.timings);
        t.page_ms += page_ms;
        t.total_ms = t.lexical_ms + t.semantic_ms + t.hydrate_ms + t.fuse_ms + t.page_ms;
        t
    }

    /// The session's state as Otzaria's response reports it.
    fn output_meta(&self) -> HybridMeta {
        HybridMeta {
            fallback_reason: self.reason_with_notes(self.meta.stale_dropped),
            fallback_kind: self.failure.as_ref().map(|_| "query_failed"),
            candidate_window_truncated: self.capped_request.is_some(),
            counts_are_exact: false,
            lexical_count_skipped: self.options.retrieval == RetrievalMode::SemanticOnly
                && !self.lexical_counted,
            ..self.meta.clone()
        }
    }

    /// Otzaria's `fallback_reason`: the semantic side's failure, then the
    /// session's notes, joined by `"; "`.
    fn reason_with_notes(&self, stale: u32) -> Option<String> {
        let mut reason = self.failure.clone();
        let mut note = |text: String| {
            reason = Some(match reason.take() {
                Some(r) => format!("{r}; {text}"),
                None => text,
            });
        };
        if stale > 0 {
            note(format!(
                "dropped {stale} stale semantic result(s) missing from Tantivy; candidate counts may still include stale records; rebuild or reconcile the semantic index"
            ));
        }
        if self.meta.unverified > 0 {
            note(format!(
                "{} semantic match(es) were not shown as such: their line no longer holds the text the vector was embedded from",
                self.meta.unverified
            ));
        }
        if let Some(requested) = self.capped_request {
            note(format!(
                "semantic candidate window capped at {MAX_HYBRID_WINDOW} (requested {requested})"
            ));
        }
        reason
    }

    /// Every lexical line, ranked (exact: BM25; fuzzy: Otzaria's fuzzy
    /// score), its total and truncated flag.
    fn lexical_all(
        &mut self,
        cancel: Option<&CancelToken>,
    ) -> Result<std::result::Result<(Vec<Candidate>, u64, bool), Vec<u64>>> {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Cancelled);
        }
        match self.lexical_window(usize::MAX)? {
            Ok(r) => Ok(Ok(r)),
            Err(need) => Ok(Err(need)),
        }
    }

    /// The best `window` lexical lines, the total and the truncated flag.
    fn lexical_window(
        &mut self,
        window: usize,
    ) -> Result<std::result::Result<(Vec<Candidate>, u64, bool), Vec<u64>>> {
        match self.lexical_mode {
            LexicalMode::Exact => {
                let phrase = exact_phrase(
                    &self.query,
                    self.options.match_nikud,
                    self.options.match_teamim,
                );
                match self.source.window(
                    &phrase,
                    self.options.books.as_deref(),
                    window,
                    &self.texts,
                )? {
                    Ok((c, total)) => Ok(Ok((c, total, false))),
                    Err(crate::engine::NeedTexts(ids)) => Ok(Err(ids)),
                }
            }
            LexicalMode::Fuzzy => {
                if let Err(need) = self.rank_fuzzy()? {
                    return Ok(Err(need));
                }
                let f = self.fuzzy.as_ref().expect("fuzzy mode");
                let ranked = f.ranked.as_ref().expect("ranked");
                Ok(Ok((
                    ranked.iter().take(window).copied().collect(),
                    ranked.len() as u64,
                    f.truncated,
                )))
            }
        }
    }

    /// Ranks the fuzzy search's hits once: the lines that pass (an index
    /// without positions decides a phrase from the texts: asked for first),
    /// by score (higher first), ties in catalog order (TopDocs).
    fn rank_fuzzy(&mut self) -> Result<std::result::Result<(), Vec<u64>>> {
        let source = &self.source;
        let texts = &self.texts;
        let f = self.fuzzy.as_mut().expect("fuzzy mode");
        if f.ranked.is_some() {
            return Ok(Ok(()));
        }
        let Some(result) = f.result.as_mut() else {
            f.ranked = Some(Vec::new());
            return Ok(Ok(()));
        };
        let mut scores: Vec<f32> = result
            .scores()
            .map(|s| s.to_vec())
            .unwrap_or_else(|| vec![0.0; result.hits.len()]);
        let mut pass = vec![true; result.hits.len()];
        // an index without positions: Otzaria's adjacency boost from the texts
        if let Some(words) = result.text_phrase().map(|w| w.to_vec()) {
            let mut missing: Vec<u64> = result
                .hits
                .iter()
                .map(|h| h.line_id)
                .filter(|id| !texts.contains_key(id))
                .collect();
            if !missing.is_empty() {
                missing.sort_unstable();
                missing.dedup();
                return Ok(Err(missing));
            }
            for (h, score) in result.hits.iter().zip(scores.iter_mut()) {
                if crate::engine::relevance::text_holds_phrase(
                    &texts[&h.line_id],
                    &words,
                    crate::engine::relevance::FUZZY_PHRASE_SLOP,
                    source.marked_terms(),
                ) {
                    *score += crate::engine::relevance::FUZZY_BOOST_PHRASE;
                }
            }
        }
        if result.count_needs_text() {
            let mut missing: Vec<u64> = result
                .hits
                .iter()
                .map(|h| h.line_id)
                .filter(|id| !texts.contains_key(id))
                .collect();
            if !missing.is_empty() {
                missing.sort_unstable();
                missing.dedup();
                return Ok(Err(missing));
            }
            let hits = result.hits.clone();
            for (i, h) in hits.iter().enumerate() {
                pass[i] = result.session.locate(&texts[&h.line_id]).is_some();
            }
        }
        let ids: Vec<u64> = result
            .hits
            .iter()
            .zip(&pass)
            .filter(|(_, &p)| p)
            .map(|(h, _)| h.line_id)
            .collect();
        let sections = source.sections_of(&ids)?;
        let mut ranked: Vec<Candidate> = result
            .hits
            .iter()
            .zip(&scores)
            .zip(&pass)
            .filter(|(_, &p)| p)
            .map(|((h, &s), _)| Candidate {
                line_id: h.line_id,
                book_id: h.book_id,
                position: h.position,
                section_id: sections.get(&h.line_id).copied().unwrap_or(0),
                bm25: s,
            })
            .collect();
        // TopDocs order_by_score: the higher total first, ties in doc (catalog) order
        ranked.sort_by(|a, b| b.bm25.total_cmp(&a.bm25).then(a.position.cmp(&b.position)));
        f.ranked = Some(ranked);
        // the search is no longer needed
        f.result = None;
        Ok(Ok(()))
    }

    /// The fallback's ranked lexical lines (computed once).
    fn fallback_ranked(
        &mut self,
        cancel: Option<&CancelToken>,
    ) -> Result<std::result::Result<(Vec<Candidate>, u64, bool), Vec<u64>>> {
        if self.fallback.is_none() {
            match self.lexical_all(cancel)? {
                Ok(r) => self.fallback = Some(r),
                Err(need) => return Ok(Err(need)),
            }
        }
        Ok(Ok(self.fallback.clone().expect("just set")))
    }

    fn fallback_meta(&self, total: u64, truncated: bool) -> HybridMeta {
        let semantic_only = self.options.retrieval == RetrievalMode::SemanticOnly;
        HybridMeta {
            lexical_total: total,
            lexical_truncated: truncated,
            total_count: if semantic_only { 0 } else { total },
            counts_are_exact: semantic_only || !truncated,
            requested_mode: self.options.retrieval,
            executed_mode: if semantic_only {
                RetrievalMode::SemanticOnly
            } else {
                RetrievalMode::LexicalOnly
            },
            semantic_available: false,
            fallback_reason: Some(NOT_CONFIGURED.to_string()),
            fallback_kind: Some("not_configured"),
            candidate_window_truncated: false,
            stale_dropped: 0,
            unverified: 0,
            lexical_count_skipped: false,
            // set by the grouped fallback page (Otzaria's lexical `group_count`)
            group_count: None,
            timings: None,
        }
    }

    /// The fallback of a semantic-only search asked without a lexical count: nothing
    /// counted (Otzaria's count 0, `lexical_count_skipped`). Once a page has counted
    /// (a later page turned the count on), the count stays, as with a vector set.
    fn skipped_count(&self) -> bool {
        self.options.retrieval == RetrievalMode::SemanticOnly
            && !self.options.lexical_count
            && !self.fallback_counted()
    }

    /// The fallback has ranked (and so counted) its lexical lines: `fallback` is set only
    /// by that pass, which counts as it ranks.
    fn fallback_counted(&self) -> bool {
        self.fallback.is_some()
    }

    /// otzaria_search_engine `semantic_lexical_fallback_response`: no vector
    /// set. Semantic only: no result, the lexical count. Otherwise the
    /// lexical search's page (its relevance order), each result's fused
    /// score 1 / (its rank on the page + 1), no lexical / semantic score.
    fn fallback_page(
        &mut self,
        offset: u32,
        limit: u32,
        cancel: Option<&CancelToken>,
    ) -> Result<HybridStep> {
        if self.skipped_count() {
            return Ok(HybridStep::Page(HybridPage {
                hits: Vec::new(),
                more: false,
                window: 0,
                exhausted: true,
                meta: HybridMeta {
                    lexical_count_skipped: true,
                    ..self.fallback_meta(0, false)
                },
            }));
        }
        let (all, total, truncated) = match self.fallback_ranked(cancel)? {
            Ok(r) => r,
            Err(need) => return Ok(HybridStep::NeedTexts(need)),
        };
        let mut meta = self.fallback_meta(total, truncated);
        if self.options.retrieval == RetrievalMode::SemanticOnly {
            return Ok(HybridStep::Page(HybridPage {
                hits: Vec::new(),
                more: false,
                window: 0,
                exhausted: true,
                meta,
            }));
        }
        if self.options.grouping.is_some() || self.options.order != HybridOrder::Relevance {
            let arranged = match self.fallback_arranged(&all)? {
                Ok(a) => a,
                Err(need) => return Ok(HybridStep::NeedTexts(need)),
            };
            if self.options.grouping.is_some() {
                meta.group_count = Some(arranged.len() as u64);
            }
            let start = (offset as usize).min(arranged.len());
            let end = (start + limit as usize).min(arranged.len());
            let hits: Vec<FusedHit> = arranged[start..end]
                .iter()
                .enumerate()
                .map(|(rank, f)| FusedHit {
                    fused: 1.0 / (rank.saturating_add(1) as f32),
                    ..f.clone()
                })
                .collect();
            return Ok(HybridStep::Page(HybridPage {
                hits,
                more: arranged.len() > end,
                window: 0,
                exhausted: true,
                meta,
            }));
        }
        let start = (offset as usize).min(all.len());
        let end = (start + limit as usize).min(all.len());
        let hits: Vec<FusedHit> = all[start..end]
            .iter()
            .enumerate()
            .map(|(rank, c)| fallback_hit(c, rank))
            .collect();
        let more = (offset as u64) + (hits.len() as u64) < total;
        Ok(HybridStep::Page(HybridPage {
            hits,
            more,
            window: 0,
            exhausted: true,
            meta,
        }))
    }

    /// The fallback's lexical lines grouped ([`HybridOptions::grouping`], in relevance
    /// order: a group's best line stands for it) and ordered ([`HybridOptions::order`]:
    /// the results by their book's rank and line), as Otzaria's lexical search groups and
    /// orders them; Err = the line texts identical-text grouping needs (an index without
    /// a `line_hash` column).
    fn fallback_arranged(
        &self,
        all: &[Candidate],
    ) -> Result<std::result::Result<Vec<FusedHit>, Vec<u64>>> {
        let hits: Vec<FusedHit> = all
            .iter()
            .enumerate()
            .map(|(rank, c)| fallback_hit(c, rank))
            .collect();
        let mut hits = match self.options.grouping {
            None => hits,
            Some(Grouping::SameSection) => {
                group_hits(hits, |f| Some(GroupKey::Section(f.book_id, f.section_id))).0
            }
            Some(Grouping::IdenticalText) => {
                let ids: Vec<u64> = all.iter().map(|c| c.line_id).collect();
                let hashes = match self
                    .source
                    .first_u64_of(crate::semantic::LINE_HASH_FIELD, &ids)?
                {
                    Some(h) => h,
                    None => {
                        let need: Vec<u64> = ids
                            .iter()
                            .copied()
                            .filter(|id| !self.texts.contains_key(id))
                            .collect();
                        if !need.is_empty() {
                            return Ok(Err(need));
                        }
                        ids.iter()
                            .map(|&id| {
                                let text = self.texts.get(&id).map(|t| strip_tags(t)).unwrap_or_default();
                                (id, line_hash(&text))
                            })
                            .collect()
                    }
                };
                group_hits(hits, |f| {
                    let h = hashes.get(&f.line_id).copied().unwrap_or(0);
                    (h != 0).then_some(GroupKey::Text(h))
                })
                .0
            }
        };
        if self.options.order != HybridOrder::Relevance {
            hits.sort_by_key(|f| self.order_key(f));
        }
        Ok(Ok(hits))
    }

    /// One window fused (otzaria_search_engine `expand_semantic_session` +
    /// otzaria-semantic-search `HybridCoordinator::prepare_with` / `fuse`, with
    /// `limit = window`, offset 0); Err = texts needed.
    fn expand(
        &mut self,
        window: u32,
        cancel: Option<&CancelToken>,
    ) -> Result<std::result::Result<RawWindow, Need>> {
        let profile = self.options.ranking.clone();
        let requested = self.options.retrieval;
        let books = self.options.books.clone();
        let books = books.as_deref();
        // the lexical phase: semantic only discards the candidates and counts once a session
        let lexical_started = std::time::Instant::now();
        let (candidates, lexical) = if requested == RetrievalMode::SemanticOnly {
            if self.lexical_counted || !self.options.lexical_count {
                (Vec::new(), None)
            } else {
                match self.lexical_window(1)? {
                    Ok((_, total, truncated)) => (Vec::new(), Some((total, truncated))),
                    Err(need) => return Ok(Err(Need::Texts(need))),
                }
            }
        } else {
            match self.lexical_window(window as usize)? {
                Ok((c, total, truncated)) => (c, Some((total, truncated))),
                Err(need) => return Ok(Err(Need::Texts(need))),
            }
        };
        let lexical_ms = ms_since(lexical_started);
        let lexical_done =
            requested == RetrievalMode::SemanticOnly || candidates.len() < window as usize;
        let semantic_started = std::time::Instant::now();
        let mut scanned = false;
        // prepare_with: the semantic half (skipped for lexical only and for an exact query: alpha >= 1)
        let top_k = fusion::semantic_top_k(window as usize, 0, &profile);
        let foundational: std::collections::HashSet<u64> = self
            .options
            .foundational_books
            .iter()
            .flatten()
            .copied()
            .collect();
        let mut semantic: Vec<SemanticHit> = Vec::new();
        let mut healthy = false;
        let mut failure: Option<String> = None;
        let mut semantic_hits = 0usize;
        let skip_for_exact = requested == RetrievalMode::Hybrid && self.alpha >= 1.0;
        if requested != RetrievalMode::LexicalOnly && !skip_for_exact {
            if self.semantic.is_some() {
                if self.vector.is_empty() {
                    failure = Some("no query vector was given".to_string());
                } else {
                    let opts = SemanticOptions {
                        k: top_k,
                        books: self.options.books.clone(),
                        threads: self.options.threads,
                        window_penalty: profile.window_penalty,
                        alias_penalty: profile.alias_penalty,
                        otzaria_compat: self.options.otzaria_compat,
                    };
                    scanned = true;
                    match self.semantic_lines(&opts, cancel) {
                        Err(seforim_vectors::Error::Cancelled) => return Err(Error::Cancelled),
                        // degraded, not failed: the lexical results are served
                        Err(e) => failure = Some(e.to_string()),
                        Ok(Err(rows)) => return Ok(Err(Need::Rows(rows))),
                        Ok(Ok(r)) => {
                            semantic_hits = r.vectors as usize;
                            self.meta.unverified = self
                                .meta
                                .unverified
                                .saturating_add(r.unverified.min(u64::from(u32::MAX)) as u32);
                            semantic = r
                                .hits
                                .into_iter()
                                .map(|h| SemanticHit {
                                    line_id: h.line_id,
                                    book_id: h.book_id,
                                    score: h.score,
                                    chunk: h.chunk,
                                    stale: h.stale,
                                })
                                .collect();
                            healthy = true;
                            // append_foundational: a share of top_k over the foundational books, the lines main lacks
                            let share = profile.foundational_candidate_share;
                            let user_foundational = books.is_some_and(|b| {
                                !b.is_empty() && b.iter().all(|x| foundational.contains(x))
                            });
                            if !share.is_nan()
                                && share > 0.0
                                && !foundational.is_empty()
                                && !user_foundational
                            {
                                let base_k =
                                    (top_k as f64 * f64::from(share.min(1.0))).ceil() as usize;
                                let base_books: Vec<u64> = match books {
                                    Some(b) => b
                                        .iter()
                                        .copied()
                                        .filter(|x| foundational.contains(x))
                                        .collect(),
                                    None => foundational.iter().copied().collect(),
                                };
                                let opts = SemanticOptions {
                                    k: base_k,
                                    books: Some(base_books),
                                    ..opts
                                };
                                let extras =
                                    match self.semantic_lines(&opts, cancel).map_err(map_err)? {
                                        Ok(r) => r,
                                        Err(rows) => return Ok(Err(Need::Rows(rows))),
                                    };
                                let mut seen: std::collections::HashSet<u64> =
                                    semantic.iter().map(|h| h.line_id).collect();
                                for h in extras.hits {
                                    if seen.insert(h.line_id) {
                                        semantic.push(SemanticHit {
                                            line_id: h.line_id,
                                            book_id: h.book_id,
                                            score: h.score,
                                            chunk: h.chunk,
                                            stale: h.stale,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        let semantic_done = !healthy || semantic_hits < top_k;
        let scan_ms = ms_since(semantic_started);
        // what ranking reads beyond the scores: sections, and (only for the bonuses / penalty that
        // read them, weighted fusion) the line texts
        let weighted = !matches!(profile.fusion_strategy, fusion::FusionStrategy::Rrf { .. });
        let want_text = weighted
            && (profile.phrase_match_bonus > 0.0
                || profile.rare_term_bonus > 0.0
                || profile.duplicate_penalty > 0.0);
        // identical-text grouping keys on the index's line_hash column, else on the texts
        let identical = self.options.grouping == Some(Grouping::IdenticalText);
        let column_hashes = if identical {
            let mut ids: Vec<u64> = candidates.iter().map(|c| c.line_id).collect();
            ids.extend(semantic.iter().map(|h| h.line_id));
            ids.sort_unstable();
            ids.dedup();
            self.source
                .first_u64_of(crate::semantic::LINE_HASH_FIELD, &ids)?
        } else {
            None
        };
        let hash_texts = identical && column_hashes.is_none();
        if want_text || hash_texts {
            let mut need: Vec<u64> = candidates.iter().map(|c| c.line_id).collect();
            if profile.duplicate_penalty > 0.0 || hash_texts {
                need.extend(semantic.iter().map(|h| h.line_id));
            }
            need.retain(|id| !self.texts.contains_key(id));
            need.sort_unstable();
            need.dedup();
            if !need.is_empty() {
                return Ok(Err(Need::Texts(need)));
            }
        }
        // the semantic lines' sections; a line the index lacks is stale (Otzaria's hydration miss)
        let hydrate_started = std::time::Instant::now();
        let sections = self
            .source
            .sections_of(&semantic.iter().map(|h| h.line_id).collect::<Vec<_>>())?;
        let plain = |id: u64| {
            self.texts
                .get(&id)
                .map(|t| strip_tags(t))
                .unwrap_or_default()
        };
        let hash = |id: u64| -> u64 {
            if profile.duplicate_penalty > 0.0 {
                line_hash(&plain(id))
            } else {
                0
            }
        };
        let section_bonus = weighted && profile.section_coverage_bonus > 0.0;
        // fuse: the mode that ran; semantic only discards the lexical candidates
        let mode = match requested {
            RetrievalMode::LexicalOnly => RetrievalMode::LexicalOnly,
            RetrievalMode::SemanticOnly => RetrievalMode::SemanticOnly,
            RetrievalMode::Hybrid if healthy => RetrievalMode::Hybrid,
            RetrievalMode::Hybrid => RetrievalMode::LexicalOnly,
        };
        let (fusion_mode, alpha) = match mode {
            RetrievalMode::LexicalOnly => (fusion::Mode::LexicalOnly, 1.0),
            RetrievalMode::SemanticOnly => (fusion::Mode::SemanticOnly, 0.0),
            RetrievalMode::Hybrid => (fusion::Mode::Hybrid, self.alpha),
        };
        let lex: Vec<fusion::Lexical> = if mode == RetrievalMode::SemanticOnly {
            Vec::new()
        } else {
            candidates
                .iter()
                .map(|c| fusion::Lexical {
                    line_id: c.line_id,
                    book_id: c.book_id,
                    bm25: c.bm25,
                    section_id: c.section_id,
                    line_hash: hash(c.line_id),
                    text: if want_text {
                        plain(c.line_id)
                    } else {
                        String::new()
                    },
                    foundational: foundational.contains(&c.book_id),
                })
                .collect()
        };
        let metadata: std::collections::HashMap<u64, f32> = self
            .options
            .metadata_bonus
            .iter()
            .flatten()
            .copied()
            .collect();
        let sem: Vec<fusion::Semantic> = semantic
            .iter()
            .map(|h| fusion::Semantic {
                line_id: h.line_id,
                book_id: h.book_id,
                score: h.score,
                section_id: if section_bonus {
                    sections.get(&h.line_id).copied().unwrap_or(0)
                } else {
                    0
                },
                line_hash: hash(h.line_id),
                foundational: foundational.contains(&h.book_id),
                metadata_bonus: metadata.get(&h.book_id).copied().unwrap_or(0.0),
            })
            .collect();
        let hydrate_ms = ms_since(hydrate_started);
        let fuse_started = std::time::Instant::now();
        let fused =
            fusion::fuse_candidates(lex, sem, alpha, fusion_mode, &profile, &self.features);
        let places: std::collections::HashMap<u64, (u64, u64)> = candidates
            .iter()
            .map(|c| (c.line_id, (c.position, c.section_id)))
            .collect();
        let chunks: std::collections::HashMap<u64, u32> = semantic
            .iter()
            .rev()
            .map(|h| (h.line_id, h.chunk))
            .collect();
        let text_stale: std::collections::HashSet<u64> = semantic
            .iter()
            .filter(|h| h.stale)
            .map(|h| h.line_id)
            .collect();
        let mut stale = std::collections::HashSet::new();
        let all: Vec<FusedHit> = fused
            .into_iter()
            .map(|f| {
                let lexical_place = if mode == RetrievalMode::SemanticOnly {
                    None
                } else {
                    places.get(&f.line_id)
                };
                if lexical_place.is_none() && !sections.contains_key(&f.line_id) {
                    stale.insert(f.line_id);
                }
                FusedHit {
                    line_id: f.line_id,
                    book_id: f.book_id,
                    position: lexical_place.map(|p| p.0),
                    fused: f.fused,
                    lexical: f.lexical,
                    semantic: f.semantic,
                    source: match f.source {
                        fusion::Source::Lexical => "lexical",
                        fusion::Source::Semantic => "semantic",
                        fusion::Source::Both => "both",
                    },
                    matched_window: chunks.get(&f.line_id).copied().unwrap_or(0),
                    section_id: lexical_place
                        .map(|p| p.1)
                        .or_else(|| sections.get(&f.line_id).copied())
                        .unwrap_or(0),
                    stale: text_stale.contains(&f.line_id),
                    merged_count: 1,
                    merged: Vec::new(),
                }
            })
            .collect();
        // grouping (Otzaria's `group_results` on the whole fused list, then cut to the
        // window): the fused order is best first, so a group's first line is its
        // representative and the groups keep their representatives' order
        let fused_lines = all.len();
        let (mut hits, mut groups) = match self.options.grouping {
            None => (all, Vec::new()),
            Some(grouping) => {
                let key = |f: &FusedHit| -> Option<GroupKey> {
                    // a stale line (not in the index) has no section: never grouped
                    if stale.contains(&f.line_id) {
                        return None;
                    }
                    match grouping {
                        Grouping::SameSection => Some(GroupKey::Section(f.book_id, f.section_id)),
                        Grouping::IdenticalText => {
                            let h = match &column_hashes {
                                Some(c) => c.get(&f.line_id).copied().unwrap_or(0),
                                None => line_hash(&plain(f.line_id)),
                            };
                            (h != 0).then_some(GroupKey::Text(h))
                        }
                    }
                };
                group_hits(all, key)
            }
        };
        let fused_count = hits.len();
        let fuse_ms = ms_since(fuse_started);
        hits.truncate(window as usize);
        groups.truncate(window as usize);
        let exhausted = (lexical_done && semantic_done && fused_count <= window as usize)
            || window >= MAX_HYBRID_WINDOW;
        // absorb (Otzaria's SessionState::absorb)
        if let Some((total, truncated)) = lexical {
            self.meta.lexical_total = total;
            self.meta.lexical_truncated = truncated;
            self.lexical_counted = true;
        }
        // Otzaria: under grouping `total_count` sums the groups' lines, `group_count`
        // counts the groups; without grouping the fused lines and None
        if self.options.grouping.is_some() {
            self.meta.total_count = fused_lines as u64;
            self.meta.group_count = Some(fused_count as u64);
        } else {
            self.meta.total_count = fused_count as u64;
            self.meta.group_count = None;
        }
        let t = &mut self.timings;
        t.expansions += 1;
        t.lexical_ms += lexical_ms;
        if scanned {
            t.semantic_ms += scan_ms;
            t.scan_ms = Some(t.scan_ms.unwrap_or(0.0) + scan_ms);
        }
        t.hydrate_ms += hydrate_ms;
        t.fuse_ms += fuse_ms;
        self.meta.executed_mode = mode;
        self.meta.semantic_available = healthy;
        self.failure = failure;
        Ok(Ok(RawWindow {
            hits,
            groups,
            stale,
            lexical_done,
            semantic_done,
            fused_count: fused_count as u64,
            exhausted,
        }))
    }
}

/// A fallback result (`semantic_lexical_fallback_response`): fused score
/// 1 / (rank + 1), no lexical or semantic score.
fn fallback_hit(c: &Candidate, rank: usize) -> FusedHit {
    FusedHit {
        line_id: c.line_id,
        book_id: c.book_id,
        position: Some(c.position),
        fused: 1.0 / (rank.saturating_add(1) as f32),
        lexical: None,
        semantic: None,
        source: "lexical",
        matched_window: 0,
        section_id: c.section_id,
        stale: false,
        merged_count: 1,
        merged: Vec::new(),
    }
}

/// Otzaria's `group_results` over hits already best first: each key's first
/// hit is its group's result, the later ones its siblings (counted, the first
/// [`MAX_GROUP_SIBLINGS`] listed); a hit without a key is a group of its own.
/// Returns the results and their keys.
fn group_hits(
    all: Vec<FusedHit>,
    key: impl Fn(&FusedHit) -> Option<GroupKey>,
) -> (Vec<FusedHit>, Vec<Option<GroupKey>>) {
    let mut out: Vec<FusedHit> = Vec::new();
    let mut keys: Vec<Option<GroupKey>> = Vec::new();
    let mut at: std::collections::HashMap<GroupKey, usize> = Default::default();
    for f in all {
        let k = key(&f);
        if let Some(k) = k {
            if let Some(&i) = at.get(&k) {
                let g = &mut out[i];
                g.merged_count = g.merged_count.saturating_add(1);
                if g.merged.len() < MAX_GROUP_SIBLINGS {
                    g.merged.push(GroupSibling {
                        line_id: f.line_id,
                        book_id: f.book_id,
                    });
                }
                continue;
            }
            at.insert(k, out.len());
        }
        out.push(f);
        keys.push(k);
    }
    (out, keys)
}

/// The line's plain text for the profile's text bonuses (Otzaria reads the
/// index's stored plain text): tags removed, whitespace collapsed.
fn strip_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for c in raw.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A line's text hash for the duplicate penalty (Otzaria's `line_hash`: equal
/// texts, equal hashes; 0 = none): FNV-1a of the plain text.
fn line_hash(plain: &str) -> u64 {
    if plain.is_empty() {
        return 0;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in plain.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h.max(1)
}

#[cfg(test)]
mod tests {

    /// Otzaria's `smart_query::alternative`: a placeholder spelling of the
    /// divine name (up to two prefixes, marks kept) gives the full spelling.
    #[test]
    fn placeholder_alternative_is_otzarias() {
        use super::placeholder_alternative as alt;
        let (y, h, v, q, d) = ('\u{05D9}', '\u{05D4}', '\u{05D5}', '\u{05E7}', '\u{05D3}');
        let full = format!("{y}{h}{v}{h}");
        assert_eq!(alt(&format!("{y}{q}{v}{q}")), Some(full.clone()));
        assert_eq!(alt(&format!("{y}{d}{v}{d}")), Some(full.clone()));
        assert_eq!(
            alt(&format!("{y}{q}{v}{d}")),
            None,
            "the two placeholders differ"
        );
        // two prefixes (vav, lamed), a mark kept after the yod
        let lamed = '\u{05DC}';
        assert_eq!(
            alt(&format!("{v}{lamed}{y}\u{05B0}{q}{v}{q}")),
            Some(format!("{v}{lamed}{y}\u{05B0}{h}{v}{h}"))
        );
        // three prefixes: no
        assert_eq!(alt(&format!("{v}{v}{lamed}{y}{q}{v}{q}")), None);
        assert_eq!(alt(&full), None);
    }

    /// The text side of the adjacency boost runs tantivy's phrase scorer on
    /// the line's own positions.
    #[test]
    fn text_phrase_within_slop() {
        let w = |a: &str, b: &str| vec![vec![a.to_string()], vec![b.to_string()]];
        let holds = |t: &str, words: &[Vec<String>], slop| {
            crate::engine::relevance::text_holds_phrase(t, words, slop, false)
        };
        assert!(holds("alpha beta", &w("alpha", "beta"), 0));
        assert!(!holds("alpha gamma beta", &w("alpha", "beta"), 0));
        assert!(holds("alpha gamma beta", &w("alpha", "beta"), 1));
        assert!(!holds("alpha gamma delta beta", &w("alpha", "beta"), 1));
        assert!(!holds("alpha", &w("alpha", "beta"), 1));
    }

    /// Otzaria's grouping.rs: the best line of a group stands for it, the group's real
    /// size is counted while its sibling list is capped at 10, a line without a key is a
    /// group of its own, and groups keep their representatives' order.
    #[test]
    fn group_hits_is_otzarias_grouping() {
        let hit = |line_id: u64, section_id: u64| super::FusedHit {
            line_id,
            book_id: 1,
            position: None,
            fused: 1.0 / line_id as f32,
            lexical: None,
            semantic: None,
            source: "semantic",
            matched_window: 0,
            section_id,
            stale: false,
            merged_count: 1,
            merged: Vec::new(),
        };
        let mut all: Vec<super::FusedHit> = (1..=25).map(|i| hit(i, 7)).collect();
        all.insert(1, hit(100, 0));
        let key = |f: &super::FusedHit| (f.section_id != 0).then_some(super::GroupKey::Section(f.book_id, f.section_id));
        let (out, keys) = super::group_hits(all, key);
        assert_eq!(out.iter().map(|f| f.line_id).collect::<Vec<_>>(), vec![1, 100]);
        assert_eq!((out[0].merged_count, out[0].merged.len()), (25, super::MAX_GROUP_SIBLINGS));
        assert_eq!(out[0].merged[0].line_id, 2);
        assert_eq!((out[1].merged_count, keys[1]), (1, None));
    }
}
