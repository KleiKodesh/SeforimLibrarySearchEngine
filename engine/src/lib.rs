//! The search engine proper, with no database code: the host owns the
//! corpus and feeds it.
//!
//! - [`LineIndex`] / [`LineWriter`]: create or open an index, add / delete
//!   lines, commit with a host payload (resume watermark, provenance)
//!   stored atomically with the documents. Positions are optional
//!   ([`IndexOptions`]).
//! - [`LineIndex::search_options`]: THE search API, one [`SearchOptions`]
//!   (query string + word options, per-word overrides). [`LineIndex::search`]
//!   takes the low-level [`SearchRequest`] it lowers to. Either returns
//!   every matching line in catalog order, plus a [`SnippetSession`] that locates FtsLib snippets in the texts the host
//!   fetches, applying the word-distance / order filters.

// The Hebrew text layer (formerly the crate hebrew-fts):
// Hebrew FTS compatibility layer — a faithful Rust port of KitveiHakodesh's
// FtsLib (C#), so a tantivy index produces the same terms, matches, snippets
// and highlights as the SQLite-FTS5-based engine.
//
// Ported so far (from FtsLib git HEAD):
// - `HebrewChars.cs` → [`chars`]: the per-character rules every path shares.
// - `HtmlBlockTags.cs` → `html_tags`: block-tag / entity handling.
// - `HtmlWordScanner.cs` + `TokenStream.cs` → [`scanner`]: the single-pass
// HTML-aware word scanner with raw-span and visible-count tracking.
// - A tantivy [`Tokenizer`](tantivy::tokenizer::Tokenizer) over the scanner →
// [`tokenizer`].
//
// Still to port: query parser + expanders, snippet window locator, searcher.
#[path = "text/hebrew_chars.rs"]
pub mod text_hebrew_chars;
#[path = "search/divine_name_placeholders.rs"]
pub mod search_divine_name_placeholders;
#[path = "search/explicit_terms.rs"]
pub mod search_explicit_terms;
#[path = "search/spelling_variants.rs"]
pub mod search_spelling_variants;
#[path = "search/fuzzy.rs"]
pub mod search_fuzzy;
#[path = "search/grammar_forms.rs"]
pub mod search_grammar_forms;
#[path = "search/grammar.rs"]
pub mod search_grammar;
#[path = "text/html_block_tags.rs"]
pub mod text_html_block_tags;
#[path = "search/ignore_nikud.rs"]
pub mod search_ignore_nikud;
#[path = "search/query_groups.rs"]
pub mod search_query_groups;
#[path = "search/word_terms.rs"]
pub mod search_word_terms;
#[path = "search/ignore_quotes.rs"]
pub mod search_ignore_quotes;
#[path = "text/html_word_scanner.rs"]
pub mod text_html_word_scanner;
#[path = "search/term_set_automaton.rs"]
pub mod search_term_set_automaton;
#[path = "results/snippets.rs"]
pub mod results_snippets;
#[path = "indexing/tokenizer.rs"]
pub mod text_tokenizer;
#[path = "search/cross_line_edges.rs"]
pub mod search_cross_line_edges;
#[path = "search/regex_line.rs"]
pub mod search_regex_line;
#[path = "search/regex.rs"]
pub mod search_regex;
#[path = "search/word_variants.rs"]
pub mod search_word_variants;
#[path = "search/options_automaton.rs"]
pub mod search_options_automaton;
#[path = "search/wildcard.rs"]
pub mod search_wildcard;
#[path = "text/word_rule.rs"]
pub mod text_word_rule;

pub use search_wildcard::{HebrewWildcardQuery, WildcardPattern, WildcardRejected};

