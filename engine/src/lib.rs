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

pub mod base64;
pub mod ffi;
pub mod index {
    pub mod documents;
    pub mod fm_index;
    pub mod lines;
    pub mod schema;
}
pub mod indexing {
    pub mod auto_resources;
    pub mod merge_after_update;
    pub mod ram_cleanup;
    pub mod reorder;
}
pub mod inline_suggest;
pub mod results {
    pub mod order;
    pub mod snippets;
}
pub mod search {
    pub mod cross_line;
    pub mod fuzzy;
    pub mod grammar;
    pub mod options;
    pub mod options_automaton;
    pub mod query_groups;
    pub mod regex;
    pub mod run;
    pub(crate) mod same_section;
    pub(crate) mod streamed_hits;
    pub mod term_set_automaton;
    pub mod term_substring_expansion;
    pub mod wildcard;
    pub mod word_matching;
}
pub mod tokenizer;
pub mod worker_pools;
// The C ABI names the engine by its crate name, as hosts' Rust does.
extern crate self as seforim_engine;

pub use index::lines::{
    ExtraKind, ExtraSink, ExtraValue, IndexExtension, IndexOptions, IndexRules, LineDoc, LineHook, LineIndex, LineWriter,
    Sources, WriterState, LINE_FLAG_NO_CROSS,
};
pub use index::fm_index::file::{FmSidecarStats, NOTICE_FM_SIDECAR_UNUSABLE};
pub use index::fm_index::FmIndex;
pub use indexing::reorder::{ResortProgressFn, ResortStage};
pub use inline_suggest::{Completion, CompletionOptions, CompletionRank, CompletionSession, CompletionStep};
pub use results::order::{Bm25Source, Candidate, NeedTexts, ResultsOrder, SpellingPhrase, NOTICE_RELEVANCE_NEEDS_POSITIONS};
pub use results::snippets::{MatchMode, Proximity, SnippetDescriptor, SnippetWindowLocator, DEFAULT_CONTEXT_WORDS, MARK_STRIDE};
pub use search::fuzzy::HebrewFuzzyQuery;
pub use search::grammar::HebrewGrammarQuery;
pub use search::options::{ExcludeOptions, FtsLibGrammar, PhraseOptions, ProximityBase, SearchOptions, WordForm, WordMatchSpec, WordOptions, WordSpec};
pub use search::options_automaton::{HebrewWalkAutomaton, HebrewWalkQuery, KtivRules, TypoMode, WalkOptions, DEFAULT_MAX_EXPANDED_TERMS};
pub use search::query_groups::{PreparedQueryGroups, PreparedTerm};
pub use search::regex::{HebrewRegexQuery, UserRegex, UserRegexError};
pub use search::run::{
    CancelToken, ExcludeSpec, SearchPaths, GroupSpec, HitCounts, PlacedHit, ProximitySpec, SearchInfo,
    SearchRequest, SearchResult, Snippet, SnippetSession, HitLines, KtivRulesSpec, TypoModeSpec, WalkOptionsSpec, WordWindow,
    SNIPPET_FLAG_LEADING_ELLIPSIS, SNIPPET_FLAG_TRAILING_ELLIPSIS,
};
pub use search::term_set_automaton::explicit_terms::ExactTermsQuery;
pub use search::term_set_automaton::SetAutomaton;
pub use search::wildcard::{HebrewWildcardQuery, WildcardPattern, WildcardRejected};
pub use search::word_matching::ignore_nikud::MarkFree;
pub use search::word_matching::word_terms::{word_terms, QueryTerm, WordKind};
pub use tokenizer::html_tokenizer::{scan, scan_with, word_count, TextToken, TextTokens, WordSpan};
pub use tokenizer::index_tokenizer::{register_hebrew_tokenizer, HebrewTokenizer, HEBREW_TOKENIZER_NAME};
/// Otzaria's `keep_second_of_paired_readings` (its query sanitizer): every
/// paired reading `(X) [Y]` becomes ` Y `. The query parser runs it; hosts
/// that number the query's words themselves run it first.
pub use tokenizer::plain_text_tokenizer::keep_second_of_paired_readings as reduce_paired_readings;
/// The trait every dictionary walk of this crate implements.
pub use tantivy_fst::Automaton;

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
