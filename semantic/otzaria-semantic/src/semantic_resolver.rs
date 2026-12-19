//! The live index as a vector set's resolver (issue #18): a port of
//! otzaria_search_engine 7.2.0 `semantic_resolver.rs` (`LiveResolver`,
//! `ResolverCache`, `resolve`). A stored vector knows the key of the text it was
//! embedded from and where that text was when the vectors were built (a book and
//! the ordinal of a line in it, a hint); the index knows where the text is now.
//! Nothing is mapped at open: each search resolves its own hits, lazily.
//!
//! * **The `chunk_key` column** (Otzaria's `chunkKey`, written at index build,
//!   [`crate::set_book_chunk_keys`]), when the index has one under
//!   the production recipe and the query model's recipe keys it: every record is
//!   tried at its hint; a book where one is not is searched once, every line of
//!   it, nearest the hint first; a hit that resolves in none of its books is
//!   looked for once more, with every other such hit of the search, in one pass
//!   over the whole column (where each value was found is kept for the
//!   generation).
//! * **Recomputed from the text** for a window past a line's first (no column
//!   holds those) and for a recipe the column was not written under: the key of
//!   the line at the hint, then within [`RECOMPUTE_REACH`]. The engine has no
//!   database: the rows are asked from the host ([`Resolution::NeedRows`]) and
//!   kept for the generation.
//!
//! **Otzaria-compat option** (`LineSearch::otzaria_compat`, off by default; the
//! Otzaria host turns it on): a line found by its column is re-checked against
//! the key recomputed from its current text (`verified`, counted as
//! `unverified`); filtered and unfiltered searches are planned (`plan`,
//! `plan_library`, the arrivals of texts that moved into a book, the
//! `unreached` vectors weighed beside a filtered scan); without the column a
//! book's other lines of a text are found by the `line_hash` column, pruned by
//! the key's span (`KeySpan`); a window record whose line moved to another
//! book is searched for (`moved_places`); a line whose current text is not the
//! text it was indexed from is dropped (the `line_check` / `line_hash` stale
//! check, counted as `stale`). Off, none of this runs.
//!
//! User's note (2026-11-23): these slow search down and solve staleness that
//! belongs to the update logic, not the search engine (a stale line means a
//! bad update path; search may block during updating or show stale results
//! instead); keeping the vector set in step with the library is the UPDATE
//! logic's job. Ported only so the Otzaria host behaves as Otzaria does.
//!
//! A line's text is read as Otzaria's indexing path read it: from its whole
//! book ([`seforim_vectors::chunker::book_lines`] over every row of the book
//! and all its notes), so a note placed by an earlier row that holds `\n` and
//! the first row's BOM dropped when a `data:` is anywhere in the book come out
//! as Otzaria's. The host gives the book's rows in one `need_rows` round; the
//! prepared book is kept for the generation.
//!
//! **A recipe the index has no keys of** (Daas, Pardes) checks every hit by its text, so a
//! whole-book read would ask for hundreds of thousands of rows a search. There a row is
//! prepared alone (`row_texts`: the same text, [`seforim_vectors::chunker::book_lines_from`]):
//! first the line at each hint with its short-line context, the reach only for a line that
//! is not there. A book with a row of several lines, or a first row with a BOM, is still
//! read whole. These rows are let go when the search is done.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::num::NonZeroUsize;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};

use lru::LruCache;
use rayon::prelude::*;
use seforim_vectors::chunker::{ChunkKey, Chunker, ChunkerConfig, LineRef};
use seforim_vectors::oxv::{chunk_of_window, ALIAS_WINDOW};
use seforim_vectors::scan::{BookSet, RecordRef, SlotRef, VectorHit, MAX_RECORDS_PER_HIT};

use crate::semantic_moves::{Arrival, Known, Postings, SetView};
use seforim_vectors::set::{CandidateResolver, LineHit, LineSearch, Resolution};
use tantivy::columnar::Column;
use tantivy::{DocAddress, Searcher};

/// How many books' line maps are kept between searches, and how many lines
/// they hold at most (Otzaria's).
const BOOK_CACHE: usize = 4096;
const BOOK_LINES: usize = 2_000_000;
/// How many books' prepared texts are kept between searches (as the book maps).
const TEXT_BOOKS: usize = BOOK_CACHE;
/// How many values' places a pass over the whole column found are kept.
const MOVED_CACHE: usize = 1024;
/// The most places of one value a pass over the whole column keeps.
const MOVED_PLACES: usize = 1024;
/// How far from its hint a text is looked for when its key is recomputed.
pub const RECOMPUTE_REACH: usize = 16;
/// The most live lines one hit is resolved to.
const MAX_LINES_PER_HIT: usize = MAX_RECORDS_PER_HIT;
/// How many repeat candidates may be recomputed and found not to hold a key.
const MAX_FAILED_REPEATS: usize = 16;
/// How many filters' scan plans are kept between searches (Otzaria's `PLAN_CACHE`).
const PLAN_CACHE: usize = 16;
/// The most arrivals the plan of unfiltered searches holds (Otzaria's
/// `LIBRARY_ARRIVALS`); further behind, unfiltered searches go unplanned.
const LIBRARY_ARRIVALS: usize = 200_000;
/// Rows the host gave that no book took yet, at most (then the oldest round's
/// are let go).
const PENDING_ROWS: usize = BOOK_LINES;

/// One host row: its line id, raw content (as stored, zstd decoded) and its
/// `line_note` rows (`line_index` = the database `lineIndex` of the row, as
/// [`seforim_vectors::chunker::book_lines`] reads it).
#[derive(Debug, Clone)]
pub struct HostRow {
    pub line_id: u64,
    pub raw: Vec<u8>,
    pub notes: Vec<seforim_vectors::chunker::BookNote>,
}

/// A book's lines as the recipe reads them, by (line id, piece of the row):
/// the text and its section (headings counted from the book's start).
type BookTexts = Arc<HashMap<(u64, u32), (String, u64, u32)>>;

/// A row prepared alone: its text, whether it opens a section, its check.
type RowText = (String, bool, u32);

/// What [`LiveResolver::row_texts`] found.
enum RowTexts {
    Texts(Vec<(String, u64, u32)>),
    /// Rows not here yet, asked of the host.
    Missing,
    /// A row only its whole book's read prepares.
    WholeBook,
}

/// What a resolver remembers from one search to the next, for one generation
/// of the index (Otzaria's `ResolverCache`).
#[derive(Default)]
pub(crate) struct ResolverCache {
    generation: u64,
    directory: Option<Arc<Directory>>,
    lines: Option<LruCache<u64, Arc<BookLines>>>,
    book_lines: usize,
    texts: Option<LruCache<u64, BookTexts>>,
    text_lines: usize,
    /// Host rows given since the last resolution, by line id, until their
    /// book is prepared.
    pending: HashMap<u64, HostRow>,
    /// Rows prepared alone for the search under way, by line id (None: the whole
    /// book's read prepares it).
    rows: HashMap<u64, Option<RowText>>,
    moved: Option<LruCache<u64, Arc<[(DocAddress, u32)]>>>,
    /// Otzaria-compat: the most recent filters' plans (`None`: backed off
    /// past the window budget), by view and filter.
    plans: Option<LruCache<PlanKey, CachedPlan>>,
    /// Otzaria-compat: the plan of unfiltered searches, by view.
    library: Option<(u64, Option<Arc<ScanPlan>>)>,
    /// Passes over the whole column made in this generation (tests).
    pub(crate) passes: u64,
    /// Books whose postings plans walked in this generation (tests).
    pub(crate) walks: u64,
    /// Times plans looked texts up in the set in this generation (tests).
    pub(crate) lookups: u64,
}

/// What a scan plan is of: a view of the set, and a filter.
#[derive(Clone, PartialEq, Eq, Hash)]
struct PlanKey {
    view: u64,
    filters: String,
}

type CachedPlan = Option<Arc<ScanPlan>>;

/// How a planned search scans and resolves (Otzaria's `ScanPlan`).
pub(crate) struct ScanPlan {
    /// The admitted books (None: every book).
    books: Option<BookSet>,
    /// Each text an admitted book holds that no live record places in it, by
    /// column value: the books it is in, by name, each with its first line.
    arrivals: PlanArrivals,
    /// The vectors of arrivals no admitted book's records reach, sorted.
    unreached: Vec<SlotRef>,
    /// The set generation the slots are of.
    set_generation: u64,
}

type PlanArrivals = HashMap<u64, Vec<(String, u32)>>;

impl ResolverCache {
    fn at(&mut self, generation: u64) -> &mut Self {
        if self.generation != generation {
            *self = Self {
                generation,
                ..Self::default()
            };
        }
        self
    }

    fn lines(&mut self) -> &mut LruCache<u64, Arc<BookLines>> {
        self.lines
            .get_or_insert_with(|| LruCache::new(NonZeroUsize::new(BOOK_CACHE).unwrap()))
    }

    fn keep_book(&mut self, id: u64, lines: Arc<BookLines>) {
        self.book_lines += lines.docs.len();
        if let Some((_, evicted)) = self.lines().push(id, lines) {
            self.book_lines -= evicted.docs.len();
        }
        while self.book_lines > BOOK_LINES && self.lines().len() > 1 {
            let Some((_, evicted)) = self.lines().pop_lru() else {
                break;
            };
            self.book_lines -= evicted.docs.len();
        }
    }

    fn texts(&mut self) -> &mut LruCache<u64, BookTexts> {
        self.texts
            .get_or_insert_with(|| LruCache::new(NonZeroUsize::new(TEXT_BOOKS).unwrap()))
    }

    fn keep_texts(&mut self, id: u64, texts: BookTexts) {
        self.text_lines += texts.len();
        if let Some((_, evicted)) = self.texts().push(id, texts) {
            self.text_lines -= evicted.len();
        }
        while self.text_lines > BOOK_LINES && self.texts().len() > 1 {
            let Some((_, evicted)) = self.texts().pop_lru() else {
                break;
            };
            self.text_lines -= evicted.len();
        }
    }

    fn moved(&mut self) -> &mut LruCache<u64, Arc<[(DocAddress, u32)]>> {
        self.moved
            .get_or_insert_with(|| LruCache::new(NonZeroUsize::new(MOVED_CACHE).unwrap()))
    }

    fn plans(&mut self) -> &mut LruCache<PlanKey, CachedPlan> {
        self.plans
            .get_or_insert_with(|| LruCache::new(NonZeroUsize::new(PLAN_CACHE).unwrap()))
    }

    /// The search is done: its rows prepared alone are let go. Not done by `resolve`: a hybrid
    /// step resolves twice, and what one took the other may need when the step is asked again.
    pub(crate) fn search_done(&mut self) {
        self.rows = HashMap::new();
    }

    /// Lets go of every plan (the view they were made with is let go).
    pub(crate) fn forget_plans(&mut self) {
        self.plans = None;
        self.library = None;
    }

    /// The library database changed (the host's call after a write): every
    /// text read from it is let go, as Otzaria's key caches are per state of
    /// the library database.
    pub(crate) fn library_changed(&mut self) {
        self.texts = None;
        self.text_lines = 0;
        self.pending.clear();
        self.rows.clear();
    }
}

/// Every live book of a generation: its runs of documents per segment.
struct Directory {
    books: HashMap<u64, Vec<(u32, u32, u32)>>,
}

/// One book's live lines in ordinal order (dense: ordinal = position), each
/// a (document, piece of the row) with its column value.
struct BookLines {
    id: u64,
    docs: Vec<DocAddress>,
    subs: Vec<u32>,
    line_ids: Vec<u64>,
    values: Vec<Option<u64>>,
    /// Each position's `line_hash` (0: none).
    hashes: Vec<u64>,
    /// Each position's `line_check` (None: not written).
    checks: Vec<Option<u32>>,
    /// Every row is known to hold one line: a position is its row's ordinal.
    single: bool,
    repeats: std::sync::OnceLock<HashMap<u64, Box<[u32]>>>,
    anchors: std::sync::OnceLock<Vec<(u64, u32)>>,
}

impl BookLines {
    fn position(&self, ordinal: u32) -> Option<usize> {
        ((ordinal as usize) < self.docs.len()).then_some(ordinal as usize)
    }

    fn by_distance(&self, centre: usize) -> impl Iterator<Item = usize> + '_ {
        let len = self.docs.len();
        (0..len.max(1)).flat_map(move |step| {
            let before = centre.checked_sub(step).filter(|_| step > 0);
            let after = Some(centre + step).filter(|&at| at < len);
            before.into_iter().chain(after)
        })
    }
}

/// The set's name of a host book (Otzaria's `filePath` of a library book).
pub fn book_name(id: u64) -> String {
    format!("id:{id}")
}

/// The host book a set name names.
pub fn book_id_of(name: &str) -> Option<u64> {
    name.strip_prefix("id:")?.parse().ok()
}

/// One value's places, each book's first lines before any book's second
/// (Otzaria's `FairPlaces`).
#[derive(Default)]
struct FairPlaces {
    books: Vec<Vec<(u64, (DocAddress, u32))>>,
    order: HashMap<u64, usize>,
}

impl FairPlaces {
    fn push(&mut self, book: u64, rank: u64, place: (DocAddress, u32)) {
        let at = match self.order.get(&book) {
            Some(&at) => at,
            None if self.books.len() >= MOVED_PLACES => return,
            None => {
                self.books.push(Vec::new());
                self.order.insert(book, self.books.len() - 1);
                self.books.len() - 1
            }
        };
        let places = &mut self.books[at];
        places.push((rank, place));
        if places.len() >= 2 * MAX_LINES_PER_HIT {
            Self::first_lines(places);
        }
    }

    fn first_lines(places: &mut Vec<(u64, (DocAddress, u32))>) {
        places.sort_unstable();
        places.truncate(MAX_LINES_PER_HIT);
    }

    fn into_places(self) -> Vec<(DocAddress, u32)> {
        let mut ranked = Vec::new();
        for (order, mut places) in self.books.into_iter().enumerate() {
            Self::first_lines(&mut places);
            ranked.extend(
                places
                    .into_iter()
                    .enumerate()
                    .map(|(rank, (_, place))| (rank, order, place)),
            );
        }
        ranked.sort_unstable_by_key(|&(rank, order, _)| (rank, order));
        ranked.truncate(MOVED_PLACES);
        ranked.into_iter().map(|(_, _, place)| place).collect()
    }
}

struct SegmentColumns {
    line_id: Column<u64>,
    book_id: Column<u64>,
    position: Column<u64>,
    chunk_key: Option<Column<u64>>,
    line_hash: Option<Column<u64>>,
    line_check: Option<Column<u64>>,
    text_hash: Option<Column<u64>>,
    window_keys: Option<Column<u64>>,
}

