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
//!   every matching line in the request's `order` (catalog order by default,
//!   or relevance / generation), plus a [`SnippetSession`] that locates FtsLib snippets in the texts the host
//!   fetches, applying the word-distance / order filters.

pub mod base64;
pub mod ffi;
pub mod index {
    pub mod documents;
    pub mod fm_index;
    pub mod lines;
    pub mod locks;
    pub mod merge_updates;
    pub mod schema;
    pub mod sort;
}
pub mod inline_suggest;
pub mod search {
    pub mod _cross_line;
    pub mod _doc_union;
    pub mod _fuzzy;
    pub mod _grammar;
    pub mod _hybrid;
    pub mod _line_shape;
    pub mod _regex;
    pub(crate) mod _same_section;
    pub mod _saved_matcher;
    pub mod _wildcard;
    pub mod matched_term;
    pub mod options;
    pub mod order;
    pub mod searcher;
    pub mod snippets;
    pub mod term_expansion;
}
pub mod semantic_lines;
pub mod tokenizer;
pub mod unindexed_search;
pub mod throttle;
// The C ABI names the engine by its crate name, as hosts' Rust does.
extern crate self as seforim_engine;

pub use index::fm_index::FmIndex;
pub use index::fm_index::file::{FmSidecarStats, NOTICE_FM_SIDECAR_UNUSABLE};
pub use index::lines::{
    ExtraKind, ExtraValue, IndexOptions, IndexRules, LineDoc, LineIndex, LineRef, LineWriter,
    OpenFlags, Sources, WriterState, INDEX_FORMAT, LINE_FLAG_NO_CROSS,
};
pub use index::sort::{ResortProgressFn, ResortStage};
pub use inline_suggest::{Completion, CompletionOptions, CompletionRank, CompletionSession, CompletionStep};
pub use search::matched_term::{MatchedTerm, SlotTerms};
pub use search::order::{Bm25Source, Candidate, NeedTexts, ResultsOrder, SpellingPhrase, NOTICE_RELEVANCE_NEEDS_POSITIONS};
pub use search::snippets::{MatchMode, Proximity, SnippetDescriptor, SnippetWindowLocator, DEFAULT_CONTEXT_WORDS, MARK_STRIDE};
pub use search::snippets::query_groups::{PreparedQueryGroups, PreparedTerm};
pub use search::_fuzzy::HebrewFuzzyQuery;
pub use search::_grammar::HebrewGrammarQuery;
pub use search::options::{
    ExcludeOptions, ExcludeSpec, FtsLibGrammar, GroupSpec, KtivRulesSpec, PhraseOptions, ProximitySpec, SearchOptions,
    SearchRequest, TypoModeSpec, WalkOptionsSpec, WordForm, WordMatchSpec, WordOptions, WordSpec,
};
pub use search::_hybrid::{HybridColumns, HybridHit, HybridOrder, HybridSearchRequest, HybridSearchResult, HybridSession};
pub use search::_saved_matcher::Highlighter;
pub use search::_regex::{HebrewRegexQuery, RegexWord, UserRegex, UserRegexError};
pub use search::searcher::{CancelToken, HitCounts, PlacedHit, SearchCount, SearchInfo, SearchPaths, SearchResult};
pub use search::snippets::session::{
    HitLines, Snippet, SnippetSession, WordWindow, SNIPPET_FLAG_LEADING_ELLIPSIS, SNIPPET_FLAG_TRAILING_ELLIPSIS,
};
pub use unindexed_search::{find_in_texts, find_in_texts_request, TextMatch, TextMatches};
pub use search::_wildcard::{HebrewWildcardQuery, WildcardPattern, WildcardRejected};
pub use search::term_expansion::ignore_nikud::MarkFree;
pub use search::term_expansion::options_automaton::{HebrewWalkAutomaton, HebrewWalkQuery, KtivRules, TypoMode, WalkOptions, DEFAULT_MAX_EXPANDED_TERMS};
pub use search::term_expansion::term_set_automaton::SetAutomaton;
pub use search::term_expansion::term_set_automaton::explicit_terms::ExactTermsQuery;
pub use search::term_expansion::word_terms::{word_terms, QueryTerm, WordKind};
pub use tokenizer::html_tokenizer::{
    first_part, join_parts, scan, scan_parts, scan_with, word_count, TextToken, TextTokens, WordSpan, LINE_PART_BREAK,
    LINE_PART_GAP,
};
pub use tokenizer::index_tokenizer::{register_hebrew_tokenizer, HebrewTokenizer, HEBREW_PARTS_TOKENIZER_NAME, HEBREW_TOKENIZER_NAME};
/// Otzaria's `keep_second_of_paired_readings` (its query sanitizer): every
/// paired reading `(X) [Y]` becomes ` Y `. The query parser runs it; hosts
/// that number the query's words themselves run it first.
pub use tokenizer::plain_text_tokenizer::keep_second_of_paired_readings as reduce_paired_readings;
/// The trait every dictionary walk of this crate implements.
pub use tantivy_fst::Automaton;

