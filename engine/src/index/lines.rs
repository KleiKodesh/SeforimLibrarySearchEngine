//! The line index: one tantivy doc per line, fed by the host.
//!
//! Bare-minimum rule: the engine works in tandem with seforim.db (SQLite),
//! so a doc holds only the postings (with freqs/positions when the index is
//! built with positions, for span/slop queries) plus the ids the engine
//! itself needs: `line_id`, the catalog `position` (results come back in that
//! order) and `book_id` (for filtered search by book). No text, nothing the
//! host can read from SQLite by line id (line index, sections, references):
//! grouping and placement are the host's job on the returned line ids. An
//! index that keeps marks also flags the lines that carry a mark (`marked`,
//! one term, those lines only): Otzaria's vocalized search sees only such
//! lines. Positions in the text postings are optional: without them the
//! index is smaller and word distance is validated by the snippet locator
//! on the line text (FtsLib's way); with them, span queries also work.
//!
//! Three small per-line fast fields serve cross-line matching and the
//! same-section scope, read only when those options are used: the line's
//! word count (computed here, from the same scanner that numbers the
//! positions), its line flags (bit 0: no phrase continues into or out of
//! the line; the host sets it for headings) and its scope key (a value the
//! host supplies with the line, [`LineDoc::scope_key`]: the lines sharing a
//! key form one scope; see `section_scope`).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tantivy::indexer::IndexWriterOptions;
use tantivy::schema::{
    Field, IndexRecordOption, Schema,
};
use tantivy::{doc, Index, IndexReader, IndexWriter, Order, ReloadPolicy, Searcher, Term};

use crate::index::schema::{Role, SchemaSpec};
use crate::Result;

/// How the index is built. Fixed at creation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct IndexOptions {
    /// Store word positions in the postings. Off: smaller index, distance is
    /// validated from the text only.
    pub positions: bool,
    /// Keep nikud / te'amim (and combining accents) in the indexed terms,
    /// in canonical order (`hebrew_marked` tokenizer), and flag the lines
    /// that carry an attached mark. Every walk reads the marks as zero
    /// width, so a search returns exactly what the mark-stripped index
    /// returns; the `match_nikud` / `match_teamim` options (Otzaria's
    /// vocalized search) need it. Off (default): today's mark-stripped
    /// index, smaller and with faster broad walks.
    pub keep_marks: bool,
}

impl Default for IndexOptions {
    fn default() -> Self {
        IndexOptions {
            positions: true,
            keep_marks: false,
        }
    }
}

/// Field handles.
#[derive(Debug, Clone, Copy)]
pub struct LineFields {
    /// Host line id. Indexed (deletes/lookups) and fast.
    pub line_id: Field,
    /// Catalog position: results come back ordered by it.
    pub position: Field,
    /// Book id: the one placement field kept, for filtered search by book.
    pub book_id: Field,
    /// The line text, Hebrew-tokenized.
    pub text: Field,
    /// `keep_marks` only: the lines carrying an attached mark hold the term
    /// [`MARKED_LINE`] (Otzaria's `contains_attached_marks`, the lines its
    /// vocalized field `textVocalized` holds). None on a mark-stripped index
    /// or a marks index built before the flag existed.
    pub marked: Option<Field>,
    /// Position + 1 of the line's first CONTENT word, after a leading
    /// enumerator such as `(x)` (Otzaria's `lineFirst`; 0: no content word).
    /// Cross-line matching. None: an index built before the field existed.
    pub line_first: Option<Field>,
    /// Position + 1 of the line's last content word, before a trailing
    /// enumerator such as `{x}` or `(49)` (Otzaria's `lineLast`; 0: none).
    pub line_last: Option<Field>,
    /// [`LINE_FLAG_NO_CROSS`] and future per-line bits.
    pub line_flags: Option<Field>,
    /// The line's scope key (same-scope search): the host's value
    /// ([`LineDoc::scope_key`]), the lines sharing it form one scope.
    pub section_id: Option<Field>,
    /// The text field reads texts built of parts (its schema opts in with a
    /// `*_parts` tokenizer): a line is its text plus further parts, joined
    /// by [`LINE_PART_BREAK`](crate::LINE_PART_BREAK) ([`crate::join_parts`]);
    /// each part's words start [`LINE_PART_GAP`](crate::LINE_PART_GAP)
    /// positions after the previous part's, and the cross-line edges are the
    /// first part's. False on every other index (no change at all).
    pub text_parts: bool,
}

/// Line flag: no phrase continues into or out of this line (Otzaria: a
/// heading, `<h...>`, interrupts the text).
pub const LINE_FLAG_NO_CROSS: u64 = 1;

/// Line flag: the line starts with an enumerator (`line_first` skips it).
pub const LINE_FLAG_LEADING_MARKER: u64 = 2;

/// Line flag: the line ends with an enumerator (`line_last` stops before it).
pub const LINE_FLAG_TRAILING_MARKER: u64 = 4;

/// Line flag: the line holds a word too long to be a term (128 bytes or
/// more). A line regex's candidate path adds these lines, since no term of
/// the dictionary names that word.
pub const LINE_FLAG_LONG_WORD: u64 = 8;

/// The `marked` field's one term.
pub const MARKED_LINE: u64 = 1;

/// The line index's field handles, from the roles of the host's schema.
/// The key, sort, group and text roles are required; the others turn their
/// capability on (marked: vocalized search; first / last word and flags:
/// cross-line phrases; scope: same-section search).
pub(crate) fn line_fields(spec: &SchemaSpec, schema: &Schema) -> Result<LineFields> {
    let resolved = crate::index::schema::ResolvedSchema::new(spec.clone(), schema)?;
    let need = |role: Role| {
        resolved
            .role(role)
            .ok_or_else(|| crate::Error::Unsupported(format!("a line index's schema needs a field with the role {role:?}")))
    };
    // cross-line phrases read the three together: all or none
    let trio = [Role::FirstWord, Role::LastWord, Role::Flags].map(|r| resolved.role(r).is_some());
    if trio.contains(&true) && trio.contains(&false) {
        return Err(crate::Error::Unsupported(
            "a line index's schema declares the first_word, last_word and flags roles together or not at all".into(),
        ));
    }
    Ok(LineFields {
        line_id: need(Role::Key)?,
        position: need(Role::Sort)?,
        book_id: need(Role::Group)?,
        text: need(Role::Text)?,
        marked: resolved.role(Role::Marked),
        line_first: resolved.role(Role::FirstWord),
        line_last: resolved.role(Role::LastWord),
        line_flags: resolved.role(Role::Flags),
        section_id: resolved.role(Role::Scope),
        text_parts: reads_parts(spec),
    })
}

/// The schema's text field reads texts built of parts (a `*_parts`
/// tokenizer): see [`LineFields::text_parts`].
pub(crate) fn reads_parts(spec: &SchemaSpec) -> bool {
    let tokenizer = spec.role(Role::Text).and_then(|n| spec.field(n)).and_then(|f| f.tokenizer.as_deref());
    crate::tokenizer::index_tokenizer::TEXT_TOKENIZERS.iter().any(|&(name, _, parts)| parts && Some(name) == tokenizer)
}

/// The build options a schema stands for: positions = the text field keeps
/// them; keep_marks = it is tokenized by the mark-keeping tokenizer.
pub(crate) fn options_of(spec: &SchemaSpec) -> Result<IndexOptions> {
    let bad = |m: &str| crate::Error::Unsupported(format!("line index schema: {m}"));
    let text = spec.role(Role::Text).and_then(|n| spec.field(n)).ok_or_else(|| bad("no field with the text role"))?;
    let tokenizer = text.tokenizer.as_deref();
    let Some(&(_, keep_marks, _)) =
        crate::tokenizer::index_tokenizer::TEXT_TOKENIZERS.iter().find(|&&(name, _, _)| Some(name) == tokenizer)
    else {
        return Err(bad("the text field must use the engine's word tokenizer (plain or mark-keeping, optionally reading parts)"));
    };
    Ok(IndexOptions { positions: text.positions, keep_marks })
}

/// A fast u64 column of `segment`, by field handle (the engine holds no
/// field names: the host's schema names them).
pub fn fast_u64(segment: &tantivy::SegmentReader, field: Field) -> tantivy::Result<tantivy::columnar::Column<u64>> {
    segment.fast_fields().u64(segment.schema().get_field_name(field))
}

/// [`fast_u64`] of an optional field: a schema error when the index has no
/// such field (what reading a missing column gives).
pub(crate) fn fast_u64_opt(segment: &tantivy::SegmentReader, field: Option<Field>) -> tantivy::Result<tantivy::columnar::Column<u64>> {
    match field {
        Some(field) => fast_u64(segment, field),
        None => Err(tantivy::TantivyError::SchemaError("the index has no such fast field".into())),
    }
}

/// The live documents holding `key` in the u64 key field, in segment order
/// (deleted documents skipped), as (segment ord, doc).
pub(crate) fn live_docs_of(searcher: &Searcher, key_field: Field, key: u64) -> tantivy::Result<Vec<(usize, tantivy::DocId)>> {
    use tantivy::DocSet;
    let term = Term::from_field_u64(key_field, key);
    let mut out = Vec::new();
    for (ord, segment) in searcher.segment_readers().iter().enumerate() {
        let inverted = segment.inverted_index(key_field)?;
        let Some(mut postings) = inverted.read_postings(&term, IndexRecordOption::Basic)? else { continue };
        let alive = segment.alive_bitset();
        let mut doc = postings.doc();
        while doc != tantivy::TERMINATED {
            if alive.is_none_or(|a| a.is_alive(doc)) {
                out.push((ord, doc));
            }
            doc = postings.advance();
        }
    }
    Ok(out)
}

/// The values of the u64 fast field `field` of the document with each key
/// (`key_field`), in `searcher`; None for a key no live document holds. A
/// key held by several live documents (one per segment) gives the last.
pub(crate) fn column_values_in(
    searcher: &Searcher,
    key_field: Field,
    field: Field,
    keys: &[u64],
) -> tantivy::Result<Vec<Option<Vec<u64>>>> {
    let columns =
        searcher.segment_readers().iter().map(|segment| fast_u64(segment, field)).collect::<tantivy::Result<Vec<_>>>()?;
    let mut out = Vec::with_capacity(keys.len());
    for &key in keys {
        let docs = live_docs_of(searcher, key_field, key)?;
        out.push(docs.last().map(|&(ord, doc)| columns[ord].values_for_doc(doc).collect()));
    }
    Ok(out)
}

/// The stored text of `field` of the first live document holding each key
/// (`key_field`), in `searcher`; None for an absent key or a document
/// without a value.
pub(crate) fn stored_text_in(
    searcher: &Searcher,
    key_field: Field,
    field: Field,
    keys: &[u64],
) -> tantivy::Result<Vec<Option<String>>> {
    use tantivy::schema::Value;
    let mut out = Vec::with_capacity(keys.len());
    for &key in keys {
        let mut text = None;
        if let Some(&(ord, doc)) = live_docs_of(searcher, key_field, key)?.first() {
            let d: tantivy::TantivyDocument = searcher.doc(tantivy::DocAddress::new(ord as u32, doc))?;
            text = d.get_first(field).and_then(|v| v.as_str()).map(str::to_string);
        }
        out.push(text);
    }
    Ok(out)
}

/// One line as the host feeds it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineDoc {
    pub line_id: u64,
    /// Rank in the library's catalog order.
    pub position: u64,
    pub book_id: u64,
    /// Raw line text (HTML allowed).
    pub text: String,
    /// The value written to the scope role's field (same-scope search: the
    /// documents sharing a value form one scope). The host decides it; the
    /// engine only stores and compares it. None: the document's own key
    /// (`line_id`), i.e. every document its own scope. A host that continues
    /// a scope over several writers reads the stored values back with
    /// [`LineWriter::scope_of`] / [`LineWriter::scope_before`].
    #[serde(default)]
    pub scope_key: Option<u64>,
    /// No phrase continues into or out of this line (cross-line matching):
    /// set by the host for headings (Otzaria's rule). Empty lines need no
    /// flag: they have no words.
    #[serde(default)]
    pub no_cross: bool,
    /// Host-valued columns written with the document: each a field of the
    /// host's schema (resolve the handle once, [`LineIndex::field`] /
    /// [`LineWriter::extra_field`]) that is no role's, with values of its
    /// type. Checked when the document is added. Empty: none.
    #[serde(skip)]
    pub extra: Vec<(Field, ExtraValue)>,
}

/// A [`LineDoc`] whose text and columns are borrowed: a host that has the
/// text in its own buffer queues it with [`LineWriter::add_ref`] and the text
/// is copied once, into the indexed document (issue #55 item 96).
#[derive(Debug, Clone, Copy)]
pub struct LineRef<'a> {
    pub line_id: u64,
    pub position: u64,
    pub book_id: u64,
    pub text: &'a str,
    pub scope_key: Option<u64>,
    pub no_cross: bool,
    pub extra: &'a [(Field, ExtraValue)],
}

impl LineDoc {
    /// The line as a [`LineRef`].
    pub fn borrowed(&self) -> LineRef<'_> {
        LineRef {
            line_id: self.line_id,
            position: self.position,
            book_id: self.book_id,
            text: &self.text,
            scope_key: self.scope_key,
            no_cross: self.no_cross,
            extra: &self.extra,
        }
    }
}

/// The values of one host-valued column of a document ([`LineDoc::extra`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtraValue {
    /// Values of a u64 field (several: a multi-valued column).
    U64s(Vec<u64>),
    /// A text (str) field's value.
    Text(String),
    /// A facet field's path (`/a/b`).
    Facet(String),
}

/// The type a host-valued column has in the schema ([`LineWriter::extra_field`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraKind {
    U64,
    Text,
    Facet,
}

/// The version of what the engine writes into a line index (the tokenizer's
/// terms, the columns and their meaning). It changes whenever an index
/// built by an older engine would search differently: a host that keeps or
/// ships a built index compares it with the value the index was built with
/// and rebuilds on a difference. Read-only information; it is not stored in
/// the index. (The hosts' `tantivy<N>` format names carry the same number.)
pub const INDEX_FORMAT: u32 = 23;