/// The resolver over one searcher of the index (Otzaria's `LiveResolver`).
pub(crate) struct LiveResolver<'a> {
    searcher: Searcher,
    chunker: Chunker,
    generation: u64,
    /// Whether the column keys this recipe; otherwise keys are recomputed.
    column: bool,
    /// Whether the index holds every line's windows past the first (`window_keys`, written
    /// with the column): a window hit's line is found without reading its text.
    windows: bool,
    /// Whether texts are read row by row (`row_texts`): every hit of a recipe the column does
    /// not key is checked by its text.
    by_row: bool,
    columns: Vec<SegmentColumns>,
    cache: &'a Mutex<ResolverCache>,
    /// Rows a text check needed and the cache did not hold.
    missing: Mutex<BTreeSet<u64>>,
    /// The Otzaria-compat option.
    compat: bool,
    /// Otzaria-compat: the view of the set plans are made with.
    view: Option<Arc<SetView>>,
    /// Otzaria-compat: the plan of each filter this search planned.
    plans: Vec<(String, Arc<ScanPlan>)>,
    /// Otzaria-compat: lines whose column held a hit's key and whose text did not.
    rejected: Mutex<HashSet<(DocAddress, u32)>>,
}

/// No book's line list stays in memory between searches (user's decision, 2026-12-09: no
/// heavy caches): when a search is done its books' line lists are let go (read from the index
/// again by the next search). Texts read from host rows are kept as before: only an index
/// without the `window_keys` column, or the Otzaria-compat checks, read any.
impl Drop for LiveResolver<'_> {
    fn drop(&mut self) {
        let mut guard = self.lock();
        let cache = guard.at(self.generation);
        cache.lines = None;
        cache.book_lines = 0;
    }
}

fn err(e: impl std::fmt::Display) -> seforim_vectors::Error {
    seforim_vectors::Error::Invalid(format!("live index: {e}"))
}

impl<'a> LiveResolver<'a> {
    /// A resolver for `chunking` (the query model's recipe) over `searcher`;
    /// `column_identity`: the recipe the index's column was written under.
    pub(crate) fn new(
        searcher: Searcher,
        fields: crate::engine::index::LineFields,
        chunking: ChunkerConfig,
        column_identity: Option<u64>,
        cache: &'a Mutex<ResolverCache>,
    ) -> seforim_vectors::Result<Self> {
        use std::hash::{Hash, Hasher};
        let production = ChunkerConfig::production();
        let mut geometry = chunking.clone();
        geometry.embedding_text_version = production.embedding_text_version;
        geometry.normalization_version = production.normalization_version;
        if geometry != production
            && geometry != production.anchor()
            && chunking != ChunkerConfig::daas_p256()
        {
            return Err(err(
                "the live resolver does not support this chunk geometry",
            ));
        }
        let column = column_identity == Some(production.identity())
            && chunking.anchor().identity() == production.anchor().identity();
        let chunker = Chunker::new(chunking.clone()).map_err(|e| err(e.0))?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for reader in searcher.segment_readers() {
            (reader.segment_id().uuid_string(), reader.num_deleted_docs()).hash(&mut hasher);
        }
        (chunking.identity(), column).hash(&mut hasher);
        let columns = searcher
            .segment_readers()
            .iter()
            .map(|reader| {
                let fast = reader.fast_fields();
                Ok(SegmentColumns {
                    line_id: crate::engine::index::fast_u64(reader, fields.line_id).map_err(err)?,
                    book_id: crate::engine::index::fast_u64(reader, fields.book_id).map_err(err)?,
                    position: crate::engine::index::fast_u64(reader, fields.position)
                        .map_err(err)?,
                    chunk_key: fast
                        .column_opt::<u64>(crate::semantic::CHUNK_KEY_FIELD)
                        .map_err(err)?,
                    line_hash: fast
                        .column_opt::<u64>(crate::semantic::LINE_HASH_FIELD)
                        .map_err(err)?,
                    line_check: fast
                        .column_opt::<u64>(crate::semantic::LINE_CHECK_FIELD)
                        .map_err(err)?,
                    text_hash: fast
                        .column_opt::<u64>(crate::semantic::TEXT_HASH_FIELD)
                        .map_err(err)?,
                    window_keys: fast
                        .column_opt::<u64>(crate::semantic::WINDOW_KEYS_FIELD)
                        .map_err(err)?,
                })
            })
            .collect::<seforim_vectors::Result<Vec<SegmentColumns>>>()?;
        // windows past the first from the index (written with the column): no text read
        // (a segment without the column holds no line with windows past the first)
        let windows = column
            && searcher
                .schema()
                .get_field(crate::semantic::WINDOW_KEYS_FIELD)
                .is_ok();
        // (under the production normalization `KeySpan` compares sections across reads)
        let by_row = !column && chunking.normalization_version != production.normalization_version;
        Ok(Self {
            windows,
            by_row,
            generation: hasher.finish(),
            searcher,
            chunker,
            column,
            columns,
            cache,
            missing: Default::default(),
            compat: false,
            view: None,
            plans: Vec::new(),
            rejected: Default::default(),
        })
    }

    /// The Otzaria-compat option on ([`crate::semantic::SemanticOptions::otzaria_compat`]),
    /// planning with `view`. User's note: this slows search down and solves
    /// staleness that belongs to the update logic, not the search engine.
    pub(crate) fn with_compat(mut self, view: Option<Arc<SetView>>) -> Self {
        self.compat = true;
        self.view = view;
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ResolverCache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The live books, built once per generation (one pass over `book_id`).
    fn directory(&self) -> Arc<Directory> {
        if let Some(d) = self.lock().at(self.generation).directory.clone() {
            return d;
        }
        let mut books: HashMap<u64, Vec<(u32, u32, u32)>> = HashMap::new();
        for (seg, reader) in self.searcher.segment_readers().iter().enumerate() {
            let column = &self.columns[seg].book_id;
            let mut run: Option<(u64, u32)> = None;
            for doc in 0..reader.max_doc() {
                let book = column.first(doc).unwrap_or(u64::MAX);
                match run {
                    Some((b, _)) if b == book => {}
                    Some((b, start)) => {
                        books.entry(b).or_default().push((seg as u32, start, doc));
                        run = Some((book, doc));
                    }
                    None => run = Some((book, doc)),
                }
            }
            if let Some((b, start)) = run {
                books
                    .entry(b)
                    .or_default()
                    .push((seg as u32, start, reader.max_doc()));
            }
        }
        let d = Arc::new(Directory { books });
        self.lock().at(self.generation).directory = Some(d.clone());
        d
    }

    /// Whether the index holds book `name`.
    pub(crate) fn holds_book(&self, name: &str) -> bool {
        book_id_of(name).is_some_and(|id| self.directory().books.contains_key(&id))
    }

    /// A book's live lines; None for a book the index does not hold.
    fn book(&self, name: &str) -> Option<Arc<BookLines>> {
        let id = book_id_of(name)?;
        if let Some(lines) = self.lock().at(self.generation).lines().get(&id) {
            return Some(lines.clone());
        }
        let directory = self.directory();
        let runs = directory.books.get(&id)?;
        let mut found: Vec<(u64, DocAddress)> = Vec::new();
        for &(seg, start, end) in runs {
            let reader = &self.searcher.segment_readers()[seg as usize];
            let position = &self.columns[seg as usize].position;
            for doc in start..end {
                if !reader.is_deleted(doc) {
                    found.push((position.first(doc).unwrap_or(0), DocAddress::new(seg, doc)));
                }
            }
        }
        if found.is_empty() {
            return None;
        }
        found.sort_unstable();
        let mut lines = BookLines {
            id,
            docs: Vec::with_capacity(found.len()),
            subs: Vec::new(),
            line_ids: Vec::new(),
            values: Vec::new(),
            hashes: Vec::new(),
            checks: Vec::new(),
            single: true,
            repeats: Default::default(),
            anchors: Default::default(),
        };
        for (_, address) in found {
            let columns = &self.columns[address.segment_ord as usize];
            let line_id = columns.line_id.first(address.doc_id).unwrap_or(0);
            let values: Vec<u64> = columns
                .chunk_key
                .as_ref()
                .map(|c| c.values_for_doc(address.doc_id).collect())
                .unwrap_or_default();
            let hashes: Vec<u64> = columns
                .line_hash
                .as_ref()
                .map(|c| c.values_for_doc(address.doc_id).collect())
                .unwrap_or_default();
            let checks: Vec<u64> = columns
                .line_check
                .as_ref()
                .map(|c| c.values_for_doc(address.doc_id).collect())
                .unwrap_or_default();
            let pieces = values.len().max(1);
            lines.single &= values.len() == 1;
            for sub in 0..pieces {
                lines.docs.push(address);
                lines.subs.push(sub as u32);
                lines.line_ids.push(line_id);
                lines.values.push(values.get(sub).copied());
                lines.hashes.push(hashes.get(sub).copied().unwrap_or(0));
                lines.checks.push(checks.get(sub).map(|&c| c as u32));
            }
        }
        let lines = Arc::new(lines);
        self.lock().at(self.generation).keep_book(id, lines.clone());
        Some(lines)
    }

    fn column_value(&self, book: &BookLines, position: usize) -> Option<u64> {
        if !self.column {
            return None;
        }
        book.values[position].filter(|&v| v != 0)
    }

    /// The texts of `book`'s positions `range` (text, section, check), read from the
    /// whole book, or row by row (`by_row`; sections then counted from the range's
    /// start); rows not here yet are recorded for the host and None returned.
    fn texts(
        &self,
        book: &BookLines,
        range: std::ops::Range<usize>,
    ) -> Option<Vec<(String, u64, u32)>> {
        if self.by_row && book.single {
            match self.row_texts(book, range.clone()) {
                RowTexts::Texts(texts) => return Some(texts),
                RowTexts::Missing => return None,
                RowTexts::WholeBook => {}
            }
        }
        let texts = self.book_texts(book)?;
        Some(
            range
                .map(|p| {
                    texts
                        .get(&(book.line_ids[p], book.subs[p]))
                        .cloned()
                        .unwrap_or_default()
                })
                .collect(),
        )
    }

    /// The texts of `range` from its own rows, each prepared alone. Every row of the book
    /// holds one line (`single`), so a row's position is its line in the book.
    fn row_texts(&self, book: &BookLines, range: std::ops::Range<usize>) -> RowTexts {
        let mut guard = self.lock();
        let cache = guard.at(self.generation);
        let mut missing = Vec::new();
        for p in range.clone() {
            let id = book.line_ids[p];
            if cache.rows.contains_key(&id) {
                continue;
            }
            let Some(row) = cache.pending.remove(&id) else {
                missing.push(id);
                continue;
            };
            let prepared = if p == 0 && row.raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
                None
            } else {
                seforim_vectors::chunker::book_lines_from(&[&row.raw], &row.notes, p as i64)
                    .into_iter()
                    .next()
                    .map(|l| (l.text, l.section > 0, l.check))
            };
            cache.rows.insert(id, prepared);
        }
        if !missing.is_empty() {
            drop(guard);
            self.missing
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(missing);
            return RowTexts::Missing;
        }
        let mut section = 0;
        let mut texts = Vec::with_capacity(range.len());
        for p in range {
            let Some((text, heading, check)) = &cache.rows[&book.line_ids[p]] else {
                return RowTexts::WholeBook;
            };
            section += u64::from(*heading);
            texts.push((text.clone(), section, *check));
        }
        RowTexts::Texts(texts)
    }

    /// The positions whose rows the key at `position` is computed from (`key_at`).
    fn key_rows(&self, book: &BookLines, position: usize) -> std::ops::Range<usize> {
        let reach = self.chunker.config().context_window_lines;
        position.saturating_sub(reach)..(position + reach + 1).min(book.docs.len())
    }

    /// `book`'s prepared lines: from the cache, or prepared from the host rows
    /// given for every row of the book (Otzaria's whole-book read).
    fn book_texts(&self, book: &BookLines) -> Option<BookTexts> {
        let mut ids: Vec<u64> = book.line_ids.clone();
        ids.dedup();
        let mut guard = self.lock();
        let cache = guard.at(self.generation);
        if let Some(texts) = cache.texts().get(&book.id) {
            return Some(texts.clone());
        }
        if !ids.iter().all(|id| cache.pending.contains_key(id)) {
            drop(guard);
            self.missing
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(ids);
            return None;
        }
        let rows: Vec<HostRow> = ids
            .iter()
            .map(|id| cache.pending.remove(id).expect("checked above"))
            .collect();
        let raw: Vec<&[u8]> = rows.iter().map(|r| r.raw.as_slice()).collect();
        let mut notes: Vec<seforim_vectors::chunker::BookNote> =
            rows.iter().flat_map(|r| r.notes.iter().cloned()).collect();
        // the notes query's order: `lineIndex`, then as given (`id`, `noteIndex`)
        notes.sort_by_key(|n| n.line_index);
        drop(guard);
        // prepared outside the cache's lock: books are read in parallel
        let texts: HashMap<(u64, u32), (String, u64, u32)> =
            seforim_vectors::chunker::book_lines(&raw, &notes)
                .into_iter()
                .map(|l| ((ids[l.row], l.sub as u32), (l.text, l.section, l.check)))
                .collect();
        let texts = Arc::new(texts);
        self.lock()
            .at(self.generation)
            .keep_texts(book.id, texts.clone());
        Some(texts)
    }

    /// The window-0 key of the line at `position`, recomputed from its text and
    /// its neighbours' within the recipe's context (`key_at`).
    fn key_at(&self, book: &BookLines, position: usize) -> Option<ChunkKey> {
        let rows = self.key_rows(book, position);
        let start = rows.start;
        let texts = self.texts(book, rows)?;
        let refs: Vec<LineRef<'_>> = texts
            .iter()
            .map(|(text, section, _)| LineRef {
                text,
                section: *section,
            })
            .collect();
        self.chunker
            .embedded_text(&refs, position - start)
            .map(|t| ChunkKey::of(&t))
    }

    /// Which window past the first of the line at `position` holds `key`
    /// (`window_of`); None when none does or its row is not here yet.
    fn window_of(&self, book: &BookLines, position: usize, key: ChunkKey) -> Option<u8> {
        // the column (pieces past 255 have none written: their text is read)
        if let (true, Ok(piece)) = (self.windows, u8::try_from(book.subs[position])) {
            let doc = book.docs[position];
            let column = self.columns[doc.segment_ord as usize].window_keys.as_ref()?;
            return column
                .values_for_doc(doc.doc_id)
                .find_map(|v| seforim_vectors::chunker::window_in_column(v, key, piece));
        }
        let texts = self.texts(book, position..position + 1)?;
        let refs = [LineRef {
            text: &texts[0].0,
            section: 0,
        }];
        self.chunker
            .window_keys(&refs, 0)
            .into_iter()
            .find(|&(w, k)| w > 0 && k.same_text(key))
            .map(|(w, _)| w)
    }

    /// Whether line `position` holds `key` as its first window.
    fn holds0(&self, book: &BookLines, position: usize, key: ChunkKey) -> bool {
        if self.column {
            self.column_value(book, position) == Some(key.column_value())
                && self.verified(book, position, key)
        } else {
            self.key_at(book, position)
                .is_some_and(|k| k.same_text(key))
        }
    }

