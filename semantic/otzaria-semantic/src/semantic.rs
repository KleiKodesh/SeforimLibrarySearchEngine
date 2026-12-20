//! Semantic search like Otzaria (issue #18): an exact scan over Otzaria's
//! own downloaded vector set (crate `seforim-vectors`: `.oxv` segments, base
//! + deltas, read-only, from the directory the host points to, e.g.
//! `%APPDATA%\otzaria\vectors`; nothing is converted or built), resolved to
//! live lines lazily, per search, by the index's `chunk_key` column
//! ([`crate::semantic_resolver`], a port of Otzaria's `LiveResolver`).
//!
//! Moved out of the core (stage 4 of CLAUDE.md "RUST = CAPABILITIES"): the
//! hybrid session lives in [`crate::hybrid`] (stage 5) over the core's generic
//! BM25 window; this module supplies its semantic side ([`SemanticIndex::hybrid`]) and
//! keeps the vector set as the index's extension ([`VectorCache`]).
//! - semantic only: [`SemanticIndex::semantic_search`], the top k lines by
//!   cosine similarity, filtered by books like the lexical search;
//! - hybrid: [`SemanticIndex::hybrid`].

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use seforim_vectors::set::{Resolved, ScannedLines, SegmentSet};
use serde::{Deserialize, Serialize};

pub use crate::hybrid::*;
pub use seforim_vectors::chunker::BookNote;
pub use seforim_vectors::oxv::OxvInfo;
pub use seforim_vectors::set::{SetInfo as VectorInfo, DEFAULT_WINDOW_PENALTY};
pub use seforim_vectors::CHUNK_BORROWED;

use crate::semantic_moves::SetView;
pub use crate::semantic_resolver::HostRow;
use crate::semantic_resolver::{LiveResolver, ResolverCache};

use crate::engine::index::LineFields;
use crate::engine::{CancelToken, Error, IndexExtension, LineIndex, Result};

fn map_err(e: seforim_vectors::Error) -> Error {
    match e {
        seforim_vectors::Error::Io(e) => Error::Io(e),
        seforim_vectors::Error::Cancelled => Error::Cancelled,
        other => Error::Unsupported(other.to_string()),
    }
}

/// The vector set of an index: where it is (the host's directory or file),
/// the open set (dropped by `release_memory`, reopened lazily) and the
/// resolver's caches (per generation of the index).
#[derive(Default)]
pub struct VectorCache {
    state: Mutex<VectorState>,
}

#[derive(Default)]
struct VectorState {
    path: Option<PathBuf>,
    set: Option<Arc<SegmentSet>>,
    resolver: Arc<Mutex<ResolverCache>>,
    /// Otzaria-compat: the view plans are made with, of `set` (Otzaria's
    /// session `SetView`, opened once per set generation).
    view: Option<Arc<SetView>>,
}

impl VectorCache {
    /// Drops the open set and the resolver's caches (issue #40): the set's
    /// mappings are released when the last search holding it ends; the next
    /// call reopens it.
    fn release_all(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.set = None;
        state.view = None;
        state.resolver = Default::default();
    }

    /// The host's library database changed (it wrote to it): every text the
    /// resolver read from it is let go (Otzaria keys those per state of the
    /// library database). The host calls it after every write.
    pub(crate) fn library_changed(&self) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .resolver
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .library_changed();
    }

    /// TEST ONLY: passes over the whole column in the current generation.
    #[cfg(test)]
    pub(crate) fn resolver_passes(&self) -> u64 {
        self.state.lock().unwrap().resolver.lock().unwrap().passes
    }

    /// TEST ONLY: books whose postings plans walked in the current generation.
    #[cfg(test)]
    pub(crate) fn resolver_walks(&self) -> u64 {
        self.state.lock().unwrap().resolver.lock().unwrap().walks
    }
}

impl IndexExtension for VectorCache {
    fn release(&self) {
        self.release_all();
    }
}

/// A semantic search's hits and counts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SemanticResult {
    pub hits: Vec<SemanticHit>,
    /// Vectors the scan kept (Otzaria's top_k).
    pub vectors: u64,
    /// Records of those vectors read (admitted books only, under a filter).
    pub records: u64,
    /// Admitted records that resolved to no live line (counted, never guessed).
    pub unmapped: u64,
    /// Slots the scan visited.
    pub scanned: u64,
    /// Scan threads used.
    pub threads: usize,
    /// The set generation searched (0: a single `.oxv`).
    pub generation: u64,
    /// Otzaria-compat: lines dropped because their column held a hit's key
    /// and their current text does not (Otzaria's `unverified`).
    #[serde(default)]
    pub unverified: u64,
    /// Otzaria-compat: hits marked `stale`.
    #[serde(default)]
    pub stale: u64,
    /// Not empty: no hits yet; the host rows (line ids) the resolver needs
    /// first ([`SemanticIndex::add_semantic_rows`], then search again).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub need_rows: Vec<u64>,
}

/// Semantic search on a line index (Otzaria's vector set, the resolver over
/// the index's `chunk_key` column), state kept as the index's
/// [`VectorCache`] extension (released by `release_memory`).
pub trait SemanticIndex {
    /// Opens Otzaria's vector set read-only (a set directory as Otzaria
    /// installs it, or one base `.oxv`) and keeps it for
    /// [`semantic_search`](SemanticIndex::semantic_search). Replaces a set opened
    /// before. Nothing is mapped (Otzaria's `open_semantic_artifact_impl`):
    /// each search resolves its own hits.
    fn open_vectors(&self, path: &Path) -> Result<VectorInfo>;

    /// Forgets the vector set.
    fn close_vectors(&self);

    /// The host's library database changed (call after every write to it):
    /// the resolver's texts read from it are let go.
    fn semantic_library_changed(&self);

    /// Host rows a semantic resolution asked for (`need_rows`): kept for the
    /// index's current generation, then search again. Needs an open set.
    fn add_semantic_rows(&self, rows: Vec<HostRow>) -> Result<()>;

    /// The open set (None: none opened), with the books the index holds.
    fn vector_info(&self) -> Result<Option<VectorInfo>>;

    /// The top `options.k` lines for `query` (the host's query vector, the
    /// set's width; normalized here if it is not a unit vector): Otzaria's
    /// exact scan over the set, the scanned vectors mapped to the host's
    /// line ids, one result per line. No set: an empty result.
    fn semantic_search(
        &self,
        query: &[f32],
        options: &SemanticOptions,
        cancel: Option<&CancelToken>,
    ) -> Result<SemanticResult>;
    /// Otzaria's hybrid session over this index ([`crate::hybrid::hybrid_session`])
    /// with the open vector set as its semantic side (none: Otzaria's lexical
    /// fallback).
    fn hybrid(&self, query: &str, vector: &[f32], options: HybridOptions) -> Result<HybridSession> {
        self.hybrid_cancellable(query, vector, options, None)
    }
    /// [`Self::hybrid`] with a cancel token: the open's lexical search (the
    /// fuzzy side's walks) stops with [`Error::Cancelled`]. Pass the same
    /// token to the session's pages.
    fn hybrid_cancellable(
        &self,
        query: &str,
        vector: &[f32],
        options: HybridOptions,
        cancel: Option<&CancelToken>,
    ) -> Result<HybridSession>;
    /// Otzaria's `semantic_nearest` ([`crate::nearest`]): the lines nearest to `points`
    /// (vectors of the set's width, scaled to unit length here). No set: an error, as
    /// Otzaria's `NotConfigured`. `need_rows` set: give the rows, then ask again.
    fn semantic_nearest(
        &self,
        points: &[Vec<f32>],
        options: &crate::nearest::NearestOptions,
        cancel: Option<&CancelToken>,
    ) -> Result<crate::nearest::NearestResult>;
}

impl SemanticIndex for LineIndex {
    fn open_vectors(&self, path: &Path) -> Result<VectorInfo> {
        let set = Arc::new(SegmentSet::open(path).map_err(map_err)?);
        let vectors = self.extension::<VectorCache>();
        let cache = vectors.state.lock().unwrap().resolver.clone();
        let info = {
            let resolver = live_resolver(self, &set, &cache)?;
            let held = |name: &str| resolver.holds_book(name);
            set.info(Some(&held))
        };
        let vectors = self.extension::<VectorCache>();
        let mut state = vectors.state.lock().unwrap();
        state.path = Some(path.to_path_buf());
        state.set = Some(set);
        state.view = None;
        state
            .resolver
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget_plans();
        Ok(info)
    }

    fn close_vectors(&self) {
        let vectors = self.extension::<VectorCache>();
        let mut state = vectors.state.lock().unwrap();
        state.path = None;
        state.set = None;
        state.view = None;
        state
            .resolver
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget_plans();
    }

    fn semantic_library_changed(&self) {
        self.extension::<VectorCache>().library_changed();
    }

    fn add_semantic_rows(&self, rows: Vec<HostRow>) -> Result<()> {
        let Some((set, cache)) = vector_set(self)? else {
            return Err(Error::Unsupported("open the vector set first".into()));
        };
        let generation = live_resolver(self, &set, &cache)?.generation();
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .add_rows(generation, rows);
        Ok(())
    }

    fn vector_info(&self) -> Result<Option<VectorInfo>> {
        let Some((set, cache)) = vector_set(self)? else {
            return Ok(None);
        };
        let resolver = live_resolver(self, &set, &cache)?;
        let held = |name: &str| resolver.holds_book(name);
        Ok(Some(set.info(Some(&held))))
    }

    fn semantic_search(
        &self,
        query: &[f32],
        options: &SemanticOptions,
        cancel: Option<&CancelToken>,
    ) -> Result<SemanticResult> {
        let Some((set, cache)) = vector_set(self)? else {
            return Ok(SemanticResult::default());
        };
        let norm = query
            .iter()
            .map(|x| f64::from(*x) * f64::from(*x))
            .sum::<f64>()
            .sqrt();
        let unit;
        let query = if (norm - 1.0).abs() > 1e-4 {
            unit = seforim_vectors::normalized(query).map_err(map_err)?;
            &unit[..]
        } else {
            query
        };
        let flag = cancel.map(|c| c.flag());
        let mut resolver = live_resolver(self, &set, &cache)?;
        if options.otzaria_compat {
            // Otzaria-compat (user's note: slows search down; staleness belongs to the
            // update logic): the search is planned first
            resolver = resolver.with_compat(Some(set_view(self, &set)));
            if let Some(need_rows) = resolver
                .plan(options.books.as_deref(), flag.as_deref())
                .map_err(map_err)?
            {
                return Ok(SemanticResult {
                    need_rows,
                    generation: set.generation(),
                    ..Default::default()
                });
            }
        }
        let r = match set
            .search_lines(query, &resolver, options, flag.as_deref())
            .map_err(map_err)?
        {
            Resolved::Done(r) => {
                cache.lock().unwrap_or_else(|e| e.into_inner()).search_done();
                r
            }
            Resolved::NeedRows(need_rows) => {
                return Ok(SemanticResult {
                    need_rows,
                    generation: set.generation(),
                    ..Default::default()
                })
            }
        };
        Ok(SemanticResult {
            hits: r
                .hits
                .into_iter()
                .map(|h| SemanticHit {
                    line_id: h.line_id,
                    book_id: h.book_id,
                    score: h.score,
                    chunk: h.chunk,
                    stale: h.stale,
                })
                .collect(),
            vectors: r.vectors,
            records: r.records,
            unmapped: r.unmapped,
            scanned: r.scanned,
            threads: r.threads,
            generation: set.generation(),
            need_rows: Vec::new(),
            unverified: r.unverified,
            stale: r.stale,
        })
    }