/// How [`LineIndex::open_ex`] opens an index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenFlags {
    /// As [`LineIndex::open_read_only`].
    pub read_only: bool,
    /// The host decides every merge: no unfinished background merge
    /// restarts at the open (its record stays for an explicit
    /// [`LineIndex::start_background_merge`]), the writers of this handle
    /// never merge segments on their own (tantivy's merge policy off, as
    /// [`LineWriter::no_merges`]; a full build's own merges and the explicit
    /// [`LineWriter::merge_all`] / background merge still run), and the
    /// reader runs no page warmer after opens and reloads (unless `warm`).
    pub no_merge: bool,
    /// With `no_merge`: the reader still runs its page warmer after opens
    /// and reloads, as an open without `no_merge` always does (a search
    /// handle that leaves merges to another one, yet wants its first searches
    /// warm).
    pub warm: bool,
}

/// An open line index.
pub struct LineIndex {
    pub(crate) index: Index,
    pub(crate) fields: LineFields,
    pub(crate) options: IndexOptions,
    pub(crate) dir: PathBuf,
    /// The ONE reader every search, count and sidecar check takes its
    /// searcher from (issue #22). Manual reload policy, no file watcher:
    /// the engine reloads it after every commit, rollback and merge its own
    /// [`LineWriter`] performs. A running search keeps the searcher (the
    /// snapshot) it started with. When ANOTHER process writes the index,
    /// call [`LineIndex::reload`] (or reopen).
    pub(crate) reader: SharedReader,
    /// The FM-index sidecar, opened on first use (see `fm_sidecar`).
    pub(crate) fm: std::sync::Arc<crate::index::fm_index::file::FmCache>,
    /// The sidecar's automatic background rebuild (see `file::Repair`).
    pub(crate) fm_repair: std::sync::Arc<crate::index::fm_index::file::Repair>,
    /// The internal paths searches take ([`LineIndex::set_search_paths`]).
    pub(crate) paths: std::sync::RwLock<crate::search::searcher::SearchPaths>,
    /// The background full merge after an update (issue #29, see
    /// [`crate::index::merge_updates`]).
    pub(crate) bg: std::sync::Arc<crate::index::merge_updates::Scheduler>,
    /// The attached peer indexes (issue #44), searched with this one
    /// ([`LineIndex::attach_peers`]).
    pub(crate) peers: std::sync::RwLock<Vec<std::sync::Arc<LineIndex>>>,
    /// The rules code built on the engine set for this index
    /// ([`LineIndex::set_rules`]).
    pub(crate) rules: std::sync::RwLock<IndexRules>,
    /// Each book's first and last doc in the catalog-ordered segment, built
    /// on the first book-filtered scan and kept for that segment (see
    /// `LineIndex::scope_doc_ranges`).
    /// The book map of one segment (its id, doc count and map): the index's largest segment
    /// read lately ([`crate::search::searcher`]'s `book_docs`).
    pub(crate) book_docs: std::sync::Mutex<Option<(tantivy::index::SegmentId, u32, crate::search::searcher::BookDocs)>>,
    /// Per segment of a line-regex search, its lines flagged as holding a
    /// word too long to be a term (a few docs each; a segment's flags never
    /// change): see `_regex::line::library`'s `long_word_lines`. Dropped by
    /// [`Self::release_memory`].
    pub(crate) long_word_docs: std::sync::Mutex<crate::search::_regex::line::library::LongWordDocs>,
    /// The reader's page warmer (it holds only a weak reference): see [`page_warmer`].
    _page_warmer: Option<std::sync::Arc<dyn tantivy::Warmer>>,
    /// Opened read-only ([`LineIndex::open_read_only`]): no writer, no
    /// background merge, no sidecar build, nothing written.
    pub(crate) read_only: bool,
    /// Opened with [`OpenFlags::no_merge`]: the host decides every merge.
    pub(crate) no_merge: bool,
    /// Set by [`LineIndex::create`] when it could not wipe the directory
    /// (open elsewhere) and kept the existing index: the first writer
    /// deletes every line (uncommitted), so its commit replaces the index
    /// at once.
    pub(crate) replace: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// This handle's shared open lock (see [`crate::index::locks::open`]).
    _open_lock: Option<crate::index::locks::open::OpenLock>,
    /// The threads this index leaves running on their own (see [`Threads`]).
    pub(crate) threads: std::sync::Arc<Threads>,
}

/// The threads an index starts and leaves running on their own: the FM
/// sidecar repair, the sidecar page warmer and the producers of streamed
/// searches. A drop never waits for them (a host's finalizer must not
/// block); [`LineIndex::close_wait`] stops and joins them.
#[derive(Default)]
pub(crate) struct Threads {
    /// Cancelled by [`LineIndex::close_wait`]: the warmer and the stream
    /// producers stop at their next check.
    pub(crate) closing: crate::search::searcher::CancelToken,
    running: std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl Threads {
    /// Starts a thread and keeps its handle (finished ones are let go).
    pub(crate) fn spawn(&self, name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
        let handle = std::thread::Builder::new().name(name.into()).spawn(f)?;
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        running.retain(|h| !h.is_finished());
        running.push(handle);
        Ok(())
    }

    /// Waits for every thread started so far (and any they start meanwhile).
    fn join_all(&self) {
        loop {
            let all = std::mem::take(&mut *self.running.lock().unwrap_or_else(|e| e.into_inner()));
            if all.is_empty() {
                return;
            }
            for h in all {
                let _ = h.join();
            }
        }
    }
}

/// An index with positions: every segment has its positions file. tantivy
/// reads a missing one as empty, so the index would open and every phrase,
/// distance or window search fail on it; the open fails instead, with the
/// engine's rebuild error ([`crate::Error::NeedsRebuild`]).
fn check_positions_files(index: &Index) -> Result<()> {
    for meta in index.searchable_segment_metas()? {
        let path = meta.relative_path(tantivy::index::SegmentComponent::Positions);
        // an error asking is not a missing file: the open goes on (a search reports it)
        if matches!(tantivy::Directory::exists(index.directory(), &path), Ok(false)) {
            return Err(crate::Error::NeedsRebuild(format!(
                "segment {} has no positions file ({})",
                meta.id().uuid_string(),
                path.display()
            )));
        }
    }
    Ok(())
}

impl Drop for LineIndex {
    /// Stops a running background sidecar build at its next check (never
    /// waits for it; [`LineIndex::close_wait`] stops and joins every thread).
    fn drop(&mut self) {
        self.fm_repair.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        // the last handle on the directory: its background merge stops at
        // its next check (a plain merge already running finishes; it
        // publishes atomically). Another handle still open keeps it running.
        self.bg.release_handle();
    }
}

impl LineIndex {
    /// Creates a fresh index in `dir`, wiping whatever it held.
    /// `spec`: the host's schema (see [`line_fields`] for the roles a line
    /// index reads). It is stored beside the index and read back on open.
    pub fn create(dir: &Path, spec: &SchemaSpec) -> Result<LineIndex> {
        Self::create_with(dir, spec)
    }

    /// Tests, examples and benchmarks: an index on the engine's sample schema.
    #[doc(hidden)]
    pub fn create_sample(dir: &Path, options: IndexOptions) -> Result<LineIndex> {
        Self::create(dir, &crate::index::schema::sample_line_spec(options.positions, options.keep_marks))
    }

    fn create_with(dir: &Path, spec: &SchemaSpec) -> Result<LineIndex> {
        use crate::index::locks::{open, update};
        // every check before the directory is wiped
        let options = options_of(spec)?;
        let (schema, settings) = spec.build()?;
        let fields = line_fields(spec, &schema)?;
        fs::create_dir_all(dir)?;
        // no other process may be updating it meanwhile
        let _update = update::take(dir, update::Phase::Writing, None)?;
        let Some(exclusive) = open::exclusive(dir)? else {
            // open elsewhere: replace it in place when the schema is the same
            // (the first writer deletes every line; readers keep their
            // snapshot until the commit), else busy
            if SchemaSpec::load(dir)?.as_ref() == Some(spec) && Self::exists(dir) {
                let index = Self::open_with(dir, false, false)?;
                index.stop_background_merge();
                index.replace.store(true, std::sync::atomic::Ordering::Release);
                return Ok(index);
            }
            return Err(crate::Error::Busy(format!(
                "{}the index in {} is open in another handle or process and its schema differs: retry when it is closed",
                crate::index::locks::BUSY_PREFIX,
                dir.display()
            )));
        };
        crate::index::locks::wipe_contents(dir)?;
        // Doc order = catalog order: every segment is sorted by the sort
        // role's field when it is written and the merge keeps that order, so
        // the merged single segment needs no sort at search time (see
        // [`LineIndex::catalog_ordered`]). Recorded in meta.json's settings.
        let index = Index::create(crate::throttle::ram_cleanup::open(dir)?, schema, settings)?;
        crate::register_hebrew_tokenizer(index.tokenizers());
        spec.save(dir)?;
        // the update lock (held) keeps any other wipe out until the shared
        // lock replaces the exclusive one
        drop(exclusive);
        let open_lock = open::shared(dir, true)?;
        Self::wrap(index, fields, options, dir, false, false, open_lock)
    }

    /// `warm`: the reader warms the files a first search reads into the OS
    /// page cache after every open and reload, on a background thread (see
    /// [`page_warmer`]); off for a new index being built.
    fn wrap(
        index: Index,
        fields: LineFields,
        options: IndexOptions,
        dir: &Path,
        warm: bool,
        read_only: bool,
        open_lock: Option<crate::index::locks::open::OpenLock>,
    ) -> Result<LineIndex> {
        let fm: std::sync::Arc<crate::index::fm_index::file::FmCache> = Default::default();
        let threads: std::sync::Arc<Threads> = Default::default();
        let page_warmer = warm.then(|| page_warmer(fm.clone(), dir.to_path_buf(), fields.text, threads.clone()));
        let warmers = page_warmer.iter().map(std::sync::Arc::downgrade).collect();
        let reader = SharedReader {
            reader: index.reader_builder().reload_policy(ReloadPolicy::Manual).warmers(warmers).try_into()?,
            pending: Default::default(),
            live: Default::default(),
            switch: Default::default(),
        };
        Ok(LineIndex {
            index,
            reader,
            fields,
            options,
            dir: dir.to_path_buf(),
            fm,
            fm_repair: std::sync::Arc::new(crate::index::fm_index::file::Repair::new(!read_only)),
            paths: Default::default(),
            bg: crate::index::merge_updates::scheduler_for(dir),
            peers: Default::default(),
            rules: Default::default(),
            book_docs: Default::default(),
            long_word_docs: Default::default(),
            _page_warmer: page_warmer,
            read_only,
            no_merge: false,
            replace: Default::default(),
            _open_lock: open_lock,
            threads,
        })
    }

    /// Closes the index and WAITS until nothing of it runs on: the FM
    /// sidecar repair, the background merge, the page warmer and the
    /// producers of its streamed searches are cancelled and joined (a plain
    /// drop only cancels them; they end on their own threads, and a sidecar
    /// repair may still write `.fmi` files). Use it before deleting or
    /// replacing the index directory. Searches of this index still held by
    /// the host end as cancelled (free them first: they keep the index files
    /// open). An open [`LineWriter`] is not closed by this (see
    /// [`LineWriter::close_wait`]). Peers attached to this index are closed
    /// the same way when this index held them last.
    pub fn close_wait(self) {
        self.threads.closing.cancel();
        self.fm_repair.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        // the directory's merge: cancelled and joined (a plain merge already
        // running finishes; it publishes atomically)
        self.bg.stop();
        self.threads.join_all();
        let peers = std::mem::take(&mut *self.peers.write().unwrap_or_else(|e| e.into_inner()));
        drop(self);
        for peer in peers {
            if let Ok(peer) = std::sync::Arc::try_unwrap(peer) {
                peer.close_wait();
            }
        }
    }

    /// An index held in memory (`unindexed_search`): read-only (no
    /// writer, no sidecar repair, no merge), no directory.
    pub(crate) fn in_memory(index: Index, fields: LineFields, options: IndexOptions) -> Result<LineIndex> {
        Self::wrap(index, fields, options, Path::new(""), false, true, None)
    }

    /// Opens an existing index.
    pub fn open(dir: &Path) -> Result<LineIndex> {
        Self::open_with(dir, true, false)
    }

    /// Opens an existing index READ-ONLY, for a directory that belongs to
    /// another program: no writer, no background merge (restart included),
    /// no FM sidecar build, no garbage collection, no lock file created.
    /// Searches and reloads work as on any handle.
    pub fn open_read_only(dir: &Path) -> Result<LineIndex> {
        Self::open_with(dir, true, true)
    }

    /// True when the handle was opened with [`Self::open_read_only`].
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// True when the handle was opened with [`OpenFlags::no_merge`].
    pub fn is_no_merge(&self) -> bool {
        self.no_merge
    }

    fn open_with(dir: &Path, warm: bool, read_only: bool) -> Result<LineIndex> {
        Self::open_flags(dir, warm, OpenFlags { read_only, ..Default::default() })
    }

    /// Opens an existing index with `flags` (see [`OpenFlags`]).
    pub fn open_ex(dir: &Path, flags: OpenFlags) -> Result<LineIndex> {
        Self::open_flags(dir, !flags.no_merge || flags.warm, flags)
    }