    /// `record_at`: the window of line `position` that holds the record's key.
    fn record_at(
        &self,
        book: &BookLines,
        position: usize,
        key: ChunkKey,
        record: &RecordRef,
    ) -> Option<u8> {
        if record.window == ALIAS_WINDOW {
            let anchor = ChunkKey(record.anchor?);
            return self.holds0(book, position, anchor).then_some(ALIAS_WINDOW);
        }
        if record.window == 0 {
            return self.holds0(book, position, key).then_some(0);
        }
        self.window_of(book, position, key)
    }

    /// `anchor_candidates`: the positions whose column holds `value`, nearest
    /// `hint` first.
    fn anchor_candidates(&self, book: &BookLines, value: u64, hint: u32) -> Vec<usize> {
        let values = book.anchors.get_or_init(|| {
            let mut v: Vec<(u64, u32)> = (0..book.docs.len())
                .filter_map(|p| Some((self.column_value(book, p)?, p as u32)))
                .collect();
            v.sort_unstable();
            v
        });
        let start = values.partition_point(|&(held, _)| held < value);
        let mut out: Vec<usize> = values[start..]
            .iter()
            .take_while(|&&(held, _)| held == value)
            .map(|&(_, p)| p as usize)
            .collect();
        out.sort_unstable_by_key(|&p| ((p as u32).abs_diff(hint), p));
        out
    }

    /// `search_record`: up to `limit` lines of `book` not `taken` holding the
    /// record's key, nearest its hint first, with their window.
    fn search_record(
        &self,
        book: &BookLines,
        key: ChunkKey,
        record: &RecordRef,
        limit: usize,
        taken: &HashSet<(DocAddress, u32)>,
    ) -> Vec<(usize, u8)> {
        if record.window == ALIAS_WINDOW {
            let Some(anchor) = record.anchor else {
                return Vec::new();
            };
            let line = RecordRef {
                window: 0,
                anchor: Some(anchor),
                ..record.clone()
            };
            return self
                .search_record(book, ChunkKey(anchor), &line, limit, taken)
                .into_iter()
                .map(|(p, _)| (p, ALIAS_WINDOW))
                .collect();
        }
        let place = |p: usize| (book.docs[p], book.subs[p]);
        if record.window == 0 && self.column {
            return self
                .anchor_candidates(book, key.column_value(), record.hint)
                .into_iter()
                .filter(|&p| !taken.contains(&place(p)) && self.verified(book, p, key))
                .take(limit)
                .map(|p| (p, 0))
                .collect();
        }
        if let Some(anchor) = record.anchor.filter(|_| record.window > 0 && self.column) {
            let mut candidates =
                self.anchor_candidates(book, ChunkKey(anchor).column_value(), record.hint);
            if let Some(p) = book.position(record.hint) {
                if !candidates.contains(&p) {
                    candidates.push(p);
                }
            }
            candidates.sort_unstable_by_key(|&p| ((p as u32).abs_diff(record.hint), p));
            let found: Vec<(usize, u8)> = candidates
                .into_iter()
                .filter(|&p| !taken.contains(&place(p)))
                .filter_map(|p| self.record_at(book, p, key, record).map(|w| (p, w)))
                .take(limit)
                .collect();
            if !found.is_empty() {
                return found;
            }
        }
        self.search_book(book, key, record.window, record.hint, limit, taken)
    }

    /// `search_book`: by column over the whole book, or within the reach
    /// from the text (a window, or no column).
    fn search_book(
        &self,
        book: &BookLines,
        key: ChunkKey,
        window: u8,
        hint: u32,
        limit: usize,
        taken: &HashSet<(DocAddress, u32)>,
    ) -> Vec<(usize, u8)> {
        let centre = (hint as usize).min(book.docs.len() - 1);
        let place = |p: usize| (book.docs[p], book.subs[p]);
        if window > 0 {
            let near: Vec<usize> = book
                .by_distance(centre)
                .take(2 * RECOMPUTE_REACH + 1)
                .filter(|&p| !taken.contains(&place(p)))
                .collect();
            // ask for the whole reach at once: one round to the host (none with the window column)
            if !self.windows {
                let _ = self.texts(
                book,
                    near.iter().copied().min().unwrap_or(0)
                        ..near.iter().copied().max().map_or(0, |m| m + 1),
                );
            }
            return near
                .into_iter()
                .filter_map(|p| self.window_of(book, p, key).map(|w| (p, w)))
                .take(limit)
                .collect();
        }
        if self.column {
            let wanted = key.column_value();
            return book
                .by_distance(centre)
                .filter(|&p| {
                    !taken.contains(&place(p))
                        && self.column_value(book, p) == Some(wanted)
                        && self.verified(book, p, key)
                })
                .take(limit)
                .map(|p| (p, 0))
                .collect();
        }
        let start = centre.saturating_sub(RECOMPUTE_REACH);
        let end = (centre + RECOMPUTE_REACH + 1).min(book.docs.len());
        let reach = self.chunker.config().context_window_lines;
        let _ = self.texts(
            book,
            start.saturating_sub(reach)..(end + reach).min(book.docs.len()),
        );
        let mut found: Vec<(usize, u8)> = (start..end)
            .filter(|&p| {
                !taken.contains(&place(p)) && self.key_at(book, p).is_some_and(|k| k.same_text(key))
            })
            .map(|p| (p, 0))
            .collect();
        found.sort_by_key(|&(p, _)| (p.abs_diff(centre), p));
        found.truncate(limit);
        found
    }

    /// `repeats`: every column value more than one line of the book holds.
    fn repeats<'b>(&self, book: &'b BookLines) -> &'b HashMap<u64, Box<[u32]>> {
        book.repeats.get_or_init(|| {
            let mut values: Vec<(u64, u32)> = (0..book.docs.len())
                .filter_map(|p| Some((self.repeat_value(book, p)?, p as u32)))
                .collect();
            values.sort_unstable();
            values
                .chunk_by(|a, b| a.0 == b.0)
                .filter(|run| run.len() > 1)
                .map(|run| (run[0].0, run.iter().map(|&(_, p)| p).collect()))
                .collect()
        })
    }

    /// `repeats_of` (with the column): the other lines of `book` holding the
    /// key as `position` does; a window's are held to its windows within
    /// `budget` (`window_repeats`).
    /// The second list: candidates put off (`put_off_repeats`, Otzaria-compat).
    #[allow(clippy::too_many_arguments)]
    fn repeats_of(
        &self,
        book: &BookLines,
        position: usize,
        key: ChunkKey,
        window: u8,
        limit: usize,
        taken: &HashSet<(DocAddress, u32)>,
        budget: &mut usize,
    ) -> (Vec<usize>, Vec<usize>) {
        let Some(value) = self.repeat_value(book, position) else {
            return (Vec::new(), Vec::new());
        };
        let Some(positions) = self.repeats(book).get(&value) else {
            return (Vec::new(), Vec::new());
        };
        if window == 0 && !self.column {
            return self.repeats_by_line_hash(book, position, positions, key, limit, taken, budget);
        }
        let others = positions
            .iter()
            .map(|&p| p as usize)
            .filter(|&p| p != position && !taken.contains(&(book.docs[p], book.subs[p])));
        if window == 0 {
            return (
                others
                    .filter(|&p| self.verified(book, p, key))
                    .take(limit)
                    .collect(),
                Vec::new(),
            );
        }
        let mut found = Vec::new();
        for other in others {
            if found.len() == limit || *budget == 0 {
                break;
            }
            if self.window_of(book, other, key).is_some() {
                found.push(other);
            } else {
                *budget -= 1;
            }
        }
        (found, Vec::new())
    }

    /// `prefetch`: the books the hits name, read in parallel; the rows the
    /// text checks will need asked for together.
    fn prefetch(
        &self,
        hits: &[VectorHit],
        admitted: &dyn Fn(&str) -> bool,
    ) -> HashMap<String, Arc<BookLines>> {
        let mut names: Vec<&str> = hits
            .iter()
            .flat_map(|h| h.records.iter().map(|r| r.book.as_str()))
            .filter(|n| admitted(n))
            .collect();
        names.sort_unstable();
        names.dedup();
        let books: HashMap<String, Arc<BookLines>> = names
            .into_par_iter()
            .filter_map(|n| Some((n.to_string(), self.book(n)?)))
            .collect();
        if self.compat {
            // Otzaria-compat reads every hit's line (re-check, stale check): one round
            for book in books.values().filter(|b| !(self.by_row && b.single)) {
                let _ = self.book_texts(book);
            }
        }
        for hit in hits {
            for record in &hit.records {
                let Some(book) = books.get(&record.book) else {
                    continue;
                };
                let Some(p) = book.position(record.hint) else {
                    continue;
                };
                if self.by_row && book.single {
                    // the line at the hint alone: most are there
                    let past_first = record.window > 0 && record.window != ALIAS_WINDOW;
                    let rows = if past_first {
                        p..p + 1
                    } else {
                        self.key_rows(book, p)
                    };
                    let _ = self.texts(book, rows);
                } else if record.window > 0 && record.window != ALIAS_WINDOW && !self.windows {
                    let start = p.saturating_sub(RECOMPUTE_REACH);
                    let _ = self.texts(book, start..(p + RECOMPUTE_REACH + 1).min(book.docs.len()));
                } else if !self.column {
                    let reach = RECOMPUTE_REACH + self.chunker.config().context_window_lines;
                    let _ = self.texts(
                        book,
                        p.saturating_sub(reach)..(p + reach + 1).min(book.docs.len()),
                    );
                }
            }
        }
        books
    }

    /// `find_everywhere`: one pass over every column for `wanted`.
    fn find_everywhere(
        &self,
        wanted: &HashSet<u64>,
        cancel: Option<&AtomicBool>,
    ) -> seforim_vectors::Result<HashMap<u64, Vec<(DocAddress, u32)>>> {
        let mut found: HashMap<u64, FairPlaces> = HashMap::new();
        for (seg, reader) in self.searcher.segment_readers().iter().enumerate() {
            let columns = &self.columns[seg];
            let Some(column) = &columns.chunk_key else {
                continue;
            };
            for (checked, doc) in reader.doc_ids_alive().enumerate() {
                if checked % 65_536 == 0
                    && cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
                {
                    return Err(seforim_vectors::Error::Cancelled);
                }
                for (sub, value) in column.values_for_doc(doc).enumerate() {
                    if value == 0 || !wanted.contains(&value) {
                        continue;
                    }
                    let book = columns.book_id.first(doc).unwrap_or(u64::MAX);
                    let rank =
                        (columns.position.first(doc).unwrap_or(0) << 8) | sub.min(255) as u64;
                    found.entry(value).or_default().push(
                        book,
                        rank,
                        (DocAddress::new(seg as u32, doc), sub as u32),
                    );
                }
            }
        }
        Ok(found
            .into_iter()
            .map(|(v, p)| (v, p.into_places()))
            .collect())
    }

    /// `locate`: the book of a place and its position there.
    fn locate(&self, place: (DocAddress, u32)) -> Option<(Arc<BookLines>, usize)> {
        let book = self.columns[place.0.segment_ord as usize]
            .book_id
            .first(place.0.doc_id)?;
        let book = self.book(&book_name(book))?;
        let p = book
            .docs
            .iter()
            .zip(&book.subs)
            .position(|(d, s)| *d == place.0 && *s == place.1)?;
        Some((book, p))
    }

    /// The rows the last resolution lacked.
    fn take_missing(&self) -> Vec<u64> {
        std::mem::take(&mut *self.missing.lock().unwrap_or_else(PoisonError::into_inner))
            .into_iter()
            .collect()
    }
}

/// A line found for hit `hit`.
struct Found {
    hit: usize,
    line_id: u64,
    book_id: u64,
    window: u8,
    book: Arc<BookLines>,
    position: usize,
}