/// Whether `SEFORIM_ENGINE_TIMING` is set: the engine's stage timings and
/// build counters go to stderr (profiling runs). Read once per process.
pub(crate) fn engine_timing() -> bool {
    static TIMING: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TIMING.get_or_init(|| std::env::var_os("SEFORIM_ENGINE_TIMING").is_some())
}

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
    /// Another holder has the index (an update in another process, or a
    /// replace while it is open); the message starts with
    /// [`crate::index::locks::BUSY_PREFIX`] and names the owner when known.
    Busy(String),
    /// The index must be built again (an older or another layout, or a
    /// damaged one the engine detects, e.g. a segment without its positions
    /// file): delete the directory, create it fresh and feed it. The message
    /// starts with [`NEEDS_REBUILD_PREFIX`].
    NeedsRebuild(String),
    /// A saved matcher's bytes ([`SnippetSession::save_matcher`]) are damaged
    /// or of another format version: search again and save it anew. The index
    /// is not at fault.
    SavedMatcher(String),
}

/// What kind of failure an [`Error`] is, for a host to decide on without
/// reading the message (C ABI `se_last_error_kind`: the value, 0 = no error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ErrorKind {
    /// None of the kinds below (a request the index cannot serve, a bug...).
    Other = 1,
    /// [`Error::Cancelled`].
    Cancelled = 2,
    /// Held elsewhere for now ([`Error::Busy`], a lock file taken): retry later.
    Busy = 3,
    /// [`Error::NeedsRebuild`].
    NeedsRebuild = 4,
    /// [`Error::StaleResume`].
    StaleResume = 5,
    /// An I/O failure that may pass (access denied, a file in use, out of
    /// memory or of handles, interrupted, timed out): the index is not known
    /// to be bad; retry later.
    Passing = 6,
    /// The index's files are damaged or missing (a file not found, data
    /// corrupted, an unreadable layout): it needs a build.
    Damaged = 7,
    /// [`Error::SavedMatcher`].
    SavedMatcher = 8,
}

impl Error {
    /// This error's [`ErrorKind`].
    pub fn kind(&self) -> ErrorKind {
        match self {
            Error::Cancelled => ErrorKind::Cancelled,
            Error::Busy(_) => ErrorKind::Busy,
            Error::NeedsRebuild(_) => ErrorKind::NeedsRebuild,
            Error::StaleResume => ErrorKind::StaleResume,
            Error::SavedMatcher(_) => ErrorKind::SavedMatcher,
            Error::Unsupported(_) => ErrorKind::Other,
            Error::Io(e) => io_kind(e),
            Error::Tantivy(e) => tantivy_kind(e),
        }
    }

    /// True for an I/O error that a short retry may get past, e.g. a file a
    /// virus scan or a reader holds on Windows. A full or read-only disk, a
    /// quota, damaged files and every error that is not I/O are not.
    pub fn may_pass_soon(&self) -> bool {
        use std::io::ErrorKind as K;
        let io = match self {
            Error::Io(e) => e,
            Error::Tantivy(e) => match tantivy_io(e) {
                Some(e) => e,
                None => return false,
            },
            _ => return false,
        };
        let full = matches!(
            io.kind(),
            K::StorageFull | K::QuotaExceeded | K::FileTooLarge | K::ReadOnlyFilesystem | K::WriteZero
        );
        !full && matches!(io_kind(io), ErrorKind::Passing | ErrorKind::Busy)
    }