    fn open_flags(dir: &Path, warm: bool, flags: OpenFlags) -> Result<LineIndex> {
        let read_only = flags.read_only;
        // first: a handle never opens an index that is being replaced
        let open_lock = crate::index::locks::open::shared(dir, !read_only)?;
        let spec = SchemaSpec::load(dir)?.ok_or_else(|| {
            crate::Error::NeedsRebuild("the index has no schema spec (built by an older engine)".into())
        })?;
        let options = options_of(&spec)?;
        let index = Index::open(crate::throttle::ram_cleanup::open(dir)?)?;
        // a sidecar build stopped mid-way (the process ended) left its temp file
        if !flags.read_only {
            crate::index::fm_index::file::remove_leftover_temps(dir);
        }
        crate::register_hebrew_tokenizer(index.tokenizers());
        let schema = index.schema();
        let fields = line_fields(&spec, &schema)?;
        // the stored spec must be the one the index was built from
        let (expected, settings) = spec.build()?;
        let same_sort = match (&settings.sort_by_field, &index.settings().sort_by_field) {
            (Some(a), Some(b)) => a.field == b.field && a.order == b.order,
            (None, None) => true,
            _ => false,
        };
        for (_, entry) in expected.fields() {
            let actual = schema.get_field(entry.name()).map(|f| schema.get_field_entry(f));
            if !same_sort || actual.ok() != Some(entry) {
                return Err(crate::Error::NeedsRebuild(format!(
                    "the index does not match its schema spec (field '{}' or the sort key)",
                    entry.name()
                )));
            }
        }
        if options.positions {
            check_positions_files(&index)?;
        }
        let mut index = Self::wrap(index, fields, options, dir, warm, read_only, open_lock)?;
        index.no_merge = flags.no_merge;
        // issue #29: an update's merge that did not finish (the process
        // ended) restarts in the background, unless another process is
        // updating the index (it merges itself)
        // (best effort: a read-only or locked index still opens for search)
        // A no-merge handle leaves it to the host (the record stays).
        if !read_only && !flags.no_merge {
            let _ = index.resume_background_merge();
        }
        Ok(index)
    }

    /// Each key's first value of the u64 column `field` (0: no value, the key
    /// is not in the index, or the schema has no such field), the attached
    /// peer indexes included (as searches see them).
    pub fn first_values(&self, field: &str, line_ids: &[u64]) -> Result<Vec<u64>> {
        let Ok(field) = self.index.schema().get_field(field) else { return Ok(vec![0; line_ids.len()]) };
        let searcher = self.request_searcher(&self.peers())?;
        let values = column_values_in(&searcher, self.fields.line_id, field, line_ids)?;
        Ok(values.into_iter().map(|v| v.and_then(|v| v.first().copied()).unwrap_or(0)).collect())
    }