impl CandidateResolver for LiveResolver<'_> {
    fn admissible_books(&self, ids: &[u64]) -> BookSet {
        // a planned search scans the books its plan admitted
        if let Some(books) = self
            .plan_for(Some(ids))
            .and_then(|plan| plan.books.as_ref())
        {
            return books.clone();
        }
        ids.iter().map(|&id| book_name(id)).collect()
    }

    /// `unreached` (semantic_resolver.rs:2790): the plan's unreached vectors
    /// when the scanned set is the generation the plan was made for.
    fn unreached(
        &self,
        books: &BookSet,
        set_generation: u64,
        _cancel: Option<&AtomicBool>,
    ) -> seforim_vectors::Result<Vec<SlotRef>> {
        let ids = ids_of(books);
        Ok(match self.plan_for(Some(&ids)) {
            Some(plan) if plan.set_generation == set_generation => plan.unreached.clone(),
            _ => Vec::new(),
        })
    }

    /// `resolve` (semantic_resolver.rs:2802), step for step.
    fn resolve(
        &self,
        hits: &[VectorHit],
        books: Option<&BookSet>,
        options: &LineSearch,
        cancel: Option<&AtomicBool>,
    ) -> seforim_vectors::Result<Resolution> {
        let cancelled = || cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed));
        let admitted = |name: &str| books.is_none_or(|b| b.contains(name));
        let loaded = self.prefetch(hits, &admitted);
        if self.by_row {
            // the lines at the hints first: without them every hit would look moved, and ask
            // for its whole reach
            let missing = self.take_missing();
            if !missing.is_empty() {
                return Ok(Resolution::NeedRows(missing));
            }
        }
        let book = |name: &str| loaded.get(name).cloned().or_else(|| self.book(name));
        let filter_ids: Option<Vec<u64>> = books.map(ids_of);
        let plan = self.plan_for(filter_ids.as_deref());
        let mut lines: Vec<Found> = Vec::new();
        let mut taken: HashSet<(DocAddress, u32)> = HashSet::new();
        let mut unresolved: Vec<usize> = Vec::new();
        let mut moved_windows: Vec<usize> = Vec::new();
        let mut unresolved_records = 0u64;
        for (hit_index, hit) in hits.iter().enumerate() {
            if cancelled() {
                return Err(seforim_vectors::Error::Cancelled);
            }
            taken.clear();
            let key = ChunkKey(hit.key);
            let mut emitted = 0usize;
            let mut found: Vec<(Arc<BookLines>, usize, u8)> = Vec::new();
            let mut missed: Vec<(Arc<BookLines>, &RecordRef)> = Vec::new();
            let push = |lines: &mut Vec<Found>, book: &Arc<BookLines>, p: usize, window: u8| {
                lines.push(Found {
                    hit: hit_index,
                    line_id: book.line_ids[p],
                    book_id: book.id,
                    window,
                    book: book.clone(),
                    position: p,
                });
            };
            // one line for each record: at its hint, or the nearest of its book
            for record in &hit.records {
                if emitted == MAX_LINES_PER_HIT {
                    break;
                }
                if !admitted(&record.book) {
                    continue;
                }
                let Some(b) = book(&record.book) else {
                    continue;
                };
                let at = b
                    .position(record.hint)
                    .and_then(|p| self.record_at(&b, p, key, record).map(|w| (p, w)));
                let Some((p, window)) = at else {
                    missed.push((b, record));
                    continue;
                };
                if !taken.insert((b.docs[p], b.subs[p])) {
                    continue;
                }
                push(&mut lines, &b, p, window);
                emitted += 1;
                found.push((b, p, window));
            }
            let mut searched: HashSet<u64> = HashSet::new();
            for (b, record) in &missed {
                if emitted == MAX_LINES_PER_HIT {
                    break;
                }
                if self.column && record.window == 0 && !searched.insert(b.id) {
                    continue;
                }
                if let Some(&(p, window)) = self.search_record(b, key, record, 1, &taken).first() {
                    taken.insert((b.docs[p], b.subs[p]));
                    push(&mut lines, b, p, window);
                    emitted += 1;
                    found.push((b.clone(), p, window));
                }
            }
            // Otzaria-compat: under a plan, the admitted books the text arrived in since the
            // set was built: the first line of each that holds it, looked for first where the
            // plan found it
            if let Some(arrived) = plan.and_then(|plan| plan.arrivals.get(&key.column_value())) {
                for (name, ordinal) in arrived {
                    if emitted == MAX_LINES_PER_HIT {
                        break;
                    }
                    let Some(b) = book(name) else { continue };
                    let mut place = self.at_hint(&b, key, 0, *ordinal);
                    if place.is_none() {
                        place = self.at_hint(&b, key, 1, *ordinal);
                    }
                    // a short line arrived through its alias: that alias first
                    let held = b.position(*ordinal).and_then(|p| self.column_value(&b, p));
                    let (aliases, others): (Vec<&RecordRef>, Vec<&RecordRef>) =
                        hit.records.iter().partition(|r| {
                            r.window == ALIAS_WINDOW
                                && r.anchor
                                    .is_some_and(|a| Some(ChunkKey(a).column_value()) == held)
                        });
                    for record in aliases.into_iter().chain(others) {
                        if place.is_some() {
                            break;
                        }
                        let arrived_record = RecordRef {
                            hint: *ordinal,
                            ..record.clone()
                        };
                        if let Some(&f) = self
                            .search_record(&b, key, &arrived_record, 1, &taken)
                            .first()
                        {
                            place = Some(f);
                            break;
                        }
                    }
                    if let Some((p, window)) = place {
                        if !taken.insert((b.docs[p], b.subs[p])) {
                            continue;
                        }
                        push(&mut lines, &b, p, window);
                        emitted += 1;
                        found.push((b, p, window));
                    }
                }
            }
            // each book's other lines of the text, in the order its first was found; the
            // candidates a book put off come after every book's others (Otzaria-compat)
            let mut budget = MAX_FAILED_REPEATS;
            let mut room = MAX_LINES_PER_HIT - emitted;
            let mut repeats: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
            for (b, p, window) in &found {
                if room == 0 {
                    break;
                }
                let (held, later): (Vec<usize>, Vec<usize>) = if *window == ALIAS_WINDOW {
                    let held = match self.column_value(b, *p) {
                        Some(anchor) => self
                            .anchor_candidates(b, anchor, *p as u32)
                            .into_iter()
                            .filter(|&o| !taken.contains(&(b.docs[o], b.subs[o])))
                            .take(room)
                            .collect(),
                        None => Vec::new(),
                    };
                    (held, Vec::new())
                } else {
                    self.repeats_of(b, *p, key, *window, room, &taken, &mut budget)
                };
                taken.extend(held.iter().map(|&o| (b.docs[o], b.subs[o])));
                room -= held.len();
                repeats.push((held, later));
            }
            for ((b, _, _), (held, later)) in found.iter().zip(&mut repeats) {
                if room == 0 {
                    break;
                }
                let more = self.put_off_repeats(b, later, key, room, &taken, &mut budget);
                taken.extend(more.iter().map(|&o| (b.docs[o], b.subs[o])));
                room -= more.len();
                held.extend(more);
            }
            for ((b, _, window), (mut held, _)) in found.iter().zip(repeats) {
                held.sort_unstable();
                for other in held {
                    let w = match *window {
                        0 => 0,
                        ALIAS_WINDOW => ALIAS_WINDOW,
                        _ => self.window_of(b, other, key).unwrap_or(*window),
                    };
                    push(&mut lines, b, other, w);
                    emitted += 1;
                }
            }
            if emitted == 0 {
                unresolved_records +=
                    hit.records.iter().filter(|r| admitted(&r.book)).count() as u64;
                // Otzaria-compat: no column holds a key past a line's first window; its
                // parent's line is looked for (`moved_places`)
                if self.compat
                    && hit
                        .records
                        .iter()
                        .any(|r| r.window > 0 && r.window != ALIAS_WINDOW && r.anchor.is_some())
                {
                    moved_windows.push(hit_index);
                }
                if hit.records.iter().any(|r| r.window == 0) {
                    unresolved.push(hit_index);
                }
            }
        }
        let missing = self.take_missing();
        if !missing.is_empty() {
            return Ok(Resolution::NeedRows(missing));
        }
        // the text moved to another book: one pass over the whole column (a filtered plan
        // needs none: every admitted book a text is in records it or has it among its arrivals)
        let filtered_plan = plan.is_some_and(|plan| plan.books.is_some());
        if self.column && !filtered_plan && !unresolved.is_empty() {
            let mut places: HashMap<u64, Arc<[(DocAddress, u32)]>> = HashMap::new();
            let wanted: HashSet<u64> = unresolved
                .iter()
                .map(|&h| ChunkKey(hits[h].key).column_value())
                .filter(|&v| v != 0)
                .collect();
            places.extend(self.moved_places(&wanted, cancel)?);
            for &h in &unresolved {
                taken.clear();
                let key = ChunkKey(hits[h].key);
                let Some(at) = places.get(&key.column_value()) else {
                    continue;
                };
                let mut emitted = 0usize;
                let mut seen_books: HashSet<u64> = HashSet::new();
                let mut others: Vec<(Arc<BookLines>, usize)> = Vec::new();
                for &place in at.iter() {
                    if emitted == MAX_LINES_PER_HIT {
                        break;
                    }
                    if taken.contains(&place) {
                        continue;
                    }
                    let Some((b, p)) = self.locate(place) else {
                        continue;
                    };
                    if !admitted(&book_name(b.id)) {
                        continue;
                    }
                    if seen_books.contains(&b.id) {
                        others.push((b, p));
                        continue;
                    }
                    if self.verified(&b, p, key) {
                        taken.insert(place);
                        lines.push(Found {
                            hit: h,
                            line_id: b.line_ids[p],
                            book_id: b.id,
                            window: 0,
                            book: b.clone(),
                            position: p,
                        });
                        emitted += 1;
                        seen_books.insert(b.id);
                    }
                }
                if self.compat {
                    // Otzaria orders them by book name
                    others.sort_by_key(|(b, p)| (book_name(b.id), *p));
                } else {
                    others.sort_by_key(|(b, p)| (b.id, *p));
                }
                for (b, p) in others {
                    if emitted == MAX_LINES_PER_HIT {
                        break;
                    }
                    let place = (b.docs[p], b.subs[p]);
                    if !taken.contains(&place) && self.verified(&b, p, key) {
                        taken.insert(place);
                        lines.push(Found {
                            hit: h,
                            line_id: b.line_ids[p],
                            book_id: b.id,
                            window: 0,
                            book: b.clone(),
                            position: p,
                        });
                        emitted += 1;
                    }
                }
            }
        }
        // Otzaria-compat: a window whose parent line moved to another book
        if self.column && !moved_windows.is_empty() {
            let values: HashSet<u64> = moved_windows
                .iter()
                .flat_map(|&h| hits[h].records.iter())
                .filter(|r| r.window > 0 && r.window != ALIAS_WINDOW)
                .filter_map(|r| r.anchor.map(|a| ChunkKey(a).column_value()))
                .collect();
            let places = self.moved_places(&values, cancel)?;
            for h in moved_windows {
                taken.clear();
                let hit = &hits[h];
                let key = ChunkKey(hit.key);
                let mut emitted = 0;
                for record in hit
                    .records
                    .iter()
                    .filter(|r| r.window > 0 && r.window != ALIAS_WINDOW)
                {
                    let Some(anchor) = record.anchor else {
                        continue;
                    };
                    let Some(at) = places.get(&ChunkKey(anchor).column_value()) else {
                        continue;
                    };
                    for &place in at.iter() {
                        if cancelled() {
                            return Err(seforim_vectors::Error::Cancelled);
                        }
                        if emitted == MAX_LINES_PER_HIT {
                            break;
                        }
                        if taken.contains(&place) {
                            continue;
                        }
                        let Some((b, p)) = self.locate(place) else {
                            continue;
                        };
                        if !admitted(&book_name(b.id)) {
                            continue;
                        }
                        if let Some(window) = self.record_at(&b, p, key, record) {
                            taken.insert(place);
                            lines.push(Found {
                                hit: h,
                                line_id: b.line_ids[p],
                                book_id: b.id,
                                window,
                                book: b.clone(),
                                position: p,
                            });
                            emitted += 1;
                        }
                    }
                }
            }
        }
        // occurrence penalties decide which hit is best for a line
        let score = |f: &Found| {
            let hit = &hits[f.hit];
            hit.score + hit.applied_penalty
                - match f.window {
                    0 => 0.0,
                    ALIAS_WINDOW => options.alias_penalty,
                    _ => hit.window_penalty,
                }
        };
        lines.sort_by(|a, b| score(b).total_cmp(&score(a)));
        let mut seen = HashSet::new();
        lines.retain(|f| seen.insert(f.line_id));
        // Otzaria-compat: a line whose current text is not the one it was indexed from is
        // marked stale and counted (Otzaria's hydration `TextStatus::Stale`: lineCheck, then
        // lineHash); it stays in the results
        let stale: Vec<bool> = lines
            .iter()
            .map(|f| self.compat && self.is_stale(&f.book, f.position) == Some(true))
            .collect();
        let missing = self.take_missing();
        if !missing.is_empty() {
            return Ok(Resolution::NeedRows(missing));
        }
        let out = lines
            .iter()
            .zip(&stale)
            .map(|(f, &stale)| LineHit {
                line_id: f.line_id,
                book_id: f.book_id,
                score: score(f),
                chunk: chunk_of_window(f.window),
                stale,
                hit: f.hit as u32,
            })
            .collect();
        let stale = stale.iter().filter(|&&s| s).count() as u64;
        let unverified = self
            .rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len() as u64;
        Ok(Resolution::Lines {
            lines: out,
            unresolved: unresolved_records,
            unverified,
            stale,
        })
    }
}

/// The host book ids of set book names.
fn ids_of(books: &BookSet) -> Vec<u64> {
    let mut ids: Vec<u64> = books.iter().filter_map(|n| book_id_of(n)).collect();
    ids.sort_unstable();
    ids
}

impl ResolverCache {
    /// Keeps host rows for the generation `generation` until their book is
    /// prepared (the next resolution).
    pub(crate) fn add_rows(&mut self, generation: u64, rows: Vec<HostRow>) {
        let cache = self.at(generation);
        // bounded: rows no book took are let go before they pile up
        if cache.pending.len() + cache.rows.len() + rows.len() > PENDING_ROWS {
            cache.pending.clear();
            cache.rows.clear();
        }
        for row in rows {
            cache.pending.insert(row.line_id, row);
        }
    }
}