    fn hybrid_cancellable(
        &self,
        query: &str,
        vector: &[f32],
        options: HybridOptions,
        cancel: Option<&CancelToken>,
    ) -> Result<HybridSession> {
        let side = match vector_set(self)? {
            Some((set, cache)) => {
                let view = options.otzaria_compat.then(|| set_view(self, &set));
                Some(Box::new(ResolverSide {
                    chunking: chunking_of(&set)?,
                    set,
                    cache,
                    view,
                    searcher: self.searcher(),
                    fields: self.fields(),
                    column_identity: chunk_key_identity(self),
                    scans: Default::default(),
                }) as Box<dyn SemanticSide>)
            }
            None => None,
        };
        crate::hybrid::hybrid_session(self, query, vector, options, side, cancel)
    }

    fn semantic_nearest(
        &self,
        points: &[Vec<f32>],
        options: &crate::nearest::NearestOptions,
        cancel: Option<&CancelToken>,
    ) -> Result<crate::nearest::NearestResult> {
        let Some((set, cache)) = vector_set(self)? else {
            return Err(Error::Unsupported(
                "semantic_nearest reads an open vector set; none is open".into(),
            ));
        };
        let points = crate::nearest::check(points, set.dims(), options).map_err(map_err)?;
        let flag = cancel.map(|c| c.flag());
        let mut resolver = live_resolver(self, &set, &cache)?;
        if options.otzaria_compat {
            resolver = resolver.with_compat(Some(set_view(self, &set)));
            if let Some(need_rows) = resolver
                .plan(options.books.as_deref(), flag.as_deref())
                .map_err(map_err)?
            {
                return Ok(crate::nearest::NearestResult {
                    need_rows,
                    generation: set.generation(),
                    ..Default::default()
                });
            }
        }
        match crate::nearest::run(&set, &resolver, &points, options, flag.as_deref())
            .map_err(map_err)?
        {
            Ok(r) => {
                cache.lock().unwrap_or_else(|e| e.into_inner()).search_done();
                Ok(r)
            }
            Err(need_rows) => Ok(crate::nearest::NearestResult {
                need_rows,
                generation: set.generation(),
                ..Default::default()
            }),
        }
    }
}

/// The recipe the index's `chunk_key` column was written under (None:
/// no column, or keys never set).
fn chunk_key_identity(index: &LineIndex) -> Option<u64> {
    index.field(CHUNK_KEY_FIELD)?;
    let text = std::fs::read_to_string(index.dir().join(CHUNK_KEYS_FILE)).ok()?;
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()?
        .get("identity")?
        .as_u64()
}

/// The resolver over the current snapshot for `set` (its chunking, else
/// the production recipe).
fn live_resolver<'a>(
    index: &LineIndex,
    set: &SegmentSet,
    cache: &'a Mutex<ResolverCache>,
) -> Result<LiveResolver<'a>> {
    LiveResolver::new(
        index.searcher(),
        index.fields(),
        chunking_of(set)?,
        chunk_key_identity(index),
        cache,
    )
    .map_err(map_err)
}

/// The view of the open set plans are made with (Otzaria-compat), opened
/// once per open set.
fn set_view(index: &LineIndex, set: &Arc<SegmentSet>) -> Arc<SetView> {
    let vectors = index.extension::<VectorCache>();
    let mut state = vectors.state.lock().unwrap_or_else(|e| e.into_inner());
    match &state.view {
        Some(view) if state.set.as_ref().is_some_and(|s| Arc::ptr_eq(s, set)) => view.clone(),
        _ => {
            let view = Arc::new(SetView::new(set.clone()));
            if state.set.as_ref().is_some_and(|s| Arc::ptr_eq(s, set)) {
                state.view = Some(view.clone());
            }
            view
        }
    }
}

/// The open set and the resolver's caches (reopened after `release_memory`).
fn vector_set(index: &LineIndex) -> Result<Option<(Arc<SegmentSet>, Arc<Mutex<ResolverCache>>)>> {
    let vectors = index.extension::<VectorCache>();
    let mut state = vectors.state.lock().unwrap();
    if state.set.is_none() {
        if let Some(path) = state.path.clone() {
            state.set = Some(Arc::new(SegmentSet::open(&path).map_err(map_err)?));
        }
    }
    Ok(state.set.clone().map(|s| (s, state.resolver.clone())))
}

/// The set's chunking recipe (else the production recipe).
fn chunking_of(set: &SegmentSet) -> Result<seforim_vectors::chunker::ChunkerConfig> {
    match set.chunking_identity() {
        Some(id) => seforim_vectors::chunker::ChunkerConfig::by_identity(id).ok_or_else(|| {
            Error::Unsupported(format!(
                "chunking identity {id} is not a recipe this build implements"
            ))
        }),
        None => Ok(seforim_vectors::chunker::ChunkerConfig::production()),
    }
}

/// Where the recipe of the `chunk_key` column is recorded (Otzaria's index
/// metadata `chunk_key_*`): `{"identity": <the production chunking's identity>}`.
/// Written by the host's writer rule (otzaria-compat), read by the resolver.
pub const CHUNK_KEYS_FILE: &str = "chunk_keys.json";

/// The semantic columns the resolver reads by name, when the host's schema
/// declares them (Otzaria's `chunkKey`, `lineHash`, `textHash`, `lineCheck`;
/// written by otzaria-compat through the writer's hook). Usage that leaves
/// the core with the resolver.
pub const CHUNK_KEY_FIELD: &str = "chunk_key";
pub const LINE_HASH_FIELD: &str = "line_hash";
pub const TEXT_HASH_FIELD: &str = "text_hash";
pub const LINE_CHECK_FIELD: &str = "line_check";
/// Every window past a line's first: [`seforim_vectors::chunker::window_column_value`]
/// (so a window hit is resolved without reading the line's text).
pub const WINDOW_KEYS_FIELD: &str = "window_keys";

/// The engine's sample line schema plus the semantic columns above, for
/// tests and examples (Otzaria's line profile declares the same columns).
#[doc(hidden)]
pub fn sample_line_spec(positions: bool, keep_marks: bool) -> crate::engine::schema::SchemaSpec {
    let mut spec = crate::engine::schema::sample_line_spec(positions, keep_marks);
    for name in [CHUNK_KEY_FIELD, LINE_HASH_FIELD, TEXT_HASH_FIELD, LINE_CHECK_FIELD, WINDOW_KEYS_FIELD] {
        spec.fields.push(crate::engine::schema::FieldSpec {
            name: name.to_string(),
            field_type: crate::engine::schema::FieldType::U64,
            indexed: false,
            fast: true,
            stored: false,
            positions: false,
            tokenizer: None,
        });
    }
    spec
}

/// A line index on [`sample_line_spec`] (tests and examples).
#[doc(hidden)]
pub fn create_sample(
    dir: &std::path::Path,
    options: crate::engine::IndexOptions,
) -> crate::engine::Result<crate::engine::LineIndex> {
    crate::engine::LineIndex::create(dir, &sample_line_spec(options.positions, options.keep_marks))
}

/// The hybrid session's semantic side: the resolver over the session's
/// snapshot and the open set (the scans kept while it waits for host rows).
struct ResolverSide {
    set: Arc<SegmentSet>,
    cache: Arc<Mutex<ResolverCache>>,
    /// Otzaria-compat: the view plans are made with.
    view: Option<Arc<SetView>>,
    searcher: tantivy::Searcher,
    fields: LineFields,
    chunking: seforim_vectors::chunker::ChunkerConfig,
    column_identity: Option<u64>,
    /// Scans kept while the resolver waits for host rows, by request.
    scans: std::collections::HashMap<(usize, Option<Vec<u64>>), ScannedLines>,
}

impl ResolverSide {
    fn resolver(&self) -> seforim_vectors::Result<LiveResolver<'_>> {
        LiveResolver::new(
            self.searcher.clone(),
            self.fields,
            self.chunking.clone(),
            self.column_identity,
            &self.cache,
        )
    }
}

/// The session's pages are done: so are the rows they were read from.
impl Drop for ResolverSide {
    fn drop(&mut self) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .search_done();
    }
}

impl SemanticSide for ResolverSide {
    fn lines(
        &mut self,
        vector: &[f32],
        opts: &SemanticOptions,
        cancel: Option<&CancelToken>,
    ) -> std::result::Result<std::result::Result<LineResult, Vec<u64>>, seforim_vectors::Error>
    {
        let flag = cancel.map(|c| c.flag());
        let key = (opts.k, opts.books.clone());
        let mut scans = std::mem::take(&mut self.scans);
        let out = (|| {
            let mut resolver = self.resolver()?;
            if opts.otzaria_compat {
                // Otzaria-compat: planned first (from the cache once made)
                resolver = resolver.with_compat(self.view.clone());
                if let Some(rows) = resolver.plan(opts.books.as_deref(), flag.as_deref())? {
                    return Ok(Err(rows));
                }
            }
            let scanned = match scans.remove(&key) {
                Some(s) => s,
                None => self
                    .set
                    .scan_lines(vector, &resolver, opts, flag.as_deref())?,
            };
            match scanned.resolve(&resolver, opts, false, flag.as_deref())? {
                Resolved::Done(r) => Ok(Ok(r)),
                Resolved::NeedRows(rows) => {
                    scans.insert(key.clone(), scanned);
                    Ok(Err(rows))
                }
            }
        })();
        self.scans = scans;
        out
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn forget_scans(&mut self) {
        self.scans.clear();
    }
}

/// Host rows a hybrid session's semantic resolver asked for
/// ([`HybridStep::NeedRows`]).
pub trait HybridRows {
    /// Keeps `rows` for the session's generation of the index (no semantic
    /// side: nothing to do).
    fn add_rows(&mut self, rows: Vec<HostRow>) -> Result<()>;
}

impl HybridRows for HybridSession {
    fn add_rows(&mut self, rows: Vec<HostRow>) -> Result<()> {
        let Some(side) = self
            .semantic_side_mut()
            .and_then(|s| s.as_any_mut().downcast_mut::<ResolverSide>())
        else {
            return Ok(());
        };
        let generation = side.resolver().map_err(map_err)?.generation();
        side.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .add_rows(generation, rows);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{IndexOptions, LineDoc};
    use seforim_vectors::fusion;

    /// The test words of FtsLib syntax `q` (`ftslib-syntax` links its own copy
    /// of the engine: its words cross over as JSON).
    fn cross(t: &[ftslib_syntax::WordSpecOf]) -> Vec<crate::engine::WordSpec> {
        serde_json::from_value(serde_json::to_value(t).unwrap()).unwrap()
    }

    mod test_syntax {
        use crate::engine::SearchOptions;
        pub fn opts(q: &str) -> SearchOptions {
            let o = ftslib_syntax::opts(q);
            SearchOptions {
                terms: super::cross(&o.terms),
                line_regex: o.line_regex,
                ..Default::default()
            }
        }
        pub fn opts_plain(q: &str) -> SearchOptions {
            SearchOptions {
                terms: super::cross(&ftslib_syntax::opts_plain(q).terms),
                ..Default::default()
            }
        }
    }

    fn axis(a: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; 8];
        v[a] = 1.0;
        v
    }

    /// Line 4 of [`index_with_vectors`]: a long line (two windows).
    fn long_line() -> String {
        let words: String = (0..120).map(|i| format!(" w{i:03}")).collect();
        format!("alpha{words}")
    }

    /// The rows of [`index_with_vectors`] (book 10: lines 1, 2; book 20: 3, 4).
    fn rows() -> Vec<(u64, String)> {
        vec![
            (1, "alpha beta".into()),
            (2, "beta gamma".into()),
            (3, "gamma delta".into()),
            (4, long_line()),
        ]
    }

    /// The real chunk key column value of each line of `rows` (one book).
    fn real_values(rows: &[&str]) -> Vec<u64> {
        let raw: Vec<&[u8]> = rows.iter().map(|r| r.as_bytes()).collect();
        seforim_vectors::chunker::book_column_values(&raw, &[]).concat()
    }

    /// The key of window `window` (past the first) of the line `text`.
    fn window_value(text: &str, window: u8) -> u64 {
        use seforim_vectors::chunker::{row_lines, Chunker, LineRef};
        let lines = row_lines(text.as_bytes(), &[]);
        let refs = [LineRef {
            text: &lines[0].0,
            section: 0,
        }];
        Chunker::production()
            .window_keys(&refs, 0)
            .into_iter()
            .find(|&(w, _)| w == window)
            .unwrap()
            .1
            .column_value()
    }