    /// The same failure ([`Self::kind`], [`Self::may_pass_soon`]) with `what` before its
    /// message (a message whose start is a contract, e.g. busy, stays as it is).
    pub fn within(&self, what: &str) -> Error {
        use std::io::{Error as Io, ErrorKind as K};
        let message = format!("{what}: {self}");
        let io = match self {
            Error::Io(e) => Some(e),
            Error::Tantivy(e) => tantivy_io(e),
            _ => None,
        };
        if let Some(e) = io {
            return Error::Io(Io::new(e.kind(), message));
        }
        match self.kind() {
            // not an I/O error: no short retry
            ErrorKind::Passing => Error::Tantivy(tantivy::TantivyError::SystemError(message)),
            ErrorKind::Damaged => Error::Io(Io::new(K::InvalidData, message)),
            ErrorKind::SavedMatcher => Error::SavedMatcher(message),
            ErrorKind::Other => Error::Unsupported(message),
            // hosts read how these messages start
            ErrorKind::Cancelled | ErrorKind::Busy | ErrorKind::StaleResume | ErrorKind::NeedsRebuild => self.clone(),
        }
    }
}

/// For a failure told more than once (a stream's later pulls, a background
/// merge's waiters): an I/O error keeps its OS code, or its kind and message.
impl Clone for Error {
    fn clone(&self) -> Error {
        match self {
            Error::Tantivy(e) => Error::Tantivy(e.clone()),
            Error::Io(e) => Error::Io(match e.raw_os_error() {
                Some(code) => std::io::Error::from_raw_os_error(code),
                None => std::io::Error::new(e.kind(), e.to_string()),
            }),
            Error::Unsupported(m) => Error::Unsupported(m.clone()),
            Error::Cancelled => Error::Cancelled,
            Error::StaleResume => Error::StaleResume,
            Error::Busy(m) => Error::Busy(m.clone()),
            Error::SavedMatcher(m) => Error::SavedMatcher(m.clone()),
            Error::NeedsRebuild(m) => Error::NeedsRebuild(m.clone()),
        }
    }
}

/// The I/O error a tantivy error carries.
fn tantivy_io(e: &tantivy::TantivyError) -> Option<&std::io::Error> {
    use tantivy::directory::error::{OpenDirectoryError, OpenReadError, OpenWriteError};
    use tantivy::TantivyError as T;
    match e {
        T::IoError(io) => Some(io),
        T::OpenReadError(OpenReadError::IoError { io_error, .. })
        | T::OpenWriteError(OpenWriteError::IoError { io_error, .. })
        | T::OpenDirectoryError(OpenDirectoryError::IoError { io_error, .. }) => Some(io_error),
        _ => None,
    }
}

/// An I/O error's kind: a missing file or bad data is damage, the rest may pass.
fn io_kind(e: &std::io::Error) -> ErrorKind {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::NotFound | K::InvalidData | K::UnexpectedEof | K::NotADirectory | K::IsADirectory => ErrorKind::Damaged,
        K::WouldBlock => ErrorKind::Busy,
        _ => ErrorKind::Passing,
    }
}

fn tantivy_kind(e: &tantivy::TantivyError) -> ErrorKind {
    use tantivy::directory::error::{OpenDirectoryError, OpenReadError};
    use tantivy::TantivyError as T;
    if let Some(io) = tantivy_io(e) {
        return io_kind(io);
    }
    match e {
        T::OpenReadError(OpenReadError::FileDoesNotExist(_))
        | T::OpenReadError(OpenReadError::IncompatibleIndex(_))
        | T::OpenDirectoryError(OpenDirectoryError::DoesNotExist(_))
        | T::OpenDirectoryError(OpenDirectoryError::NotADirectory(_))
        | T::DataCorruption(_)
        | T::IncompatibleIndex(_)
        | T::SchemaError(_) => ErrorKind::Damaged,
        T::LockFailure(..) => ErrorKind::Busy,
        T::SystemError(_) => ErrorKind::Passing,
        _ => ErrorKind::Other,
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Tantivy(e) => write!(f, "{e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Unsupported(m) => write!(f, "{m}"),
            Error::Cancelled => write!(f, "search cancelled"),
            Error::StaleResume => write!(f, "{STALE_RESUME_MESSAGE}"),
            Error::Busy(m) | Error::SavedMatcher(m) => write!(f, "{m}"),
            Error::NeedsRebuild(m) => write!(f, "{NEEDS_REBUILD_PREFIX}{m}"),
        }
    }
}

/// The start of the error of an index that must be built again (a contract
/// of the C ABI, `indexNeedsRebuildPrefix` / `EngineErrors.NeedsRebuildPrefix`
/// in the hosts): delete the directory, create the index fresh and feed it.
pub const NEEDS_REBUILD_PREFIX: &str = "index needs rebuild: ";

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