/// The Otzaria-compat option's steps (semantic_resolver.rs 7.2.0). None of
/// them runs with the option off. User's note (2026-11-23): they slow search
/// down and solve staleness that belongs to the update logic, not the search
/// engine.
impl LiveResolver<'_> {
    /// `verified` (:879): whether line `position`, whose column holds `key`'s
    /// value, holds `key` itself, recomputed from its current text; checked
    /// once per line and search, and remembered when it does not. Off: true.
    fn verified(&self, book: &BookLines, position: usize, key: ChunkKey) -> bool {
        if !self.compat {
            return true;
        }
        let place = (book.docs[position], book.subs[position]);
        if self
            .rejected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&place)
        {
            return false;
        }
        match self.key_at(book, position) {
            Some(held) if held.same_text(key) => true,
            Some(_) => {
                self.rejected
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(place);
                false
            }
            // not read yet: asked of the host, resolved again
            None => false,
        }
    }

    /// `repeat_value` (:1099): the column's value; without the column (compat)
    /// the line's `line_hash`; None for 0.
    fn repeat_value(&self, book: &BookLines, position: usize) -> Option<u64> {
        if self.column {
            return self.column_value(book, position);
        }
        if !self.compat {
            return None;
        }
        Some(book.hashes[position]).filter(|&h| h != 0)
    }

    /// `repeats_of` without the column (:1141): the line-hash candidates, each
    /// held to the key recomputed from its text within the failure budget,
    /// pruned by the key's span (`KeySpan`): a candidate whose window cannot
    /// hold the key is skipped, one that does not lead with it is put off.
    #[allow(clippy::too_many_arguments)]
    fn repeats_by_line_hash(
        &self,
        book: &BookLines,
        position: usize,
        positions: &[u32],
        key: ChunkKey,
        limit: usize,
        taken: &HashSet<(DocAddress, u32)>,
        budget: &mut usize,
    ) -> (Vec<usize>, Vec<usize>) {
        let mut span: Option<KeySpan> = None;
        let mut found = Vec::new();
        let mut later = Vec::new();
        if self.by_row && book.single {
            // the rows of every candidate the budget can reach, in one round
            for &other in positions.iter().take(limit + *budget + 1) {
                let _ = self.texts(book, self.key_rows(book, other as usize));
            }
        }
        for &other in positions {
            if found.len() == limit {
                break;
            }
            let other = other as usize;
            if other == position || taken.contains(&(book.docs[other], book.subs[other])) {
                continue;
            }
            if let Some(span) = span.as_ref().filter(|s| **s != KeySpan::ANY) {
                if let Some(window) = self.window_hashes(book, other) {
                    if !span.admits(&window) {
                        continue;
                    }
                    if !span.leads(&window) {
                        later.push(other);
                        continue;
                    }
                }
            }
            match self.holds_within(book, other, key, budget) {
                Some(true) => found.push(other),
                Some(false) if span.is_none() => span = Some(self.key_span(book, position)),
                Some(false) => {}
                None => break,
            }
        }
        (found, later)
    }

    /// `put_off_repeats` (:1241).
    fn put_off_repeats(
        &self,
        book: &BookLines,
        later: &[usize],
        key: ChunkKey,
        limit: usize,
        taken: &HashSet<(DocAddress, u32)>,
        budget: &mut usize,
    ) -> Vec<usize> {
        let mut found = Vec::new();
        for &other in later {
            if found.len() == limit {
                break;
            }
            if taken.contains(&(book.docs[other], book.subs[other])) {
                continue;
            }
            match self.holds_within(book, other, key, budget) {
                Some(true) => found.push(other),
                Some(false) => {}
                None => break,
            }
        }
        found
    }

    /// `holds_within` (:1269): None once the budget is spent.
    fn holds_within(
        &self,
        book: &BookLines,
        other: usize,
        key: ChunkKey,
        budget: &mut usize,
    ) -> Option<bool> {
        if *budget == 0 {
            return None;
        }
        let holds = self.key_at(book, other).is_some_and(|k| k.same_text(key));
        if !holds {
            *budget -= 1;
        }
        Some(holds)
    }

    /// The section of a position, from its book's text (None: not read yet).
    fn section_of(&self, book: &BookLines, position: usize) -> Option<u64> {
        self.texts(book, position..position + 1).map(|t| t[0].1)
    }

    /// `key_span` (:1313): what a short line's key says of the lines that can hold it.
    fn key_span(&self, book: &BookLines, position: usize) -> KeySpan {
        let production = ChunkerConfig::production();
        if self.chunker.config().normalization_version != production.normalization_version {
            return KeySpan::ANY;
        }
        let Some(own) = self.texts(book, position..position + 1) else {
            return KeySpan::ANY;
        };
        if own[0].0.trim().chars().count() >= production.min_meaningful_chars {
            return KeySpan::ANY;
        }
        let own_hash = book.hashes[position];
        let Some(window) =
            context_window(book.docs.len(), position, |at| self.section_of(book, at))
        else {
            return KeySpan::ANY;
        };
        let Some(texts) = self.texts(book, *window.start()..*window.end() + 1) else {
            return KeySpan::ANY;
        };
        let texts: Vec<&str> = texts.iter().map(|t| t.0.as_str()).collect();
        KeySpan::joined(&texts, own_hash)
    }

    /// `window_hashes` (:1369): the line hashes of a position's context window.
    fn window_hashes(&self, book: &BookLines, position: usize) -> Option<Vec<u64>> {
        Some(
            context_window(book.docs.len(), position, |at| self.section_of(book, at))?
                .map(|at| book.hashes[at])
                .collect(),
        )
    }

    /// `at_hint` (:1711): the line at `hint` when it holds `key` (window 0:
    /// by the column held to the text; past it: whichever window holds it).
    fn at_hint(
        &self,
        book: &BookLines,
        key: ChunkKey,
        window: u8,
        hint: u32,
    ) -> Option<(usize, u8)> {
        let position = book.position(hint)?;
        if window > 0 {
            return self.window_of(book, position, key).map(|w| (position, w));
        }
        self.holds0(book, position, key).then_some((position, 0))
    }

    /// `moved_places` (:1874): where one pass over the whole column found each
    /// value, kept for the generation (MOVED_CACHE values).
    fn moved_places(
        &self,
        values: &HashSet<u64>,
        cancel: Option<&AtomicBool>,
    ) -> seforim_vectors::Result<HashMap<u64, Arc<[(DocAddress, u32)]>>> {
        let mut found = HashMap::new();
        let mut wanted = HashSet::new();
        {
            let mut cache = self.lock();
            let moved = cache.at(self.generation).moved();
            for &value in values {
                match moved.get(&value) {
                    Some(places) => {
                        found.insert(value, places.clone());
                    }
                    None => {
                        wanted.insert(value);
                    }
                }
            }
        }
        if !wanted.is_empty() {
            let mut passed = self.find_everywhere(&wanted, cancel)?;
            let mut cache = self.lock();
            let cache = cache.at(self.generation);
            cache.passes += 1;
            for value in wanted {
                let places: Arc<[(DocAddress, u32)]> =
                    passed.remove(&value).unwrap_or_default().into();
                cache.moved().put(value, places.clone());
                found.insert(value, places);
            }
        }
        Ok(found)
    }

    /// Otzaria's hydration status (`HitText::from_library_row`): stale when the
    /// line's `line_check` is not the check of its current text, or its
    /// `line_hash` (when not 0) is not the hash of it. None: not read yet.
    fn is_stale(&self, book: &BookLines, position: usize) -> Option<bool> {
        // no line_check written (an index without book rows): Otzaria stores such a
        // line's text in the index and reads it as Ok
        let Some(check) = book.checks[position] else {
            return Some(false);
        };
        let texts = self.texts(book, position..position + 1)?;
        let (text, _, current) = &texts[0];
        let hash = book.hashes[position];
        Some(
            check != *current
                || (hash != 0 && seforim_vectors::chunker::line_dedup_hash(text) != hash),
        )
    }

    /// The plan made for `filter` (None: unfiltered) by this search.
    fn plan_for(&self, filter: Option<&[u64]>) -> Option<&ScanPlan> {
        let key = plan_key(filter);
        self.plans
            .iter()
            .find(|(kept, _)| *kept == key)
            .map(|(_, plan)| plan.as_ref())
    }

    fn keep_plan(&mut self, key: String, plan: Option<Arc<ScanPlan>>) {
        self.plans.retain(|(kept, _)| *kept != key);
        if let Some(plan) = plan {
            self.plans.push((key, plan));
        }
    }

    /// `plan` (:2048): plan this search's scan for `filter` (host book ids) or,
    /// with none, for every book (`plan_library`). Nothing without the column
    /// or the option. Kept per index generation, view and filter. Some: the
    /// host rows a changed book's windows need first (plan again).
    pub(crate) fn plan(
        &mut self,
        filter: Option<&[u64]>,
        cancel: Option<&AtomicBool>,
    ) -> seforim_vectors::Result<Option<Vec<u64>>> {
        let Some(view) = self.view.clone().filter(|_| self.compat && self.column) else {
            return Ok(None);
        };
        let Some(filter) = filter else {
            return self.plan_library(&view, cancel);
        };
        let key = PlanKey {
            view: view.id(),
            filters: plan_key(Some(filter)),
        };
        let kept = self.lock().at(self.generation).plans().get(&key).cloned();
        if let Some(plan) = kept {
            self.keep_plan(plan_key(Some(filter)), plan);
            return Ok(None);
        }
        let directory = self.directory();
        // in name order: an arrival is looked for in its books in this order
        let mut admitted: Vec<String> = filter
            .iter()
            .copied()
            .filter(|id| plannable(*id) && directory.books.contains_key(id))
            .map(book_name)
            .collect();
        admitted.sort();
        admitted.dedup();
        let gathered = match self.gather_arrivals(&admitted, &view, usize::MAX, cancel)? {
            Gather::NeedRows => return Ok(Some(self.take_missing())),
            Gather::Done(g) => g,
        };
        let Some((slots, arrivals)) = gathered else {
            // past the window budget no plan is complete: remember that outcome
            self.lock().at(self.generation).plans().put(key, None);
            self.keep_plan(plan_key(Some(filter)), None);
            return Ok(None);
        };
        let mut unreached: Vec<SlotRef> = slots.into_values().flatten().collect();
        if !unreached.is_empty() {
            let names: HashSet<&str> = admitted.iter().map(String::as_str).collect();
            let reached = view
                .reads()
                .reached(&unreached, &|book| names.contains(book));
            unreached.retain(|slot| !reached.contains(&slot.key));
        }
        unreached.sort_unstable();
        unreached.dedup();
        let plan = Arc::new(ScanPlan {
            books: Some(admitted.into_iter().collect()),
            arrivals,
            unreached,
            set_generation: view.generation(),
        });
        self.lock()
            .at(self.generation)
            .plans()
            .put(key, Some(plan.clone()));
        self.keep_plan(plan_key(Some(filter)), Some(plan));
        Ok(None)
    }

    /// `plan_library` (:2149): the plan of unfiltered searches, every book's
    /// arrivals and nothing unreached; None (kept for the generation) when it
    /// cannot be made or would pass LIBRARY_ARRIVALS.
    fn plan_library(
        &mut self,
        view: &Arc<SetView>,
        cancel: Option<&AtomicBool>,
    ) -> seforim_vectors::Result<Option<Vec<u64>>> {
        let kept = self
            .lock()
            .at(self.generation)
            .library
            .as_ref()
            .filter(|(id, _)| *id == view.id())
            .map(|(_, p)| p.clone());
        let plan = match kept {
            Some(plan) => plan,
            None => {
                let directory = self.directory();
                let mut names: Vec<String> = directory
                    .books
                    .keys()
                    .copied()
                    .filter(|&id| plannable(id))
                    .map(book_name)
                    .collect();
                names.sort();
                let plan = match self.gather_arrivals(&names, view, LIBRARY_ARRIVALS, cancel) {
                    Err(seforim_vectors::Error::Cancelled) => {
                        return Err(seforim_vectors::Error::Cancelled)
                    }
                    Err(_) => None,
                    Ok(Gather::NeedRows) => return Ok(Some(self.take_missing())),
                    Ok(Gather::Done(None)) => None,
                    Ok(Gather::Done(Some((_, arrivals)))) => Some(Arc::new(ScanPlan {
                        books: None,
                        arrivals,
                        unreached: Vec::new(),
                        set_generation: view.generation(),
                    })),
                };
                self.lock().at(self.generation).library = Some((view.id(), plan.clone()));
                plan
            }
        };
        self.keep_plan(plan_key(None), plan);
        Ok(None)
    }

    /// A book's postings: every segment holding a line of it, with that
    /// segment's deleted documents (from the `book_id` runs).
    fn postings(&self, id: u64) -> Postings {
        let directory = self.directory();
        let mut postings: Postings = directory
            .books
            .get(&id)
            .into_iter()
            .flatten()
            .map(|&(seg, _, _)| {
                let reader = &self.searcher.segment_readers()[seg as usize];
                (reader.segment_id().uuid_string(), reader.num_deleted_docs())
            })
            .collect();
        postings.sort_unstable();
        postings.dedup();
        postings
    }

    /// `gather_arrivals` (:2270): the arrivals of `books` (names, in name
    /// order): by column value, the live slots of each text's vector and the
    /// books it arrived in with their first line of it. None past `cap`.
    fn gather_arrivals(
        &self,
        books: &[String],
        view: &SetView,
        cap: usize,
        cancel: Option<&AtomicBool>,
    ) -> seforim_vectors::Result<Gather> {
        let window_limit = LIBRARY_ARRIVALS;
        let window_budget = std::sync::atomic::AtomicUsize::new(0);
        let read: Vec<seforim_vectors::Result<Option<(String, BookArrivals)>>> = books
            .par_iter()
            .map(|name| {
                if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
                    return Err(seforim_vectors::Error::Cancelled);
                }
                if window_budget.load(std::sync::atomic::Ordering::Relaxed) > window_limit {
                    return Ok(None);
                }
                let postings = self.postings(book_id_of(name).unwrap_or(u64::MAX));
                Ok(
                    match self.arrivals(
                        name,
                        postings,
                        view,
                        window_limit,
                        &window_budget,
                        cancel,
                    )? {
                        BookArrivals::TooManyWindowOccurrences => None,
                        arrivals => Some((name.clone(), arrivals)),
                    },
                )
            })
            .collect();
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err(seforim_vectors::Error::Cancelled);
        }
        let mut done: Vec<(String, BookArrivals)> = Vec::new();
        for r in read {
            match r? {
                None => return Ok(Gather::Done(None)),
                Some(x) => done.push(x),
            }
        }
        let mut known: Vec<(String, Arc<[Arrival]>)> = Vec::new();
        let mut unknown: Vec<(String, Unread)> = Vec::new();
        let mut need_rows = false;
        for (name, read) in done {
            match read {
                BookArrivals::TooManyWindowOccurrences => return Ok(Gather::Done(None)),
                BookArrivals::NeedRows => need_rows = true,
                BookArrivals::Known(arrivals) => known.push((name, arrivals)),
                BookArrivals::Read(unread) if !unread.values.is_empty() => {
                    unknown.push((name, unread))
                }
                BookArrivals::Read(_) => {}
            }
        }
        if need_rows {
            return Ok(Gather::NeedRows);
        }
        let mut count: usize = known.iter().map(|(_, a)| a.len()).sum();
        if count > cap {
            return Ok(Gather::Done(None));
        }
        if !unknown.is_empty() {
            self.lock().at(self.generation).lookups += 1;
            let wanted: HashSet<u64> = unknown
                .iter()
                .flat_map(|(_, u)| u.values.iter().map(|(v, _)| *v))
                .collect();
            let reads = view.reads();
            let mut held = reads
                .live_slots(&wanted, cancel)
                .ok_or(seforim_vectors::Error::Cancelled)?;
            let slotted: HashSet<u64> = held
                .iter()
                .map(|s| ChunkKey(s.key).column_value())
                .collect();
            let unslotted: HashSet<u64> = wanted.difference(&slotted).copied().collect();
            let mut shared: HashMap<u64, Vec<u64>> = HashMap::new();
            if !unslotted.is_empty() {
                let targets = reads
                    .alias_targets(&unslotted, cancel)
                    .ok_or(seforim_vectors::Error::Cancelled)?;
                let values: HashSet<u64> = targets
                    .iter()
                    .map(|(_, t)| ChunkKey(*t).column_value())
                    .filter(|v| !slotted.contains(v))
                    .collect();
                if !values.is_empty() {
                    held.extend(
                        reads
                            .live_slots(&values, cancel)
                            .ok_or(seforim_vectors::Error::Cancelled)?,
                    );
                }
                for (anchor, target) in targets {
                    shared
                        .entry(anchor)
                        .or_default()
                        .push(ChunkKey(target).column_value());
                }
            }
            held.sort_unstable_by_key(|s| (ChunkKey(s.key).column_value(), s.seg, s.slot));
            held.dedup();
            let slots_of = |value: u64| {
                let at = held.partition_point(|s| ChunkKey(s.key).column_value() < value);
                held[at..]
                    .iter()
                    .take_while(move |s| ChunkKey(s.key).column_value() == value)
            };
            for (name, unread) in unknown {
                let mut found: Vec<Arrival> = unread
                    .values
                    .iter()
                    .flat_map(|&(value, ordinal)| {
                        let targets = shared.get(&value).map_or(&[][..], Vec::as_slice);
                        std::iter::once(value)
                            .chain(targets.iter().copied())
                            .flat_map(&slots_of)
                            .map(move |slot| Arrival {
                                slot: *slot,
                                ordinal,
                            })
                    })
                    .collect();
                found.sort_unstable();
                let found: Arc<[Arrival]> = found.into();
                view.remember_arrivals(
                    Arc::from(name.as_str()),
                    unread.postings,
                    unread.text_hash,
                    Known::Arrivals(found.clone()),
                );
                count += found.len();
                known.push((name, found));
            }
        }
        if count > cap {
            return Ok(Gather::Done(None));
        }
        let mut slots: HashMap<u64, Vec<SlotRef>> = HashMap::new();
        let mut arrivals: PlanArrivals = HashMap::new();
        for (name, found) in &known {
            for arrival in found.iter() {
                let value = ChunkKey(arrival.slot.key).column_value();
                slots.entry(value).or_default().push(arrival.slot);
                arrivals
                    .entry(value)
                    .or_default()
                    .push((name.clone(), arrival.ordinal));
            }
        }
        for books in arrivals.values_mut() {
            books.sort_by(|a, b| a.0.cmp(&b.0));
            books.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        }
        Ok(Gather::Done(Some((slots, arrivals))))
    }

    /// `arrivals` (:2438): one book's texts no live record of the set places in
    /// it; a book whose text changed since the set was built has its windows'
    /// keys read too (its rows from the host).
    fn arrivals(
        &self,
        name: &str,
        postings: Postings,
        view: &SetView,
        window_limit: usize,
        window_budget: &std::sync::atomic::AtomicUsize,
        cancel: Option<&AtomicBool>,
    ) -> seforim_vectors::Result<BookArrivals> {
        use std::sync::atomic::Ordering::Relaxed;
        let overflowed = || window_budget.load(Relaxed) > window_limit;
        if cancel.is_some_and(|c| c.load(Relaxed)) {
            return Err(seforim_vectors::Error::Cancelled);
        }
        if overflowed() {
            return Ok(BookArrivals::TooManyWindowOccurrences);
        }
        if let Some((text_hash, known)) = view.known_arrivals(name, &postings) {
            return Ok(BookArrivals::of(known, postings, text_hash));
        }
        self.lock().at(self.generation).walks += 1;
        let Some(lines) = self.book(name) else {
            view.remember_arrivals(
                Arc::from(name),
                postings.clone(),
                0,
                Known::Arrivals(Arc::from([])),
            );
            return Ok(BookArrivals::Known(Arc::from([])));
        };
        let mut text_hash: Option<u64> = None;
        let mut one_text = true;
        let mut live: Vec<(u64, u32)> = Vec::new();
        for (p, &address) in lines.docs.iter().enumerate() {
            if lines.subs[p] == 0 {
                if let Some(hash) = self.columns[address.segment_ord as usize]
                    .text_hash
                    .as_ref()
                    .and_then(|c| c.first(address.doc_id))
                {
                    one_text &= *text_hash.get_or_insert(hash) == hash;
                }
            }
            if let Some(value) = lines.values[p].filter(|&v| v != 0) {
                live.push((value, p as u32));
            }
        }
        let text_hash = text_hash.filter(|_| one_text).unwrap_or(0);
        if let Some(known) = view.known_arrivals_of_text(name, text_hash, &postings) {
            return Ok(BookArrivals::of(known, postings, text_hash));
        }
        live.sort_unstable();
        live.dedup_by_key(|(value, _)| *value);
        let mut records = Vec::new();
        view.reads().recorded(name, &mut records);
        let mut recorded: Vec<u64> = records
            .iter()
            .map(|(key, _)| ChunkKey(*key).column_value())
            .collect();
        recorded.sort_unstable();
        let mut values: Vec<(u64, u32)> = live
            .into_iter()
            .filter(|(value, _)| recorded.binary_search(value).is_err())
            .collect();
        if view.reads().has_windows()
            && (text_hash == 0 || view.reads().book_source_hash(name) != Some(text_hash))
        {
            if overflowed() {
                return Ok(BookArrivals::TooManyWindowOccurrences);
            }
            let Some(texts) = self.texts(&lines, 0..lines.docs.len()) else {
                return Ok(BookArrivals::NeedRows);
            };
            for (position, (text, _, _)) in texts.iter().enumerate() {
                if position % 1024 == 0 {
                    if cancel.is_some_and(|c| c.load(Relaxed)) {
                        return Err(seforim_vectors::Error::Cancelled);
                    }
                    if overflowed() {
                        return Ok(BookArrivals::TooManyWindowOccurrences);
                    }
                }
                let refs = [LineRef { text, section: 0 }];
                for (_, key) in self
                    .chunker
                    .window_keys(&refs, 0)
                    .into_iter()
                    .filter(|&(w, _)| w > 0)
                {
                    if window_budget.fetch_add(1, Relaxed) >= window_limit {
                        return Ok(BookArrivals::TooManyWindowOccurrences);
                    }
                    values.push((key.column_value(), position as u32));
                }
            }
        }
        values.sort_unstable();
        values.dedup();
        let values: Arc<[(u64, u32)]> = values.into();
        let known = if values.is_empty() {
            Known::Arrivals(Arc::from([]))
        } else {
            Known::Unlooked(values.clone())
        };
        view.remember_arrivals(Arc::from(name), postings.clone(), text_hash, known);
        Ok(BookArrivals::Read(Unread {
            postings,
            text_hash,
            values,
        }))
    }
}