    /// Lines 1..4 (books 10, 20) indexed with their chunk keys; an Otzaria set
    /// (one base `.oxv`) holding books `id:10` (line ordinals 0, 1) and `id:20`
    /// (0, 1, a second window of ordinal 1 on axis 5), keyed by the lines' real
    /// keys (production recipe).
    fn index_with_vectors(tmp: &Path) -> LineIndex {
        index_with_vectors_scoped(tmp, |_| None)
    }

    /// [`index_with_vectors`] with each line's scope key from `scope` (its section).
    fn index_with_vectors_scoped(tmp: &Path, scope: impl Fn(u64) -> Option<u64>) -> LineIndex {
        use seforim_vectors::oxv::{TestBook, TestCodec, TestSegment, TestSlot};
        let index = crate::semantic::create_sample(&tmp.join("index"), IndexOptions::default()).unwrap();
        let rows = rows();
        let books = [(10u64, &rows[..2]), (20, &rows[2..])];
        {
            let mut w = index.writer(50_000_000, 1).unwrap();
            let mut position = 0;
            for (book, lines) in books {
                let ids: Vec<u64> = lines.iter().map(|l| l.0).collect();
                let raw: Vec<&[u8]> = lines.iter().map(|l| l.1.as_bytes()).collect();
                crate::chunk_columns::set_book_chunk_keys(&mut w, &ids, &raw, &[]).unwrap();
                for (id, text) in lines {
                    w.add(&LineDoc {
                        line_id: *id,
                        position,
                        book_id: book,
                        text: text.clone(),
                        scope_key: scope(*id),
                        no_cross: false,
                        extra: Vec::new(),
                    })
                    .unwrap();
                    position += 1;
                }
            }
            w.commit(None).unwrap();
        }
        let v10 = real_values(&["alpha beta", "beta gamma"]);
        let long = long_line();
        let v20 = real_values(&["gamma delta", &long]);
        let slot = |key: u64, hint: u32, window: u8, a: usize| TestSlot {
            key,
            hint,
            window,
            vector: axis(a),
        };
        let seg = TestSegment {
            dims: 8,
            codec: TestCodec::F32,
            delta: false,
            from: 0,
            to: 1,
            tag: "v1".into(),
            books: vec![
                TestBook {
                    name: "id:10".into(),
                    slots: vec![slot(v10[0], 0, 0, 1), slot(v10[1], 1, 0, 2)],
                    ..Default::default()
                },
                TestBook {
                    name: "id:20".into(),
                    slots: vec![
                        slot(v20[0], 0, 0, 3),
                        slot(v20[1], 1, 0, 4),
                        slot(window_value(&long, 1), 1, 1, 5),
                    ],
                    ..Default::default()
                },
            ],
            occurrences: vec![],
            tombstones: vec![],
        };
        let oxv = tmp.join("lib.oxv");
        seforim_vectors::oxv::write_segment(&oxv, &seg).unwrap();
        index.open_vectors(&oxv).unwrap();
        index
    }

    /// A semantic search, the rows given from [`rows`] when the resolver asks.
    fn sem(index: &LineIndex, q: &[f32], opts: &SemanticOptions) -> SemanticResult {
        loop {
            let r = index.semantic_search(q, opts, None).unwrap();
            if r.need_rows.is_empty() {
                return r;
            }
            index
                .add_semantic_rows(host_rows(&r.need_rows, &rows()))
                .unwrap();
        }
    }

    fn host_rows(ids: &[u64], rows: &[(u64, String)]) -> Vec<HostRow> {
        let given: Vec<HostRow> = rows
            .iter()
            .filter(|(id, _)| ids.contains(id))
            .map(|(id, t)| HostRow {
                line_id: *id,
                raw: t.as_bytes().to_vec(),
                notes: Vec::new(),
            })
            .collect();
        assert_eq!(
            given.len(),
            ids.len(),
            "rows asked for unknown lines {ids:?}"
        );
        given
    }

    /// Book 30 of `rows` (+ `notes`, database `lineIndex`) indexed with its
    /// chunk keys, a set holding window 1 of the line `target` (its book_lines
    /// ordinal), keyed as Otzaria keys it from the WHOLE book; the hit's line
    /// and the window-1 key the line has when its row is read alone.
    /// `windows`: the index has the `window_keys` column (no row is asked for);
    /// without it the whole book is asked for in one round.
    fn whole_book_case(
        tmp: &Path,
        rows: &[&[u8]],
        notes: &[seforim_vectors::chunker::BookNote],
        target: usize,
        windows: bool,
    ) -> (Option<u64>, u64, u64) {
        use seforim_vectors::chunker::{book_lines, row_lines, Chunker, LineRef};
        use seforim_vectors::oxv::{TestBook, TestCodec, TestSegment, TestSlot};
        let options = IndexOptions::default();
        let mut spec = crate::semantic::sample_line_spec(options.positions, options.keep_marks);
        if !windows {
            spec.fields.retain(|f| f.name != crate::semantic::WINDOW_KEYS_FIELD);
        }
        let index = crate::engine::LineIndex::create(&tmp.join("index"), &spec).unwrap();
        let ids: Vec<u64> = (0..rows.len() as u64).map(|i| 300 + i).collect();
        {
            let mut w = index.writer(50_000_000, 1).unwrap();
            crate::chunk_columns::set_book_chunk_keys(&mut w, &ids, rows, notes).unwrap();
            for (i, raw) in rows.iter().enumerate() {
                let text = String::from_utf8_lossy(raw).into_owned();
                w.add(&LineDoc {
                    line_id: ids[i],
                    position: i as u64,
                    book_id: 30,
                    text,
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                })
                .unwrap();
            }
            w.commit(None).unwrap();
        }
        let lines = book_lines(rows, notes);
        let window1 = |text: &str| {
            let refs = [LineRef { text, section: 0 }];
            Chunker::production()
                .window_keys(&refs, 0)
                .into_iter()
                .find(|&(w, _)| w == 1)
                .unwrap()
                .1
        };
        let key = window1(&lines[target].text);
        let row = lines[target].row;
        let own: Vec<_> = notes
            .iter()
            .filter(|n| n.line_index == row as i64)
            .cloned()
            .map(|mut n| {
                n.line_index = 0;
                n
            })
            .collect();
        let alone = window1(&row_lines(rows[row], &own)[lines[target].sub].0);
        let seg = TestSegment {
            dims: 8,
            codec: TestCodec::F32,
            delta: false,
            from: 0,
            to: 1,
            tag: "v1".into(),
            books: vec![TestBook {
                name: "id:30".into(),
                slots: vec![TestSlot {
                    key: key.column_value(),
                    hint: target as u32,
                    window: 1,
                    vector: axis(1),
                }],
                ..Default::default()
            }],
            occurrences: vec![],
            tombstones: vec![],
        };
        let oxv = tmp.join("lib.oxv");
        seforim_vectors::oxv::write_segment(&oxv, &seg).unwrap();
        index.open_vectors(&oxv).unwrap();
        let mut rounds = 0;
        let hit = loop {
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
            if r.need_rows.is_empty() {
                break r.hits.first().map(|h| h.line_id);
            }
            assert!(!windows, "the window column: no row is asked for");
            rounds += 1;
            assert!(rounds < 3, "one round of host rows");
            let mut need = r.need_rows.clone();
            need.sort_unstable();
            assert_eq!(need, ids, "the whole book is asked for");
            let given = r
                .need_rows
                .iter()
                .map(|&id| {
                    let i = (id - 300) as usize;
                    HostRow {
                        line_id: id,
                        raw: rows[i].to_vec(),
                        notes: notes
                            .iter()
                            .filter(|n| n.line_index == i as i64)
                            .cloned()
                            .collect(),
                    }
                })
                .collect();
            index.add_semantic_rows(given).unwrap();
        };
        (hit, key.column_value(), alone.column_value())
    }

    /// Otzaria reads a line from its whole book: a note of a later row is
    /// placed by an earlier row holding `\n` (the long line keeps no note),
    /// and the first row's BOM is dropped only when a `data:` is anywhere in
    /// the book. Both resolve as Otzaria keyed them (the note case would not
    /// from its row alone; the BOM reaches no key).
    #[test]
    fn a_line_is_read_from_its_whole_book() {
        let long = long_line();
        // the note: lineIndex 1 (the long row) lands on row 0's second piece
        let note = seforim_vectors::chunker::BookNote {
            line_index: 1,
            char_pos: -1,
            has_marker: false,
            body: "a note body of several words".into(),
        };
        let rows: [&[u8]; 2] = [b"first piece\nsecond piece", long.as_bytes()];
        for windows in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let (hit, whole, alone) = whole_book_case(tmp.path(), &rows, &[note.clone()], 2, windows);
            assert_ne!(whole, alone, "the case must tell the two reads apart");
            assert_eq!(hit, Some(301));
        }
        // the BOM: first row long with a BOM, a later row holds `data:`
        let tmp = tempfile::tempdir().unwrap();
        let first = [b"\xEF\xBB\xBF".as_slice(), long.as_bytes()].concat();
        let rows: [&[u8]; 2] = [&first, b"see data:x here"];
        let (hit, whole, alone) = whole_book_case(tmp.path(), &rows, &[], 0, false);
        let windows_tmp = tempfile::tempdir().unwrap();
        assert_eq!(whole_book_case(windows_tmp.path(), &rows, &[], 0, true).0, hit);
        // the line's text loses the BOM only with the book's `data:` row; no key sees it
        // (the embedded text is trimmed of U+FEFF, as JavaScript's trim)
        assert_eq!(whole, alone);
        assert_eq!(hit, Some(300));
        assert_ne!(
            seforim_vectors::chunker::book_lines(&rows, &[])[0].text,
            seforim_vectors::chunker::book_lines(&rows[..1], &[])[0].text
        );
    }


    /// A nearest search, the rows given from [`rows`] when the resolver asks.
    fn nearest(
        index: &LineIndex,
        points: &[Vec<f32>],
        opts: &crate::nearest::NearestOptions,
    ) -> crate::nearest::NearestResult {
        loop {
            let r = index.semantic_nearest(points, opts, None).unwrap();
            if r.need_rows.is_empty() {
                return r;
            }
            index
                .add_semantic_rows(host_rows(&r.need_rows, &rows()))
                .unwrap();
        }
    }

    fn mix(parts: &[(usize, f32)]) -> Vec<f32> {
        let mut v = vec![0.0f32; 8];
        for &(a, x) in parts {
            v[a] = x;
        }
        v
    }