pub use search_explicit_terms::ExactTermsQuery;
pub use search_fuzzy::HebrewFuzzyQuery;
pub use search_grammar::HebrewGrammarQuery;
pub use search_query_groups::{PreparedQueryGroups, PreparedTerm};
pub use search_word_terms::{word_terms, QueryTerm, WordKind};
pub use text_html_word_scanner::{scan, scan_with, word_count, TextToken, TextTokens, WordSpan};
pub use results_snippets::{MatchMode, Proximity, SnippetDescriptor, SnippetWindowLocator, DEFAULT_CONTEXT_WORDS, MARK_STRIDE};
pub use search_term_set_automaton::SetAutomaton;
/// The trait every dictionary walk of this crate implements.
pub use tantivy_fst::Automaton;
pub use search_regex::{HebrewRegexQuery, UserRegex, UserRegexError};
pub use text_tokenizer::{register_hebrew_tokenizer, HebrewTokenizer, HEBREW_TOKENIZER_NAME};
pub use search_ignore_nikud::MarkFree;
pub use search_options_automaton::{HebrewWalkAutomaton, HebrewWalkQuery, KtivRules, TypoMode, WalkOptions, DEFAULT_MAX_EXPANDED_TERMS};
#[path = "indexing/merge_after_update.rs"]
pub mod indexing_merge_after_update;
#[path = "base64.rs"]
pub mod util_base64;
#[path = "indexing/ram_cleanup.rs"]
pub mod indexing_ram_cleanup;
#[path = "inline_suggest/suggest.rs"]
pub mod inline_suggest;
#[path = "index/documents.rs"]
pub mod index_documents;
#[path = "search/term_substring_expansion.rs"]
pub mod search_term_substring_expansion;
#[path = "index/term_substring.rs"]
pub mod index_term_substring;
#[path = "index/term_substring_file.rs"]
pub mod index_term_substring_file;
#[path = "index/lines.rs"]
pub mod index_lines;
#[path = "search/options.rs"]
pub mod search_options;
#[path = "search/worker_pools.rs"]
pub mod search_worker_pools;
#[path = "results/order.rs"]
pub mod results_order;
#[path = "indexing/reorder.rs"]
pub mod indexing_reorder;
#[path = "index/schema.rs"]
pub mod index_schema;
#[path = "indexing/auto_resources.rs"]
pub mod indexing_auto_resources;
#[path = "search/same_section.rs"]
pub(crate) mod search_same_section;
#[path = "search/cross_line.rs"]
pub(crate) mod search_cross_line;
#[path = "results/snippets_from_positions.rs"]
pub(crate) mod results_snippets_from_positions;
#[path = "search/streamed_hits.rs"]
pub(crate) mod search_streamed_hits;
#[path = "search/run.rs"]
pub mod search;
// The C ABI: the exports of the native library seforim_search_native.
pub mod ffi;
// The C ABI names the engine by its crate name, as hosts' Rust does.
extern crate self as seforim_engine;

pub use inline_suggest::{Completion, CompletionOptions, CompletionRank, CompletionSession, CompletionStep};
pub use index_term_substring::FmIndex;
/// Otzaria's `keep_second_of_paired_readings` (its query sanitizer): every
/// paired reading `(X) [Y]` becomes ` Y `. The query parser runs it; hosts
/// that number the query's words themselves run it first.
pub use crate::text_word_rule::keep_second_of_paired_readings as reduce_paired_readings;
/// Otzaria's user-regex kind of a query (see `crate::search_regex::classify`).
pub use index_lines::{ExtraKind, ExtraSink, ExtraValue, IndexExtension, IndexOptions, IndexRules, LineDoc, LineHook, LineIndex, LineWriter, Sources, WriterState, LINE_FLAG_NO_CROSS};
pub use search_options::{ExcludeOptions, FtsLibGrammar, PhraseOptions, ProximityBase, SearchOptions, WordForm, WordMatchSpec, WordOptions, WordSpec};
pub use index_term_substring_file::{FmSidecarStats, NOTICE_FM_SIDECAR_UNUSABLE};
pub use indexing_reorder::{ResortProgressFn, ResortStage};
pub use results_order::{Bm25Source, Candidate, NeedTexts, ResultsOrder, SpellingPhrase, NOTICE_RELEVANCE_NEEDS_POSITIONS};
pub use search::{
    CancelToken, ExcludeSpec, SearchPaths, GroupSpec, HitCounts, PlacedHit, ProximitySpec, SearchInfo,
    SearchRequest, SearchResult, Snippet, SnippetSession, HitLines, KtivRulesSpec, TypoModeSpec, WalkOptionsSpec, WordWindow,
    SNIPPET_FLAG_LEADING_ELLIPSIS, SNIPPET_FLAG_TRAILING_ELLIPSIS,
};

/// Engine errors.
#[derive(Debug)]
pub enum Error {
    Tantivy(tantivy::TantivyError),
    Io(std::io::Error),
    /// A request the index cannot serve (e.g. spacing without positions, an
    /// FM-index over a dictionary with more than 65534 distinct characters).
    Unsupported(String),
    /// The search was cancelled through its [`CancelToken`].
    Cancelled,
    /// A resume (`after_position`) carried a `resume_stamp` that is not the
    /// index's current order identity: the index changed between the
    /// pages, so the host must restart the search (issue #12).
    StaleResume,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Tantivy(e) => write!(f, "{e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Unsupported(m) => write!(f, "{m}"),
            Error::Cancelled => write!(f, "search cancelled"),
            Error::StaleResume => write!(f, "{STALE_RESUME_MESSAGE}"),
        }
    }
}

/// [`Error::StaleResume`]'s message; hosts recognize it by this prefix
/// (`stale resume:`).
pub const STALE_RESUME_MESSAGE: &str =
    "stale resume: the index changed since the first page (order stamp differs); restart the search";

impl std::error::Error for Error {}

impl From<tantivy::TantivyError> for Error {
    fn from(e: tantivy::TantivyError) -> Self {
        Error::Tantivy(e)
    }
}
impl From<tantivy::directory::error::OpenDirectoryError> for Error {
    fn from(e: tantivy::directory::error::OpenDirectoryError) -> Self {
        Error::Tantivy(e.into())
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// Engine result.
pub type Result<T> = std::result::Result<T, Error>;