/// What gathering a plan's arrivals came to.
enum Gather {
    /// None: past the cap or the window budget (unplanned).
    Done(Option<(HashMap<u64, Vec<SlotRef>>, PlanArrivals)>),
    /// A changed book's rows are needed first.
    NeedRows,
}

enum BookArrivals {
    TooManyWindowOccurrences,
    NeedRows,
    Known(Arc<[Arrival]>),
    Read(Unread),
}

impl BookArrivals {
    fn of(known: Known, postings: Postings, text_hash: u64) -> Self {
        match known {
            Known::Arrivals(arrivals) => Self::Known(arrivals),
            Known::Unlooked(values) => Self::Read(Unread {
                postings,
                text_hash,
                values,
            }),
        }
    }
}

struct Unread {
    postings: Postings,
    text_hash: u64,
    values: Arc<[(u64, u32)]>,
}

/// What a plan is kept under for one search: the filter's sorted book ids,
/// or `""` for no filter (decision a: a filter is a list of book ids).
fn plan_key(filter: Option<&[u64]>) -> String {
    match filter {
        None => String::new(),
        Some(ids) => {
            let mut ids = ids.to_vec();
            ids.sort_unstable();
            ids.dedup();
            format!(
                "ids:{}",
                ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",")
            )
        }
    }
}

/// Whether a book is ever planned: never a user document (an attached user
/// index's PDF or text; decision c: Otzaria plans no PDF, and user documents
/// are no library book).
fn plannable(id: u64) -> bool {
    !user_docs::is_user_id(id)
}

/// semantic_keys.rs `context_window`: the positions the key of a short line
/// at `position` of a book of `len` lines is computed over: the line and up to
/// the recipe's `context_window_lines` on each side while its section runs
/// unbroken; None when a section the window needs cannot be read.
fn context_window(
    len: usize,
    position: usize,
    section: impl Fn(usize) -> Option<u64>,
) -> Option<std::ops::RangeInclusive<usize>> {
    let reach = ChunkerConfig::production().context_window_lines;
    let own = section(position)?;
    let mut start = position;
    for _ in 0..reach {
        if start == 0 || section(start - 1)? != own {
            break;
        }
        start -= 1;
    }
    let mut end = position;
    for _ in 0..reach {
        if end + 1 >= len || section(end + 1)? != own {
            break;
        }
        end += 1;
    }
    Some(start..=end)
}

/// semantic_keys.rs `KeySpan`: what a short line's key says of the lines that
/// can hold it, from their windows' line hashes alone.
#[derive(Debug, Clone, PartialEq, Eq)]
struct KeySpan {
    words: Option<Words>,
    lead: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Words {
    empty: Vec<bool>,
    runs: HashMap<u64, Vec<(usize, usize)>>,
}

impl KeySpan {
    const ANY: Self = Self {
        words: None,
        lead: None,
    };

    fn joined(texts: &[&str], own: u64) -> Self {
        let lead = texts
            .iter()
            .filter_map(|&t| line_dedup_hashes(&[t]).into_iter().next())
            .find(|&h| h != 0);
        Self {
            words: Words::of(texts, own),
            lead,
        }
    }

    fn admits(&self, window: &[u64]) -> bool {
        self.words.as_ref().is_none_or(|w| w.admit(window))
    }

    fn leads(&self, window: &[u64]) -> bool {
        self.lead
            .is_none_or(|lead| window.iter().find(|&&h| h != 0) == Some(&lead))
    }
}

impl Words {
    fn of(texts: &[&str], own: u64) -> Option<Self> {
        let chunking = ChunkerConfig::production();
        let room = 2 * chunking.context_window_lines + 1;
        let joined = texts.join(" ");
        let text = joined.trim();
        let length = text.chars().count();
        if length == 0 || length + room > chunking.max_chunk_chars {
            return None;
        }
        let words: Vec<&str> = text.split(' ').collect();
        let mut runs: HashMap<u64, Vec<(usize, usize)>> = HashMap::new();
        for first in 0..words.len() {
            let end = words[first..]
                .iter()
                .position(|w| w.is_empty())
                .map_or(words.len(), |run| first + run);
            let hashes = line_dedup_hashes(&words[first..end]);
            for (last, hash) in (first..end).zip(hashes) {
                runs.entry(hash).or_default().push((first, last));
            }
        }
        let alone = runs
            .get(&own)
            .is_some_and(|found| found.contains(&(0, words.len() - 1)));
        if alone && length >= chunking.min_meaningful_chars {
            return None;
        }
        Some(Self {
            empty: words.iter().map(|w| w.is_empty()).collect(),
            runs,
        })
    }

    fn admit(&self, window: &[u64]) -> bool {
        let count = self.empty.len();
        let mut at = vec![false; count + 1];
        let mut next = vec![false; count + 1];
        at[0] = true;
        for &hash in window {
            next.fill(false);
            if hash == 0 {
                next[0] = at[0];
                next[count] = at[count];
                for word in 0..count {
                    next[word + 1] |= at[word] && self.empty[word];
                }
            }
            for &(first, last) in self.runs.get(&hash).into_iter().flatten() {
                next[last + 1] |= at[first];
            }
            if !next.contains(&true) {
                return false;
            }
            std::mem::swap(&mut at, &mut next);
        }
        at[count]
    }
}

fn line_dedup_hashes(parts: &[&str]) -> Vec<u64> {
    seforim_vectors::chunker::line_dedup_hashes(parts)
}

impl LiveResolver<'_> {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
mod tests {
    use crate::engine::{IndexOptions, LineDoc, LineIndex};
    use crate::semantic::SemanticIndex;
    use crate::semantic::{SemanticOptions, SemanticResult};
    use std::path::Path;

    /// The rows of the hosts' `verified.oxv` (book `id:3`, line p = axis p).
    const ROWS: [&str; 4] = [
        "<h1>Title of the book</h1>",
        "first line that is long enough to stand",
        "second\nthird line long enough to stand alone too",
        "fourth line long enough to stand alone here",
    ];

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../seforim-vectors/tests/data/verified.oxv")
    }