    /// Otzaria's `semantic_nearest` (otzaria_search_engine 7.6.1): its limits, pools,
    /// rescoring, exclusions, min score and window penalty.
    #[test]
    fn semantic_nearest_is_otzarias() {
        use crate::nearest::{LineSpan, NearestOptions, NearestPool};
        let tmp = tempfile::tempdir().unwrap();
        let bare =
            crate::semantic::create_sample(&tmp.path().join("bare"), IndexOptions::default()).unwrap();
        assert!(bare
            .semantic_nearest(&[axis(1)], &NearestOptions::default(), None)
            .is_err());
        let index = index_with_vectors(tmp.path());
        let top1 = NearestOptions {
            top_k: 1,
            ..Default::default()
        };
        // Otzaria's input checks
        for (points, opts) in [
            (vec![], top1.clone()),
            (vec![axis(1); 65], top1.clone()),
            (vec![axis(1)], NearestOptions { top_k: 0, ..Default::default() }),
            (vec![axis(1)], NearestOptions { top_k: 2_001, ..Default::default() }),
            (vec![axis(1)], NearestOptions { max_candidates: 0, ..Default::default() }),
            (vec![axis(1)], NearestOptions { max_candidates: 5_001, ..Default::default() }),
            (vec![axis(1)], NearestOptions { books: Some(vec![]), ..Default::default() }),
            (vec![vec![1.0; 7]], top1.clone()),
            (vec![vec![0.0; 8]], top1.clone()),
            (vec![mix(&[(1, f32::NAN)])], top1.clone()),
        ] {
            assert!(index.semantic_nearest(&points, &opts, None).is_err(), "{points:?} {opts:?}");
        }
        // per point: one list each, in the points' order; a vector not of unit length is scaled
        let r = nearest(
            &index,
            &[mix(&[(3, 2.0)]), axis(1)],
            &NearestOptions { pool: NearestPool::PerPoint, ..top1.clone() },
        );
        assert!(r.hits.is_empty() && !r.truncated);
        let lists: Vec<Vec<(u64, u32)>> = r
            .per_point
            .iter()
            .map(|l| l.iter().map(|h| (h.line_id, h.point)).collect())
            .collect();
        // line 1's vector also resolves to line 2 (the two short lines share one chunk
        // key): one vector, several lines, as Otzaria's resolver returns them
        assert_eq!(lists, vec![vec![(3, 0)], vec![(1, 1), (2, 1)]]);
        assert_eq!(r.unresolved, 0);
        assert!((r.per_point[0][0].score - 1.0).abs() < 1e-5);
        // best: one pool, rescored; every point's score with rescore
        let r = nearest(
            &index,
            &[axis(3), axis(1)],
            &NearestOptions { rescore: true, ..top1.clone() },
        );
        let got: Vec<(u64, u32)> = r.hits.iter().map(|h| (h.line_id, h.point)).collect();
        assert_eq!(got.len(), 3);
        assert!(got.contains(&(3, 0)) && got.contains(&(1, 1)) && got.contains(&(2, 1)), "{got:?}");
        for h in &r.hits {
            let want = if h.line_id == 3 { [1.0, 0.0] } else { [0.0, 1.0] };
            let scores: Vec<f32> = h.point_scores.iter().map(|s| s.unwrap()).collect();
            assert!((scores[0] - want[0]).abs() < 1e-5 && (scores[1] - want[1]).abs() < 1e-5, "{h:?}");
        }
        // a point that missed a vector's top-k still scores it best: line 4, found by point
        // 0 alone, is point 1's
        let p0 = mix(&[(4, 0.6), (1, 0.55), (2, 0.58)]);
        let p1 = mix(&[(3, 0.7), (4, 0.69)]);
        let r = nearest(&index, &[p0.clone(), p1.clone()], &top1);
        let line4 = r.hits.iter().find(|h| h.line_id == 4).expect("line 4");
        let unit = |v: &[f32]| v[4] / v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert_eq!(line4.point, 1);
        assert!((line4.score - unit(&p1)).abs() < 1e-4, "{line4:?}");
        assert!(line4.point_scores.is_empty());
        // without rescoring across points (one point): its own score
        let r = nearest(&index, &[p0.clone()], &top1);
        assert!((r.hits[0].score - unit(&p0)).abs() < 1e-4);
        // the pool cut to max_candidates, best first
        let r = nearest(
            &index,
            &[axis(3), mix(&[(1, 0.9), (2, 0.1)])],
            &NearestOptions { max_candidates: 1, ..top1.clone() },
        );
        assert!(r.truncated);
        assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![3]);
        // excluded spans and min_score drop lines after resolution
        let all = NearestOptions { top_k: 5, ..Default::default() };
        let q = mix(&[(3, 0.8), (4, 0.6)]);
        let r = nearest(&index, &[q.clone()], &all);
        assert_eq!(r.hits.iter().map(|h| h.line_id).take(2).collect::<Vec<_>>(), vec![3, 4]);
        let r = nearest(
            &index,
            &[q.clone()],
            &NearestOptions {
                exclude: vec![LineSpan { book_id: 20, from_line: 3, to_line: 3 }],
                min_score: Some(0.5),
                ..all.clone()
            },
        );
        assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![4]);
        // the book filter
        let r = nearest(&index, &[q], &NearestOptions { books: Some(vec![10]), ..all.clone() });
        assert!(r.hits.iter().all(|h| h.book_id == 10) && !r.hits.is_empty());
        // a line's second window: the window penalty, in its score and point_scores
        let r = nearest(&index, &[axis(5)], &NearestOptions { rescore: true, ..top1.clone() });
        assert_eq!((r.hits[0].line_id, r.hits[0].matched_window), (4, 1));
        assert!((r.hits[0].score - 0.96).abs() < 1e-5);
        assert!((r.hits[0].point_scores[0].unwrap() - 0.96).abs() < 1e-5);
        assert_eq!(r.unresolved, 0);
    }

    #[test]
    fn semantic_and_hybrid_on_a_line_index() {
        let tmp = tempfile::tempdir().unwrap();
        let bare =
            crate::semantic::create_sample(&tmp.path().join("bare"), IndexOptions::default()).unwrap();
        assert!(bare.vector_info().unwrap().is_none());
        assert!(bare
            .semantic_search(&[1.0; 8], &SemanticOptions::default(), None)
            .unwrap()
            .hits
            .is_empty());

        let index = index_with_vectors(tmp.path());
        let info = index.vector_info().unwrap().unwrap();
        assert_eq!(
            (
                info.dims,
                info.slots_live,
                info.books,
                info.books_mapped,
                info.books_unmapped
            ),
            (8, 5, 2, 2, 0)
        );

        // the query is line 3's own vector (not unit length: normalized): line 3 first, score 1
        let mut q = axis(3);
        q[3] = 2.0;
        let r = sem(
            &index,
            &q,
            &SemanticOptions {
                k: 2,
                ..Default::default()
            },
        );
        assert_eq!((r.hits[0].line_id, r.hits[0].book_id), (3, 20));
        assert!((r.hits[0].score - 1.0).abs() < 1e-5);
        // a second window: found by the window_keys column at once (no row asked for), 0.04 off, chunk 1
        let first = index
            .semantic_search(
                &axis(5),
                &SemanticOptions {
                    k: 1,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        assert!(
            first.need_rows.is_empty() && first.hits.first().map(|h| h.line_id) == Some(4),
            "{first:?}"
        );
        let r = sem(
            &index,
            &axis(5),
            &SemanticOptions {
                k: 1,
                ..Default::default()
            },
        );
        assert_eq!((r.hits[0].line_id, r.hits[0].chunk), (4, 1));
        assert!((r.hits[0].score - 0.96).abs() < 1e-5);
        // book filter
        let opts = SemanticOptions {
            k: 4,
            books: Some(vec![10]),
            ..Default::default()
        };
        let r = sem(&index, &axis(3), &opts);
        assert!(r.hits.iter().all(|h| h.book_id == 10) && r.hits.len() == 2);
        // cancelled
        let token = CancelToken::new();
        token.cancel();
        assert!(matches!(
            index.semantic_search(&axis(3), &SemanticOptions::default(), Some(&token)),
            Err(Error::Cancelled)
        ));
        // hybrid: the semantic-only line joins the lexical ones
        let balanced = HybridOptions {
            ranking: RankingProfile::balanced(),
            ..Default::default()
        };
        let mut h = index.hybrid("alpha", &axis(3), balanced).unwrap();
        let p = page(&mut h, 0, 10, &[]);
        let mut got: Vec<u64> = p.hits.iter().map(|f| f.line_id).collect();
        got.sort_unstable();
        assert!(
            got.contains(&1) && got.contains(&4) && got.contains(&3),
            "{got:?}"
        );
        let three = p.hits.iter().find(|f| f.line_id == 3).unwrap();
        assert_eq!(
            (three.source, three.position, three.book_id),
            ("semantic", None, 20)
        );
        let one = p.hits.iter().find(|f| f.line_id == 1).unwrap();
        let both = if one.semantic.is_some() { 0.10 } else { 0.0 };
        let want = 0.7 * fusion::normalize_bm25(one.lexical.unwrap(), 10.0)
            + 0.3 * one.semantic.map_or(0.0, fusion::normalize_cosine)
            + both;
        assert!((one.fused - want).abs() < 1e-6);
        // Otzaria's defaults (RRF k 60, threshold 0.55): the lexical lines 1 and 4 and line 3
        // (cosine 1); the other semantic lines (cosine 0 -> 0.5 < 0.55) left out
        let p = page(
            &mut index
                .hybrid("alpha", &axis(3), HybridOptions::default())
                .unwrap(),
            0,
            10,
            &[],
        );
        assert_eq!(p.hits.iter().filter(|f| f.lexical.is_some()).count(), 2);
        let three = p.hits.iter().find(|f| f.line_id == 3).unwrap();
        assert!((three.fused - 1.0 / 61.0).abs() < 1e-7, "{three:?}");
        // the foundational books (book 20): its line gets the profile's 0.002, and the
        // foundational query (share 0.5 of top_k) adds its lines the main query lacked
        let f = HybridOptions {
            foundational_books: Some(vec![20]),
            ..Default::default()
        };
        let p = page(&mut index.hybrid("alpha", &axis(3), f).unwrap(), 0, 10, &[]);
        let three = p.hits.iter().find(|f| f.line_id == 3).unwrap();
        assert!(
            (three.fused - (1.0 / 61.0 + 0.002)).abs() < 1e-7,
            "{three:?}"
        );
        assert!(
            p.exhausted,
            "5 vectors < top_k 42: the semantic side ran out"
        );
        // an exact query (a quoted phrase: alpha 1) skips the semantic side: lexical only
        let p = page(
            &mut index
                .hybrid("\"alpha\"", &axis(3), HybridOptions::default())
                .unwrap(),
            0,
            10,
            &[],
        );
        assert!(
            p.hits.iter().all(|f| f.source == "lexical") && !p.hits.is_empty(),
            "{:?}",
            p.hits
        );

        // a bad set path is an error; closing forgets the set
        assert!(index.open_vectors(&tmp.path().join("missing")).is_err());
        index.close_vectors();
        assert!(index.vector_info().unwrap().is_none());
    }

    /// A page of `s`, the line texts given from `texts` when the session asks.
    fn page(s: &mut HybridSession, offset: u32, limit: u32, texts: &[(u64, &str)]) -> HybridPage {
        loop {
            match s.page(offset, limit, None).unwrap() {
                HybridStep::Page(p) => return p,
                HybridStep::NeedTexts(ids) => {
                    let given: Vec<(u64, String)> = texts
                        .iter()
                        .filter(|(id, _)| ids.contains(id))
                        .map(|(id, t)| (*id, t.to_string()))
                        .collect();
                    assert_eq!(
                        given.len(),
                        ids.len(),
                        "texts asked for unknown lines {ids:?}"
                    );
                    s.add_texts(given);
                }
                HybridStep::NeedRows(ids) => {
                    let mut rows: Vec<(u64, String)> =
                        texts.iter().map(|(id, t)| (*id, t.to_string())).collect();
                    rows.extend(
                        super::tests::rows()
                            .into_iter()
                            .filter(|(id, _)| !texts.iter().any(|t| t.0 == *id)),
                    );
                    s.add_rows(host_rows(&ids, &rows)).unwrap();
                }
            }
        }
    }

    fn tantivy_scores(
        index: &LineIndex,
        q: &dyn tantivy::query::Query,
    ) -> std::collections::HashMap<u64, f32> {
        let searcher = index.searcher();
        let top = searcher
            .search(
                q,
                &tantivy::collector::TopDocs::with_limit(100).order_by_score(),
            )
            .unwrap();
        top.into_iter()
            .map(|(s, a)| {
                let ids = crate::engine::index::fast_u64(
                    searcher.segment_reader(a.segment_ord),
                    index.fields().line_id,
                )
                .unwrap();
                (ids.first(a.doc_id).unwrap(), s)
            })
            .collect()
    }

    const LINES: [(u64, &str); 6] = [
        (1, "alpha beta gamma delta"),
        (2, "beta alpha"),
        (3, "alpha beta alpha beta"),
        (4, "gamma"),
        (5, "alphabet beta"),
        (6, "alpha beta"),
    ];

    fn build(positions: bool) -> (tempfile::TempDir, LineIndex) {
        let tmp = tempfile::tempdir().unwrap();
        let index = crate::semantic::create_sample(
            tmp.path(),
            IndexOptions {
                positions,
                ..IndexOptions::default()
            },
        )
        .unwrap();
        {
            let mut w = index.writer(50_000_000, 1).unwrap();
            for (i, &(id, text)) in LINES.iter().enumerate() {
                let book = if id == 6 { 2 } else { 1 };
                if id == 6 {
                    crate::chunk_columns::test_chunk_keys(&mut w, 6, vec![1]);
                }
                let doc = LineDoc {
                    line_id: id,
                    position: i as u64,
                    book_id: book,
                    text: text.into(),
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                };
                w.add(&doc).unwrap();
            }
            w.commit(None).unwrap();
        }
        // a vector set (never scanned by the lexical-only sessions below)
        let oxv = tmp.path().join("vec.oxv");
        seforim_vectors::oxv::write_test_segment(
            &oxv,
            8,
            false,
            "v1",
            &[("id:2", vec![(0, 0, axis(1))])],
        )
        .unwrap();
        index.open_vectors(&oxv).unwrap();
        (tmp, index)
    }

    fn lexonly() -> HybridOptions {
        HybridOptions {
            retrieval: RetrievalMode::LexicalOnly,
            ..Default::default()
        }
    }

    /// Issue #18, Otzaria's hybrid lexical side: its exact query's BM25 over
    /// the whole index (tantivy's own TermQuery / PhraseQuery: Otzaria's
    /// queries), the best `window` lines, the book filter, the window growing
    /// as Otzaria grows it; the phrase of an index without positions scored
    /// from the line texts, equal to the positions index's phrase BM25.
    #[test]
    fn hybrid_session_is_otzarias() {
        use tantivy::query::{PhraseQuery, TermQuery};
        use tantivy::schema::IndexRecordOption;
        use tantivy::Term;
        let (_t, index) = build(true);
        let field = index.fields().text;
        let term = |w: &str| Term::from_field_text(field, w);

        // one word: TermQuery without frequencies, best first; lexical only: alpha 1
        let want = tantivy_scores(
            &index,
            &TermQuery::new(term("alpha"), IndexRecordOption::Basic),
        );
        let balanced = || HybridOptions {
            ranking: RankingProfile::balanced(),
            ..lexonly()
        };
        let mut s = index.hybrid("alpha", &[], balanced()).unwrap();
        let p = page(&mut s, 0, 10, &[]);
        assert_eq!(
            (
                p.hits.len(),
                p.meta.lexical_total,
                p.more,
                p.window,
                p.exhausted
            ),
            (4, 4, false, 21, true)
        );
        let mut by_score: Vec<(u64, f32)> = want.iter().map(|(&k, &v)| (k, v)).collect();
        by_score.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        assert_eq!(
            p.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            by_score.iter().map(|x| x.0).collect::<Vec<_>>()
        );
        for h in &p.hits {
            let bm25 = h.lexical.unwrap();
            assert!((bm25 - want[&h.line_id]).abs() < 1e-5);
            // the mode that ran is lexical only: alpha 1 (coordinator.rs `fuse`)
            assert!((h.fused - fusion::normalize_bm25(bm25, 10.0)).abs() < 1e-6);
            assert_eq!(h.source, "lexical");
        }

        // two words: the exact phrase's BM25 (PhraseQuery), lines 1, 3, 6
        let want = tantivy_scores(&index, &PhraseQuery::new(vec![term("alpha"), term("beta")]));
        assert_eq!(want.len(), 3);
        let mut s = index.hybrid("alpha beta", &[], lexonly()).unwrap();
        let all = page(&mut s, 0, 10, &[]);
        assert_eq!(all.hits.len(), 3);
        for h in &all.hits {
            assert!((h.lexical.unwrap() - want[&h.line_id]).abs() < 1e-5);
        }
        // pages: limit 1 asks a window of 3 (2 * (0 + 1) + 1), then 2 * 3
        let mut s = index.hybrid("alpha beta", &[], lexonly()).unwrap();
        let p0 = page(&mut s, 0, 1, &[]);
        assert_eq!(
            (p0.window, p0.more, p0.hits[0].line_id),
            (3, true, all.hits[0].line_id)
        );
        let p2 = page(&mut s, 2, 1, &[]);
        assert_eq!(
            (p2.window, p2.more, p2.hits[0].line_id),
            (7, false, all.hits[2].line_id)
        );
        // the book filter
        let mut s = index
            .hybrid(
                "alpha beta",
                &[],
                HybridOptions {
                    books: Some(vec![2]),
                    ..lexonly()
                },
            )
            .unwrap();
        let p = page(&mut s, 0, 10, &[]);
        assert_eq!(
            p.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![6]
        );
        assert_eq!(p.meta.lexical_total, 1);

        // an index without positions: the same phrase scores, from the texts
        let (_t2, flat) = build(false);
        let mut s = flat.hybrid("alpha beta", &[], lexonly()).unwrap();
        assert!(
            matches!(s.page(0, 10, None).unwrap(), HybridStep::NeedTexts(ids) if ids == vec![1, 2, 3, 6])
        );
        let p = page(&mut s, 0, 10, &LINES);
        assert_eq!(
            p.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            all.hits.iter().map(|h| h.line_id).collect::<Vec<_>>()
        );
        for h in &p.hits {
            assert!(
                (h.lexical.unwrap() - want[&h.line_id]).abs() < 1e-4,
                "{} {:?} {}",
                h.line_id,
                h.lexical,
                want[&h.line_id]
            );
        }
    }

    fn opts(retrieval: RetrievalMode) -> HybridOptions {
        HybridOptions {
            retrieval,
            ..Default::default()
        }
    }

    /// otzaria_search_engine `semantic_lexical_fallback_response`: no vector
    /// set open. Hybrid / lexical only: the lexical search's page, fused
    /// 1 / (rank on the page + 1), no lexical score, exact counts; semantic
    /// only: no result, the lexical count.
    #[test]
    fn hybrid_fallback_without_a_vector_set() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index_with_vectors(tmp.path());
        index.close_vectors();
        // "alpha": lines 1 ("alpha beta") and 4 (a long line), line 1 first (shorter: higher BM25)
        let mut s = index
            .hybrid("alpha", &axis(3), HybridOptions::default())
            .unwrap();
        let p0 = page(&mut s, 0, 1, &[]);
        assert_eq!(
            p0.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![1]
        );
        let h = p0.hits[0].clone();
        assert_eq!(
            (h.fused, h.lexical, h.semantic, h.source, h.position),
            (1.0, None, None, "lexical", Some(0))
        );
        assert!(p0.more);
        let m = &p0.meta;
        assert_eq!(
            (
                m.lexical_total,
                m.total_count,
                m.counts_are_exact,
                m.semantic_available
            ),
            (2, 2, true, false)
        );
        assert_eq!(
            (m.requested_mode, m.executed_mode),
            (RetrievalMode::Hybrid, RetrievalMode::LexicalOnly)
        );
        assert_eq!(
            (m.fallback_kind, m.fallback_reason.as_deref()),
            (Some("not_configured"), Some(NOT_CONFIGURED))
        );
        // the rank is the page's: the second page's first result is 1 again
        let p1 = page(&mut s, 1, 1, &[]);
        assert_eq!(
            (p1.hits[0].line_id, p1.hits[0].fused, p1.more),
            (4, 1.0, false)
        );
        // semantic only: nothing shown, the lexical side counted
        let p = page(
            &mut index
                .hybrid("alpha", &axis(3), opts(RetrievalMode::SemanticOnly))
                .unwrap(),
            0,
            10,
            &[],
        );
        assert!(p.hits.is_empty() && !p.more);
        assert_eq!(
            (
                p.meta.lexical_total,
                p.meta.total_count,
                p.meta.executed_mode
            ),
            (2, 0, RetrievalMode::SemanticOnly)
        );
        assert_eq!(p.meta.fallback_kind, Some("not_configured"));
    }

    /// Otzaria's semantic search covers user documents (its one index holds
    /// them): the hybrid session's lexical side reads the attached user index
    /// with the library, and a book filter reaches user documents too.
    #[test]
    fn hybrid_covers_user_documents() {
        use user_docs::{DocLine, UserDocsIndex, UserDocsWriter};
        let (tmp, tmp2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let index = index_with_vectors(tmp.path());
        index.close_vectors();
        let user = std::sync::Arc::new(
            user_docs::create(tmp2.path(), &crate::semantic::sample_line_spec(true, false)).unwrap(),
        );
        {
            let mut w = user.writer(50_000_000, 1).unwrap();
            let line = DocLine {
                text: "alpha gamma".into(),
                locator: 3,
                scope_key: None,
                no_cross: false,
            };
            w.put_document("c:/u.pdf", "s1", &[line]).unwrap();
            w.commit(None).unwrap();
        }
        let book = user.documents().unwrap()[0].book_id;
        index.attach_user_index(Some(user)).unwrap();
        let ids = |options: HybridOptions| -> Vec<u64> {
            let mut s = index.hybrid("alpha", &axis(3), options).unwrap();
            page(&mut s, 0, 10, &[])
                .hits
                .iter()
                .map(|h| h.line_id)
                .collect()
        };
        let all = ids(HybridOptions::default());
        assert!(all.contains(&4) && all.contains(&1), "{all:?}");
        let only_user = ids(HybridOptions {
            books: Some(vec![book]),
            ..Default::default()
        });
        assert_eq!(only_user.len(), 1, "{only_user:?}");
        assert!(
            user_docs::is_user_id(only_user[0]) && all.contains(&only_user[0]),
            "{all:?}"
        );
    }

    /// The retrieval modes (Otzaria's coordinator `fuse`): semantic only
    /// discards the lexical candidates (counted once), lexical only runs no
    /// scan; a failed semantic side degrades hybrid to lexical only.
    /// Otzaria's `lexical_count: false` (`search_semantic_with_lexical_count`): a
    /// semantic-only search skips its lexical count (with and without a vector set);
    /// other modes count regardless.
    #[test]
    fn hybrid_lexical_count_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index_with_vectors(tmp.path());
        let skip = |retrieval| HybridOptions {
            retrieval,
            lexical_count: false,
            ..Default::default()
        };
        let p = page(
            &mut index.hybrid("alpha", &axis(3), skip(RetrievalMode::SemanticOnly)).unwrap(),
            0,
            10,
            &[],
        );
        assert_eq!(p.hits[0].line_id, 3);
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (0, true));
        let p = page(
            &mut index.hybrid("alpha", &axis(3), opts(RetrievalMode::SemanticOnly)).unwrap(),
            0,
            10,
            &[],
        );
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (2, false));
        let p = page(
            &mut index.hybrid("alpha", &axis(3), skip(RetrievalMode::Hybrid)).unwrap(),
            0,
            10,
            &[],
        );
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (2, false));
        // the fallback (no set): count 0, skipped
        let bare =
            crate::semantic::create_sample(&tmp.path().join("bare"), IndexOptions::default()).unwrap();
        let p = page(
            &mut bare.hybrid("alpha", &[], skip(RetrievalMode::SemanticOnly)).unwrap(),
            0,
            10,
            &[],
        );
        assert!(p.hits.is_empty() && p.exhausted);
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (0, true));
    }

    /// Otzaria 7.6.1's per-page `lexicalCount`: a later page of a semantic-only session that
    /// skipped its count turns it on and counts (once).
    #[test]
    fn hybrid_later_page_turns_the_count_on() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index_with_vectors(tmp.path());
        let mut s = index
            .hybrid(
                "alpha",
                &axis(3),
                HybridOptions {
                    retrieval: RetrievalMode::SemanticOnly,
                    lexical_count: false,
                    ..Default::default()
                },
            )
            .unwrap();
        let p = page(&mut s, 0, 1, &[]);
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (0, true));
        s.set_lexical_count(true);
        let p = page(&mut s, 1, 1, &[]);
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (2, false));
        // counted once: turning it off again keeps the count
        s.set_lexical_count(false);
        let p = page(&mut s, 0, 1, &[]);
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (2, false));
    }

    /// The same in the lexical fallback (no vector set): skipped, then counted by a later
    /// page, and the count stays once made.
    #[test]
    fn hybrid_fallback_later_page_turns_the_count_on() {
        let tmp = tempfile::tempdir().unwrap();
        let bare =
            crate::semantic::create_sample(&tmp.path().join("bare"), IndexOptions::default()).unwrap();
        {
            let mut w = bare.writer(50_000_000, 1).unwrap();
            for (position, (id, book)) in [(1u64, 10u64), (2, 20)].iter().enumerate() {
                w.add(&LineDoc {
                    line_id: *id,
                    position: position as u64,
                    book_id: *book,
                    text: "alpha".into(),
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                })
                .unwrap();
            }
            w.commit(None).unwrap();
        }
        let mut s = bare
            .hybrid(
                "alpha",
                &[],
                HybridOptions {
                    retrieval: RetrievalMode::SemanticOnly,
                    lexical_count: false,
                    ..Default::default()
                },
            )
            .unwrap();
        let p = page(&mut s, 0, 1, &[]);
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (0, true));
        s.set_lexical_count(true);
        let p = page(&mut s, 0, 1, &[]);
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (2, false));
        s.set_lexical_count(false);
        let p = page(&mut s, 0, 1, &[]);
        assert_eq!((p.meta.lexical_total, p.meta.lexical_count_skipped), (2, false));
    }

    /// Otzaria's `grouping: SameSection` (grouping.rs `group_by_section` on the fused list,
    /// then cut to the window; a group shown once per session): lines 1 and 2 share a
    /// section, line 1 (the best) stands for it with line 2 its sibling.
    #[test]
    fn hybrid_grouping_same_section() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index_with_vectors_scoped(tmp.path(), |id| (id <= 2).then_some(1));
        let grouped = |limit| {
            let mut s = index
                .hybrid(
                    "zzz",
                    &axis(1),
                    HybridOptions {
                        retrieval: RetrievalMode::SemanticOnly,
                        grouping: Some(Grouping::SameSection),
                        ..Default::default()
                    },
                )
                .unwrap();
            let mut all = Vec::new();
            let mut offset = 0;
            loop {
                let p = page(&mut s, offset, limit, &[]);
                all.extend(p.hits.clone());
                offset += limit;
                if !p.more {
                    return all;
                }
            }
        };
        for limit in [1, 10] {
            let hits = grouped(limit);
            let ids: Vec<u64> = hits.iter().map(|h| h.line_id).collect();
            assert_eq!(ids[0], 1, "limit {limit}: {ids:?}");
            assert!(!ids.contains(&2), "the sibling is never a result: {ids:?}");
            let mut rest = ids[1..].to_vec();
            rest.sort_unstable();
            assert_eq!(rest, vec![3, 4], "limit {limit}: {ids:?}");
            assert_eq!(hits[0].merged_count, 2);
            assert_eq!(
                hits[0].merged,
                vec![GroupSibling {
                    line_id: 2,
                    book_id: 10
                }]
            );
            assert!(hits[1..].iter().all(|h| h.merged_count == 1 && h.merged.is_empty()));
        }
        // Otzaria's counts under grouping: total_count sums the groups' lines, group_count
        // counts the groups; each page carries its timings (one expansion here)
        let mut s = index
            .hybrid(
                "zzz",
                &axis(1),
                HybridOptions {
                    retrieval: RetrievalMode::SemanticOnly,
                    grouping: Some(Grouping::SameSection),
                    ..Default::default()
                },
            )
            .unwrap();
        let p = page(&mut s, 0, 10, &[]);
        assert_eq!((p.meta.total_count, p.meta.group_count), (4, Some(3)));
        let t = p.meta.timings.expect("a page of a vector set carries timings");
        assert!(t.expansions >= 1 && t.scan_ms.is_some() && t.resolve_ms.is_none() && t.embed_ms.is_none());
        assert!(t.total_ms >= t.scan_ms.unwrap());
        // the timings are the page's own: the next page starts from zero expansions
        let again = page(&mut s, 0, 10, &[]);
        assert_eq!(again.meta.timings.expect("timings").expansions, 0);
        // without grouping every line is a result
        let mut s = index
            .hybrid("zzz", &axis(1), opts(RetrievalMode::SemanticOnly))
            .unwrap();
        let p = page(&mut s, 0, 10, &[]);
        assert_eq!(p.hits.len(), 4);
        assert_eq!((p.meta.total_count, p.meta.group_count), (4, None));
    }

    /// Otzaria's `grouping: IdenticalText` keys on the index's `line_hash` column (equal
    /// texts, one result; a line without a hash never grouped). Here in the lexical
    /// fallback (no vector set), which groups as Otzaria's lexical search does.
    #[test]
    fn hybrid_grouping_identical_text() {
        let tmp = tempfile::tempdir().unwrap();
        let index =
            crate::semantic::create_sample(&tmp.path().join("i"), IndexOptions::default()).unwrap();
        // long enough for a line hash (a short line has none), as Otzaria signs lines
        let heb: String = (0..14).map(|i| char::from_u32(0x05D0 + i).unwrap()).collect();
        let a = format!("{heb} alpha line of text that is long enough");
        let b = format!("{heb} alpha other words that make it long too");
        let lines = [(1u64, 10u64, a.as_str()), (2, 10, b.as_str()), (3, 20, a.as_str())];
        {
            let mut w = index.writer(50_000_000, 1).unwrap();
            for (book, ids) in [(10u64, vec![1u64, 2]), (20, vec![3])] {
                let raw: Vec<&[u8]> = ids
                    .iter()
                    .map(|id| lines.iter().find(|l| l.0 == *id).unwrap().2.as_bytes())
                    .collect();
                crate::chunk_columns::set_book_chunk_keys(&mut w, &ids, &raw, &[]).unwrap();
                for id in ids {
                    let text = lines.iter().find(|l| l.0 == id).unwrap().2;
                    w.add(&LineDoc {
                        line_id: id,
                        position: id,
                        book_id: book,
                        text: text.to_string(),
                        scope_key: None,
                        no_cross: false,
                        extra: Vec::new(),
                    })
                    .unwrap();
                }
            }
            w.commit(None).unwrap();
        }
        let hashes = crate::chunk_columns::line_hashes(&index, &[1, 2, 3]).unwrap();
        assert!(hashes[0] != 0 && hashes[0] == hashes[2] && hashes[1] != hashes[0], "{hashes:?}");
        let mut s = index
            .hybrid(
                "alpha",
                &[],
                HybridOptions {
                    grouping: Some(Grouping::IdenticalText),
                    ..Default::default()
                },
            )
            .unwrap();
        let p = page(&mut s, 0, 10, &[]);
        let ids: Vec<u64> = p.hits.iter().map(|h| h.line_id).collect();
        assert_eq!(ids.len(), 2, "{ids:?}");
        let pair = p.hits.iter().find(|h| h.merged_count == 2).expect("lines 1 and 3 grouped");
        assert!(matches!(pair.line_id, 1 | 3));
        assert_eq!(pair.merged.len(), 1);
        assert!(ids.contains(&2));
        assert!(!p.more);
        // Otzaria's lexical group_count: the groups; the fallback has no timings
        assert_eq!(p.meta.group_count, Some(2));
        assert!(p.meta.timings.is_none());
    }

    /// Otzaria's `order: catalogue / generation` on a hybrid search: the whole set
    /// collected, then ordered by the book's rank and the line; a vote restarts it; the
    /// ranks are required.
    #[test]
    fn hybrid_order_by_book_rank() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index_with_vectors(tmp.path());
        let ordered = |order| HybridOptions {
            retrieval: RetrievalMode::SemanticOnly,
            order,
            book_ranks: Some(vec![(20, 0), (10, 1)]),
            ..Default::default()
        };
        for order in [HybridOrder::Catalogue, HybridOrder::Generation] {
            let mut s = index.hybrid("zzz", &axis(1), ordered(order)).unwrap();
            let first = page(&mut s, 0, 1, &[]);
            assert!(first.exhausted && first.more);
            let p = page(&mut s, 0, 10, &[]);
            let ids: Vec<u64> = p.hits.iter().map(|h| h.line_id).collect();
            assert_eq!(ids, vec![3, 4, 1, 2], "{order:?}");
            assert_eq!(first.hits[0].line_id, 3);
            // a vote restarts the ordered list (still in book order)
            s.set_vector(&axis(3)).unwrap();
            let p = page(&mut s, 0, 10, &[]);
            assert_eq!(p.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), vec![3, 4, 1, 2]);
        }
        // relevance: line 1 first
        let mut s = index.hybrid("zzz", &axis(1), ordered(HybridOrder::Relevance)).unwrap();
        assert_eq!(page(&mut s, 0, 10, &[]).hits[0].line_id, 1);
        // the ordered fallback (no set): book 20's line first
        let mut s = index.hybrid("alpha", &axis(1), ordered(HybridOrder::Catalogue)).unwrap();
        let _ = page(&mut s, 0, 1, &[]);
        let bare =
            crate::semantic::create_sample(&tmp.path().join("bare"), IndexOptions::default()).unwrap();
        {
            let mut w = bare.writer(50_000_000, 1).unwrap();
            for (position, (id, book)) in [(1u64, 10u64), (2, 20)].iter().enumerate() {
                w.add(&LineDoc {
                    line_id: *id,
                    position: position as u64,
                    book_id: *book,
                    text: "alpha".into(),
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                })
                .unwrap();
            }
            w.commit(None).unwrap();
        }
        let mut s = bare
            .hybrid(
                "alpha",
                &[],
                HybridOptions {
                    order: HybridOrder::Catalogue,
                    book_ranks: Some(vec![(20, 0), (10, 1)]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            page(&mut s, 0, 10, &[]).hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![2, 1]
        );
        // the ranks are required
        assert!(index
            .hybrid(
                "zzz",
                &axis(1),
                HybridOptions {
                    order: HybridOrder::Catalogue,
                    ..Default::default()
                }
            )
            .is_err());
    }

    /// Otzaria's metadata ranker's signal (per book, from the host) is added to a semantic
    /// candidate only under `metadata_ranking_enabled` with weighted fusion.
    #[test]
    fn hybrid_metadata_bonus() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index_with_vectors(tmp.path());
        let run = |enabled: bool, strategy: fusion::FusionStrategy| {
            let mut s = index
                .hybrid(
                    "zzz",
                    &axis(1),
                    HybridOptions {
                        retrieval: RetrievalMode::SemanticOnly,
                        ranking: fusion::RankingProfile {
                            fusion_strategy: strategy,
                            metadata_ranking_enabled: enabled,
                            ..Default::default()
                        },
                        metadata_bonus: Some(vec![(20, 2.0)]),
                        ..Default::default()
                    },
                )
                .unwrap();
            page(&mut s, 0, 10, &[]).hits[0].book_id
        };
        assert_eq!(run(true, fusion::FusionStrategy::Weighted), 20);
        assert_eq!(run(false, fusion::FusionStrategy::Weighted), 10);
        assert_eq!(run(true, fusion::FusionStrategy::Rrf { k: 60 }), 10);
    }

    /// Otzaria's changed votes on a session: shown results keep their places, the
    /// rest are ranked again for the moved query.
    #[test]
    fn hybrid_set_vector_reranks_unshown() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index_with_vectors(tmp.path());
        let mut s = index
            .hybrid("zzz", &axis(3), opts(RetrievalMode::SemanticOnly))
            .unwrap();
        let first = page(&mut s, 0, 1, &[]);
        assert_eq!(first.hits[0].line_id, 3);
        // same vector: nothing changes
        s.set_vector(&axis(3)).unwrap();
        // moved toward line 1 (Otzaria's Rocchio): line 3 stays first, line 1 leads the rest
        let moved = fusion::moved_query(&axis(3), &[&axis(1)], &[]).unwrap();
        s.set_vector(&moved).unwrap();
        let p = page(&mut s, 0, 10, &[]);
        let ids: Vec<u64> = p.hits.iter().map(|h| h.line_id).collect();
        assert_eq!(ids[0], 3, "{ids:?}");
        assert!(matches!(ids[1], 1 | 2), "{ids:?}");
        // shown results stay where they were: a page asked again is the same page
        let shown = page(&mut s, 1, 1, &[]);
        assert_eq!(shown.hits[0].line_id, ids[1]);
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "each line once: {ids:?}");
        // a session without a page yet just takes the vector
        let mut fresh = index
            .hybrid("zzz", &axis(3), opts(RetrievalMode::SemanticOnly))
            .unwrap();
        fresh.set_vector(&axis(1)).unwrap();
        assert!(matches!(page(&mut fresh, 0, 1, &[]).hits[0].line_id, 1 | 2));
    }

    #[test]
    fn hybrid_retrieval_modes() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index_with_vectors(tmp.path());
        // semantic only: every result the semantic side's, line 3 first, the lexical count kept
        let mut s = index
            .hybrid("alpha", &axis(3), opts(RetrievalMode::SemanticOnly))
            .unwrap();
        let p = page(&mut s, 0, 10, &[]);
        assert!(
            !p.hits.is_empty()
                && p.hits
                    .iter()
                    .all(|h| h.source == "semantic" && h.lexical.is_none()),
            "{:?}",
            p.hits
        );
        assert_eq!(p.hits[0].line_id, 3);
        assert_eq!(
            (
                p.meta.lexical_total,
                p.meta.executed_mode,
                p.meta.semantic_available
            ),
            (2, RetrievalMode::SemanticOnly, true)
        );
        assert_eq!(p.meta.fallback_reason, None);
        // lexical only: lines 1 and 4 alone, alpha 1, nothing semantic
        let p = page(
            &mut index
                .hybrid("alpha", &axis(3), opts(RetrievalMode::LexicalOnly))
                .unwrap(),
            0,
            10,
            &[],
        );
        assert_eq!(
            p.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![1, 4]
        );
        // Otzaria's default RRF (k 60) over the lexical ranks alone
        for (rank, h) in p.hits.iter().enumerate() {
            assert!(
                h.source == "lexical"
                    && h.lexical.is_some()
                    && (h.fused - 1.0 / (61.0 + rank as f32)).abs() < 1e-7,
                "{h:?}"
            );
        }
        assert_eq!(
            (
                p.meta.executed_mode,
                p.meta.semantic_available,
                p.meta.fallback_kind
            ),
            (RetrievalMode::LexicalOnly, false, None)
        );
        // no query vector with a set open: the semantic side failed, hybrid ran lexical only
        let p = page(
            &mut index
                .hybrid("alpha", &[], HybridOptions::default())
                .unwrap(),
            0,
            10,
            &[],
        );
        assert_eq!(
            p.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![1, 4]
        );
        assert_eq!(
            (p.meta.executed_mode, p.meta.fallback_kind),
            (RetrievalMode::LexicalOnly, Some("query_failed"))
        );
        assert_eq!(
            p.meta.fallback_reason.as_deref(),
            Some("no query vector was given")
        );
    }

    /// Each hit carries its semantic match's window (Otzaria's
    /// `matched_window`) and its section; a semantic line the index lacks is
    /// dropped and counted (Otzaria's stale primaries); a window past the
    /// maximum is capped and noted.
    #[test]
    fn hybrid_matched_window_stale_and_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let index = index_with_vectors(tmp.path());
        // axis 5 is line 4's second window
        let texts: Vec<(u64, String)> = rows();
        let texts: Vec<(u64, &str)> = texts.iter().map(|(id, t)| (*id, t.as_str())).collect();
        let p = page(
            &mut index
                .hybrid("zzz", &axis(5), HybridOptions::default())
                .unwrap(),
            0,
            10,
            &texts,
        );
        let four = p.hits.iter().find(|h| h.line_id == 4).unwrap();
        assert_eq!((four.matched_window, four.source), (1, "semantic"));
        assert!(p
            .hits
            .iter()
            .filter(|h| h.line_id != 4)
            .all(|h| h.matched_window == 0));
        // the page JSON carries the new fields
        let j = serde_json::to_value(&p).unwrap();
        assert_eq!(j["executed_mode"], "hybrid");
        assert!(j["hits"][0].get("matched_window").is_some() && j.get("lexical_total").is_some());
        // a page that asks past the maximum window: capped at 10000, noted
        let p = page(
            &mut index
                .hybrid("alpha", &axis(3), HybridOptions::default())
                .unwrap(),
            6000,
            10,
            &[],
        );
        assert!(
            p.hits.is_empty() && p.meta.candidate_window_truncated && p.window == MAX_HYBRID_WINDOW
        );
        assert!(p
            .meta
            .fallback_reason
            .as_deref()
            .unwrap()
            .contains("capped at 10000 (requested 12021)"));
        // window(): the fused window for a host that groups, stale lines left out
        let mut s = index
            .hybrid("alpha", &axis(4), HybridOptions::default())
            .unwrap();
        let HybridWindowStep::Window(w) = s.window(5, None).unwrap() else {
            panic!("texts")
        };
        assert!(w.hits.len() <= 5 && w.semantic_done);
        assert_eq!(w.meta.stale_dropped, 0);
        assert_eq!(
            w.hits.iter().find(|h| h.line_id == 1).map(|h| h.section_id),
            Some(1)
        ); // the section key: its opening line's id
    }

    /// Otzaria's fuzzy lexical side (`semantic_fuzzy_lexical_candidates`):
    /// the smart fuzzy query's hits and scores (the engine's relevance order
    /// for `word~N`), a quoted phrase literal; a whole-query quotation is
    /// exact.
    /// Every hybrid step is cancellable: the open (its fuzzy lexical search,
    /// the walks) and each page; a cancelled step is `Cancelled`, never a
    /// partial result.
    #[test]
    fn hybrid_open_and_pages_are_cancellable() {
        let (_t, index) = build(true);
        let fuzzy = HybridOptions {
            lexical_mode: LexicalMode::Fuzzy,
            fuzzy_max_distance: 1,
            ..lexonly()
        };
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(
            index.hybrid_cancellable("alpah", &[], fuzzy.clone(), Some(&cancelled)),
            Err(Error::Cancelled)
        ));
        // open under a live token, cancelled before the page: the page stops
        let token = CancelToken::new();
        let mut s = index.hybrid_cancellable("alpah", &[], fuzzy, Some(&token)).unwrap();
        token.cancel();
        assert!(matches!(s.page(0, 10, Some(&token)), Err(Error::Cancelled)));
        let mut s = index.hybrid_cancellable("alpha", &axis(3), HybridOptions::default(), None).unwrap();
        assert!(matches!(s.page(0, 10, Some(&cancelled)), Err(Error::Cancelled)));
    }

    #[test]
    fn hybrid_fuzzy_lexical_side() {
        let (_t, index) = build(true);
        let fuzzy = |d: u8| HybridOptions {
            lexical_mode: LexicalMode::Fuzzy,
            fuzzy_max_distance: d,
            ..lexonly()
        };
        // a swap of two letters is one edit: the alpha lines
        let p = page(
            &mut index.hybrid("alpah", &[], fuzzy(1)).unwrap(),
            0,
            10,
            &[],
        );
        let want = index
            .search_options(&crate::engine::SearchOptions {
                order: crate::engine::ResultsOrder::Relevance,
                ..test_syntax::opts_plain("alpah~1")
            })
            .unwrap();
        let scores: std::collections::HashMap<u64, f32> = want
            .hits
            .iter()
            .zip(want.scores().unwrap())
            .map(|(h, &s)| (h.line_id, s))
            .collect();
        let mut got: Vec<u64> = p.hits.iter().map(|h| h.line_id).collect();
        got.sort_unstable();
        assert_eq!(got, vec![1, 2, 3, 6]);
        for h in &p.hits {
            assert_eq!(h.lexical, Some(scores[&h.line_id]));
        }
        assert!(p.hits.windows(2).all(|w| w[0].lexical >= w[1].lexical));
        assert_eq!(p.meta.lexical_total, 4);
        // a quoted word is also literal: "alphabet" is not
        let p = page(
            &mut index.hybrid("alpah \"beta\"", &[], fuzzy(1)).unwrap(),
            0,
            10,
            &[],
        );
        let mut got: Vec<u64> = p.hits.iter().map(|h| h.line_id).collect();
        got.sort_unstable();
        assert_eq!(got, vec![1, 2, 3, 6]);
        // the whole query quoted: the exact phrase (lines 1, 3, 6)
        let p = page(
            &mut index.hybrid("\"alpha beta\"", &[], fuzzy(2)).unwrap(),
            0,
            10,
            &[],
        );
        let mut got: Vec<u64> = p.hits.iter().map(|h| h.line_id).collect();
        got.sort_unstable();
        assert_eq!(got, vec![1, 3, 6]);
        assert!(whole_query_quoted("\"alpha beta\"") && !whole_query_quoted("alpha \"beta\""));
        // semantic only counts the fuzzy side
        let p = page(
            &mut index
                .hybrid(
                    "alpah",
                    &axis(1),
                    HybridOptions {
                        retrieval: RetrievalMode::SemanticOnly,
                        ..fuzzy(1)
                    },
                )
                .unwrap(),
            0,
            10,
            &[],
        );
        assert_eq!(p.meta.lexical_total, 4);
        // a distance past 2 is refused (Otzaria's limit)
        assert!(index.hybrid("alpah", &[], fuzzy(3)).is_err());
        assert!(index.hybrid("alpah", &[], fuzzy(0)).is_ok());
    }

    /// Fuzzy distance 0 (Otzaria's smart search, `build_smart_fuzzy_query`
    /// at distance 0): each word exact (quotes zero-width) or its quote-free
    /// form, the fuzzy-mode score; several words on an index without
    /// positions decide the adjacency boost from the line texts, equal to
    /// the positions index.
    #[test]
    fn hybrid_fuzzy_distance_zero() {
        let fuzzy = |d: u8| HybridOptions {
            lexical_mode: LexicalMode::Fuzzy,
            fuzzy_max_distance: d,
            ..lexonly()
        };
        let (_t, index) = build(true);
        let ids = |p: &HybridPage| {
            let mut v: Vec<u64> = p.hits.iter().map(|h| h.line_id).collect();
            v.sort_unstable();
            v
        };
        // exact: no edit allowed ("alphabet" and a swap are not)
        let p = page(
            &mut index.hybrid("alpha", &[], fuzzy(0)).unwrap(),
            0,
            10,
            &[],
        );
        assert_eq!(ids(&p), vec![1, 2, 3, 6]);
        assert!(
            p.hits.iter().all(|h| h.lexical == Some(1.0)),
            "the distance-0 automaton's constant"
        );
        let p = page(
            &mut index.hybrid("alpah", &[], fuzzy(0)).unwrap(),
            0,
            10,
            &[],
        );
        assert!(p.hits.is_empty());
        // two words: both required, the adjacent pair boosted
        let texts: Vec<(u64, &str)> = LINES.to_vec();
        let with_pos = page(
            &mut index.hybrid("alpha beta", &[], fuzzy(0)).unwrap(),
            0,
            10,
            &[],
        );
        assert_eq!(ids(&with_pos), vec![1, 2, 3, 6]);
        let line = |p: &HybridPage, id: u64| {
            p.hits
                .iter()
                .find(|h| h.line_id == id)
                .unwrap()
                .lexical
                .unwrap()
        };
        assert!(line(&with_pos, 1) >= 2000.0, "adjacent: the boost");
        // an index without positions: the same lines and scores, from the texts
        let (_t2, plain) = build(false);
        assert!(
            plain.hybrid("alpha beta", &[], fuzzy(1)).is_err(),
            "above 0: term frequencies"
        );
        let mut s = plain.hybrid("alpha beta", &[], fuzzy(0)).unwrap();
        assert!(
            matches!(s.page(0, 10, None).unwrap(), HybridStep::NeedTexts(_)),
            "texts first"
        );
        let got = page(&mut s, 0, 10, &texts);
        let pairs = |p: &HybridPage| {
            p.hits
                .iter()
                .map(|h| (h.line_id, h.lexical))
                .collect::<Vec<_>>()
        };
        assert_eq!(pairs(&got), pairs(&with_pos));
    }

    /// Fuzzy distance 0 on a word with an inner quote (otzaria_search_engine
    /// 7.2.0 `build_fuzzy_query_from_terms` at distance 0, its test
    /// `test_lexical_fuzzy_distance_zero_keeps_quote_free_spelling`): the
    /// quoted spelling and the quote-free one match, scored as Otzaria's
    /// token clause summed: the distance-0 automaton (constant 1, the quoted
    /// spelling only) and `quote_expansion::term_query` of the quote-free
    /// form (BM25 over its spellings, the quoted one included, document
    /// frequencies summed: `SpellingsTermQuery`).
    #[test]
    fn hybrid_fuzzy_distance_zero_inner_quote() {
        use tantivy::fieldnorm::FieldNormReader;
        use tantivy::query::{Bm25Weight, FuzzyTermQuery};
        use tantivy::Term;
        let lines: [(u64, &str); 4] = [
            (1, "dvri rmbm"),
            (2, "dvri rmb\"m"),
            (3, "dvri rmbn"),
            (4, "rmbm rmbm dvri sof"),
        ];
        let tmp = tempfile::tempdir().unwrap();
        let index = crate::semantic::create_sample(tmp.path(), IndexOptions::default()).unwrap();
        {
            let mut w = index.writer(50_000_000, 1).unwrap();
            crate::chunk_columns::test_chunk_keys(&mut w, 1, vec![1]);
            for (i, &(id, text)) in lines.iter().enumerate() {
                let doc = LineDoc {
                    line_id: id,
                    position: i as u64,
                    book_id: 1,
                    text: text.into(),
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                };
                w.add(&doc).unwrap();
            }
            w.commit(None).unwrap();
        }
        let oxv = tmp.path().join("vec.oxv");
        seforim_vectors::oxv::write_test_segment(
            &oxv,
            8,
            false,
            "v1",
            &[("id:1", vec![(0, 0, axis(1))])],
        )
        .unwrap();
        index.open_vectors(&oxv).unwrap();

        let field = index.fields().text;
        let term = |w: &str| Term::from_field_text(field, w);
        // the automaton: the quoted spelling only
        let automaton = tantivy_scores(&index, &FuzzyTermQuery::new(term("rmb\"m"), 0, true));
        assert_eq!(automaton.keys().copied().collect::<Vec<_>>(), vec![2]);
        // the spellings' BM25: df 2 + 1 of 4 lines, 10 words (term frequency 1, `Basic`)
        let bm25 = Bm25Weight::for_one_term(3, 4, 2.5);
        let spelling = |words: u32| bm25.score(FieldNormReader::fieldnorm_to_id(words), 1);
        let want = std::collections::HashMap::from([
            (1u64, spelling(2)),
            (2, 1.0 + spelling(2)),
            (4, spelling(4)),
        ]);

        let o = HybridOptions {
            lexical_mode: LexicalMode::Fuzzy,
            fuzzy_max_distance: 0,
            ..lexonly()
        };
        let p = page(&mut index.hybrid("rmb\"m", &[], o).unwrap(), 0, 10, &[]);
        let mut got: Vec<u64> = p.hits.iter().map(|h| h.line_id).collect();
        got.sort_unstable();
        assert_eq!(got, vec![1, 2, 4], "not the edit-distance neighbour");
        for h in &p.hits {
            assert!(
                (h.lexical.unwrap() - want[&h.line_id]).abs() < 1e-5,
                "{} {:?} {}",
                h.line_id,
                h.lexical,
                want[&h.line_id]
            );
        }
    }

    /// The low-level fuzzy group keeps distance 0 (the word itself) rather
    /// than turning it into 1: the query syntax never gives 0 (`~` alone is
    /// 1, `~0` is no operator), so FtsLib parity is untouched; Otzaria-mode
    /// hosts reach 0 only through the word option.
    #[test]
    fn fuzzy_group_distance_zero_is_the_word() {
        let (_t, index) = build(true);
        let ids = |word: &str, d: u8| -> Vec<u64> {
            let json = format!(
                "{{\"groups\":[{{\"kind\":\"fuzzy\",\"word\":\"{word}\",\"distance\":{d}}}]}}"
            );
            let request: crate::engine::SearchRequest = serde_json::from_str(&json).unwrap();
            index
                .search(&request)
                .unwrap()
                .hits
                .iter()
                .map(|h| h.line_id)
                .collect()
        };
        assert_eq!(ids("alpha", 0), vec![1, 2, 3, 6]);
        assert!(
            ids("alpxa", 0).is_empty(),
            "one edit away: not at distance 0"
        );
        assert_eq!(ids("alpxa", 1), vec![1, 2, 3, 6]);
    }

    /// match_nikud / match_teamim on the lexical side (Otzaria's vocalized
    /// smart exact query): typed nikud required, other marks free, only the
    /// lines carrying a mark; an index without marks refuses.
    #[test]
    fn hybrid_vocalized_lexical_side() {
        let (shin, lamed, vav, mem) = ('\u{05E9}', '\u{05DC}', '\u{05D5}', '\u{05DD}');
        let (qamats, patah, holam) = ('\u{05B8}', '\u{05B7}', '\u{05B9}');
        let with = |v: char| format!("{shin}{v}{lamed}{vav}{holam}{mem}");
        let plain = format!("{shin}{lamed}{vav}{mem}");
        let lines = [(1u64, with(qamats)), (2, with(patah)), (3, plain.clone())];
        let tmp = tempfile::tempdir().unwrap();
        let index = crate::semantic::create_sample(
            tmp.path(),
            IndexOptions {
                keep_marks: true,
                ..IndexOptions::default()
            },
        )
        .unwrap();
        {
            let mut w = index.writer(50_000_000, 1).unwrap();
            crate::chunk_columns::test_chunk_keys(&mut w, 1, vec![1]);
            for (i, (id, text)) in lines.iter().enumerate() {
                w.add(&LineDoc {
                    line_id: *id,
                    position: i as u64,
                    book_id: 1,
                    text: text.clone(),
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                })
                .unwrap();
            }
            w.commit(None).unwrap();
        }
        let oxv = tmp.path().join("vec.oxv");
        seforim_vectors::oxv::write_test_segment(
            &oxv,
            8,
            false,
            "v1",
            &[("id:1", vec![(0, 0, axis(1))])],
        )
        .unwrap();
        index.open_vectors(&oxv).unwrap();
        let ids = |q: &str, nikud: bool| -> Vec<u64> {
            let o = HybridOptions {
                match_nikud: nikud,
                ..lexonly()
            };
            let mut v: Vec<u64> = page(&mut index.hybrid(q, &[], o).unwrap(), 0, 10, &[])
                .hits
                .iter()
                .map(|h| h.line_id)
                .collect();
            v.sort_unstable();
            v
        };
        assert_eq!(ids(&plain, false), vec![1, 2, 3]);
        assert_eq!(
            ids(&format!("{shin}{qamats}{lamed}{vav}{mem}"), true),
            vec![1]
        );
        assert_eq!(
            ids(&plain, true),
            vec![1, 2],
            "only the lines carrying a mark"
        );
        // fuzzy + match_nikud runs too
        let o = HybridOptions {
            match_nikud: true,
            lexical_mode: LexicalMode::Fuzzy,
            ..lexonly()
        };
        assert!(
            !page(&mut index.hybrid(&plain, &[], o).unwrap(), 0, 10, &[])
                .hits
                .is_empty()
        );
        // an index without marks cannot match them
        let (_t, flat) = build(true);
        assert!(flat
            .hybrid(
                "alpha",
                &[],
                HybridOptions {
                    match_teamim: true,
                    ..lexonly()
                }
            )
            .is_err());
    }

    /// Issue #40: release_memory drops the caches (sidecar, vector set,
    /// regex, line search, reader) and everything reopens lazily with the
    /// same answers, also while searches run on other threads.
    #[test]
    fn release_memory_keeps_answers_and_is_safe_mid_search() {
        let tmp = tempfile::tempdir().unwrap();
        let index = std::sync::Arc::new(
            crate::semantic::create_sample(tmp.path(), IndexOptions::default()).unwrap(),
        );
        {
            let mut w = index.writer(50_000_000, 1).unwrap();
            for i in 0..200u64 {
                // book 1's ordinal o (line 1 + 4o) holds the test set's key o + 1
                if i % 4 == 0 && i / 4 < 8 {
                    crate::chunk_columns::test_chunk_keys(&mut w, i + 1, vec![i / 4 + 1]);
                }
                let text = format!("alpha{} beta gamma{}", i % 7, i % 5);
                w.add(&LineDoc {
                    line_id: i + 1,
                    position: i,
                    book_id: 1 + i % 4,
                    text,
                    scope_key: None,
                    no_cross: false,
                    extra: Vec::new(),
                })
                .unwrap();
            }
            w.commit(None).unwrap();
            w.merge_all().unwrap();
        }
        assert!(index.build_fm_sidecar().unwrap());
        let oxv = tmp.path().join("v.oxv");
        let recs: Vec<(u32, u32, Vec<f32>)> = (0..8u32).map(|i| (i, 0, axis(i as usize))).collect();
        seforim_vectors::oxv::write_test_segment(&oxv, 8, false, "v1", &[("id:1", recs)]).unwrap();
        index.open_vectors(&oxv).unwrap();
        let queries = [
            "*pha3",
            "beta~1",
            "/alpha[12]/",
            "/beta gamma[34]/",
            "alpha1 gamma2",
        ];
        let ids = |index: &LineIndex, q: &str| -> Vec<u64> {
            let r = index.search_options(&test_syntax::opts(&q)).unwrap();
            r.hits.iter().map(|h| h.line_id).collect()
        };
        let before: Vec<Vec<u64>> = queries.iter().map(|q| ids(&index, q)).collect();
        assert!(
            before.iter().all(|h| !h.is_empty()),
            "{:?}",
            before.iter().map(|h| h.len()).collect::<Vec<_>>()
        );
        let sem = index
            .semantic_search(&axis(3), &SemanticOptions::default(), None)
            .unwrap();
        assert_eq!(sem.hits[0].line_id, 13);
        // a session open across the release keeps working
        let mut open = index
            .search_options(&test_syntax::opts_plain("*pha3"))
            .unwrap();
        index.release_memory().unwrap();
        assert!(index
            .extension::<VectorCache>()
            .state
            .lock()
            .unwrap()
            .set
            .is_none());
        assert_eq!(
            open.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            before[0]
        );
        assert!(open.session.locate("alpha3 beta gamma1").is_some());
        // after: same answers, caches reopened lazily
        for (q, want) in queries.iter().zip(&before) {
            assert_eq!(&ids(&index, q), want, "{q}");
        }
        assert!(index.has_fm_sidecar());
        assert_eq!(
            index
                .semantic_search(&axis(3), &SemanticOptions::default(), None)
                .unwrap(),
            sem
        );
        // releases racing searches on other threads
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let workers: Vec<_> = (0..3)
            .map(|t| {
                let (index, stop, before) = (index.clone(), stop.clone(), before.clone());
                std::thread::spawn(move || {
                    let mut runs = 0;
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) || runs < 5 {
                        let k = (runs + t) % queries.len();
                        assert_eq!(ids(&index, queries[k]), before[k], "{}", queries[k]);
                        index
                            .semantic_search(&axis(3), &SemanticOptions::default(), None)
                            .unwrap();
                        runs += 1;
                    }
                })
            })
            .collect();
        for _ in 0..50 {
            index.release_memory().unwrap();
            std::thread::yield_now();
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for w in workers {
            w.join().unwrap();
        }
    }
}