    /// The attached peer indexes (see [`Self::attach_peers`]).
    pub fn peers(&self) -> Vec<std::sync::Arc<LineIndex>> {
        self.peers.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Attaches a SET of peer indexes (issue #44; replaces the earlier set,
    /// empty detaches). A search with [`Sources::All`] (the default) reads
    /// this index and every peer as ONE index (the union of their segments);
    /// [`Sources::Own`] reads this index alone, [`Sources::Peers`] the peers
    /// (and this index when its rules say it is one of them,
    /// [`IndexRules::peer`]). Every peer must have this index's options and
    /// its fields must extend this index's (the same fields first, in order;
    /// a peer may add its own after them). Keys and sort values must be
    /// unique across the set: that is the caller's rule (the engine does not
    /// check it).
    pub fn attach_peers(&self, peers: Vec<std::sync::Arc<LineIndex>>) -> Result<()> {
        for u in &peers {
            if std::ptr::eq(std::sync::Arc::as_ptr(u), self) {
                return Err(crate::Error::Unsupported("an index cannot be attached to itself".into()));
            }
            if u.options != self.options {
                return Err(crate::Error::Unsupported(format!(
                    "the attached index was built with {:?}, this index with {:?}",
                    u.options, self.options
                )));
            }
            let (lib, usr) = (self.index.schema(), u.index.schema());
            let mut theirs = usr.fields();
            if !lib.fields().all(|f| theirs.next() == Some(f)) {
                return Err(crate::Error::Unsupported(
                    "the attached index's fields do not extend this index's (built from another schema or by an older engine): rebuild it".into(),
                ));
            }
        }
        *self.peers.write().unwrap_or_else(|e| e.into_inner()) = peers;
        Ok(())
    }

    /// The rules set for this index ([`Self::set_rules`]).
    pub fn rules(&self) -> IndexRules {
        *self.rules.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Sets this index's write and search rules (kept while it is open; set
    /// them again after every open). Writers opened later follow them.
    pub fn set_rules(&self, rules: IndexRules) {
        *self.rules.write().unwrap_or_else(|e| e.into_inner()) = rules;
    }

    /// Builds the FM-index sidecar over the term dictionary (FtsLib's
    /// `BuildFmSidecar`). It serves leading-`*` wildcards and fuzzy words
    /// without walking the whole dictionary. Needs a single segment: call
    /// after [`LineWriter::merge_all`]. Returns false when the index has
    /// several segments or no terms (nothing built; searches still work
    /// through the FST walk). Err when it cannot be built (reported, never
    /// a silent skip).
    pub fn build_fm_sidecar(&self) -> Result<bool> {
        // the single-threaded tail of a build: normal priority even when the
        // calling thread opted into background mode (throttled, it drags)
        let _normal = tantivy::indexer::NormalPrioritySection::enter();
        // another LineIndex over this dir may have merged: see the last commit
        self.refuse_read_only()?;
        // a sidecar is written by the update lock's holder
        let _update = crate::index::locks::update::take(&self.dir, crate::index::locks::update::Phase::Writing, None)?;
        self.reader.reload()?;
        // one build at a time (a background rebuild may be running)
        let _build = self.fm_repair.build_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.fm.clear();
        // the build's merge buffers are freed: hand them back to the OS before
        // the sidecar's own peak (crate::throttle::ram_cleanup)
        crate::throttle::ram_cleanup::release_heap();
        let built = crate::index::fm_index::file::build(&self.reader.searcher(), self.fields.text, &self.dir);
        // a search during the build may have cached the file being replaced
        self.fm.clear();
        // an explicit build is a new chance for the automatic one too
        self.fm_repair.reset();
        built
    }

    /// True when a sidecar matching the current single segment exists.
    pub fn has_fm_sidecar(&self) -> bool {
        self.fm_sidecar().is_some()
    }

    /// The FM-index sidecar of the index's current single segment, when it
    /// has a usable one (opened once and cached), for a host that expands
    /// words itself ([`crate::index::fm_index::expansion`]).
    pub fn fm_sidecar(&self) -> Option<std::sync::Arc<crate::FmIndex>> {
        self.fm.get(&self.dir, &self.reader.searcher(), self.fields.text)
    }

    /// What the FM sidecar did since this index was opened (opens, background
    /// rebuilds started).
    pub fn fm_sidecar_stats(&self) -> crate::index::fm_index::file::FmSidecarStats {
        use std::sync::atomic::Ordering::Relaxed;
        crate::index::fm_index::file::FmSidecarStats {
            opens: self.fm.opens.load(Relaxed),
            rebuilds_started: self.fm_repair.starts.load(Relaxed),
            rebuilds_yielded: self.fm_repair.yields.load(Relaxed),
        }
    }

    /// Why the index has no usable sidecar although it could, or None when
    /// it is usable, or absent with nothing tried. One of:
    /// - `"rebuilding: <reason>"`: the engine's background rebuild is running
    ///   (searches use the walk until it is published);
    /// - the file's problem (corrupt, truncated, an unknown format, built
    ///   over another dictionary), followed by `"; FM sidecar rebuild
    ///   failed: ..."` when the automatic rebuild failed;
    /// - `"FM sidecar rebuild failed: ..."` alone when no file exists and the
    ///   rebuild failed (e.g. a read-only index directory).
    ///
    /// A search that met an unusable file carries
    /// [`NOTICE_FM_SIDECAR_UNUSABLE`](crate::NOTICE_FM_SIDECAR_UNUSABLE).
    pub fn fm_sidecar_problem(&self) -> Option<String> {
        let searcher = self.reader.searcher();
        let file = match self.fm.lookup(&self.dir, &searcher, self.fields.text) {
            crate::index::fm_index::file::FmLookup::Ready(_) => return None,
            crate::index::fm_index::file::FmLookup::Unusable(reason) => Some(reason),
            crate::index::fm_index::file::FmLookup::Missing => None,
        };
        if self.fm_repair.running() {
            return Some(format!("rebuilding: {}", file.as_deref().unwrap_or("no sidecar")));
        }
        let failed = match searcher.segment_readers() {
            [segment] => self.fm_repair.failure(segment.segment_id()),
            _ => None,
        };
        match (file, failed) {
            (Some(file), Some(failed)) => Some(format!("{file}; {failed}")),
            (file, failed) => file.or(failed),
        }
    }

    /// Turns the engine's automatic FM sidecar rebuild on or off (default
    /// on): when on, a search that finds the sidecar of a one-segment index
    /// missing or unusable starts one background rebuild (see
    /// [`fm_sidecar_problem`](Self::fm_sidecar_problem) for its state).
    pub fn set_fm_auto_repair(&self, on: bool) {
        self.fm_repair.set_auto(on);
    }

    /// True while the engine's background sidecar rebuild runs.
    pub fn fm_sidecar_rebuilding(&self) -> bool {
        self.fm_repair.running()
    }

    /// The index is sorted by position (meta.json settings): every segment's
    /// docs are in catalog order. Older indexes (no sort setting) are not.
    pub(crate) fn position_sorted(&self) -> bool {
        self.index.settings().sort_by_field.as_ref().is_some_and(|s| {
            s.field == self.index.schema().get_field_name(self.fields.position) && s.order == Order::Asc
        })
    }

    /// True when the docs of `searcher` are in ascending catalog `position`
    /// order: the index is sorted by position (meta.json settings) and has a
    /// single segment. An update (delete + add) adds a segment, which turns
    /// this off until the next [`LineWriter::merge_all`]; deletes alone keep
    /// it. An empty index (no segment) is not. Older indexes (no sort
    /// setting) are never catalog-ordered.
    pub fn catalog_ordered(&self, searcher: &Searcher) -> bool {
        self.position_sorted() && searcher.segment_readers().len() == 1
    }

    /// The first doc of `segment` whose position is after `after`, when the
    /// index is sorted by position (every segment then is); 0 otherwise
    /// (the caller filters by position anyway). Deleted docs keep their
    /// position, so the column stays sorted.
    pub(crate) fn first_doc_after(&self, segment: &tantivy::SegmentReader, after: u64) -> Result<tantivy::DocId> {
        let sorted = self
            .index
            .settings()
            .sort_by_field
            .as_ref()
            .is_some_and(|s| s.field == self.index.schema().get_field_name(self.fields.position) && s.order == Order::Asc);
        if !sorted {
            return Ok(0);
        }
        let column = fast_u64(segment, self.fields.position)?;
        let (mut lo, mut hi) = (0u32, segment.max_doc());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if column.first(mid).unwrap_or(0) <= after {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        Ok(lo)
    }

    /// True when `dir` holds an index.
    pub fn exists(dir: &Path) -> bool {
        dir.join("meta.json").exists()
    }

    /// The options the index was created with.
    pub fn options(&self) -> IndexOptions {
        self.options
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The scope value (the scope role's field) of the document with this
    /// key, in the index as searches see it now (deleted documents skipped).
    /// None when the index has no scope role or holds no such document.
    pub fn scope_of(&self, key: u64) -> Result<Option<u64>> {
        scope_of_in(&self.reader.searcher(), self.fields, key)
    }

    /// The scope value of the document of `group` with the greatest sort
    /// value below `sort`, in the index as searches see it now (deleted
    /// documents skipped). None when the index has no scope role or the
    /// group has no document below `sort`. Reads the group's and sort's
    /// columns of every document: meant for a few calls, not one per document.
    pub fn scope_before(&self, group: u64, sort: u64) -> Result<Option<u64>> {
        scope_before_in(&self.reader.searcher(), self.fields, group, sort)
    }

    /// The host payload saved with the last commit (e.g. a resume watermark
    /// and provenance stamp). Committed atomically with the documents, so it
    /// always describes exactly what the index holds.
    pub fn committed_payload(&self) -> Result<Option<String>> {
        Ok(split_payload(self.index.load_metas()?.payload)?.host)
    }

    /// The payload section `name` saved with the last commit (written by a
    /// [`WriterState`], atomically with the documents); None when the last
    /// commit carries none.
    pub fn payload_section(&self, name: &str) -> Result<Option<String>> {
        Ok(split_payload(self.index.load_metas()?.payload)?.sections.remove(name))
    }

    /// The commit payload exactly as stored with the last commit (the
    /// host's payload and the writer states' sections wrapped with it);
    /// [`Self::committed_payload`] is the host's part alone.
    pub fn raw_payload(&self) -> Result<Option<String>> {
        Ok(self.index.load_metas()?.payload)
    }

    /// Which of the engine's equivalent internal paths this index's searches
    /// take (see [`SearchPaths`](crate::SearchPaths)): the production choice
    /// unless [`Self::set_search_paths`] changed it.
    pub fn search_paths(&self) -> crate::search::searcher::SearchPaths {
        *self.paths.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Sets the internal paths later searches on this index take, for A/B
    /// speed runs and checks that two paths agree; the hits do not change.
    pub fn set_search_paths(&self, paths: crate::search::searcher::SearchPaths) {
        *self.paths.write().unwrap_or_else(|e| e.into_inner()) = paths;
    }

    /// The role field handles.
    pub fn fields(&self) -> LineFields {
        self.fields
    }

    /// Any field of the host's schema, by name; None when it has no such field.
    pub fn field(&self, name: &str) -> Option<Field> {
        self.index.schema().get_field(name).ok()
    }

    /// The current snapshot of this index alone (attached peers not
    /// included), as searches see it now.
    pub fn searcher(&self) -> Searcher {
        self.reader.searcher()
    }

    fn named_field(&self, name: &str) -> Result<Field> {
        self.field(name).ok_or_else(|| crate::Error::Unsupported(format!("the index has no field `{name}`")))
    }

    /// The values of the u64 fast field `field` of the document with each
    /// key (the key role), in this index as searches see it now (deleted
    /// documents skipped); an empty vec for a key no document holds.
    pub fn column_values(&self, field: &str, keys: &[u64]) -> Result<Vec<Vec<u64>>> {
        let field = self.named_field(field)?;
        let values = column_values_in(&self.searcher(), self.fields.line_id, field, keys)?;
        Ok(values.into_iter().map(Option::unwrap_or_default).collect())
    }

    /// The stored text of `field` of the document with each key (the key
    /// role), in this index as searches see it now (deleted documents
    /// skipped); None for an absent key or a document without a value.
    pub fn stored_text(&self, field: &str, keys: &[u64]) -> Result<Vec<Option<String>>> {
        let field = self.named_field(field)?;
        Ok(stored_text_in(&self.searcher(), self.fields.line_id, field, keys)?)
    }

    /// The index's shared reader (for tools and statistics; see the
    /// `reader` field: reloaded after this engine's own writes).
    pub fn reader(&self) -> Result<tantivy::IndexReader> {
        let _ = self.reader.searcher(); // retries a pending reload first
        Ok(self.reader.reader.clone())
    }

    /// True when a write through this index's writer committed but the
    /// reload after it failed: searches still see the previous snapshot and
    /// the next search (or count) retries the reload.
    pub fn reload_pending(&self) -> bool {
        self.reader.pending.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Reloads the shared reader to the last commit on disk. Needed only
    /// when another process (or another `LineIndex` over the same dir) wrote
    /// the index; this engine's own writer reloads it itself. Searches
    /// already running keep their snapshot.
    pub fn reload(&self) -> Result<()> {
        self.reader.reload()
    }

    /// True when the last commit on disk is not this handle's snapshot (or
    /// an attached peer's): another process or handle committed, merged or
    /// deleted since. Cheap: reads meta.json and compares its segments and
    /// their delete stamps with the snapshot's; nothing is reloaded. False
    /// while a writer's refreshed view is on ([`LineWriter::refresh`]).
    pub fn changed(&self) -> Result<bool> {
        if !self.reader.is_live() && snapshot_differs(&self.index, &self.reader.reader.searcher())? {
            return Ok(true);
        }
        for peer in self.peers() {
            if peer.changed()? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Reloads this handle (and every attached peer) that [`Self::changed`]
    /// finds behind the disk. True when something was reloaded. The way a
    /// host follows another process's updates: call it before a search
    /// (throttled) instead of a blind [`Self::reload`], which re-warms.
    pub fn reload_if_changed(&self) -> Result<bool> {
        let mut reloaded = false;
        if !self.reader.is_live() && snapshot_differs(&self.index, &self.reader.reader.searcher())? {
            self.reader.reload()?;
            reloaded = true;
        }
        for peer in self.peers() {
            reloaded |= peer.reload_if_changed()?;
        }
        Ok(reloaded)
    }

    /// Drops every rebuildable cache without closing the index (issue #40,
    /// Otzaria's `releaseMemory`): the FM sidecar mapping, the line-regex
    /// long-word flags read per segment, and the reader's segment readers (a fresh snapshot replaces the shared
    /// one). Each is reopened lazily by the next call that needs it. Safe
    /// while searches run: a running search keeps its own `Arc`s (sidecar,
    /// store, searcher), so a mapping is released only when its last holder
    /// ends. Sessions stay open.
    pub fn release_memory(&self) -> Result<()> {
        self.fm.clear();
        *self.long_word_docs.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
        self.reader.reload()
    }

    /// The text field.
    pub fn text_field(&self) -> Field {
        self.fields.text
    }

    /// True when the index has the per-line fields (word count, line flags,
    /// section id) that cross-line matching and the same-section scope read.
    pub fn has_line_data(&self) -> bool {
        self.fields.line_first.is_some()
            && self.fields.line_last.is_some()
            && self.fields.line_flags.is_some()
            && self.fields.section_id.is_some()
    }

    /// Number of lines in the index (as of the last commit).
    pub fn num_lines(&self) -> Result<u64> {
        Ok(self.reader.searcher().num_docs())
    }

    /// Starts a writer. `heap_bytes` is the total budget; tantivy needs at
    /// least 15 MB per thread, so threads are capped by it.
    pub fn writer(&self, heap_bytes: usize, num_threads: usize) -> Result<LineWriter> {
        self.writer_with(heap_bytes, num_threads, false)
    }

    /// [`Self::writer`] with `low_priority`: tantivy's indexing and merge
    /// threads run below normal OS priority (a background build that keeps
    /// the machine responsive; best effort per OS).
    pub fn writer_with(
        &self,
        heap_bytes: usize,
        num_threads: usize,
        low_priority: bool,
    ) -> Result<LineWriter> {
        // one writer per index: a running background merge holds it, so it
        // stops first (a plain merge already running is waited for)
        self.refuse_read_only()?;
        self.bg.stop();
        self.parts().writer_with(heap_bytes, num_threads, low_priority, crate::index::locks::update::Phase::Writing)
    }

    /// The error of a write on a read-only handle.
    pub(crate) fn refuse_read_only(&self) -> Result<()> {
        if self.read_only {
            return Err(crate::Error::Unsupported("the index was opened read-only".into()));
        }
        Ok(())
    }

    /// What a writer needs from the index, cloneable to another thread (the
    /// background merge).
    pub(crate) fn parts(&self) -> WriterParts {
        WriterParts {
            index: self.index.clone(),
            fields: self.fields,
            reader: self.reader.clone(),
            fm_repair: self.fm_repair.clone(),
            fm: self.fm.clone(),
            dir: self.dir.clone(),
            rules: self.rules(),
            replace: self.replace.clone(),
            no_merge: self.no_merge,
        }
    }

    /// Starts a writer in the auto mode (issue #19, see [`crate::throttle`]):
    /// one thread per core in the OS background mode, and a memory budget
    /// that follows the machine (large while idle, the minimum under memory
    /// pressure or while the user is active; lowering it flushes the
    /// workers' segments at their next batch). A running background merge
    /// stops first, as in [`Self::writer_with`].
    pub fn writer_auto(&self) -> Result<LineWriter> {
        self.refuse_read_only()?;
        self.bg.stop();
        self.parts().writer_auto()
    }
}

/// The parts of a [`LineIndex`] a writer uses.
#[derive(Clone)]
pub(crate) struct WriterParts {
    index: Index,
    fields: LineFields,
    reader: SharedReader,
    fm_repair: std::sync::Arc<crate::index::fm_index::file::Repair>,
    fm: std::sync::Arc<crate::index::fm_index::file::FmCache>,
    dir: PathBuf,
    rules: IndexRules,
    replace: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// [`OpenFlags::no_merge`]: writers never merge on their own.
    no_merge: bool,
}

impl WriterParts {
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(crate) fn num_segments(&self) -> Result<usize> {
        Ok(self.index.searchable_segment_ids()?.len())
    }

    /// [`LineIndex::build_fm_sidecar`] for the background merge (same lock
    /// and cache rules, at the calling thread's priority).
    pub(crate) fn build_fm_sidecar(&self, cancel: Option<&crate::CancelToken>) -> Result<bool> {
        self.reader.reload()?;
        let _build = self.fm_repair.build_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.fm.clear();
        let flag = cancel.map(|c| c.flag());
        let built = crate::index::fm_index::file::build_cancellable(&self.reader.searcher(), self.fields.text, &self.dir, flag.as_deref());
        if cancel.is_some_and(|c| c.is_cancelled()) && built.is_err() {
            self.fm.clear();
            return Err(crate::Error::Cancelled);
        }
        self.fm.clear();
        self.fm_repair.reset();
        built
    }

    pub(crate) fn writer_with(
        &self,
        heap_bytes: usize,
        num_threads: usize,
        low_priority: bool,
        phase: crate::index::locks::update::Phase,
    ) -> Result<LineWriter> {
        // one updater per directory across processes (before tantivy's
        // writer lock, so a busy index names its owner)
        let update = crate::index::locks::update::take(&self.dir, phase, None)?;
        const MIN_HEAP_PER_THREAD: usize = 15_000_000;
        let heap = heap_bytes.max(MIN_HEAP_PER_THREAD);
        let threads = num_threads.max(1).min(heap / MIN_HEAP_PER_THREAD).max(1);
        let options = IndexWriterOptions::builder()
            .num_worker_threads(threads)
            .memory_budget_per_thread(heap / threads)
            .low_priority_threads(low_priority)
            .build();
        // the background merge never takes over a replace in place
        let (tantivy_writer, replacing) = match phase {
            crate::index::locks::update::Phase::Merging => (self.index.writer_with_options(options)?, None),
            _ => self.replaced(self.index.writer_with_options(options)?)?,
        };
        let mut writer = LineWriter {
            writer: tantivy_writer,
            replacing: ReplaceHold(replacing),
            fields: self.fields,
            threads,
            watcher: None,
            reader: self.reader.clone(),
            _repair: self.fm_repair.writer_guard(),
            fm: self.fm.clone(),
            dir: self.dir.clone(),
            states: Vec::new(),
            rules: self.rules,
            extra_kinds: extra_kinds(&self.index.schema(), self.fields),
            timing: BuildTiming::from_env(threads, heap / threads, low_priority),
            full_build: None,
            pending_books: Vec::new(),
            _update: update,
            _live: LiveView(self.reader.clone()),
        };
        // files a previous merge could not delete (still mapped then)
        writer.collect_garbage();
        if self.no_merge {
            writer.no_merges();
        }
        Ok(writer)
    }

    /// A new tantivy writer of an index [`LineIndex::create`] kept to
    /// replace in place: every line deleted (uncommitted), once.
    /// The flag comes back with the writer when this writer took the
    /// replace: it is handed back (set again) unless the writer commits.
    fn replaced(&self, writer: IndexWriter) -> Result<(IndexWriter, Option<std::sync::Arc<std::sync::atomic::AtomicBool>>)> {
        if self.replace.swap(false, std::sync::atomic::Ordering::AcqRel) {
            if let Err(e) = writer.delete_all_documents() {
                self.replace.store(true, std::sync::atomic::Ordering::Release);
                return Err(e.into());
            }
            return Ok((writer, Some(self.replace.clone())));
        }
        Ok((writer, None))
    }

    /// The full-build writer (see [`LineIndex::writer_auto`]).
    fn writer_auto(&self) -> Result<LineWriter> {
        use crate::throttle;
        // an index whose rules refuse the full build takes edits, not one
        // catalog-ordered feed: its auto writer keeps the earlier behaviour
        // (threads per core, background mode, tantivy's merge policy)
        let legacy = !self.rules.full_build;
        // ONE indexing thread: the host feeds lines in catalog (position)
        // order, so each segment holds a contiguous run of positions and the
        // segments are disjoint, like FtsLib's FTS5 segments. Several threads
        // interleave the positions over all their segments, and every merge
        // of those is a k-way doc-id remap (buildexp run 46266702608: 762
        // segments, 519 overlapping, an 8.58 min final merge on Windows).
        let threads = if legacy { throttle::auto_threads() } else { 1 };
        // Normal priority: the build is the work the user waits for. The OS
        // background mode starved tantivy's merges on Windows (buildprof run
        // 46244427221: a 9.75 min final merge at ~0.3 cores). Per-book
        // updates and the background merge keep low priority (writer_with).
        let low_priority = legacy;
        let update = crate::index::locks::update::take(&self.dir, crate::index::locks::update::Phase::Writing, None)?;
        let options = IndexWriterOptions::builder()
            .num_worker_threads(threads)
            .memory_budget_per_thread(throttle::idle_budget_per_thread(threads))
            .low_priority_threads(low_priority)
            .build();
        let (writer, replacing) = self.replaced(self.index.writer_with_options(options)?)?;
        let watcher = throttle::Watcher::start(writer.memory_budget(), threads);
        let timing = BuildTiming::from_env(threads, writer.memory_budget().per_thread(), low_priority);
        let mut writer = LineWriter {
            writer,
            replacing: ReplaceHold(replacing),
            fields: self.fields,
            threads,
            watcher: Some(watcher),
            reader: self.reader.clone(),
            _repair: self.fm_repair.writer_guard(),
            fm: self.fm.clone(),
            dir: self.dir.clone(),
            states: Vec::new(),
            rules: self.rules,
            extra_kinds: extra_kinds(&self.index.schema(), self.fields),
            timing,
            full_build: None,
            pending_books: Vec::new(),
            _update: update,
            _live: LiveView(self.reader.clone()),
        };
        writer.collect_garbage();
        if legacy && self.no_merge {
            writer.no_merges();
        }
        if !legacy {
            writer.writer.set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
            writer.full_build = Some(FullBuild {
                merges: Vec::new(),
                ranges: Default::default(),
                _trim: crate::throttle::ram_cleanup::BuildTrim::start(&self.dir),
            });
        }
        Ok(writer)
    }
}

/// Adds, deletes and commits lines.
pub struct LineWriter {
    writer: IndexWriter,
    /// The index's replace-in-place flag when this writer took it
    /// ([`LineIndex::create`] over an open index): every old line's delete
    /// is queued and not committed yet. A rollback queues it again; a close
    /// without a commit hands the flag back, so the next writer replaces.
    replacing: ReplaceHold,
    fields: LineFields,
    threads: usize,
    /// The auto mode's resource watcher (stops when the writer drops).
    watcher: Option<crate::throttle::Watcher>,
    /// The index's shared reader, reloaded after every commit, rollback
    /// and merge (issue #22).
    reader: SharedReader,
    /// Holds off the automatic FM sidecar rebuild while the writer is open.
    _repair: crate::index::fm_index::file::WriterGuard,
    /// The index's sidecar cache and directory, for [`Self::collect_garbage`].
    fm: std::sync::Arc<crate::index::fm_index::file::FmCache>,
    dir: PathBuf,
    /// The states code built on the engine keeps with this writer
    /// ([`Self::state`]): they take part in the next commit or rollback.
    states: Vec<Box<dyn WriterState>>,
    /// The index's rules when the writer was opened.
    rules: IndexRules,
    /// Each schema field's type as a host-valued column (None: a role's
    /// field or a type extras do not take), by field id.
    extra_kinds: std::sync::Arc<[Option<ExtraKind>]>,
    /// Build profiling counters, only with `SEFORIM_ENGINE_TIMING` set
    /// (printed to stderr at the final merge); `None` costs nothing.
    timing: Option<Box<BuildTiming>>,
    /// The full-build state of an auto writer on a library index (merge as
    /// you go, trimmed mappings, heap release); `None` for every other writer.
    full_build: Option<FullBuild>,
    /// Books whose delete is asked ([`Self::delete_book`]) and not queued
    /// yet: queued as ONE delete before the next add, refresh or commit
    /// (issue #55 item 92: the commit reads the book column once, not once
    /// per book).
    pending_books: Vec<u64>,
    /// The directory's update lock, held while the writer lives (after the
    /// tantivy writer is dropped: see [`crate::index::locks::update`]).
    _update: crate::index::locks::update::UpdateLock,
    /// Ends this writer's refreshed view when the writer goes away without a
    /// commit (declared last: the tantivy writer is dropped before it).
    _live: LiveView,
}

/// A writer's hold on the index's replace-in-place flag (see
/// `LineWriter::replacing`).
pub(crate) struct ReplaceHold(pub(crate) Option<std::sync::Arc<std::sync::atomic::AtomicBool>>);

impl Drop for ReplaceHold {
    /// A replace in place the writer took and never committed goes back to
    /// the index: the next writer replaces (the old lines stay deleted then).
    fn drop(&mut self) {
        if let Some(flag) = self.0.take() {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

/// True when some of `ids` are no longer searchable segments of `index`: a
/// merge that was already running took them (or the list cannot be read).
/// Waits 500 ms first: the merge that won lands (its meta written) meanwhile.
fn segments_moved(index: &Index, ids: &[tantivy::index::SegmentId]) -> bool {
    std::thread::sleep(std::time::Duration::from_millis(500));
    match index.searchable_segment_ids() {
        Ok(now) => ids.iter().any(|id| !now.contains(id)),
        Err(_) => true,
    }
}

/// A merge policy shared by `Arc` (tantivy hands its current one out so).
#[derive(Debug)]
pub(crate) struct SharedPolicy(pub(crate) std::sync::Arc<dyn tantivy::indexer::MergePolicy>);

impl tantivy::indexer::MergePolicy for SharedPolicy {
    fn compute_merge_candidates(&self, segments: &[tantivy::index::SegmentMeta]) -> Vec<tantivy::indexer::MergeCandidate> {
        self.0.compute_merge_candidates(segments)
    }
}

/// True when the last commit on disk (meta.json) is not `searcher`'s
/// snapshot: other segments, or other delete stamps on the same segments.
pub(crate) fn snapshot_differs(index: &Index, searcher: &Searcher) -> Result<bool> {
    let mut disk: Vec<(tantivy::index::SegmentId, Option<u64>)> =
        index.searchable_segment_metas()?.iter().map(|m| (m.id(), m.delete_opstamp())).collect();
    let mut seen: Vec<(tantivy::index::SegmentId, Option<u64>)> =
        searcher.segment_readers().iter().map(|r| (r.segment_id(), r.delete_opstamp())).collect();
    disk.sort_unstable();
    seen.sort_unstable();
    Ok(disk != seen)
}

/// A writer's hold on the shared reader's refreshed view
/// ([`LineWriter::refresh`]): when the writer is dropped while the view is
/// still on (no commit or rollback after the last refresh), the reader goes
/// back to the last commit, since the uncommitted segments are gone with the
/// writer.
struct LiveView(SharedReader);

impl Drop for LiveView {
    fn drop(&mut self) {
        if self.0.is_live() {
            self.0.after_write();
        }
    }
}

/// The scope value of the document with this key in `searcher` (deleted
/// documents skipped); None when the index has no scope role or holds no
/// such document.
fn scope_of_in(searcher: &Searcher, f: LineFields, key: u64) -> Result<Option<u64>> {
    use tantivy::DocSet;
    let Some(field) = f.section_id else { return Ok(None) };
    let name = searcher.schema().get_field_name(field).to_string();
    for segment in searcher.segment_readers() {
        let ids = segment.inverted_index(f.line_id)?;
        let Some(scopes) = segment.fast_fields().column_opt::<u64>(&name)? else { continue };
        if let Some(mut p) = ids.read_postings(&Term::from_field_u64(f.line_id, key), IndexRecordOption::Basic)? {
            let mut doc = p.doc();
            while doc != tantivy::TERMINATED {
                if !segment.is_deleted(doc) {
                    return Ok(scopes.first(doc));
                }
                doc = p.advance();
            }
        }
    }
    Ok(None)
}

/// The scope value of the document of `group` with the greatest sort value
/// below `sort` in `searcher` (deleted documents skipped); None when the
/// index has no scope role or the group has no document below `sort`.
fn scope_before_in(searcher: &Searcher, f: LineFields, group: u64, sort: u64) -> Result<Option<u64>> {
    let Some(field) = f.section_id else { return Ok(None) };
    let name = searcher.schema().get_field_name(field).to_string();
    let mut best: Option<(u64, u64)> = None;
    for segment in searcher.segment_readers() {
        let ff = segment.fast_fields();
        let (groups, sorts) = (fast_u64(segment, f.book_id)?, fast_u64(segment, f.position)?);
        let Some(scopes) = ff.column_opt::<u64>(&name)? else { continue };
        for doc in 0..segment.max_doc() {
            if groups.first(doc) != Some(group) || segment.is_deleted(doc) {
                continue;
            }
            let Some(p) = sorts.first(doc).filter(|&p| p < sort) else { continue };
            // two documents at one sort value: the smaller scope, so the
            // answer does not depend on the segment layout
            let Some(k) = scopes.first(doc) else { continue };
            if best.is_none_or(|(bp, bk)| p > bp || (p == bp && k < bk)) {
                best = Some((p, k));
            }
        }
    }
    Ok(best.map(|(_, k)| k))
}

/// A full build ([`LineIndex::writer_auto`]): the writer runs no merge policy
/// and merges as it goes itself ([`LineWriter::merge_adjacent`]).
struct FullBuild {
    /// The merges this writer started, with their segments.
    merges: Vec<(Vec<tantivy::index::SegmentId>, tantivy::FutureResult<Option<tantivy::SegmentMeta>>)>,
    /// Each committed segment's position range and docs, by segment id.
    ranges: std::collections::HashMap<tantivy::index::SegmentId, (u64, u64, u32)>,
    /// Keeps the mapping trimmer running while the build writer is open.
    _trim: crate::throttle::ram_cleanup::BuildTrim,
}

/// Each field's type as a host-valued column; the role fields take none.
fn extra_kinds(schema: &Schema, f: LineFields) -> std::sync::Arc<[Option<ExtraKind>]> {
    use tantivy::schema::FieldType;
    let roles = [Some(f.line_id), Some(f.position), Some(f.book_id), Some(f.text), f.marked, f.line_first, f.line_last, f.line_flags, f.section_id];
    schema
        .fields()
        .map(|(field, entry)| {
            if roles.contains(&Some(field)) {
                return None;
            }
            match entry.field_type() {
                FieldType::U64(_) => Some(ExtraKind::U64),
                FieldType::Str(_) => Some(ExtraKind::Text),
                FieldType::Facet(_) => Some(ExtraKind::Facet),
                _ => None,
            }
        })
        .collect()
}

/// Build profiling counters of a [`LineWriter`] (`SEFORIM_ENGINE_TIMING`):
/// the feeding thread's own work per line (line edges, line hashes, the
/// marks check) apart from the time `add_document` blocks on the indexing
/// threads, the commits, the segments the final merge finds, and the merge.
struct BuildTiming {
    opened: std::time::Instant,
    lines: u64,
    text_bytes: u64,
    prep: std::time::Duration,
    send: std::time::Duration,
    commits: u64,
    commit: std::time::Duration,
    commit_max: std::time::Duration,
    max_segments: usize,
    budget_min: usize,
    budget_max: usize,
}

impl BuildTiming {
    fn from_env(threads: usize, budget: usize, low_priority: bool) -> Option<Box<BuildTiming>> {
        if !crate::engine_timing() {
            return None;
        }
        eprintln!(
            "engine timing: writer open: {threads} indexing threads, {:.1} MB budget per thread, low priority {low_priority}, cores {}",
            budget as f64 / 1e6,
            std::thread::available_parallelism().map_or(0, |n| n.get())
        );
        Some(Box::new(BuildTiming {
            opened: std::time::Instant::now(),
            lines: 0,
            text_bytes: 0,
            prep: Default::default(),
            send: Default::default(),
            commits: 0,
            commit: Default::default(),
            commit_max: Default::default(),
            max_segments: 0,
            budget_min: budget,
            budget_max: budget,
        }))
    }

    fn report(&self) {
        let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
        eprintln!(
            "engine timing: writer: {} lines, {:.1} MB text, open {:.0} ms; feeding thread prep (line edges + hashes + marks) {:.0} ms, add_document (blocked on the indexing threads) {:.0} ms; {} commits {:.0} ms (max {:.0} ms); most segments seen after a commit {}; budget per thread {:.1}..{:.1} MB",
            self.lines,
            self.text_bytes as f64 / 1e6,
            ms(self.opened.elapsed()),
            ms(self.prep),
            ms(self.send),
            self.commits,
            ms(self.commit),
            ms(self.commit_max),
            self.max_segments,
            self.budget_min as f64 / 1e6,
            self.budget_max as f64 / 1e6
        );
    }
}

/// The index's one reader (issue #22), shared by the index and its writers.
#[derive(Clone)]
pub(crate) struct SharedReader {
    reader: IndexReader,
    /// Set when a write committed but the reload after it failed; the next
    /// `searcher()` retries the reload.
    pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The snapshot is a writer's refreshed view ([`LineWriter::refresh`]):
    /// the last commit plus that writer's uncommitted segments. While it is
    /// on, a reload to the last commit is skipped (it would hide the
    /// uncommitted lines again); the writer's commit, rollback, merge or
    /// drop turns it off.
    live: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Serializes reloads, refreshes and the end of a refreshed view, so a
    /// search thread's reload to the last commit can't land on top of a
    /// refresh that started after its `live` check.
    switch: std::sync::Arc<std::sync::Mutex<()>>,
}

thread_local! {
    /// Searchers pinned on this thread ([`SharedReader::pin`]), by reader.
    static PINNED: std::cell::RefCell<Vec<(usize, Searcher)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Ends a pin of [`SharedReader::pin`] when dropped (on the thread that pinned: not `Send`).
pub(crate) struct Pin {
    id: usize,
    _thread: std::marker::PhantomData<*const ()>,
}

impl Drop for Pin {
    fn drop(&mut self) {
        PINNED.with(|p| {
            let mut p = p.borrow_mut();
            if let Some(at) = p.iter().rposition(|(id, _)| *id == self.id) {
                p.remove(at);
            }
        });
    }
}

impl SharedReader {
    fn id(&self) -> usize {
        std::sync::Arc::as_ptr(&self.pending) as usize
    }

    /// Until the returned guard drops, [`Self::searcher`] on this thread returns `searcher`
    /// (a snapshot this reader gave): every read of one search sees one view of the index
    /// although a reload lands meanwhile (a near-real-time build refreshes often).
    pub(crate) fn pin(&self, searcher: Searcher) -> Pin {
        let id = self.id();
        PINNED.with(|p| p.borrow_mut().push((id, searcher)));
        Pin { id, _thread: std::marker::PhantomData }
    }

    /// The current snapshot (the pinned one on a thread that pinned one). When a reload after
    /// a write is pending it is retried first; if it fails again the previous snapshot is
    /// returned (never an error: the data it shows is a committed state).
    pub(crate) fn searcher(&self) -> Searcher {
        use std::sync::atomic::Ordering;
        let id = self.id();
        if let Some(pinned) = PINNED.with(|p| p.borrow().iter().rev().find(|(i, _)| *i == id).map(|(_, s)| s.clone())) {
            return pinned;
        }
        // clear BEFORE reloading: a write that fails its reload meanwhile
        // sets the flag again and is not lost
        if self.pending.swap(false, Ordering::AcqRel) && self.try_reload().is_err() {
            self.pending.store(true, Ordering::Release);
        }
        self.reader.searcher()
    }

    /// Explicit reload (errors are returned; clears a pending retry).
    pub(crate) fn reload(&self) -> Result<()> {
        use std::sync::atomic::Ordering;
        let was = self.pending.swap(false, Ordering::AcqRel);
        let result = self.try_reload();
        if result.is_err() && was {
            self.pending.store(true, Ordering::Release);
        }
        result
    }

    /// After a write that is already durable: reload, and on failure mark it
    /// pending instead of failing the write.
    fn after_write(&self) {
        // the writer's state is the committed one again: a refreshed view ends
        let _switch = self.switch.lock().unwrap_or_else(|e| e.into_inner());
        self.live.store(false, std::sync::atomic::Ordering::Release);
        let ok = self.reload_unlocked().is_ok();
        self.pending.store(!ok, std::sync::atomic::Ordering::Release);
    }

    fn try_reload(&self) -> Result<()> {
        let _switch = self.switch.lock().unwrap_or_else(|e| e.into_inner());
        self.reload_unlocked()
    }

    /// [`Self::try_reload`] with `switch` already held.
    fn reload_unlocked(&self) -> Result<()> {
        // a writer's refreshed view holds more than the last commit: keep it
        if self.is_live() {
            return Ok(());
        }
        Ok(self.reader.reload()?)
    }

    /// True while the snapshot is a writer's refreshed view.
    pub(crate) fn is_live(&self) -> bool {
        self.live.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Reloads to every segment `writer` tracks, committed or not.
    fn refresh_from(&self, writer: &IndexWriter) -> Result<()> {
        use std::sync::atomic::Ordering;
        let _switch = self.switch.lock().unwrap_or_else(|e| e.into_inner());
        // on BEFORE the reload: a search thread's reload in between is then
        // skipped instead of putting the committed snapshot over this view
        let was = self.live.swap(true, Ordering::AcqRel);
        if let Err(e) = self.reader.reload_from_writer(writer) {
            self.live.store(was, Ordering::Release);
            return Err(e.into());
        }
        Ok(())
    }
}

/// A searcher on the last commit only, for what a writer's host decides from
/// the committed documents (scope keys): the shared snapshot, or a reader of its
/// own while that snapshot is a refreshed view, so the index a build writes
/// does not depend on whether it was refreshed.
fn committed_searcher(reader: &SharedReader, writer: &IndexWriter) -> Result<Searcher> {
    if !reader.is_live() {
        return Ok(reader.searcher());
    }
    let committed: IndexReader = writer.index().reader_builder().reload_policy(ReloadPolicy::Manual).try_into()?;
    Ok(committed.searcher())
}

impl LineWriter {
    /// This writer never merges segments on its own (tantivy's merge policy
    /// may otherwise merge committed segments at any moment): each commit
    /// keeps its segment until an explicit [`Self::merge_all`] or a
    /// background merge.
    pub fn no_merges(&mut self) {
        self.writer.set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
    }

    /// Queues a line. Not visible until `commit`. The engine checks no id
    /// range: a range code built on the engine reserves (e.g. the user
    /// documents' ids, 2^62 to 2^63) is the caller's to respect.
    pub fn add(&mut self, line: &LineDoc) -> Result<()> {
        self.add_ref(&line.borrowed())
    }

    /// [`Self::add`] with the text and columns borrowed (one copy of the text).
    pub fn add_ref(&mut self, line: &LineRef<'_>) -> Result<()> {
        self.add_doc(line, line.scope_key.unwrap_or(line.line_id))
    }

    /// The scope value of the document with this key, as of the LAST COMMIT
    /// (documents this writer queued or deleted since are not seen, also
    /// while a refreshed view shows them to searches: what a host derives
    /// from it does not depend on whether the writer was refreshed). Deleted
    /// documents are skipped. None when the index has no scope role or the
    /// commit holds no such document.
    pub fn scope_of(&self, key: u64) -> Result<Option<u64>> {
        scope_of_in(&committed_searcher(&self.reader, &self.writer)?, self.fields, key)
    }

    /// The scope value of the document of `group` with the greatest sort
    /// value below `sort`, as of the LAST COMMIT (see [`Self::scope_of`]).
    /// None when the index has no scope role or the group has no committed
    /// document below `sort`. Reads the group's and sort's columns of every
    /// document: meant for a few calls per writer, not one per document.
    pub fn scope_before(&self, group: u64, sort: u64) -> Result<Option<u64>> {
        scope_before_in(&committed_searcher(&self.reader, &self.writer)?, self.fields, group, sort)
    }

    /// The tantivy document of a line (pure; its extras checked by the caller).
    pub(crate) fn build_document(f: LineFields, line: &LineDoc, section: u64) -> tantivy::TantivyDocument {
        Self::build_document_ref(f, &line.borrowed(), section)
    }

    fn build_document_ref(f: LineFields, line: &LineRef<'_>, section: u64) -> tantivy::TantivyDocument {
        let mut document = doc!(
            f.line_id => line.line_id,
            f.position => line.position,
            f.book_id => line.book_id,
            f.text => line.text,
        );
        if let Some(marked) = f.marked {
            if crate::tokenizer::character_classifier::contains_attached_marks(line.text) {
                document.add_u64(marked, MARKED_LINE);
            }
        }
        if let (Some(first), Some(last), Some(flags)) = (f.line_first, f.line_last, f.line_flags) {
            // the content words a phrase may continue from / into (Otzaria's
            // content_range: line-edge enumerators skipped)
            // a text built of parts: the edges are its first part's, a long
            // word any part's
            let mut edges = if f.text_parts {
                crate::search::_cross_line::edges::line_edges(crate::first_part(line.text))
            } else {
                crate::search::_cross_line::edges::line_edges(line.text)
            };
            // the first part was scanned above: only the later parts are
            // (none for a one-part text; issue #55 item 91)
            if f.text_parts && !edges.long_word {
                let rest = &line.text[crate::first_part(line.text).len()..];
                if !rest.is_empty() {
                    let mut long = false;
                    crate::scan_parts(rest, false, true, |_, span| {
                        long |= !crate::tokenizer::character_classifier::is_indexable_len(span.term_bytes)
                    });
                    edges.long_word = long;
                }
            }
            document.add_u64(first, edges.first.map_or(0, |p| p as u64 + 1));
            document.add_u64(last, edges.last.map_or(0, |p| p as u64 + 1));
            let mut bits = if line.no_cross { LINE_FLAG_NO_CROSS } else { 0 };
            if edges.first.is_some_and(|p| p > 0) {
                bits |= LINE_FLAG_LEADING_MARKER;
            }
            if edges.last.is_some_and(|p| p + 1 < edges.words) {
                bits |= LINE_FLAG_TRAILING_MARKER;
            }
            if edges.long_word {
                bits |= LINE_FLAG_LONG_WORD;
            }
            document.add_u64(flags, bits);
        }
        if let Some(field) = f.section_id {
            document.add_u64(field, section);
        }
        for (field, value) in line.extra {
            match value {
                ExtraValue::U64s(values) => values.iter().for_each(|&v| document.add_u64(*field, v)),
                ExtraValue::Text(text) => document.add_text(*field, text),
                ExtraValue::Facet(path) => document.add_facet(*field, tantivy::schema::Facet::from(path.as_str())),
            }
        }
        document
    }

    fn add_doc(&mut self, line: &LineRef<'_>, section: u64) -> Result<()> {
        self.flush_book_deletes()?;
        if !line.extra.is_empty() {
            self.check_extra(line)?;
        }
        let started = self.timing.as_ref().map(|_| std::time::Instant::now());
        let document = Self::build_document_ref(self.fields, line, section);
        let Some(started) = started else {
            self.writer.add_document(document)?;
            return Ok(());
        };
        let prepared = std::time::Instant::now();
        self.writer.add_document(document)?;
        if let Some(t) = self.timing.as_mut() {
            t.lines += 1;
            t.text_bytes += line.text.len() as u64;
            t.prep += prepared - started;
            t.send += prepared.elapsed();
        }
        Ok(())
    }

    /// The state of type `T` this writer keeps for code built on the engine
    /// (e.g. a registry with queued changes), created with `make` on first
    /// use. It takes part in the next commit (its payload section is saved
    /// atomically with the documents, then [`WriterState::after_commit`]) or
    /// rollback ([`WriterState::after_rollback`]), and is dropped after
    /// either: the next call creates it again from the committed index.
    pub fn state<T: WriterState>(&mut self, make: impl FnOnce(&Self) -> Result<T>) -> Result<&mut T> {
        let at = match self.states.iter().position(|s| s.as_any_mut_ref().is::<T>()) {
            Some(i) => i,
            None => {
                let made = make(self)?;
                self.states.push(Box::new(made));
                self.states.len() - 1
            }
        };
        Ok(self.states[at].as_any_mut().downcast_mut::<T>().expect("the state's type"))
    }

    /// The index's rules when this writer was opened ([`LineIndex::set_rules`]).
    pub fn rules(&self) -> IndexRules {
        self.rules
    }

    /// The payload section `name` of the last commit (see
    /// [`LineIndex::payload_section`]).
    pub fn committed_section(&self, name: &str) -> Result<Option<String>> {
        Ok(split_payload(self.writer.index().load_metas()?.payload)?.sections.remove(name))
    }

    /// Checks a document's host-valued columns against the schema.
    fn check_extra(&self, line: &LineRef<'_>) -> Result<()> {
        for (field, value) in line.extra {
            let want = match value {
                ExtraValue::U64s(_) => ExtraKind::U64,
                ExtraValue::Text(_) => ExtraKind::Text,
                ExtraValue::Facet(_) => ExtraKind::Facet,
            };
            let have = self.extra_kinds.get(field.field_id() as usize).copied().flatten();
            if have != Some(want) {
                return Err(crate::Error::Unsupported(format!(
                    "line {}: extra field {} is not a {want:?} field of the schema outside the roles",
                    line.line_id,
                    field.field_id()
                )));
            }
        }
        Ok(())
    }

    /// The handle of a host-valued column by name, checked once: it must be
    /// a field of the host's schema, no role's, of type `kind`. For
    /// [`LineDoc::extra`]. None: the schema
    /// has no field of that name.
    pub fn extra_field(&self, name: &str, kind: ExtraKind) -> Result<Option<Field>> {
        let Ok(field) = self.writer.index().schema().get_field(name) else { return Ok(None) };
        match self.extra_kinds.get(field.field_id() as usize).copied().flatten() {
            Some(k) if k == kind => Ok(Some(field)),
            _ => Err(crate::Error::Unsupported(format!("field '{name}' is not a {kind:?} field of the schema outside the roles"))),
        }
    }

    /// The index directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Queues the deletion of every doc with this line id. An update is a
    /// delete followed by an add of the new version.
    pub fn delete(&mut self, line_id: u64) {
        self.writer
            .delete_term(Term::from_field_u64(self.fields.line_id, line_id));
    }

    /// Queues the deletion of every line of a book (issue #29, a per-book
    /// update: delete the book, add its new lines, then ONE commit, never a
    /// commit in between; issue #32). Reads the `book_id` fast field (no
    /// extra index field). Lines added after this call in the same batch
    /// are kept (a delete applies to the lines added before it).
    pub fn delete_book(&mut self, book_id: u64) -> Result<()> {
        // deletes asked one after another with no line added between them
        // are queued as one (same effect: a delete applies to the lines added
        // before it, and none was added in between)
        self.pending_books.push(book_id);
        Ok(())
    }

    /// Queues the books of [`Self::delete_book`] asked since the last call as
    /// ONE delete: one pass over the book column per segment at the commit.
    fn flush_book_deletes(&mut self) -> Result<()> {
        if self.pending_books.is_empty() {
            return Ok(());
        }
        let mut books = std::mem::take(&mut self.pending_books);
        books.sort_unstable();
        books.dedup();
        let field = self.writer.index().schema().get_field_name(self.fields.book_id).to_string();
        self.writer.delete_query(Box::new(BookSetQuery { field, books: std::sync::Arc::from(books) }))?;
        Ok(())
    }

    /// Makes the lines added so far searchable WITHOUT committing them
    /// (near-real-time search, Lucene's `IndexWriter.getReader`): the queued
    /// lines are written to segments (tantivy `IndexWriter::flush`, the first
    /// half of a commit) and the index's shared reader is reloaded on the last
    /// commit plus this writer's uncommitted segments. Queued deletes apply
    /// to the view as the commit will apply them.
    ///
    /// Nothing becomes durable: the payload, `meta.json` and the resume point
    /// are those of the last [`Self::commit`], and a crash, a
    /// [`Self::rollback`] or dropping the writer leaves exactly that commit
    /// (searches then see it again). The view is this handle's only: another
    /// `LineIndex` over the directory, or another process, sees commits.
    ///
    /// The view stays until this writer commits, rolls back, merges or is
    /// dropped; [`LineIndex::reload`] and [`LineIndex::release_memory`] keep
    /// it. Each call with queued lines cuts a segment per indexing thread, so
    /// call it at a pace, not per line. Refused when the index's rules say
    /// so ([`IndexRules::refresh`]: e.g. state published only by the commit).
    pub fn refresh(&mut self) -> Result<()> {
        if !self.rules.refresh {
            return Err(crate::Error::Unsupported(
                "refresh is refused on this index (its rules: it publishes its state at the commit)".into(),
            ));
        }
        // a caller waits for it, as for a commit: normal priority
        let _normal = tantivy::indexer::NormalPrioritySection::enter();
        self.flush_book_deletes()?;
        self.writer.flush()?;
        self.reader.refresh_from(&self.writer)
    }

    /// Commits everything queued, with an optional host payload stored
    /// atomically with it (see [`LineIndex::committed_payload`]).
    ///
    /// Ok means the commit is durable. The index's shared reader is reloaded
    /// right after; if that reload fails the commit still returns Ok, searches
    /// keep the previous snapshot, [`LineIndex::reload_pending`] turns true and
    /// the next search or count retries the reload.
    pub fn commit(&mut self, payload: Option<&str>) -> Result<()> {
        // a commit is waited for (readers reload after it): normal priority
        // even when the calling thread opted into background mode
        let _normal = tantivy::indexer::NormalPrioritySection::enter();
        let started = self.timing.as_ref().map(|_| std::time::Instant::now());
        self.flush_book_deletes()?;
        for state in &self.states {
            state.before_commit()?;
        }
        // the sections of the last commit, overlaid with this writer's states'
        let mut sections = split_payload(self.writer.index().load_metas()?.payload)?.sections;
        for state in &self.states {
            if let Some((name, value)) = state.payload_section() {
                sections.insert(name, value);
            }
        }
        let payload = join_payload(payload, &sections);
        let mut prepared = self.writer.prepare_commit()?;
        if let Some(p) = payload.as_deref() {
            prepared.set_payload(p);
        }
        prepared.commit()?;
        // the replace is in this commit
        self.replacing.0 = None;
        for mut state in std::mem::take(&mut self.states) {
            state.after_commit();
        }
        self.reader.after_write();
        self.collect_garbage();
        if let Some(started) = started {
            let took = started.elapsed();
            let segments = self.writer.index().searchable_segment_ids().map_or(0, |ids| ids.len());
            let budget = self.writer.memory_budget().per_thread();
            if let Some(t) = self.timing.as_mut() {
                t.commits += 1;
                t.commit += took;
                t.commit_max = t.commit_max.max(took);
                t.max_segments = t.max_segments.max(segments);
                t.budget_min = t.budget_min.min(budget);
                t.budget_max = t.budget_max.max(budget);
            }
        }
        // the commit is durable: what follows only schedules merges, and an
        // error there is no failed commit (issue #55 item 94); the final
        // merge joins whatever segments remain
        if self.full_build.is_some() {
            let _ = self.merge_adjacent();
        }
        Ok(())
    }

    /// Merge as you go (full build only, see [`FullBuild`]): starts a
    /// background merge (normal priority, not waited for) of every run of 4
    /// adjacent committed segments, ordered by first position, that have the
    /// same size level (floor of log base 4 of the docs), disjoint position
    /// ranges and no merge of ours running. Adjacent and disjoint, so the
    /// merged segment is too, and tantivy's sorted merge stacks the segments
    /// instead of a k-way doc-id merge: FtsLib's (FTS5's) incremental merge
    /// of disjoint segments. Each new segment itself arrives in position
    /// order, so tantivy skips its doc-id remap too (`skip_identity_remap`,
    /// on by default in our tantivy). The
    /// final merge then joins the few that remain (buildexp run 46266702608,
    /// Windows: 8 segments into it, 0.98 min, vs 762 and 8.58 min before).
    fn merge_adjacent(&mut self) -> Result<()> {
        let committed: std::collections::HashSet<tantivy::index::SegmentId> =
            self.writer.index().searchable_segment_ids()?.into_iter().collect();
        let index = self.writer.index().clone();
        let Some(fb) = self.full_build.as_mut() else { return Ok(()) };
        // merges that landed (one that failed keeps its segments: still busy)
        fb.merges.retain(|(ids, _)| ids.iter().any(|id| committed.contains(id)));
        fb.ranges.retain(|id, _| committed.contains(id));
        let busy: std::collections::HashSet<tantivy::index::SegmentId> =
            fb.merges.iter().flat_map(|(ids, _)| ids.iter().copied()).collect();
        let mut segments = Vec::new();
        for segment in index.searchable_segments()? {
            let id = segment.id();
            let range = match fb.ranges.get(&id) {
                Some(r) => *r,
                None => {
                    let reader = tantivy::SegmentReader::open(&segment)?;
                    let col = fast_u64(&reader, self.fields.position)?;
                    let r = (col.min_value(), col.max_value(), reader.num_docs());
                    fb.ranges.insert(id, r);
                    r
                }
            };
            segments.push((range.0, range.1, range.2, id));
        }
        segments.sort_unstable_by_key(|s| (s.0, s.1));
        let level = |docs: u32| (31 - docs.max(1).leading_zeros()) / 2;
        let mut i = 0;
        while i + 4 <= segments.len() {
            let run = &segments[i..i + 4];
            let mergeable = run.iter().all(|s| !busy.contains(&s.3) && level(s.2) == level(run[0].2))
                && run.windows(2).all(|w| w[0].1 < w[1].0);
            if mergeable {
                let ids: Vec<_> = run.iter().map(|s| s.3).collect();
                if self.timing.is_some() {
                    let docs: Vec<u32> = run.iter().map(|s| s.2).collect();
                    eprintln!(
                        "engine timing: merge as you go: 4 segments, docs {docs:?}, positions {}..{}",
                        run[0].0, run[3].1
                    );
                }
                let merge = self.writer.merge(&ids);
                if let Some(fb) = self.full_build.as_mut() {
                    fb.merges.push((ids, merge));
                }
                i += 4;
            } else {
                i += 1;
            }
        }
        Ok(())
    }

    /// The current memory budget per indexing thread, in bytes (it moves in
    /// the auto mode).
    pub fn memory_budget_per_thread(&self) -> usize {
        self.writer.memory_budget().per_thread()
    }

    /// The number of indexing threads.
    pub fn num_threads(&self) -> usize {
        self.threads
    }

    /// Forces the auto mode's load (for tests and benchmarks; `None` returns
    /// to the OS signals). No effect on a fixed writer.
    pub fn simulate_load(&self, load: Option<crate::throttle::Load>) {
        if let Some(w) = &self.watcher {
            w.simulate(load);
        }
    }

    /// Drops everything queued since the last commit (the shared reader is
    /// reloaded as after [`Self::commit`], same failure rule).
    pub fn rollback(&mut self) -> Result<()> {
        self.pending_books.clear();
        for mut state in std::mem::take(&mut self.states) {
            state.after_rollback();
        }
        // tantivy's rollback builds a new writer with the default merge
        // policy: this writer's policy (none on a no-merge handle, a full
        // build's) is set again
        let policy = self.writer.get_merge_policy();
        let rolled_back = self.writer.rollback();
        // also when it failed: the uncommitted segments are gone either way,
        // so a refreshed view must not go on showing them
        self.reader.after_write();
        rolled_back?;
        self.writer.set_merge_policy(Box::new(SharedPolicy(policy)));
        // a replace in place stays this writer's: its deletes are queued again
        if self.replacing.0.is_some() {
            self.writer.delete_all_documents()?;
        }
        self.collect_garbage();
        Ok(())
    }

    /// Deletes the files no snapshot uses any more (issue #29). tantivy
    /// collects garbage when a commit or merge lands, but our shared reader
    /// still held the old segments then (it reloads right AFTER), so they
    /// were kept, and on Windows a file that is still memory-mapped cannot
    /// be deleted at all. So, after every write and when a writer opens:
    /// drop the cached sidecar of a dead segment, run tantivy's garbage
    /// collection (segments still held by a running search's searcher stay
    /// live; a file that fails to delete stays managed and is retried at the
    /// next write or writer open), and delete the sidecars of dead segments.
    /// Best effort: it never fails the write.
    fn collect_garbage(&mut self) {
        let live: Vec<_> = self.reader.reader.searcher().segment_readers().iter().map(|s| s.segment_id()).collect();
        self.fm.forget_unless(&live);
        let _ = self.writer.garbage_collect_files().wait();
        // sidecars: keep the current snapshot's and every committed segment's
        let mut keep = live;
        if let Ok(ids) = self.writer.index().searchable_segment_ids() {
            keep.extend(ids);
        }
        crate::index::fm_index::file::remove_dead_sidecars(&self.dir, &keep);
        // temps of interrupted sidecar builds (same locked / young rule as open)
        crate::index::fm_index::file::remove_leftover_temps(&self.dir);
    }

    /// Re-sorts the index into a new catalog order and CLOSES the writer
    /// (optional; a build never needs it). `book_order` = every indexed book
    /// id in the new catalog order (books with no lines may appear; indexed
    /// books it does not list go last, in their old order; a book listed
    /// twice is an error).
    /// Each book keeps its lines in their old order and spacing; the books
    /// are packed in the new order from position 0 (see [`crate::index::sort`]).
    ///
    /// Pending adds and deletes are committed first (keeping the payload).
    /// Then ONE reordering merge writes every line in the new order into a
    /// single segment with `position` rewritten, so the index stays
    /// catalog-ordered (no sort at search time). It publishes atomically:
    /// searches see the old order until the new segment is complete, then
    /// the new one; the order stamp changes, so a resume from a page of the
    /// old order fails with `StaleResume`. The old segment's files and
    /// sidecar are removed and the FM-index sidecar is rebuilt.
    ///
    /// `cancel` stops it before the new segment is published
    /// ([`crate::Error::Cancelled`]; the index keeps its old order and files); once
    /// published only the sidecar rebuild remains (not cancellable; the
    /// automatic repair also covers it). `progress` is called from the merge
    /// thread. Runs at background priority when the writer does
    /// ([`LineIndex::writer_with`] low_priority, [`LineIndex::writer_auto`]).
    /// Disk: the old and the new segment exist together until the publish
    /// (about twice the index size at the peak).
    pub fn resort_and_close(
        mut self,
        book_order: &[u64],
        cancel: Option<crate::CancelToken>,
        progress: Option<crate::index::sort::ResortProgressFn>,
    ) -> Result<u64> {
        if !self.rules.resort {
            // e.g. an index whose sort values ARE its keys (issue #44)
            return Err(crate::Error::Unsupported("this index keeps its document order (its rules): it is never re-sorted".into()));
        }
        use crate::index::sort::ResortStage;
        let report = |stage: ResortStage, done: u64, total: u64| {
            if let Some(p) = &progress {
                p(stage, done, total);
            }
        };
        crate::search::searcher::CancelToken::check(cancel.as_ref())?;
        let payload = split_payload(self.writer.index().load_metas()?.payload)?.host;
        // no policy merge may start on the commit below and take the
        // segments the re-sort is about to read (issue #55 item 80)
        self.writer.set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
        self.commit(payload.as_deref())?;
        let flag = cancel.clone().unwrap_or_default();
        let book_order: std::sync::Arc<Vec<u64>> = std::sync::Arc::new(book_order.to_vec());
        let plan_error: std::sync::Arc<std::sync::Mutex<Option<String>>> = Default::default();
        let mut attempt = 0;
        let lines = loop {
            let ids = self.writer.index().searchable_segment_ids()?;
            if ids.is_empty() {
                break 0;
            }
            let order = book_order.clone();
            let (schema, fields) = (self.writer.index().schema(), self.fields);
            let failed = plan_error.clone();
            let plan: tantivy::indexer::ReorderPlanFn = Box::new(move |readers| {
                crate::index::sort::plan(readers, &schema, fields, &order).map_err(|e| {
                    *failed.lock().unwrap_or_else(|p| p.into_inner()) = Some(e.to_string());
                    tantivy::TantivyError::InvalidArgument(e.to_string())
                })
            });
            let mut control = tantivy::indexer::ReorderControl::new().with_cancel_flag(flag.flag());
            if let Some(p) = progress.clone() {
                control = control.on_progress(move |stage, done, total| p(stage.into(), done, total));
            }
            match self.writer.merge_reordered(&ids, plan, control).wait() {
                Ok(meta) => break meta.map_or(0, |m| m.num_docs() as u64),
                Err(_) if flag.is_cancelled() => {
                    self.reader.after_write();
                    self.collect_garbage();
                    return Err(crate::Error::Cancelled);
                }
                // the host's order is not usable (the plan said why): no retry
                Err(_) if plan_error.lock().unwrap_or_else(|p| p.into_inner()).is_some() => {
                    let m = plan_error.lock().unwrap_or_else(|p| p.into_inner()).take();
                    return Err(crate::Error::Unsupported(m.unwrap_or_default()));
                }
                // a background merge that was already running finished first
                // (its segments are gone; told by the segment list, not the
                // message): let it land, retry on the new list
                Err(_) if attempt < 20 && segments_moved(self.writer.index(), &ids) => {
                    attempt += 1;
                }
                Err(e) => {
                    // the failed merge's partial files go now, not at the next writer open
                    self.reader.after_write();
                    self.collect_garbage();
                    return Err(e.into());
                }
            }
        };
        report(ResortStage::Publish, 0, 1);
        self.reader.after_write();
        self.collect_garbage();
        let reader = self.reader.clone();
        let (fm, dir, text) = (self.fm.clone(), self.dir.clone(), self.fields.text);
        let waited = self.writer.wait_merging_threads();
        reader.after_write();
        waited?;
        report(ResortStage::Publish, 1, 1);
        // the order asked last is published: a repack recorded earlier must
        // not rewrite it back at the next open, and a sidecar step that fails
        // or is cut off below repeats alone (the sidecar repair), never the repack
        crate::index::merge_updates::remove_pending(&dir);
        report(ResortStage::FmSidecar, 0, 1);
        {
            // the single-threaded tail: normal priority (as build_fm_sidecar)
            let _normal = tantivy::indexer::NormalPrioritySection::enter();
            fm.clear();
            crate::index::fm_index::file::build(&reader.searcher(), text, &dir)?;
            fm.clear();
        }
        report(ResortStage::FmSidecar, 1, 1);
        report(ResortStage::Done, lines, lines);
        Ok(lines)
    }

    /// [`Self::merge_all`] at background priority (issue #29): a merge policy
    /// that merges every segment into one schedules the merge at the commit,
    /// so it runs on tantivy's merge thread in the background mode (this
    /// writer must be low priority; an explicit merge always runs at normal
    /// priority). Same memory as [`Self::merge_all`]. Not cancellable once
    /// started (it publishes atomically). The merged-away files are
    /// collected by the caller with a new writer (the merge lands while this
    /// one waits).
    pub(crate) fn merge_all_in_background(mut self) -> Result<()> {
        let payload = split_payload(self.writer.index().load_metas()?.payload)?.host;
        self.writer.set_merge_policy(Box::new(MergeEverything));
        self.commit(payload.as_deref())?;
        let reader = self.reader.clone();
        let index = self.writer.index().clone();
        let waited = self.writer.wait_merging_threads();
        reader.after_write();
        waited?;
        // tantivy only logs a failed policy merge (e.g. disk full): the
        // segments still standing apart are the sign (the update lock keeps
        // every other writer out meanwhile), so the record stays
        let left = index.searchable_segment_ids()?.len();
        if left > 1 {
            return Err(crate::Error::Unsupported(format!("the background merge did not complete: {left} segments remain")));
        }
        Ok(())
    }

    /// Closes the writer and WAITS for its merges still running (a plain
    /// drop leaves them to finish on their own threads, holding their
    /// files; on Windows those files cannot be deleted or replaced until
    /// they end). Anything not committed is discarded, as by a drop (its
    /// segment files go at the next writer's cleanup). A merge that failed
    /// is reported as the error; the writer is closed either way.
    pub fn close_wait(self) -> Result<()> {
        let reader = self.reader.clone();
        let waited = self.writer.wait_merging_threads();
        // the merges that landed: searches see the merged segments
        reader.after_write();
        waited?;
        Ok(())
    }

    /// Merges all segments into one (for a shipped, read-mostly index) and
    /// waits for it.
    ///
    /// During a build tantivy's default merge policy keeps merging segments in
    /// the background, so a segment list read earlier can be stale by the
    /// time we merge ("segments that were merged could not be found"; a full
    /// build failed this way). So: no new background merges from here on, read
    /// the CURRENT committed segment ids from the index meta, and if a merge
    /// that was already running still beats us, re-read and retry.
    ///
    /// Pending adds and deletes are committed first (as Otzaria's optimize and
    /// FtsLib do), keeping the last committed payload, so nothing queued is
    /// lost when the writer closes.
    pub fn merge_all(mut self) -> Result<()> {
        let payload = split_payload(self.writer.index().load_metas()?.payload)?.host;
        self.commit(payload.as_deref())?;
        self.writer
            .set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
        // a full build: the indexing arenas are freed by the commit; hand
        // that memory back to the OS before the final merge's own peak
        if self.full_build.is_some() {
            crate::throttle::ram_cleanup::release_heap();
            if self.timing.is_some() {
                eprintln!("engine timing: heap released before the final merge");
            }
        }
        let merge_started = self.timing.as_ref().map(|t| {
            t.report();
            std::time::Instant::now()
        });
        if merge_started.is_some() {
            Self::report_segments(self.writer.index(), self.fields.position, &self.dir, "before the final merge");
        }
        // a full build: the merges it started as it went land first
        if let Some(fb) = self.full_build.as_mut() {
            let waited = std::time::Instant::now();
            let running = !fb.merges.is_empty();
            for (_, merge) in fb.merges.drain(..) {
                let _ = merge.wait();
            }
            if merge_started.is_some() {
                if running {
                    eprintln!(
                        "engine timing: merge as you go: waited {:.0} ms for running merges",
                        waited.elapsed().as_secs_f64() * 1e3
                    );
                }
                Self::report_segments(self.writer.index(), self.fields.position, &self.dir, "into the final merge");
            }
        }
        let mut attempt = 0;
        loop {
            let ids = self.writer.index().searchable_segment_ids()?;
            // one segment holding deleted lines is rewritten too (the deletes
            // purged), as DocWriter::merge_all
            let deletes = || self.writer.index().searchable_segment_metas().is_ok_and(|m| m.iter().any(|m| m.has_deletes()));
            if ids.is_empty() || (ids.len() == 1 && !deletes()) {
                break;
            }
            match self.writer.merge(&ids).wait() {
                Ok(_) => break,
                // a background merge finished first (its segments are gone:
                // told by the segment list, not the message): let it land, retry
                Err(_) if attempt < 20 && segments_moved(self.writer.index(), &ids) => {
                    attempt += 1;
                }
                // a permanent error (e.g. disk full): returned at once, the
                // failed merge's partial files removed now
                Err(e) => {
                    self.reader.after_write();
                    self.collect_garbage();
                    return Err(e.into());
                }
            }
        }
        // our merge has landed (waited above): reload, then delete the
        // merged-away files (issue #29) while we still hold the writer
        self.reader.after_write();
        self.collect_garbage();
        let reader = self.reader.clone();
        let index = self.writer.index().clone();
        let waited = self.writer.wait_merging_threads();
        // a background merge that was still running may land while waiting:
        // reload anyway; its leftovers go at the next writer open
        reader.after_write();
        waited?;
        if let Some(started) = merge_started {
            eprintln!("engine timing: final merge (wait included) {:.0} ms", started.elapsed().as_secs_f64() * 1e3);
            Self::report_segments(&index, self.fields.position, &self.dir, "after the final merge");
        }
        Ok(())
    }

    /// `SEFORIM_ENGINE_TIMING`: the committed segments (count, docs, deleted
    /// docs, the largest ones) and the index files by kind.
    fn report_segments(index: &Index, position: Field, dir: &Path, when: &str) {
        let Ok(metas) = index.searchable_segment_metas() else { return };
        let docs: u64 = metas.iter().map(|m| u64::from(m.max_doc())).sum();
        let deleted: u64 = metas.iter().map(|m| u64::from(m.num_deleted_docs())).sum();
        let mut sizes: Vec<u32> = metas.iter().map(|m| m.max_doc()).collect();
        sizes.sort_unstable_by(|a, b| b.cmp(a));
        sizes.truncate(8);
        let mut by_ext: std::collections::BTreeMap<String, u64> = Default::default();
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let ext = e.path().extension().map_or(String::new(), |x| x.to_string_lossy().into_owned());
                *by_ext.entry(ext).or_default() += e.metadata().map_or(0, |m| m.len());
            }
        }
        let files: Vec<String> = by_ext.iter().map(|(k, v)| format!(".{k} {:.1} MB", *v as f64 / 1e6)).collect();
        // segments whose position range overlaps the next one's (0 = disjoint: stacked merges)
        let mut ranges: Vec<(u64, u64)> = index
            .searchable_segments()
            .unwrap_or_default()
            .iter()
            .filter_map(|segment| {
                let reader = tantivy::SegmentReader::open(segment).ok()?;
                let col = fast_u64(&reader, position).ok()?;
                Some((col.min_value(), col.max_value()))
            })
            .collect();
        ranges.sort_unstable();
        let overlaps = ranges.windows(2).filter(|w| w[0].1 >= w[1].0).count();
        eprintln!(
            "engine timing: segments {when}: {} segments, {docs} docs, {deleted} deleted, largest {sizes:?}; \
             overlapping ranges {overlaps}; files {}",
            metas.len(),
            files.join(", ")
        );
    }
}

/// Merges every segment into one (the background full merge, issue #29).
#[derive(Debug)]
struct MergeEverything;

impl tantivy::merge_policy::MergePolicy for MergeEverything {
    fn compute_merge_candidates(&self, segments: &[tantivy::SegmentMeta]) -> Vec<tantivy::merge_policy::MergeCandidate> {
        if segments.len() < 2 {
            return Vec::new();
        }
        vec![tantivy::merge_policy::MergeCandidate(segments.iter().map(|s| s.id()).collect())]
    }
}

/// Which indexes of a set a search reads (see [`LineIndex::attach_peers`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Sources {
    /// This index and every attached peer, as one index.
    #[default]
    #[serde(rename = "all")]
    All,
    /// This index alone.
    #[serde(rename = "library")]
    Own,
    /// The peers alone (and this index when its rules say it is one of
    /// them, [`IndexRules::peer`]).
    #[serde(rename = "user")]
    Peers,
}

/// Rules code built on the engine sets for an index ([`LineIndex::set_rules`]).
/// The default allows everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexRules {
    /// The auto writer may run the full (one catalog-ordered feed) build.
    pub full_build: bool,
    /// [`LineWriter::refresh`] is allowed.
    pub refresh: bool,
    /// [`LineWriter::resort_and_close`] is allowed.
    pub resort: bool,
    /// This index reads as one of the peers ([`Sources::Peers`]).
    pub peer: bool,
}

impl Default for IndexRules {
    fn default() -> Self {
        IndexRules { full_build: true, refresh: true, resort: true, peer: false }
    }
}

/// State kept with a [`LineWriter`] by code built on the engine
/// ([`LineWriter::state`]), taking part in the commit.
pub trait WriterState: std::any::Any + Send {
    /// The payload section `(name, value)` to save with the next commit
    /// (None: keep the committed one).
    fn payload_section(&self) -> Option<(String, String)> {
        None
    }
    /// Before a commit: an error refuses the commit (nothing is written,
    /// the queued changes stay queued), e.g. a state that is half done.
    fn before_commit(&self) -> Result<()> {
        Ok(())
    }
    /// After the commit is durable.
    fn after_commit(&mut self) {}
    /// After a rollback.
    fn after_rollback(&mut self) {}
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
    fn as_any_mut_ref(&self) -> &dyn std::any::Any;
}

/// The commit payload with sections: this prefix, then JSON
/// `{"host": <the host payload or null>, "sections": {name: value}}`.
/// Without sections the host payload is stored as is.
const PAYLOAD_PREFIX: &str = "\u{1}se-payload:";

#[derive(Default, Serialize, Deserialize)]
struct Payload {
    host: Option<String>,
    #[serde(default)]
    sections: std::collections::BTreeMap<String, String>,
}

fn split_payload(raw: Option<String>) -> Result<Payload> {
    match raw {
        Some(p) if p.starts_with(PAYLOAD_PREFIX) => serde_json::from_str(&p[PAYLOAD_PREFIX.len()..])
            .map_err(|e| crate::Error::Unsupported(format!("malformed commit payload: {e}"))),
        host => Ok(Payload { host, sections: Default::default() }),
    }
}

fn join_payload(host: Option<&str>, sections: &std::collections::BTreeMap<String, String>) -> Option<String> {
    if sections.is_empty() {
        return host.map(str::to_string);
    }
    let w = Payload { host: host.map(str::to_string), sections: sections.clone() };
    Some(format!("{PAYLOAD_PREFIX}{}", serde_json::to_string(&w).expect("payload serializes")))
}

/// The warmer an opened index's reader runs after every open and reload, for
/// each segment it has not warmed yet, on a background thread: tantivy's
/// [`tantivy::PageWarmer`] reads every page of the term dictionaries, fast
/// fields and field norms, then the FM sidecar is opened through the index's
/// own cache (its one mapping, which a sidecar rebuild releases before it
/// replaces the file) and its pages read. So the first search after app start
/// waits on no page fault. Postings and positions are left to the search (the
/// whole index).
fn page_warmer(
    fm: std::sync::Arc<crate::index::fm_index::file::FmCache>,
    dir: PathBuf,
    text: Field,
    threads: std::sync::Arc<Threads>,
) -> std::sync::Arc<dyn tantivy::Warmer> {
    std::sync::Arc::new(LineWarmer {
        threads,
        pages: tantivy::PageWarmer::dictionary_components(),
        seen: Default::default(),
        fm,
        dir,
        text,
        fm_warmed: Default::default(),
    })
}

struct LineWarmer {
    /// The index's threads: the sidecar warmer runs as one of them.
    threads: std::sync::Arc<Threads>,
    /// The segment files read page by page (tantivy's
    /// `PageWarmer::dictionary_components`), on one of the index's threads
    /// with its closing check, so [`LineIndex::close_wait`] joins it (issue
    /// #55 item 100; tantivy's own `PageWarmer` thread is detached).
    pages: Vec<tantivy::index::SegmentComponent>,
    /// Segments already warmed (or being warmed), pruned to the live ones.
    seen: std::sync::Mutex<std::collections::HashSet<tantivy::index::SegmentId>>,
    fm: std::sync::Arc<crate::index::fm_index::file::FmCache>,
    dir: PathBuf,
    text: Field,
    /// The segment whose sidecar was warmed last (warmed once per segment).
    fm_warmed: std::sync::Mutex<Option<tantivy::index::SegmentId>>,
}

impl tantivy::Warmer for LineWarmer {
    fn warm(&self, searcher: &Searcher) -> tantivy::Result<()> {
        let new: Vec<u32> = {
            let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
            (searcher.segment_readers().iter().enumerate())
                .filter(|(_, segment)| seen.insert(segment.segment_id()))
                .map(|(ord, _)| ord as u32)
                .collect()
        };
        if !new.is_empty() {
            // a reload waits for its warmers: the reading goes to its own
            // thread, which holds the searcher (its files) until it is done
            let (searcher, components, closing) = (searcher.clone(), self.pages.clone(), self.threads.closing.clone());
            let _ = self.threads.spawn("seforim-page-warmer", move || {
                for ord in new {
                    warm_segment_pages(&searcher, ord, &components, &closing);
                }
            });
        }
        let segment = match searcher.segment_readers() {
            [segment] => segment.segment_id(),
            _ => return Ok(()),
        };
        if self.fm_warmed.lock().unwrap_or_else(|e| e.into_inner()).replace(segment) != Some(segment) {
            let (fm, dir, text, searcher) = (self.fm.clone(), self.dir.clone(), self.text, searcher.clone());
            let closing = self.threads.closing.clone();
            let _ = self.threads.spawn("seforim-fm-warmer", move || {
                if closing.is_cancelled() {
                    return;
                }
                if let Some(fm) = fm.get(&dir, &searcher, text) {
                    let mut sum = 0u8;
                    for (i, page) in fm.bytes().chunks(4096).enumerate() {
                        // the index is closing: stop (checked every 1 MB)
                        if i % 256 == 0 && closing.is_cancelled() {
                            break;
                        }
                        sum = sum.wrapping_add(page[0]);
                    }
                    std::hint::black_box(sum);
                }
            });
        }
        Ok(())
    }

    fn garbage_collect(&self, live: &[&tantivy::SearcherGeneration]) {
        let live: std::collections::HashSet<tantivy::index::SegmentId> =
            live.iter().flat_map(|generation| generation.segments().keys().copied()).collect();
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).retain(|id| live.contains(id));
    }
}

/// Reads one byte of every page of the given files of segment `ord` (as
/// tantivy's `PageWarmer`), stopping once the index is closing (checked
/// every 1 MB). A file the segment lacks or that cannot be read is skipped.
fn warm_segment_pages(
    searcher: &Searcher,
    ord: u32,
    components: &[tantivy::index::SegmentComponent],
    closing: &crate::search::searcher::CancelToken,
) {
    let index = searcher.index();
    let segment = searcher.segment_reader(ord);
    let meta = index.new_segment_meta(segment.segment_id(), segment.max_doc());
    for component in components {
        if closing.is_cancelled() {
            return;
        }
        let path = meta.relative_path(component.clone());
        let Ok(file) = tantivy::Directory::open_read(index.directory(), &path) else { continue };
        let Ok(bytes) = file.read_bytes() else { continue };
        let mut sum = 0u8;
        for (i, page) in bytes.as_slice().chunks(4096).enumerate() {
            if i % 256 == 0 && closing.is_cancelled() {
                return;
            }
            sum = sum.wrapping_add(page[0]);
        }
        std::hint::black_box(sum);
    }
}

/// The delete of [`LineWriter::delete_book`]'s books: the docs whose value
/// of the u64 fast field `field` (the group role's) is one of `books`
/// (sorted, distinct), found in one pass over the column per segment.
#[derive(Clone, Debug)]
struct BookSetQuery {
    field: String,
    books: std::sync::Arc<[u64]>,
}

impl tantivy::query::Query for BookSetQuery {
    fn weight(&self, _: tantivy::query::EnableScoring<'_>) -> tantivy::Result<Box<dyn tantivy::query::Weight>> {
        Ok(Box::new(self.clone()))
    }
}

impl tantivy::query::Weight for BookSetQuery {
    fn scorer(&self, reader: &tantivy::SegmentReader, boost: tantivy::Score) -> tantivy::Result<Box<dyn tantivy::query::Scorer>> {
        let column = reader.fast_fields().u64(&self.field)?;
        let mut docs = Vec::new();
        for doc in 0..reader.max_doc() {
            if column.values_for_doc(doc).any(|v| self.books.binary_search(&v).is_ok()) {
                docs.push(doc);
            }
        }
        Ok(Box::new(tantivy::query::ConstScorer::new(VecDocs { docs, cursor: 0 }, boost)))
    }

    fn explain(&self, reader: &tantivy::SegmentReader, doc: tantivy::DocId) -> tantivy::Result<tantivy::query::Explanation> {
        let column = reader.fast_fields().u64(&self.field)?;
        if !column.values_for_doc(doc).any(|v| self.books.binary_search(&v).is_ok()) {
            return Err(tantivy::TantivyError::InvalidArgument(format!("doc {doc} is not in the books")));
        }
        Ok(tantivy::query::Explanation::new("BookSetQuery", 1.0))
    }
}

/// An ascending doc list as a doc set.
struct VecDocs {
    docs: Vec<tantivy::DocId>,
    cursor: usize,
}

impl tantivy::DocSet for VecDocs {
    fn advance(&mut self) -> tantivy::DocId {
        self.cursor = (self.cursor + 1).min(self.docs.len());
        self.doc()
    }

    fn seek(&mut self, target: tantivy::DocId) -> tantivy::DocId {
        if self.doc() < target {
            self.cursor += self.docs[self.cursor..].partition_point(|&d| d < target);
        }
        self.doc()
    }

    fn doc(&self) -> tantivy::DocId {
        self.docs.get(self.cursor).copied().unwrap_or(tantivy::TERMINATED)
    }

    fn size_hint(&self) -> u32 {
        (self.docs.len() - self.cursor) as u32
    }
}