    fn axis(a: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; 8];
        v[a] = 1.0;
        v
    }

    /// Writes `books` (book id, rows as (line id, text)) with their chunk keys.
    fn write(index: &LineIndex, books: &[(u64, Vec<(u64, &str)>)], first_position: u64) {
        let mut w = index.writer(50_000_000, 1).unwrap();
        let mut position = first_position;
        for (book, rows) in books {
            w.delete_book(*book).unwrap();
            let ids: Vec<u64> = rows.iter().map(|r| r.0).collect();
            let raw: Vec<&[u8]> = rows.iter().map(|r| r.1.as_bytes()).collect();
            crate::chunk_columns::set_book_chunk_keys(&mut w, &ids, &raw, &[]).unwrap();
            for &(id, text) in rows {
                w.add(&LineDoc {
                    line_id: id,
                    position,
                    book_id: *book,
                    text: text.into(),
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                })
                .unwrap();
                position += 1;
            }
        }
        w.commit(None).unwrap();
    }

    fn index(dir: &Path, books: &[(u64, Vec<(u64, &str)>)]) -> LineIndex {
        let index = crate::semantic::create_sample(dir, IndexOptions::default()).unwrap();
        write(&index, books, 0);
        index
    }

    fn book3(ids: [u64; 4]) -> Vec<(u64, &'static str)> {
        ids.into_iter().zip(ROWS).collect()
    }

    fn search(index: &LineIndex, a: usize, k: usize) -> SemanticResult {
        let r = index
            .semantic_search(
                &axis(a),
                &SemanticOptions {
                    k,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        assert!(
            r.need_rows.is_empty(),
            "window-0 records resolve by the column alone"
        );
        r
    }

    fn top(index: &LineIndex, a: usize) -> Option<u64> {
        search(index, a, 1).hits.first().map(|h| h.line_id)
    }

    /// The lazy resolver gives the hits the old eager per-book mapping gave:
    /// ordinal p of book 3 -> its row's line id (a row holding a newline is two
    /// ordinals of one line id), opening maps nothing.
    #[test]
    fn hits_equal_the_eager_mapping() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index(tmp.path(), &[(3, book3([100, 101, 102, 103]))]);
        let info = index.open_vectors(&fixture()).unwrap();
        assert_eq!(
            (info.books, info.books_mapped, info.books_unmapped),
            (1, 1, 0)
        );
        let eager = [100u64, 101, 102, 102, 103];
        for (p, want) in eager.iter().enumerate() {
            assert_eq!(top(&index, p), Some(*want), "axis {p}");
        }
        let r = search(&index, 2, 5);
        assert_eq!(r.unmapped, 0);
        // the newline row's two ordinals are one line: once, at its best
        let lines: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
        assert_eq!(lines.iter().filter(|&&l| l == 102).count(), 1);
    }

    /// A row inserted above: every line is found by its column in its book;
    /// a book moved to another book id: one pass over the whole column, kept
    /// for the generation (a second search makes none).
    #[test]
    fn moved_lines_and_books_and_the_caches() {
        let tmp = tempfile::tempdir().unwrap();
        let mut rows = vec![(99u64, "an inserted line long enough to stand alone")];
        rows.extend(book3([100, 101, 102, 103]));
        rows.swap(0, 1); // the heading stays first
        let shifted = index(tmp.path(), &[(3, rows)]);
        shifted.open_vectors(&fixture()).unwrap();
        assert_eq!(top(&shifted, 1), Some(101));
        assert_eq!(top(&shifted, 4), Some(103));

        let tmp = tempfile::tempdir().unwrap();
        let index = index(tmp.path(), &[(7, book3([200, 201, 202, 203]))]);
        let info = index.open_vectors(&fixture()).unwrap();
        assert_eq!(
            info.books_unmapped, 1,
            "the set's book 3 is not in the index"
        );
        let passes = |i: &LineIndex| {
            i.extension::<crate::semantic::VectorCache>()
                .resolver_passes()
        };
        assert_eq!(top(&index, 1), Some(201));
        assert_eq!(passes(&index), 1);
        assert_eq!(top(&index, 1), Some(201));
        assert_eq!(passes(&index), 1, "where a value is was kept");
        // a filter of the book's id: not admitted (the set names book 3)
        let r = index
            .semantic_search(
                &axis(1),
                &SemanticOptions {
                    k: 1,
                    books: Some(vec![7]),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        assert!(r.hits.is_empty());
    }

    /// A text a book holds twice: the vector set records it once, both lines
    /// come back (`repeats_of`).
    #[test]
    fn a_repeated_text_resolves_to_every_line() {
        let tmp = tempfile::tempdir().unwrap();
        let mut rows = book3([100, 101, 102, 103]);
        rows.push((104, ROWS[1]));
        let index = index(tmp.path(), &[(3, rows)]);
        index.open_vectors(&fixture()).unwrap();
        let r = search(&index, 1, 5);
        let at_one: Vec<u64> = r
            .hits
            .iter()
            .filter(|h| (h.score - 1.0).abs() < 1e-5)
            .map(|h| h.line_id)
            .collect();
        assert_eq!(at_one, vec![101, 104], "{r:?}");
    }

    /// A per-book update rewrites the book's keys: a changed line no longer
    /// holds its vector (counted), the others resolve on the new generation.
    #[test]
    fn a_per_book_update_rewrites_the_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index(tmp.path(), &[(3, book3([100, 101, 102, 103]))]);
        index.open_vectors(&fixture()).unwrap();
        assert_eq!(top(&index, 4), Some(103));
        let mut rows = book3([110, 111, 112, 113]);
        rows[3].1 = "fourth line CHANGED enough to stand alone here";
        write(&index, &[(3, rows)], 10);
        let r = search(&index, 4, 1);
        assert!(r.hits.is_empty() && r.unmapped == 1, "{r:?}");
        assert_eq!(top(&index, 1), Some(111));
    }

    /// An index without keys (built before the column, or by a host that
    /// sets none) resolves nothing: the records are counted.
    #[test]
    fn no_keys_no_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let index = crate::semantic::create_sample(tmp.path(), IndexOptions::default()).unwrap();
        {
            let mut w = index.writer(50_000_000, 1).unwrap();
            for (i, (id, text)) in book3([100, 101, 102, 103]).into_iter().enumerate() {
                w.add(&LineDoc {
                    line_id: id,
                    position: i as u64,
                    book_id: 3,
                    text: text.into(),
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                })
                .unwrap();
            }
            w.commit(None).unwrap();
        }
        index.open_vectors(&fixture()).unwrap();
        let r = index
            .semantic_search(
                &axis(1),
                &SemanticOptions {
                    k: 1,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        assert!(r.hits.is_empty());
    }

    /// Each line's `lineHash` from the index (identical-text grouping): equal
    /// texts in two books sign alike, a short line has none, a missing line 0.
    #[test]
    fn line_hashes_from_the_index() {
        let tmp = tempfile::tempdir().unwrap();
        let long = "a line of text that is long enough";
        let heb: String = (0..14)
            .map(|i| char::from_u32(0x05D0 + i).unwrap())
            .collect();
        let a = format!("{heb} {long}");
        let index = index(
            tmp.path(),
            &[
                (3, vec![(100, a.as_str()), (101, "short")]),
                (4, vec![(200, a.as_str())]),
            ],
        );
        let h = crate::chunk_columns::line_hashes(&index, &[100, 101, 200, 999]).unwrap();
        assert_ne!(h[0], 0);
        assert_eq!((h[1], h[2], h[3]), (0, h[0], 0));
    }

    /// Each Otzaria line's `lineCheck` is written with the book rows: CRC-32 of
    /// every newline piece as prepared (one value per piece, as `chunk_key`).
    #[test]
    fn line_checks_in_the_index() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index(tmp.path(), &[(3, book3([100, 101, 102, 103]))]);
        let searcher = index.searcher();
        let seg = searcher.segment_reader(0);
        let checks = seg
            .fast_fields()
            .column_opt::<u64>("line_check")
            .unwrap()
            .unwrap();
        let ids = crate::engine::index::fast_u64(seg, index.fields().line_id).unwrap();
        let doc = (0..seg.max_doc())
            .find(|&d| ids.first(d) == Some(102))
            .unwrap();
        let got: Vec<u64> = checks.values_for_doc(doc).collect();
        let want: Vec<u64> = ROWS[2]
            .split('\n')
            .map(|p| u64::from(seforim_vectors::chunker::line_check(p)))
            .collect();
        assert_eq!(got, want);
    }

    // ---- the Otzaria-compat option (ports of otzaria_search_engine 7.2.0's
    // semantic_resolver.rs tests, and its behaviour, on our fixtures) ----

    use super::{HostRow, PlanKey, ResolverCache, ScanPlan, PLAN_CACHE};
    use seforim_vectors::oxv::{TestBook, TestCodec, TestSegment, TestSlot};
    use std::collections::HashMap;
    use std::sync::Arc;

    /// A set of one base segment: `books` (name, slots as (key value, hint,
    /// window, axis)); `anchors`: an occurrence row's parent key.
    fn set_of(
        dir: &Path,
        books: Vec<(&str, Vec<(u64, u32, u8, usize)>)>,
        occurrences: Vec<(u64, u32, u32, u8, bool)>,
        anchors: HashMap<(u64, u32, u32), u64>,
    ) -> std::path::PathBuf {
        let seg = TestSegment {
            dims: 8,
            codec: TestCodec::F32,
            delta: false,
            from: 0,
            to: 1,
            tag: "v1".into(),
            books: books
                .into_iter()
                .map(|(name, slots)| TestBook {
                    name: name.into(),
                    slots: slots
                        .into_iter()
                        .map(|(key, hint, window, a)| TestSlot {
                            key,
                            hint,
                            window,
                            vector: axis(a),
                        })
                        .collect(),
                    ..Default::default()
                })
                .collect(),
            occurrences,
            tombstones: vec![],
        };
        let path = dir.join("set.oxv");
        seforim_vectors::oxv::write_segment_anchored(&path, &seg, &anchors).unwrap();
        path
    }

    /// The window-0 column value of row `i` of a book of `rows`.
    fn value_of(rows: &[&str], i: usize) -> u64 {
        let raw: Vec<&[u8]> = rows.iter().map(|r| r.as_bytes()).collect();
        seforim_vectors::chunker::book_column_values(&raw, &[])[i][0]
    }

    /// A semantic search, the host's current rows given when asked.
    fn run(
        index: &LineIndex,
        a: usize,
        opts: &SemanticOptions,
        rows: &HashMap<u64, String>,
    ) -> SemanticResult {
        for _ in 0..8 {
            let r = index.semantic_search(&axis(a), opts, None).unwrap();
            if r.need_rows.is_empty() {
                return r;
            }
            let given = r
                .need_rows
                .iter()
                .map(|id| HostRow {
                    line_id: *id,
                    raw: rows[id].as_bytes().to_vec(),
                    notes: vec![],
                })
                .collect();
            index.add_semantic_rows(given).unwrap();
        }
        panic!("the resolver kept asking for rows");
    }

    fn rows_of(books: &[(u64, Vec<(u64, &str)>)]) -> HashMap<u64, String> {
        books
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|(id, t)| (*id, t.to_string())))
            .collect()
    }

    fn compat(k: usize, books: Option<Vec<u64>>) -> SemanticOptions {
        SemanticOptions {
            k,
            books,
            otzaria_compat: true,
            ..Default::default()
        }
    }

    /// filtered_plan_cache_bounds_both_outcomes_and_keeps_recent_filters: plans and
    /// backoffs share one bound and refresh their place on reuse.
    #[test]
    fn filtered_plan_cache_bounds_both_outcomes_and_keeps_recent_filters() {
        let key = |n| PlanKey {
            view: 7,
            filters: format!("filter {n}"),
        };
        let mut cache = ResolverCache::default();
        for n in 0..PLAN_CACHE {
            cache.plans().put(key(n), None);
        }
        assert!(cache.plans().get(&key(0)).unwrap().is_none());
        let plan = Arc::new(ScanPlan {
            books: Some(Default::default()),
            arrivals: HashMap::new(),
            unreached: Vec::new(),
            set_generation: 7,
        });
        cache.plans().put(key(PLAN_CACHE), Some(plan.clone()));
        assert_eq!(cache.plans().len(), PLAN_CACHE);
        assert!(
            cache.plans().peek(&key(1)).is_none(),
            "evict the least recently used backoff"
        );
        assert!(
            cache.plans().peek(&key(0)).unwrap().is_none(),
            "retain a reused backoff"
        );
        assert!(Arc::ptr_eq(
            cache
                .plans()
                .get(&key(PLAN_CACHE))
                .unwrap()
                .as_ref()
                .unwrap(),
            &plan
        ));
        for n in PLAN_CACHE + 1..4 * PLAN_CACHE {
            cache.plans().put(key(n), None);
            assert_eq!(cache.plans().len(), PLAN_CACHE);
        }
        assert!(
            cache.plans().peek(&key(PLAN_CACHE)).is_none(),
            "old successful plans also expire"
        );
    }

    /// filtered_plan_backoffs_follow_the_view_and_are_cleared_with_plans.
    #[test]
    fn filtered_plan_backoffs_follow_the_view_and_are_cleared_with_plans() {
        let key = |view| PlanKey {
            view,
            filters: "same filter".into(),
        };
        let mut cache = ResolverCache::default();
        cache.at(1).plans().put(key(7), None);
        assert!(
            cache.plans().get(&key(8)).is_none(),
            "another vector view must plan anew"
        );
        assert!(cache.plans().get(&key(7)).unwrap().is_none());
        cache.forget_plans();
        assert!(
            cache.plans().get(&key(7)).is_none(),
            "releasing the vector view releases backoffs"
        );
        cache.plans().put(key(7), None);
        assert!(
            cache.at(2).plans().get(&key(7)).is_none(),
            "another index generation must plan anew"
        );
    }

    /// verified: a line whose column holds a hit's key but whose current text
    /// does not (the library changed, the index was not updated) is not
    /// returned with the option, and is counted; without it the column decides.
    #[test]
    fn a_column_hit_is_held_to_its_current_text() {
        let tmp = tempfile::tempdir().unwrap();
        let books = vec![(3u64, book3([100, 101, 102, 103]))];
        let index = index(tmp.path(), &books);
        let path = set_of(
            tmp.path(),
            vec![("id:3", vec![(value_of(&ROWS, 1), 1, 0, 1)])],
            vec![],
            HashMap::new(),
        );
        index.open_vectors(&path).unwrap();
        let mut now = rows_of(&books);
        now.insert(101, "first line CHANGED since the index was built".into());
        let plain = run(
            &index,
            1,
            &SemanticOptions {
                k: 1,
                ..Default::default()
            },
            &now,
        );
        assert_eq!(
            plain.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![101]
        );
        let checked = run(&index, 1, &compat(1, None), &now);
        assert!(checked.hits.is_empty(), "{checked:?}");
        assert_eq!(checked.unverified, 1);
        // the text as indexed (the host says the library changed back): held
        index.semantic_library_changed();
        let same = run(&index, 1, &compat(1, None), &rows_of(&books));
        assert_eq!((same.hits[0].line_id, same.unverified), (101, 0));
    }

    /// The stale check: a line whose current text normalizes as before (same key)
    /// but is not the text it was indexed from (its line_check) is marked stale.
    #[test]
    fn a_changed_line_is_marked_stale() {
        let tmp = tempfile::tempdir().unwrap();
        let books = vec![(3u64, book3([100, 101, 102, 103]))];
        let index = index(tmp.path(), &books);
        let path = set_of(
            tmp.path(),
            vec![("id:3", vec![(value_of(&ROWS, 1), 1, 0, 1)])],
            vec![],
            HashMap::new(),
        );
        index.open_vectors(&path).unwrap();
        let mut now = rows_of(&books);
        now.insert(101, "<b>first line</b> that is long enough to stand".into());
        let r = run(&index, 1, &compat(1, None), &now);
        assert_eq!(
            (r.hits[0].line_id, r.hits[0].stale, r.stale, r.unverified),
            (101, true, 1, 0)
        );
        let r = run(&index, 1, &compat(1, None), &rows_of(&books));
        // the cache still holds the changed rows until the host says the library changed
        assert!(r.hits[0].stale);
        index.semantic_library_changed();
        let r = run(&index, 1, &compat(1, None), &rows_of(&books));
        assert_eq!((r.hits[0].stale, r.stale), (false, 0));
        let plain = run(
            &index,
            1,
            &SemanticOptions {
                k: 1,
                ..Default::default()
            },
            &now,
        );
        assert!(!plain.hits[0].stale, "off: no stale check");
    }

    const MOVED: &str = "a text that moved into another book long enough";

    /// Book 3 holds a text the set recorded in book 7 (which no longer holds it).
    fn moved_case(dir: &Path) -> (LineIndex, HashMap<u64, String>) {
        let books = vec![
            (3u64, vec![(30u64, ROWS[1]), (31, MOVED)]),
            (7, vec![(70, ROWS[3])]),
        ];
        let index = index(dir, &books);
        let path = set_of(
            dir,
            vec![
                ("id:3", vec![(value_of(&[ROWS[1], MOVED], 0), 0, 0, 1)]),
                (
                    "id:7",
                    vec![
                        (value_of(&[ROWS[3]], 0), 0, 0, 3),
                        (value_of(&[MOVED], 0), 1, 0, 2),
                    ],
                ),
            ],
            vec![],
            HashMap::new(),
        );
        index.open_vectors(&path).unwrap();
        (index, rows_of(&books))
    }

    /// A filtered plan: the vector of a text that moved into an admitted book
    /// from one the filter does not admit is weighed beside the scan
    /// (`unreached`) and resolved where it arrived; without the option the
    /// filtered scan never reaches it.
    #[test]
    fn a_text_that_moved_into_an_admitted_book_is_found_under_a_filter() {
        let tmp = tempfile::tempdir().unwrap();
        let (index, rows) = moved_case(tmp.path());
        let plain = run(
            &index,
            2,
            &SemanticOptions {
                k: 1,
                books: Some(vec![3]),
                ..Default::default()
            },
            &rows,
        );
        assert_ne!(plain.hits.first().map(|h| h.line_id), Some(31), "{plain:?}");
        let planned = run(&index, 2, &compat(1, Some(vec![3])), &rows);
        assert_eq!(planned.hits[0].line_id, 31, "{planned:?}");
        assert!((planned.hits[0].score - 1.0).abs() < 1e-5);
        // the plan is kept: the book's postings are walked once
        let walks = index
            .extension::<crate::semantic::VectorCache>()
            .resolver_walks();
        run(&index, 2, &compat(1, Some(vec![3])), &rows);
        assert_eq!(
            index
                .extension::<crate::semantic::VectorCache>()
                .resolver_walks(),
            walks
        );
    }

    /// The unfiltered plan finds a moved text among its arrivals: no pass over
    /// the whole column; without the option the pass finds it.
    #[test]
    fn the_unfiltered_plan_finds_an_arrival_without_a_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let (index, rows) = moved_case(tmp.path());
        let planned = run(&index, 2, &compat(1, None), &rows);
        assert_eq!(planned.hits[0].line_id, 31);
        assert_eq!(
            index
                .extension::<crate::semantic::VectorCache>()
                .resolver_passes(),
            0
        );
        let plain = run(
            &index,
            2,
            &SemanticOptions {
                k: 1,
                ..Default::default()
            },
            &rows,
        );
        assert_eq!(plain.hits[0].line_id, 31);
        assert_eq!(
            index
                .extension::<crate::semantic::VectorCache>()
                .resolver_passes(),
            1
        );
    }

    /// the_pass_over_the_column_leaves_every_book_its_line: a text that left its
    /// book, now held 1,100 times by one book and once by another: found by the
    /// pass, each book gets its line before any repeat (both settings).
    #[test]
    fn the_pass_over_the_column_leaves_every_book_its_line() {
        let tmp = tempfile::tempdir().unwrap();
        let passage = "a passage that one book holds many times over";
        let many: Vec<(u64, &str)> = (0..1_100u64).map(|i| (1_000 + i, passage)).collect();
        let books = vec![(1u64, many), (2, vec![(2_000, ROWS[3]), (2_001, passage)])];
        let index = index(tmp.path(), &books);
        let path = set_of(
            tmp.path(),
            vec![("id:99", vec![(value_of(&[passage], 0), 1, 0, 1)])],
            vec![],
            HashMap::new(),
        );
        index.open_vectors(&path).unwrap();
        let rows = rows_of(&books);
        for opts in [
            SemanticOptions {
                k: 1,
                ..Default::default()
            },
            compat(1, None),
        ] {
            index.semantic_library_changed();
            let r = run(
                &index,
                1,
                &SemanticOptions {
                    k: 40,
                    ..opts.clone()
                },
                &rows,
            );
            let of = |book: u64| r.hits.iter().filter(|h| h.book_id == book).count();
            assert_eq!((of(2), of(1)), (1, 31), "{opts:?}");
        }
    }

    /// window_parent_can_move_to_another_book: a window record of a book the
    /// index no longer holds is found by its parent line's column value.
    #[test]
    fn window_parent_can_move_to_another_book() {
        use seforim_vectors::chunker::{Chunker, LineRef};
        let tmp = tempfile::tempdir().unwrap();
        let words: String = (0..120).map(|i| format!(" w{i:03}")).collect();
        let long = format!("alpha{words}");
        let books = vec![(3u64, vec![(40u64, long.as_str())])];
        let index = index(tmp.path(), &books);
        let refs = [LineRef {
            text: &long,
            section: 0,
        }];
        let (window, key) = Chunker::production()
            .window_keys(&refs, 0)
            .into_iter()
            .find(|&(w, _)| w > 0)
            .unwrap();
        let parent = Chunker::production().window_keys(&refs, 0)[0]
            .1
            .column_value();
        let wkey = key.column_value();
        let path = set_of(
            tmp.path(),
            vec![("id:9", vec![(wkey, 0, window, 1)])],
            vec![(wkey, 0, 0, window, false)],
            [((wkey, 0, 0), parent)].into_iter().collect(),
        );
        index.open_vectors(&path).unwrap();
        let rows = rows_of(&books);
        let plain = run(
            &index,
            1,
            &SemanticOptions {
                k: 1,
                ..Default::default()
            },
            &rows,
        );
        assert!(plain.hits.is_empty());
        let found = run(&index, 1, &compat(1, None), &rows);
        assert_eq!(
            (found.hits[0].line_id, found.hits[0].chunk),
            (40, u32::from(window))
        );
    }

    /// Without the column (an index built without keys) a book's other lines of
    /// a text are found by their line hash, each held to the recomputed key.
    #[test]
    fn without_the_column_repeats_are_found_by_the_line_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let letters: String = (0..14)
            .map(|i| char::from_u32(0x05D0 + i).unwrap())
            .collect();
        let text = format!("{letters} a line that is long enough to stand alone");
        let rows_list = [ROWS[1], text.as_str(), ROWS[3], text.as_str()];
        let index = crate::semantic::create_sample(tmp.path(), IndexOptions::default()).unwrap();
        {
            let mut w = index.writer(50_000_000, 1).unwrap();
            // the hook hosts install at writer open (engine-ffi): line hashes without book rows
            crate::chunk_columns::install(&mut w).unwrap();
            for (i, t) in rows_list.iter().enumerate() {
                w.add(&LineDoc {
                    line_id: 50 + i as u64,
                    position: i as u64,
                    book_id: 5,
                    text: (*t).into(),
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                })
                .unwrap();
            }
            w.commit(None).unwrap();
        }
        let path = set_of(
            tmp.path(),
            vec![("id:5", vec![(value_of(&rows_list, 1), 1, 0, 1)])],
            vec![],
            HashMap::new(),
        );
        index.open_vectors(&path).unwrap();
        let rows: HashMap<u64, String> = rows_list
            .iter()
            .enumerate()
            .map(|(i, t)| (50 + i as u64, t.to_string()))
            .collect();
        let plain = run(
            &index,
            1,
            &SemanticOptions {
                k: 5,
                ..Default::default()
            },
            &rows,
        );
        assert_eq!(
            plain.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![51]
        );
        let found = run(&index, 1, &compat(5, None), &rows);
        let mut ids: Vec<u64> = found.hits.iter().map(|h| h.line_id).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![51, 53]);
    }

    /// A recipe the index has no keys of (Daas): the hits are found from the rows around
    /// their hints alone (never the whole book), with the keys a whole-book read gives.
    #[test]
    fn a_recipe_without_the_column_reads_only_the_rows_around_the_hints() {
        use super::{LiveResolver, VectorHit};
        use seforim_vectors::chunker::{book_lines, BookNote, BookLine, Chunker, ChunkerConfig, LineRef};
        use seforim_vectors::scan::RecordRef;
        use seforim_vectors::set::{CandidateResolver, LineSearch, Resolution};

        let long = (0..200).map(|i| format!("word{i}")).collect::<Vec<_>>().join(" ");
        let texts: Vec<String> = (0..400)
            .map(|i| match i {
                99 => "<h2>Chapter</h2>".into(),
                100 => "short one".into(),
                150 => long.clone(),
                _ => format!("line number {i} that is long enough to stand alone"),
            })
            .collect();
        // a note in the text of line 51, its database lineIndex
        let note = BookNote {
            line_index: 51,
            char_pos: -1,
            has_marker: false,
            body: "the body of a note".into(),
        };
        for (multi, bom) in [(false, false), (true, false), (false, true)] {
            let mut texts = texts.clone();
            if bom {
                // a first row with a BOM: the whole book's read prepares it
                texts[0].insert(0, '\u{FEFF}');
            }
            if multi {
                // a row of two lines: this book is read whole
                texts[390] = "one half of the row\nthe other half of the row".into();
            }
            let book: Vec<(u64, &str)> = texts
                .iter()
                .enumerate()
                .map(|(i, t)| (1000 + i as u64, t.as_str()))
                .collect();
            let tmp = tempfile::tempdir().unwrap();
            let index = index(tmp.path(), &[(5, book)]);

            let raw: Vec<&[u8]> = texts.iter().map(|t| t.as_bytes()).collect();
            let lines = book_lines(&raw, std::slice::from_ref(&note));
            let refs: Vec<LineRef<'_>> = lines.iter().map(BookLine::as_ref).collect();
            let chunker = Chunker::new(ChunkerConfig::daas_p256()).unwrap();
            let hit = |line: usize, window: usize, hint: u32| {
                let (w, key) = chunker.window_keys(&refs, line)[window];
                VectorHit {
                    window_penalty: 0.0,
                    applied_penalty: 0.0,
                    score: 1.0,
                    key: key.0,
                    records: vec![RecordRef {
                        book: "id:5".into(),
                        hint,
                        window: w,
                        anchor: None,
                    }],
                    window: w,
                    seg: 0,
                    slot: 0,
                }
            };
            let at_hints = vec![hit(100, 0, 100), hit(51, 0, 51), hit(150, 1, 150), hit(0, 0, 0)];
            let mut moved = at_hints.clone();
            moved.push(hit(205, 0, 200));
            for (hits, want, rounds, most) in [
                (at_hints, vec![1000, 1051, 1100, 1150], 1, 14),
                (moved, vec![1000, 1051, 1100, 1150, 1205], 2, 14 + 5 + 37),
            ] {
                let cache = std::sync::Mutex::new(ResolverCache::default());
                let (mut asked, mut round) = (0, 0);
                let found = loop {
                    let resolver = LiveResolver::new(
                        index.searcher(),
                        index.fields(),
                        ChunkerConfig::daas_p256(),
                        Some(ChunkerConfig::production().identity()),
                        &cache,
                    )
                    .unwrap();
                    match resolver.resolve(&hits, None, &LineSearch::default(), None).unwrap() {
                        Resolution::Lines { lines, .. } => break lines,
                        Resolution::NeedRows(ids) => {
                            round += 1;
                            assert!(round < 8, "the resolver kept asking for rows");
                            asked += ids.len();
                            let rows = ids
                                .iter()
                                .map(|&id| HostRow {
                                    line_id: id,
                                    raw: texts[(id - 1000) as usize].as_bytes().to_vec(),
                                    notes: if id == 1051 { vec![note.clone()] } else { vec![] },
                                })
                                .collect();
                            cache.lock().unwrap().add_rows(resolver.generation(), rows);
                        }
                    }
                };
                let mut ids: Vec<u64> = found.iter().map(|l| l.line_id).collect();
                ids.sort_unstable();
                assert_eq!(ids, want, "multi {multi}, bom {bom}");
                if multi {
                    assert_eq!((round, asked), (1, 400));
                } else if !bom {
                    assert_eq!(round, rounds);
                    assert!(asked <= most, "{asked} rows asked");
                }
                // a step asked again (a hybrid's second query lacked rows) asks for none again
                let again = LiveResolver::new(
                    index.searcher(),
                    index.fields(),
                    ChunkerConfig::daas_p256(),
                    Some(ChunkerConfig::production().identity()),
                    &cache,
                )
                .unwrap()
                .resolve(&hits, None, &LineSearch::default(), None)
                .unwrap();
                assert!(matches!(again, Resolution::Lines { .. }));
                cache.lock().unwrap().search_done();
                assert!(cache.lock().unwrap().rows.is_empty());
            }
        }
    }

    /// Decision c: a user document (an attached user index's PDF) is never
    /// planned: filtered by its id or unfiltered, only library books are walked.
    #[test]
    fn an_attached_user_pdf_is_never_planned() {
        use user_docs::{UserDocsIndex, UserDocsWriter};
        let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (index, rows) = moved_case(d1.path());
        let user =
            Arc::new(user_docs::create(d2.path(), &crate::semantic::sample_line_spec(true, false)).unwrap());
        let pdf = {
            let mut w = user.writer(50_000_000, 1).unwrap();
            let lines = [user_docs::DocLine {
                text: MOVED.into(),
                locator: 1,
                scope_key: None,
                no_cross: false,
            }];
            let id = w.put_document("c:/a.pdf", "s1", &lines).unwrap();
            w.commit(Some("host")).unwrap();
            id
        };
        index.attach_user_index(Some(user)).unwrap();
        assert!(!super::plannable(pdf));
        run(&index, 2, &compat(1, Some(vec![pdf, 3])), &rows);
        assert_eq!(
            index
                .extension::<crate::semantic::VectorCache>()
                .resolver_walks(),
            1,
            "book 3 alone"
        );
        run(&index, 2, &compat(1, None), &rows);
        assert_eq!(
            index
                .extension::<crate::semantic::VectorCache>()
                .resolver_walks(),
            2,
            "then book 7: the library's books alone"
        );
    }

    /// changed_parent_does_not_hide_unchanged_window_at_hint: a long line whose
    /// first window changed (its parent key with it) still resolves the window
    /// record at its hint whose own key it still holds (both settings).
    #[test]
    fn changed_parent_does_not_hide_unchanged_window_at_hint() {
        use seforim_vectors::chunker::{Chunker, LineRef};
        let tmp = tempfile::tempdir().unwrap();
        let words: String = (0..120).map(|i| format!(" w{i:03}")).collect();
        let long = format!("alpha{words}");
        let changed = format!("omega{words}");
        let keys = |t: &str| {
            Chunker::production().window_keys(
                &[LineRef {
                    text: t,
                    section: 0,
                }],
                0,
            )
        };
        let (window, key) = keys(&long).into_iter().find(|&(w, _)| w > 0).unwrap();
        let parent = keys(&long)[0].1.column_value();
        assert_ne!(keys(&changed)[0].1.column_value(), parent);
        assert!(
            keys(&changed).iter().any(|&(w, k)| w == window && k == key),
            "the window itself is unchanged"
        );
        let books = vec![(3u64, vec![(40u64, changed.as_str())])];
        let index = index(tmp.path(), &books);
        let wkey = key.column_value();
        let path = set_of(
            tmp.path(),
            vec![("id:3", vec![(wkey, 0, window, 1)])],
            vec![(wkey, 0, 0, window, false)],
            [((wkey, 0, 0), parent)].into_iter().collect(),
        );
        index.open_vectors(&path).unwrap();
        let rows = rows_of(&books);
        for opts in [
            SemanticOptions {
                k: 1,
                ..Default::default()
            },
            compat(1, None),
        ] {
            let r = run(&index, 1, &opts, &rows);
            assert_eq!(
                r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
                vec![40],
                "{opts:?}"
            );
        }
    }

    /// Measurement (ignored; run with --release -- --ignored --nocapture): open and
    /// first semantic search on a fixture of 200 books x 200 lines, option off and on.
    #[test]
    #[ignore]
    fn measure_open_and_first_search_compat_off_on() {
        let tmp = tempfile::tempdir().unwrap();
        let texts: Vec<String> = (0..200 * 200)
            .map(|i| format!("line {i} of the fixture with enough words to stand alone here"))
            .collect();
        let books: Vec<(u64, Vec<(u64, &str)>)> = (0..200u64)
            .map(|b| {
                (
                    b + 1,
                    (0..200u64)
                        .map(|l| (b * 1000 + l + 1, texts[(b * 200 + l) as usize].as_str()))
                        .collect(),
                )
            })
            .collect();
        let index = index(tmp.path(), &books);
        let rows = rows_of(&books);
        let set_books: Vec<(String, Vec<(u64, u32, u8, usize)>)> = books
            .iter()
            .map(|(b, lines)| {
                let raw: Vec<&str> = lines.iter().map(|l| l.1).collect();
                let raw_b: Vec<&[u8]> = raw.iter().map(|r| r.as_bytes()).collect();
                let values = seforim_vectors::chunker::book_column_values(&raw_b, &[]);
                (
                    format!("id:{b}"),
                    (0..lines.len())
                        .map(|i| (values[i][0], i as u32, 0u8, (i + *b as usize) % 8))
                        .collect(),
                )
            })
            .collect();
        let mut set_books = set_books;
        set_books.sort_by(|a, b| a.0.cmp(&b.0));
        let path = set_of(
            tmp.path(),
            set_books
                .iter()
                .map(|(n, s)| (n.as_str(), s.clone()))
                .collect(),
            vec![],
            HashMap::new(),
        );
        // a throwaway open first: both measured opens read a warm set file
        index.open_vectors(&path).unwrap();
        for compat_on in [false, true] {
            index.close_vectors();
            index.semantic_library_changed();
            let t = std::time::Instant::now();
            index.open_vectors(&path).unwrap();
            let open = t.elapsed();
            let opts = SemanticOptions {
                k: 50,
                otzaria_compat: compat_on,
                ..Default::default()
            };
            let t = std::time::Instant::now();
            let mut rounds = 0;
            let r = loop {
                let r = index.semantic_search(&axis(3), &opts, None).unwrap();
                if r.need_rows.is_empty() {
                    break r;
                }
                rounds += 1;
                let given = r
                    .need_rows
                    .iter()
                    .map(|id| HostRow {
                        line_id: *id,
                        raw: rows[id].as_bytes().to_vec(),
                        notes: vec![],
                    })
                    .collect();
                index.add_semantic_rows(given).unwrap();
            };
            let first = t.elapsed();
            let t = std::time::Instant::now();
            let again = index.semantic_search(&axis(3), &opts, None).unwrap();
            let second = t.elapsed();
            println!(
                "MEASURE compat={compat_on}: open {:.1} ms, first search {:.1} ms ({rounds} host rounds, {} hits), second {:.1} ms ({} hits)",
                open.as_secs_f64() * 1e3,
                first.as_secs_f64() * 1e3,
                r.hits.len(),
                second.as_secs_f64() * 1e3,
                again.hits.len()
            );
        }
    }
}
