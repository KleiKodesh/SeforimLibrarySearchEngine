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

use crate::schema::{Role, SchemaSpec};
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
    /// A user index only ([`LineIndex::create_user`]): the stored line text
    /// of its documents (no database holds them). Added after every other
    /// field, so a user index's segments search together with a library's.
    pub doc_text: Option<Field>,
    /// A user index only: the document's path as a facet on every line (each
    /// ancestor folder is an indexed term, so a folder is one term query).
    pub doc_path: Option<Field>,
}

impl LineFields {
    /// The columns the engine still finds by a fixed name (a user index's
    /// stored text and path: usage that leaves the engine with the user-docs
    /// registry).
    fn read_optional(&mut self, schema: &Schema) {
        self.doc_text = schema.get_field("doc_text").ok();
        self.doc_path = schema.get_field("path").ok();
    }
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
fn line_fields(spec: &SchemaSpec, schema: &Schema) -> Result<LineFields> {
    let resolved = crate::schema::ResolvedSchema::new(spec.clone(), schema)?;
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
        doc_text: None,
        doc_path: None,
    })
}

/// The build options a schema stands for: positions = the text field keeps
/// them; keep_marks = it is tokenized by the mark-keeping tokenizer.
fn options_of(spec: &SchemaSpec) -> Result<IndexOptions> {
    let bad = |m: &str| crate::Error::Unsupported(format!("line index schema: {m}"));
    let text = spec.role(Role::Text).and_then(|n| spec.field(n)).ok_or_else(|| bad("no field with the text role"))?;
    let keep_marks = match text.tokenizer.as_deref() {
        Some(hebrew_fts::tokenizer::HEBREW_MARKED_TOKENIZER_NAME) => true,
        Some(hebrew_fts::HEBREW_TOKENIZER_NAME) => false,
        _ => return Err(bad("the text field must use the engine's word tokenizer (plain or mark-keeping)")),
    };
    Ok(IndexOptions { positions: text.positions, keep_marks })
}

/// State attached to a [`LineIndex`] by code built on the engine
/// ([`LineIndex::extension`]).
pub trait IndexExtension: std::any::Any + Send + Sync {
    /// Drops what can be rebuilt (called by `release_memory`); the next use
    /// reopens it.
    fn release(&self) {}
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
fn live_docs_of(searcher: &Searcher, key_field: Field, key: u64) -> tantivy::Result<Vec<(usize, tantivy::DocId)>> {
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

/// Column values a [`LineHook`] adds to a document being written. The
/// fields come from [`LineWriter::extra_field`] (checked there, once).
pub struct ExtraSink<'a>(&'a mut tantivy::TantivyDocument);

impl ExtraSink<'_> {
    pub fn add_u64(&mut self, field: Field, value: u64) {
        self.0.add_u64(field, value);
    }
    pub fn add_text(&mut self, field: Field, value: &str) {
        self.0.add_text(field, value);
    }
    pub fn add_facet(&mut self, field: Field, path: &str) {
        self.0.add_facet(field, tantivy::schema::Facet::from(path));
    }
}

/// A host's per-writer rule that derives column values from each document as
/// it is written (every add, `put_document` included) and takes part in the
/// commit: what a host computes from data the engine sees only at write time
/// (e.g. per-book values set before the book's lines). Installed with
/// [`LineWriter::set_hook`]; reached again with [`LineWriter::hook_mut`].
pub trait LineHook: Send + 'static {
    /// Adds this document's derived values (beside its own [`LineDoc::extra`]).
    fn extra(&mut self, line: &LineDoc, out: &mut ExtraSink<'_>);
    /// After a commit is durable (`dir` = the index directory).
    fn after_commit(&mut self, _dir: &Path) -> Result<()> {
        Ok(())
    }
    /// After a rollback (everything queued since the last commit dropped).
    fn after_rollback(&mut self) {}
    /// For [`LineWriter::hook_mut`].
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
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
    pub(crate) fm: std::sync::Arc<crate::fm_sidecar::FmCache>,
    /// The sidecar's automatic background rebuild (see `fm_sidecar::Repair`).
    pub(crate) fm_repair: std::sync::Arc<crate::fm_sidecar::Repair>,
    /// TEST ONLY (compiled out of every non-test build): forces leading-`*`
    /// and fuzzy to run as FST walks although a sidecar exists, so a test
    /// can assert the sidecar and the walk give identical terms.
    #[cfg(test)]
    pub(crate) test_only_disable_fm: std::sync::atomic::AtomicBool,
    /// TEST ONLY: an index with positions leaves its hits undecided (the
    /// text decides them, as before issue #21), so a test can compare the
    /// two decisions.
    #[cfg(test)]
    pub(crate) test_only_text_decision: std::sync::atomic::AtomicBool,
    /// TEST ONLY: a streamed search collects every hit first (no scan from
    /// the scorer, one cross-line pass over every line).
    #[cfg(test)]
    pub(crate) test_only_no_scan: std::sync::atomic::AtomicBool,
    /// TEST ONLY: the chained cross-line pass (what `SEFORIM_CROSS_LINE=chained`
    /// selects), so a test can compare it with the default bitmap pass.
    #[cfg(test)]
    pub(crate) test_only_chained_cross: std::sync::atomic::AtomicBool,
    /// The background full merge after an update (issue #29, see
    /// [`crate::background_merge`]).
    pub(crate) bg: std::sync::Arc<crate::background_merge::Scheduler>,
    /// Host-side state attached to this index ([`LineIndex::extension`]),
    /// one per type, released by `release_memory`.
    pub(crate) extensions: std::sync::Mutex<Vec<std::sync::Arc<dyn IndexExtension>>>,
    /// The attached user indexes (issue #44), searched with this one.
    pub(crate) user: std::sync::RwLock<Vec<std::sync::Arc<LineIndex>>>,
    /// This instance's id in the process-wide pool of user document numbers.
    pub(crate) uid: u64,
    /// The parsed documents registry and the commit opstamp it was read at.
    pub(crate) docs_cache: std::sync::Mutex<Option<(u64, std::sync::Arc<crate::user_docs::Registry>)>>,
    /// Each book's first and last doc in the catalog-ordered segment, built
    /// on the first book-filtered scan and kept for that segment (see
    /// `LineIndex::scope_doc_ranges`).
    pub(crate) book_docs: std::sync::Mutex<Option<(tantivy::index::SegmentId, crate::search::BookDocs)>>,
}

impl Drop for LineIndex {
    /// Stops a running background sidecar build at its next check (never
    /// waits for it).
    fn drop(&mut self) {
        if self.fields.doc_text.is_some() {
            crate::user_docs::pool::drop_owner(self.uid);
        }
        self.fm_repair.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        // a background merge stops at its next check (a plain merge already
        // running finishes; it publishes atomically)
        self.bg.cancel_detached();
    }
}

impl LineIndex {
    /// Creates a fresh index in `dir`, wiping whatever it held.
    /// `spec`: the host's schema (see [`line_fields`] for the roles a line
    /// index reads). It is stored beside the index and read back on open.
    pub fn create(dir: &Path, spec: &SchemaSpec) -> Result<LineIndex> {
        Self::create_with(dir, spec, false)
    }

    /// Creates a fresh USER index in `dir` (issue #44, see
    /// [`crate::user_docs`]): the library's schema plus the stored document
    /// text. Its documents are written with [`LineWriter::put_document`] and
    /// it is searched together with a library through
    /// [`LineIndex::attach_user_index`]. `spec` must be the library's.
    pub fn create_user(dir: &Path, spec: &SchemaSpec) -> Result<LineIndex> {
        Self::create_with(dir, spec, true)
    }

    /// Tests, examples and benchmarks: an index on the engine's sample schema.
    #[doc(hidden)]
    pub fn create_sample(dir: &Path, options: IndexOptions) -> Result<LineIndex> {
        Self::create(dir, &crate::schema::sample_line_spec(options.positions, options.keep_marks))
    }

    /// Tests: a user index on the engine's sample schema.
    #[doc(hidden)]
    pub fn create_user_sample(dir: &Path, options: IndexOptions) -> Result<LineIndex> {
        Self::create_user(dir, &crate::schema::sample_line_spec(options.positions, options.keep_marks))
    }

    fn create_with(dir: &Path, spec: &SchemaSpec, user: bool) -> Result<LineIndex> {
        // every check before the directory is wiped
        let options = options_of(spec)?;
        let (schema, settings) = spec.build()?;
        let mut fields = line_fields(spec, &schema)?;
        if dir.exists() {
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if path.is_dir() {
                    fs::remove_dir_all(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
            }
        } else {
            fs::create_dir_all(dir)?;
        }
        let schema = if user {
            let mut b = tantivy::schema::SchemaBuilder::new();
            for (_, entry) in schema.fields() {
                b.add_field(entry.clone());
            }
            fields.doc_text = Some(b.add_text_field("doc_text", tantivy::schema::STORED));
            fields.doc_path = Some(b.add_facet_field("path", tantivy::schema::FacetOptions::default()));
            b.build()
        } else {
            schema
        };
        // Doc order = catalog order: every segment is sorted by the sort
        // role's field when it is written and the merge keeps that order, so
        // the merged single segment needs no sort at search time (see
        // [`LineIndex::catalog_ordered`]). Recorded in meta.json's settings.
        fields.read_optional(&schema);
        let index = Index::create(crate::build_memory::open(dir)?, schema, settings)?;
        hebrew_fts::register_hebrew_tokenizer(index.tokenizers());
        spec.save(dir)?;
        Self::wrap(index, fields, options, dir)
    }

    fn wrap(index: Index, fields: LineFields, options: IndexOptions, dir: &Path) -> Result<LineIndex> {
        let reader = SharedReader {
            reader: index.reader_builder().reload_policy(ReloadPolicy::Manual).try_into()?,
            pending: Default::default(),
            live: Default::default(),
            switch: Default::default(),
            #[cfg(test)]
            test_fail_reload: Default::default(),
        };
        Ok(LineIndex {
            index,
            reader,
            fields,
            options,
            dir: dir.to_path_buf(),
            fm: Default::default(),
            // unit tests opt in (`set_fm_auto_repair`), so a test that
            // checks a missing sidecar is not raced by a background build
            fm_repair: std::sync::Arc::new(crate::fm_sidecar::Repair::new(!cfg!(test))),
            #[cfg(test)]
            test_only_disable_fm: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            test_only_text_decision: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            test_only_no_scan: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            test_only_chained_cross: std::sync::atomic::AtomicBool::new(false),
            bg: crate::background_merge::scheduler_for(dir),
            extensions: Default::default(),
            user: Default::default(),
            uid: crate::user_docs::pool::new_uid(),
            docs_cache: Default::default(),
            book_docs: Default::default(),
        })
    }

    /// Opens an existing index.
    pub fn open(dir: &Path) -> Result<LineIndex> {
        let spec = SchemaSpec::load(dir)?.ok_or_else(|| {
            crate::Error::Unsupported("the index has no schema spec (built by an older engine): rebuild it".into())
        })?;
        let options = options_of(&spec)?;
        let index = Index::open(crate::build_memory::open(dir)?)?;
        // a sidecar build stopped mid-way (the process ended) left its temp file
        crate::fm_sidecar::remove_leftover_temps(dir);
        hebrew_fts::register_hebrew_tokenizer(index.tokenizers());
        let schema = index.schema();
        let mut fields = line_fields(&spec, &schema)?;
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
                return Err(crate::Error::Unsupported(format!(
                    "the index does not match its schema spec (field '{}' or the sort key): rebuild it",
                    entry.name()
                )));
            }
        }
        fields.read_optional(&schema);
        if fields.doc_text.is_some() && fields.doc_path.is_none() {
            return Err(crate::Error::Unsupported("the user index has no path field (built by an older engine): rebuild it".into()));
        }
        let index = Self::wrap(index, fields, options, dir)?;
        if index.is_user_index() {
            crate::user_docs::pool::sync(index.uid, &*index.registry()?);
        }
        // issue #29: an update's merge that did not finish (the process
        // ended) restarts in the background (unit tests start it explicitly)
        // (best effort: a read-only or locked index still opens for search)
        if !cfg!(test) {
            let _ = index.resume_background_merge();
        }
        Ok(index)
    }

    /// Each key's first value of the u64 column `field` (0: no value, the key
    /// is not in the index, or the schema has no such field), the attached
    /// user indexes included (as searches see them).
    pub fn first_values(&self, field: &str, line_ids: &[u64]) -> Result<Vec<u64>> {
        let Ok(field) = self.index.schema().get_field(field) else { return Ok(vec![0; line_ids.len()]) };
        let searcher = self.request_searcher(&self.user_indexes())?;
        let values = column_values_in(&searcher, self.fields.line_id, field, line_ids)?;
        Ok(values.into_iter().map(|v| v.and_then(|v| v.first().copied()).unwrap_or(0)).collect())
    }

    /// The committed documents registry (empty on an index with none).
    /// Cached per reader generation: `load_metas` parses the whole meta.json (the registry rides in its
    /// payload, megabytes on a big folder), so it runs only when the reader moved to another commit.
    pub(crate) fn registry(&self) -> Result<std::sync::Arc<crate::user_docs::Registry>> {
        let generation = self.reader.searcher().generation().generation_id();
        let mut cache = self.docs_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((stamp, r)) = cache.as_ref() {
            if *stamp == generation {
                return Ok(r.clone());
            }
        }
        let metas = self.index.load_metas()?;
        let r = std::sync::Arc::new(crate::user_docs::split_payload(metas.payload)?.1.unwrap_or_default());
        *cache = Some((generation, r.clone()));
        Ok(r)
    }

    /// True for a user index ([`Self::create_user`]).
    pub fn is_user_index(&self) -> bool {
        self.fields.doc_text.is_some()
    }

    /// The user indexes holding documents: this one when it is a user index,
    /// then the attached ones.
    fn docs_holders(&self) -> Vec<DocsHolder<'_>> {
        let own = self.is_user_index().then_some(DocsHolder::Own(self));
        own.into_iter().chain(self.user_indexes().into_iter().map(DocsHolder::Attached)).collect()
    }

    /// The user documents (issue #44) of every user index of the set (this
    /// one when it is a user index, the attached ones), by book id.
    pub fn documents(&self) -> Result<Vec<crate::user_docs::DocInfo>> {
        let mut out = Vec::new();
        for h in self.docs_holders() {
            out.extend(h.get().registry()?.infos());
        }
        out.sort_by_key(|d| d.book_id);
        Ok(out)
    }

    /// Where each line comes from: the document path, locator and whether
    /// its text is stored, for an id of the user range of any index of the
    /// set; None for a library line or an unknown id.
    pub fn line_sources(&self, line_ids: &[u64]) -> Result<Vec<Option<crate::user_docs::LineSource>>> {
        let regs = self.docs_holders().iter().map(|h| h.get().registry()).collect::<Result<Vec<_>>>()?;
        Ok(line_ids.iter().map(|&id| regs.iter().find_map(|r| r.resolve(id))).collect())
    }

    /// The stored texts of user lines, None for a line without one: a library
    /// line, an unknown id, or a line of a document indexed without its text
    /// (`line_sources` says `stored: false`; the host reads those from the
    /// file by locator, as it reads the library's from seforim.db).
    pub fn line_texts(&self, line_ids: &[u64]) -> Result<Vec<Option<String>>> {
        let holders = self.docs_holders();
        let regs = holders.iter().map(|h| h.get().registry()).collect::<Result<Vec<_>>>()?;
        let searchers: Vec<_> = holders.iter().map(|h| h.get().reader.searcher()).collect();
        let mut out = Vec::with_capacity(line_ids.len());
        for &id in line_ids {
            let mut text = None;
            let owner = regs.iter().position(|r| r.resolve(id).is_some_and(|s| s.stored));
            if let Some(i) = owner {
                let ix = holders[i].get();
                let field = ix.fields.doc_text.expect("user index");
                text = stored_text_in(&searchers[i], ix.fields.line_id, field, &[id])?.pop().flatten();
            }
            out.push(text);
        }
        Ok(out)
    }

    /// The attached user indexes (see [`Self::attach_user_indexes`]).
    pub fn user_indexes(&self) -> Vec<std::sync::Arc<LineIndex>> {
        self.user.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// [`Self::attach_user_indexes`] with at most one index (None detaches).
    pub fn attach_user_index(&self, user: Option<std::sync::Arc<LineIndex>>) -> Result<()> {
        self.attach_user_indexes(user.into_iter().collect())
    }

    /// Attaches a SET of user indexes (issue #44; replaces the earlier set,
    /// empty detaches). A search with [`crate::user_docs::Sources::All`] (the
    /// default) reads this index and every attached one as ONE index (the
    /// union of their segments); [`crate::user_docs::Sources::User`] reads the
    /// user indexes of the set alone. The host needs no library: a user index
    /// can lead the set (it holds its own documents) with the others
    /// attached to it. Every index must have this one's options, its fields
    /// must extend the library's (a user index's are the library's plus its
    /// document fields), and no document may be in two indexes (the same
    /// path, or a path-number collision: re-put the document in one).
    pub fn attach_user_indexes(&self, users: Vec<std::sync::Arc<LineIndex>>) -> Result<()> {
        let mut seen: std::collections::BTreeMap<u64, String> = Default::default();
        let mut tally = |ix: &LineIndex| -> Result<()> {
            for (path, e) in &ix.registry()?.docs {
                if let Some(other) = seen.insert(e.no, path.clone()) {
                    return Err(crate::Error::Unsupported(if other == *path {
                        format!("the document {path} is in two of the attached user indexes")
                    } else {
                        format!("the documents {other} and {path} share one document number (written while the other index was closed): re-put one of them, the engine then picks a free number")
                    }));
                }
            }
            Ok(())
        };
        if self.is_user_index() {
            tally(self)?;
        }
        for u in &users {
            if !u.is_user_index() {
                return Err(crate::Error::Unsupported("an attached index is not a user index (create_user)".into()));
            }
            if std::ptr::eq(std::sync::Arc::as_ptr(u), self) {
                return Err(crate::Error::Unsupported("an index cannot be attached to itself".into()));
            }
            if u.options != self.options {
                return Err(crate::Error::Unsupported(format!(
                    "the user index was built with {:?}, the library with {:?}",
                    u.options, self.options
                )));
            }
            let (lib, usr) = (self.index.schema(), u.index.schema());
            let mut theirs = usr.fields();
            if !lib.fields().all(|f| theirs.next() == Some(f)) {
                return Err(crate::Error::Unsupported(
                    "the library index was built by an older engine (its fields differ from the user index's): rebuild it".into(),
                ));
            }
            tally(u)?;
        }
        *self.user.write().unwrap_or_else(|e| e.into_inner()) = users;
        Ok(())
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
        self.reader.reload()?;
        // one build at a time (a background rebuild may be running)
        let _build = self.fm_repair.build_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.fm.clear();
        // the build's merge buffers are freed: hand them back to the OS before
        // the sidecar's own peak (crate::build_memory; legacy A/B: not done)
        if !crate::experiments::legacy_build() {
            crate::build_memory::release_heap();
        }
        let built = crate::fm_sidecar::build(&self.reader.searcher(), self.fields.text, &self.dir);
        // a search during the build may have cached the file being replaced
        self.fm.clear();
        // an explicit build is a new chance for the automatic one too
        self.fm_repair.reset();
        built
    }

    /// True when a sidecar matching the current single segment exists.
    pub fn has_fm_sidecar(&self) -> bool {
        self.fm.get(&self.dir, &self.reader.searcher(), self.fields.text).is_some()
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
            crate::fm_sidecar::FmLookup::Ready(_) => return None,
            crate::fm_sidecar::FmLookup::Unusable(reason) => Some(reason),
            crate::fm_sidecar::FmLookup::Missing => None,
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

    /// True when the docs of `searcher` are in ascending catalog `position`
    /// order: the index is sorted by position (meta.json settings) and has a
    /// single segment. An update (delete + add) adds a segment, which turns
    /// this off until the next [`LineWriter::merge_all`]; deletes alone keep
    /// it. An empty index (no segment) is not. Older indexes (no sort
    /// setting) are never catalog-ordered.
    pub fn catalog_ordered(&self, searcher: &Searcher) -> bool {
        let sorted = self.index.settings().sort_by_field.as_ref().is_some_and(|s| {
            s.field == self.index.schema().get_field_name(self.fields.position) && s.order == Order::Asc
        });
        sorted && searcher.segment_readers().len() == 1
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
        Ok(crate::user_docs::split_payload(self.index.load_metas()?.payload)?.0)
    }

    /// The commit payload exactly as stored with the last commit (the
    /// host's payload and, on a user index, the documents registry wrapped
    /// with it); [`Self::committed_payload`] is the host's part alone.
    pub fn raw_payload(&self) -> Result<Option<String>> {
        Ok(self.index.load_metas()?.payload)
    }

    /// The state of type `T` attached to this index, created (`T::default()`)
    /// on first use: a capability for code built on the engine to keep its own
    /// caches with the index (same lifetime, one per type) and have
    /// [`release_memory`](Self::release_memory) free them
    /// ([`IndexExtension::release`]).
    pub fn extension<T: IndexExtension + Default>(&self) -> std::sync::Arc<T> {
        let mut list = self.extensions.lock().unwrap_or_else(|e| e.into_inner());
        for e in list.iter() {
            let any: std::sync::Arc<dyn std::any::Any + Send + Sync> = e.clone();
            if let Ok(t) = any.downcast::<T>() {
                return t;
            }
        }
        let t = std::sync::Arc::new(T::default());
        list.push(t.clone());
        t
    }

    /// The role field handles.
    pub fn fields(&self) -> LineFields {
        self.fields
    }

    /// Any field of the host's schema, by name; None when it has no such field.
    pub fn field(&self, name: &str) -> Option<Field> {
        self.index.schema().get_field(name).ok()
    }

    /// The current snapshot of this index alone (attached user indexes not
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

    /// Drops every rebuildable cache without closing the index (issue #40,
    /// Otzaria's `releaseMemory`): the FM sidecar mapping, the compiled
    /// user-regex words, every attached extension's caches
    /// ([`IndexExtension::release`]), and the reader's segment readers (a fresh snapshot replaces the shared
    /// one). Each is reopened lazily by the next call that needs it. Safe
    /// while searches run: a running search keeps its own `Arc`s (sidecar,
    /// store, searcher), so a mapping is released only when its last holder
    /// ends. Sessions stay open. The regex cache is
    /// process-wide: other open indexes rebuild them lazily too.
    pub fn release_memory(&self) -> Result<()> {
        self.fm.clear();
        let extensions = self.extensions.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for extension in extensions {
            extension.release();
        }
        hebrew_fts::user_regex::clear_cache();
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
        self.bg.stop();
        self.parts().writer_with(heap_bytes, num_threads, low_priority)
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
            uid: self.uid,
        }
    }

    /// Starts a writer in the auto mode (issue #19, see [`crate::resources`]):
    /// one thread per core in the OS background mode, and a memory budget
    /// that follows the machine (large while idle, the minimum under memory
    /// pressure or while the user is active; lowering it flushes the
    /// workers' segments at their next batch). A running background merge
    /// stops first, as in [`Self::writer_with`].
    pub fn writer_auto(&self) -> Result<LineWriter> {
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
    fm_repair: std::sync::Arc<crate::fm_sidecar::Repair>,
    fm: std::sync::Arc<crate::fm_sidecar::FmCache>,
    dir: PathBuf,
    uid: u64,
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
    pub(crate) fn build_fm_sidecar(&self) -> Result<bool> {
        self.reader.reload()?;
        let _build = self.fm_repair.build_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.fm.clear();
        let built = crate::fm_sidecar::build(&self.reader.searcher(), self.fields.text, &self.dir);
        self.fm.clear();
        self.fm_repair.reset();
        built
    }

    pub(crate) fn writer_with(
        &self,
        heap_bytes: usize,
        num_threads: usize,
        low_priority: bool,
    ) -> Result<LineWriter> {
        const MIN_HEAP_PER_THREAD: usize = 15_000_000;
        let heap = heap_bytes.max(MIN_HEAP_PER_THREAD);
        let threads = num_threads.max(1).min(heap / MIN_HEAP_PER_THREAD).max(1);
        let options = IndexWriterOptions::builder()
            .num_worker_threads(threads)
            .memory_budget_per_thread(heap / threads)
            .low_priority_threads(low_priority)
            .build();
        let mut writer = LineWriter {
            writer: self.index.writer_with_options(options)?,
            fields: self.fields,
            threads,
            watcher: None,
            reader: self.reader.clone(),
            _repair: self.fm_repair.writer_guard(),
            fm: self.fm.clone(),
            dir: self.dir.clone(),
            docs: None,
            uid: self.uid,
            hook: None,
            extra_kinds: extra_kinds(&self.index.schema(), self.fields),
            timing: BuildTiming::from_env(threads, heap / threads, low_priority),
            full_build: None,
            _live: LiveView(self.reader.clone()),
        };
        // files a previous merge could not delete (still mapped then)
        writer.collect_garbage();
        Ok(writer)
    }

    /// The full-build writer (see [`LineIndex::writer_auto`]).
    fn writer_auto(&self) -> Result<LineWriter> {
        use crate::resources;
        // a user index takes edits, not one catalog-ordered feed: its auto
        // writer keeps the earlier behaviour (threads per core, background
        // mode, tantivy's merge policy)
        let user_index = self.fields.doc_text.is_some();
        let legacy = crate::experiments::legacy_build() || user_index;
        // ONE indexing thread: the host feeds lines in catalog (position)
        // order, so each segment holds a contiguous run of positions and the
        // segments are disjoint, like FtsLib's FTS5 segments. Several threads
        // interleave the positions over all their segments, and every merge
        // of those is a k-way doc-id remap (buildexp run 46266702608: 762
        // segments, 519 overlapping, an 8.58 min final merge on Windows).
        let threads = if legacy { resources::auto_threads() } else { 1 };
        // Normal priority: the build is the work the user waits for. The OS
        // background mode starved tantivy's merges on Windows (buildprof run
        // 46244427221: a 9.75 min final merge at ~0.3 cores). Per-book
        // updates and the background merge keep low priority (writer_with).
        let low_priority = legacy;
        let options = IndexWriterOptions::builder()
            .num_worker_threads(threads)
            .memory_budget_per_thread(resources::idle_budget_per_thread(threads))
            .low_priority_threads(low_priority)
            .build();
        let writer = self.index.writer_with_options(options)?;
        let watcher = resources::Watcher::start(writer.memory_budget(), threads);
        let timing = BuildTiming::from_env(threads, writer.memory_budget().per_thread(), low_priority);
        let mut writer = LineWriter {
            writer,
            fields: self.fields,
            threads,
            watcher: Some(watcher),
            reader: self.reader.clone(),
            _repair: self.fm_repair.writer_guard(),
            fm: self.fm.clone(),
            dir: self.dir.clone(),
            docs: None,
            uid: self.uid,
            hook: None,
            extra_kinds: extra_kinds(&self.index.schema(), self.fields),
            timing,
            full_build: None,
            _live: LiveView(self.reader.clone()),
        };
        writer.collect_garbage();
        if !legacy {
            writer.writer.set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
            writer.full_build = Some(FullBuild {
                merges: Vec::new(),
                ranges: Default::default(),
                _trim: crate::build_memory::BuildTrim::start(),
            });
        }
        Ok(writer)
    }
}

/// Adds, deletes and commits lines.
pub struct LineWriter {
    writer: IndexWriter,
    fields: LineFields,
    threads: usize,
    /// The auto mode's resource watcher (stops when the writer drops).
    watcher: Option<crate::resources::Watcher>,
    /// The index's shared reader, reloaded after every commit, rollback
    /// and merge (issue #22).
    reader: SharedReader,
    /// Holds off the automatic FM sidecar rebuild while the writer is open.
    _repair: crate::fm_sidecar::WriterGuard,
    /// The index's sidecar cache and directory, for [`Self::collect_garbage`].
    fm: std::sync::Arc<crate::fm_sidecar::FmCache>,
    dir: PathBuf,
    /// The documents registry with this writer's queued changes (a user
    /// index; loaded on the first document call, written by the commit).
    docs: Option<crate::user_docs::Registry>,
    /// The index's id in the pool of user document numbers.
    uid: u64,
    /// The host's rule for derived columns ([`Self::set_hook`]).
    hook: Option<Box<dyn LineHook>>,
    /// Each schema field's type as a host-valued column (None: a role's
    /// field or a type extras do not take), by field id.
    extra_kinds: std::sync::Arc<[Option<ExtraKind>]>,
    /// Build profiling counters, only with `SEFORIM_ENGINE_TIMING` set
    /// (printed to stderr at the final merge); `None` costs nothing.
    timing: Option<Box<BuildTiming>>,
    /// The full-build state of an auto writer on a library index (merge as
    /// you go, trimmed mappings, heap release); `None` for every other writer.
    full_build: Option<FullBuild>,
    /// Ends this writer's refreshed view when the writer goes away without a
    /// commit (declared last: the tantivy writer is dropped before it).
    _live: LiveView,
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

/// Otzaria's heading test (`raw_line.starts_with("<h")`).
pub(crate) fn is_heading(text: &str) -> bool {
    text.starts_with("<h")
}

/// TEST ONLY: sets every line's `scope_key` by the rule the hosts apply
/// (Otzaria's sections, formerly the writer's): `docs` in feeding order,
/// `anchors` = a footnote line's anchor line by line id. A heading line
/// (`<h`) is its own key; an anchored line takes its anchor's key; any other
/// line takes the key of the plain line before it in the same group, else
/// its own id.
#[cfg(test)]
pub(crate) fn set_rule_scope_keys(docs: &mut [LineDoc], anchors: &std::collections::HashMap<u64, u64>) {
    let mut keys = std::collections::HashMap::new();
    let mut last: Option<(u64, u64)> = None;
    for d in docs {
        let anchor = anchors.get(&d.line_id);
        let key = match anchor {
            Some(anchor) => keys[anchor],
            None if is_heading(&d.text) => d.line_id,
            None => match last {
                Some((group, k)) if group == d.book_id => k,
                _ => d.line_id,
            },
        };
        if anchor.is_none() {
            last = Some((d.book_id, key));
        }
        keys.insert(d.line_id, key);
        d.scope_key = Some(key);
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
    _trim: crate::build_memory::BuildTrim,
}

/// Each field's type as a host-valued column; the role fields take none.
fn extra_kinds(schema: &Schema, f: LineFields) -> std::sync::Arc<[Option<ExtraKind>]> {
    use tantivy::schema::FieldType;
    let roles = [Some(f.line_id), Some(f.position), Some(f.book_id), Some(f.text), f.marked, f.line_first, f.line_last, f.line_flags, f.section_id, f.doc_text, f.doc_path];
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
        std::env::var_os("SEFORIM_ENGINE_TIMING")?;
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
    /// TEST ONLY: makes the reload after a write fail.
    #[cfg(test)]
    pub(crate) test_fail_reload: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SharedReader {
    /// The current snapshot. When a reload after a write is pending it is
    /// retried first; if it fails again the previous snapshot is returned
    /// (never an error: the data it shows is a committed state).
    pub(crate) fn searcher(&self) -> Searcher {
        use std::sync::atomic::Ordering;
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
        #[cfg(test)]
        if self.test_fail_reload.load(std::sync::atomic::Ordering::Acquire) {
            return Err(crate::Error::Unsupported("test: reload fails".into()));
        }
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
    /// TEST ONLY: no background merge, so a test's commits keep their
    /// segments (tantivy's default policy may merge them at any moment).
    #[cfg(test)]
    pub(crate) fn no_merges(&mut self) {
        self.writer.set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
    }

    /// Queues a line. Not visible until `commit`.
    pub fn add(&mut self, line: &LineDoc) -> Result<()> {
        if crate::user_docs::is_user_id(line.line_id) || crate::user_docs::is_user_id(line.book_id) {
            return Err(crate::Error::Unsupported(format!(
                "line {} / book {}: ids from 2^62 to 2^63 are the user indexes' (put_document)",
                line.line_id, line.book_id
            )));
        }
        self.add_doc(line, line.scope_key.unwrap_or(line.line_id), None, None)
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
    fn build_document(f: LineFields, line: &LineDoc, section: u64, stored: Option<&str>, path: Option<&tantivy::schema::Facet>) -> tantivy::TantivyDocument {
        let mut document = doc!(
            f.line_id => line.line_id,
            f.position => line.position,
            f.book_id => line.book_id,
            f.text => line.text.as_str(),
        );
        if let Some(marked) = f.marked {
            if hebrew_fts::chars::contains_attached_marks(&line.text) {
                document.add_u64(marked, MARKED_LINE);
            }
        }
        if let (Some(first), Some(last), Some(flags)) = (f.line_first, f.line_last, f.line_flags) {
            // the content words a phrase may continue from / into (Otzaria's
            // content_range: line-edge enumerators skipped)
            let edges = hebrew_fts::line_edges::line_edges(&line.text);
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
        for (field, value) in &line.extra {
            match value {
                ExtraValue::U64s(values) => values.iter().for_each(|&v| document.add_u64(*field, v)),
                ExtraValue::Text(text) => document.add_text(*field, text),
                ExtraValue::Facet(path) => document.add_facet(*field, tantivy::schema::Facet::from(path.as_str())),
            }
        }
        if let (Some(field), Some(text)) = (f.doc_text, stored) {
            document.add_text(field, text);
        }
        if let (Some(field), Some(path)) = (f.doc_path, path) {
            document.add_facet(field, path.clone());
        }
        document
    }

    fn add_doc(&mut self, line: &LineDoc, section: u64, stored: Option<&str>, path: Option<&tantivy::schema::Facet>) -> Result<()> {
        if !line.extra.is_empty() {
            self.check_extra(line)?;
        }
        let started = self.timing.as_ref().map(|_| std::time::Instant::now());
        let mut document = Self::build_document(self.fields, line, section, stored, path);
        if let Some(hook) = self.hook.as_mut() {
            hook.extra(line, &mut ExtraSink(&mut document));
        }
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

    /// The registry with this writer's queued document changes.
    fn docs_mut(&mut self) -> Result<&mut crate::user_docs::Registry> {
        if self.fields.doc_text.is_none() {
            return Err(crate::Error::Unsupported(
                "documents go into a user index (LineIndex::create_user), never into the library".into(),
            ));
        }
        if self.docs.is_none() {
            let raw = self.writer.index().load_metas()?.payload;
            self.docs = Some(crate::user_docs::split_payload(raw)?.1.unwrap_or_default());
        }
        Ok(self.docs.as_mut().expect("loaded"))
    }

    /// [`Self::put_document_opts`] with the line texts stored.
    pub fn put_document(&mut self, key: &str, stamp: &str, lines: &[crate::user_docs::DocLine]) -> Result<u64> {
        self.put_document_opts(key, stamp, lines, true)
    }

    /// Adds or replaces the user document at path `key` (issue #44, see
    /// [`crate::user_docs`]; the path is normalized with
    /// [`crate::user_docs::normalize_path`]): its old lines are deleted and
    /// `lines` added, with `stamp` recorded for [`LineIndex::documents`].
    /// `store_text` false indexes the text without keeping it (the host
    /// reads it from the file by locator, as the library's lines come from
    /// seforim.db). Returns the document's book id (kept when it replaces).
    /// Visible after `commit`, which writes the registry atomically with
    /// the lines. User index only.
    pub fn put_document_opts(&mut self, key: &str, stamp: &str, lines: &[crate::user_docs::DocLine], store_text: bool) -> Result<u64> {
        use crate::user_docs::{line_id, normalize_path, path_facet, USER_ID_BASE};
        let path = normalize_path(key);
        let uid = self.uid;
        let (no, old) = self.docs_mut()?.put(&path, stamp, lines, store_text, &crate::user_docs::pool::taken)?;
        let book = USER_ID_BASE + no;
        if let Some(old) = old {
            self.delete_book(USER_ID_BASE + old)?;
        }
        crate::user_docs::pool::add(uid, no, &path);
        let facet = path_facet(&path);
        // sections: Otzaria's rule (a new section at each heading line), and a
        // new one wherever the host's section value changes (a PDF page, as
        // Otzaria's page sections)
        let mut section = (0u64, None);
        for (i, l) in lines.iter().enumerate() {
            let id = line_id(no, i as u64);
            if i == 0 || is_heading(&l.text) || l.section_id != section.1 {
                section = (id, l.section_id);
            }
            let doc = LineDoc {
                line_id: id,
                position: id,
                book_id: book,
                text: l.text.clone(),
                scope_key: None,
                no_cross: l.no_cross,
                extra: Vec::new(),
            };
            self.add_doc(&doc, section.0, store_text.then_some(l.text.as_str()), Some(&facet))?;
        }
        Ok(book)
    }

    /// Deletes the user documents at these paths (unknown paths are
    /// skipped); returns how many were indexed. Visible after `commit`.
    pub fn delete_documents(&mut self, keys: &[String]) -> Result<usize> {
        let mut gone = Vec::new();
        let docs = self.docs_mut()?;
        for k in keys {
            if let Some(no) = docs.remove(&crate::user_docs::normalize_path(k)) {
                gone.push(no);
            }
        }
        for &no in &gone {
            self.delete_book(crate::user_docs::USER_ID_BASE + no)?;
        }
        Ok(gone.len())
    }

    /// Checks a document's host-valued columns against the schema.
    fn check_extra(&self, line: &LineDoc) -> Result<()> {
        for (field, value) in &line.extra {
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
    /// [`LineDoc::extra`] and a [`LineHook`]'s [`ExtraSink`]. None: the schema
    /// has no field of that name.
    pub fn extra_field(&self, name: &str, kind: ExtraKind) -> Result<Option<Field>> {
        let Ok(field) = self.writer.index().schema().get_field(name) else { return Ok(None) };
        match self.extra_kinds.get(field.field_id() as usize).copied().flatten() {
            Some(k) if k == kind => Ok(Some(field)),
            _ => Err(crate::Error::Unsupported(format!("field '{name}' is not a {kind:?} field of the schema outside the roles"))),
        }
    }

    /// Installs the host's rule for derived columns (replaces an earlier one).
    pub fn set_hook(&mut self, hook: Box<dyn LineHook>) {
        self.hook = Some(hook);
    }

    /// The installed hook, when it is a `T`.
    pub fn hook_mut<T: LineHook>(&mut self) -> Option<&mut T> {
        self.hook.as_mut()?.as_any_mut().downcast_mut::<T>()
    }

    /// The index directory (a hook's side files).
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
        use std::ops::Bound;
        let term = Term::from_field_u64(self.fields.book_id, book_id);
        let query = tantivy::query::RangeQuery::new(Bound::Included(term.clone()), Bound::Included(term));
        self.writer.delete_query(Box::new(query))?;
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
    /// call it at a pace, not per line. Not for a user index (its documents
    /// registry is published by the commit).
    pub fn refresh(&mut self) -> Result<()> {
        if self.fields.doc_text.is_some() {
            return Err(crate::Error::Unsupported(
                "refresh is for a library index: a user index publishes its documents at the commit".into(),
            ));
        }
        // a caller waits for it, as for a commit: normal priority
        let _normal = tantivy::indexer::NormalPrioritySection::enter();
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
        let docs = match self.docs.clone() {
            Some(d) => Some(d),
            None => crate::user_docs::split_payload(self.writer.index().load_metas()?.payload)?.1,
        };
        let payload = crate::user_docs::join_payload(payload, docs.as_ref());
        let mut prepared = self.writer.prepare_commit()?;
        if let Some(p) = payload.as_deref() {
            prepared.set_payload(p);
        }
        prepared.commit()?;
        // the pool follows the committed registry (frees numbers of deleted / renumbered documents)
        if let Some(d) = docs.as_ref() {
            crate::user_docs::pool::sync(self.uid, d);
        }
        if let Some(hook) = self.hook.as_mut() {
            hook.after_commit(&self.dir)?;
        }
        // committed: the next document call reloads the registry
        self.docs = None;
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
        if self.full_build.is_some() {
            self.merge_adjacent()?;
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
    pub fn simulate_load(&self, load: Option<crate::resources::Load>) {
        if let Some(w) = &self.watcher {
            w.simulate(load);
        }
    }

    /// Drops everything queued since the last commit (the shared reader is
    /// reloaded as after [`Self::commit`], same failure rule).
    pub fn rollback(&mut self) -> Result<()> {
        if self.docs.take().is_some() {
            // the pool follows the committed registry again
            if let Ok(meta) = self.writer.index().load_metas() {
                crate::user_docs::pool::sync(self.uid, &crate::user_docs::split_payload(meta.payload)?.1.unwrap_or_default());
            }
        }
        let rolled_back = self.writer.rollback();
        // also when it failed: the uncommitted segments are gone either way,
        // so a refreshed view must not go on showing them
        self.reader.after_write();
        if let Some(hook) = self.hook.as_mut() {
            hook.after_rollback();
        }
        rolled_back?;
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
        crate::fm_sidecar::remove_dead_sidecars(&self.dir, &keep);
        // temps of interrupted sidecar builds (same locked / young rule as open)
        crate::fm_sidecar::remove_leftover_temps(&self.dir);
    }

    /// Re-sorts the index into a new catalog order and CLOSES the writer
    /// (optional; a build never needs it). `book_order` = every indexed book
    /// id in the new catalog order (books with no lines may appear; indexed
    /// books it does not list go last, in their old order; a book listed
    /// twice is an error).
    /// Each book keeps its lines in their old order and spacing; the books
    /// are packed in the new order from position 0 (see [`crate::resort`]).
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
        progress: Option<crate::resort::ResortProgressFn>,
    ) -> Result<u64> {
        if self.fields.doc_text.is_some() {
            // a user index's positions ARE its line ids (issue #44)
            return Err(crate::Error::Unsupported("a user index keeps its document order: it is never re-sorted".into()));
        }
        use crate::resort::ResortStage;
        let report = |stage: ResortStage, done: u64, total: u64| {
            if let Some(p) = &progress {
                p(stage, done, total);
            }
        };
        crate::search::CancelToken::check(cancel.as_ref())?;
        let payload = crate::user_docs::split_payload(self.writer.index().load_metas()?.payload)?.0;
        self.commit(payload.as_deref())?;
        self.writer.set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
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
                crate::resort::plan(readers, &schema, fields, &order).map_err(|e| {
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
                // the host's order is not usable (the plan said why), or the
                // plan broke tantivy's checks: no retry
                Err(e) if plan_error.lock().unwrap_or_else(|p| p.into_inner()).is_some()
                    || e.to_string().contains("reorder plan") =>
                {
                    let m = plan_error.lock().unwrap_or_else(|p| p.into_inner()).take();
                    return Err(crate::Error::Unsupported(m.unwrap_or_else(|| e.to_string())));
                }
                // a background merge that was already running finished first
                // (its segments are gone): let it land, retry on the new list
                Err(e) if attempt < 20 && e.to_string().contains("not all uncommitted or committed") => {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(500));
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
        report(ResortStage::FmSidecar, 0, 1);
        {
            // the single-threaded tail: normal priority (as build_fm_sidecar)
            let _normal = tantivy::indexer::NormalPrioritySection::enter();
            fm.clear();
            crate::fm_sidecar::build(&reader.searcher(), text, &dir)?;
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
        let payload = crate::user_docs::split_payload(self.writer.index().load_metas()?.payload)?.0;
        self.writer.set_merge_policy(Box::new(MergeEverything));
        self.commit(payload.as_deref())?;
        let reader = self.reader.clone();
        let waited = self.writer.wait_merging_threads();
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
        let payload = crate::user_docs::split_payload(self.writer.index().load_metas()?.payload)?.0;
        self.commit(payload.as_deref())?;
        self.writer
            .set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
        // a full build: the indexing arenas are freed by the commit; hand
        // that memory back to the OS before the final merge's own peak
        if self.full_build.is_some() {
            crate::build_memory::release_heap();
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
            if ids.len() <= 1 {
                break;
            }
            match self.writer.merge(&ids).wait() {
                Ok(_) => break,
                Err(e) if attempt < 20 => {
                    // a background merge finished first: let it land, retry
                    attempt += 1;
                    let _ = e;
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                Err(e) => return Err(e.into()),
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

/// The user index a call reads: the index itself or its attached one.
enum DocsHolder<'a> {
    Own(&'a LineIndex),
    Attached(std::sync::Arc<LineIndex>),
}

impl DocsHolder<'_> {
    fn get(&self) -> &LineIndex {
        match self {
            DocsHolder::Own(ix) => ix,
            DocsHolder::Attached(ix) => ix,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(id: u64, text: &str) -> LineDoc {
        LineDoc {
            line_id: id,
            position: id,
            book_id: 1,
            text: text.into(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        }
    }

    fn scoped(id: u64, group: u64, sort: u64, scope_key: Option<u64>) -> LineDoc {
        LineDoc { line_id: id, position: sort, book_id: group, text: "x".into(), scope_key, no_cross: false, extra: Vec::new() }
    }

    /// The scope value a document was given is what the index stores; without
    /// one a document is its own scope. Both lookups skip deleted documents
    /// and read every segment.
    #[test]
    fn scope_of_and_scope_before_read_the_stored_values() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: false, keep_marks: false }).unwrap();
        assert_eq!(index.scope_of(1).unwrap(), None);
        assert_eq!(index.scope_before(1, 100).unwrap(), None);
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.no_merges();
        w.add(&scoped(1, 1, 10, Some(77))).unwrap();
        w.add(&scoped(2, 1, 20, None)).unwrap();
        w.add(&scoped(3, 2, 30, Some(0))).unwrap();
        w.commit(None).unwrap();
        // a second segment, fed out of sort order
        w.add(&scoped(4, 1, 15, Some(88))).unwrap();
        w.commit(None).unwrap();
        assert_eq!(index.scope_of(1).unwrap(), Some(77));
        assert_eq!(index.scope_of(2).unwrap(), Some(2));
        assert_eq!(index.scope_of(3).unwrap(), Some(0));
        assert_eq!(index.scope_of(4).unwrap(), Some(88));
        assert_eq!(index.scope_of(5).unwrap(), None);
        // strictly below `sort`, the greatest one, of that group only
        assert_eq!(index.scope_before(1, 10).unwrap(), None);
        assert_eq!(index.scope_before(1, 11).unwrap(), Some(77));
        assert_eq!(index.scope_before(1, 20).unwrap(), Some(88));
        assert_eq!(index.scope_before(1, u64::MAX).unwrap(), Some(2));
        assert_eq!(index.scope_before(2, 30).unwrap(), None);
        assert_eq!(index.scope_before(2, 31).unwrap(), Some(0));
        assert_eq!(index.scope_before(3, 100).unwrap(), None);
        // deleted documents are skipped
        w.delete(2);
        w.delete_book(2).unwrap();
        w.commit(None).unwrap();
        assert_eq!(index.scope_of(2).unwrap(), None);
        assert_eq!(index.scope_of(3).unwrap(), None);
        assert_eq!(index.scope_before(1, u64::MAX).unwrap(), Some(88));
        assert_eq!(index.scope_before(2, 31).unwrap(), None);
        // a document fed again: its new value
        w.delete(1);
        w.add(&scoped(1, 1, 10, Some(5))).unwrap();
        w.commit(None).unwrap();
        assert_eq!(index.scope_of(1).unwrap(), Some(5));
        assert_eq!(index.scope_before(1, 11).unwrap(), Some(5));
    }

    /// The writer's lookups read the last commit only; the index's read what
    /// searches see (a refreshed view included).
    #[test]
    fn writer_scope_lookups_read_the_last_commit() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: false, keep_marks: false }).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&scoped(1, 1, 0, Some(7))).unwrap();
        w.commit(None).unwrap();
        w.delete_book(1).unwrap();
        w.add(&scoped(1, 1, 0, Some(8))).unwrap();
        w.add(&scoped(2, 1, 1, Some(9))).unwrap();
        for refreshed in [false, true] {
            if refreshed {
                w.refresh().unwrap();
                // searches see the queued documents
                assert_eq!(index.scope_of(1).unwrap(), Some(8));
                assert_eq!(index.scope_of(2).unwrap(), Some(9));
                assert_eq!(index.scope_before(1, 5).unwrap(), Some(9));
            } else {
                assert_eq!(index.scope_of(1).unwrap(), Some(7));
                assert_eq!(index.scope_of(2).unwrap(), None);
            }
            assert_eq!(w.scope_of(1).unwrap(), Some(7), "refreshed={refreshed}");
            assert_eq!(w.scope_of(2).unwrap(), None, "refreshed={refreshed}");
            assert_eq!(w.scope_before(1, 5).unwrap(), Some(7), "refreshed={refreshed}");
        }
        w.commit(None).unwrap();
        assert_eq!(w.scope_of(1).unwrap(), Some(8));
        assert_eq!(w.scope_before(1, 5).unwrap(), Some(9));
        assert_eq!(index.scope_before(1, 5).unwrap(), Some(9));
    }

    /// An index whose schema has no scope role: nothing stored, both lookups
    /// answer None.
    #[test]
    fn scope_lookups_without_a_scope_role() {
        let dir = tempfile::tempdir().unwrap();
        let mut spec = crate::schema::sample_line_spec(false, false);
        spec.roles.remove(&Role::Scope);
        let index = LineIndex::create(dir.path(), &spec).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&scoped(1, 1, 0, Some(7))).unwrap();
        w.commit(None).unwrap();
        assert_eq!(index.scope_of(1).unwrap(), None);
        assert_eq!(index.scope_before(1, 5).unwrap(), None);
        assert_eq!(w.scope_of(1).unwrap(), None);
        assert_eq!(w.scope_before(1, 5).unwrap(), None);
    }

    /// The hosts' scope rule (Otzaria's sections; the writer's own rule until
    /// ABI 44) as a host implements it over the writer's two lookups.
    #[derive(Default)]
    struct HostScopeRule {
        last: Option<(u64, u64)>,
        current: std::collections::HashMap<u64, u64>,
        previous: std::collections::HashMap<u64, u64>,
        started: bool,
        deleted: std::collections::HashSet<u64>,
    }

    impl HostScopeRule {
        fn key(&mut self, w: &LineWriter, id: u64, group: u64, sort: u64, text: &str, anchor: Option<u64>) -> u64 {
            let new_group = self.last.is_none_or(|(g, _)| g != group);
            if new_group {
                self.previous = std::mem::take(&mut self.current);
            }
            let key = if let Some(anchor) = anchor {
                match self.current.get(&anchor).or_else(|| self.previous.get(&anchor)) {
                    Some(&k) => k,
                    None => w.scope_of(anchor).unwrap().unwrap_or(id),
                }
            } else if text.starts_with("<h") {
                id
            } else {
                match self.last {
                    Some((g, k)) if g == group => k,
                    _ if !self.started && !self.deleted.contains(&group) => w.scope_before(group, sort).unwrap().unwrap_or(id),
                    _ => id,
                }
            };
            self.started = true;
            self.current.insert(id, key);
            if anchor.is_none() {
                self.last = Some((group, key));
            } else if new_group {
                self.last = Some((group, id));
            }
            key
        }
    }

    /// `testdata/scope_keys.json` (the cases the C#, Dart and KitveiHakodesh
    /// ports of the rule are checked against; its expected keys were produced
    /// by the writer's own rule before it left the engine): the rule over
    /// [`LineWriter::scope_of`] / [`LineWriter::scope_before`] gives every
    /// expected key, so the two lookups are all a host needs.
    #[test]
    fn host_scope_rule_over_the_lookups_gives_the_shared_cases() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/scope_keys.json");
        let cases: serde_json::Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        let cases = cases["cases"].as_array().unwrap();
        assert!(cases.len() >= 10);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let index = LineIndex::create_sample(dir.path(), IndexOptions { positions: false, keep_marks: false }).unwrap();
            let mut w = Some(index.writer(50_000_000, 1).unwrap());
            let mut rule = HostScopeRule::default();
            for (n, step) in case["steps"].as_array().unwrap().iter().enumerate() {
                let writer = w.as_mut().unwrap();
                match step["op"].as_str().unwrap() {
                    "add" => {
                        let (id, group, sort) = (step["id"].as_u64().unwrap(), step["group"].as_u64().unwrap(), step["sort"].as_u64().unwrap());
                        let text = step["text"].as_str().unwrap();
                        let key = rule.key(writer, id, group, sort, text, step["anchor"].as_u64());
                        assert_eq!(key, step["expect"].as_u64().unwrap(), "case {name} step {n}");
                        writer.add(&LineDoc { line_id: id, position: sort, book_id: group, text: text.into(), scope_key: Some(key), no_cross: false, extra: Vec::new() }).unwrap();
                    }
                    "delete_group" => {
                        let group = step["group"].as_u64().unwrap();
                        rule.deleted.insert(group);
                        writer.delete_book(group).unwrap();
                    }
                    "commit" => writer.commit(None).unwrap(),
                    "rollback" => {
                        rule = HostScopeRule::default();
                        writer.rollback().unwrap();
                    }
                    "reopen_writer" => {
                        rule = HostScopeRule::default();
                        drop(w.take());
                        w = Some(index.writer(50_000_000, 1).unwrap());
                    }
                    other => panic!("case {name}: unknown op {other}"),
                }
            }
        }
    }

    fn hits(index: &LineIndex, q: &str) -> usize {
        let o = crate::test_syntax::opts_plain(&q);
        index.search_options(&o).unwrap().hits.len()
    }

    /// Issue #31: one writer per index directory. A second writer, on the
    /// same handle or on another handle opened on the same directory, fails
    /// with tantivy's lockfile error (`LockFailure(LockBusy, ..)`); once the
    /// first writer is dropped a new one opens.
    #[test]
    fn second_writer_fails_with_lock_error() {
        // the threading contract (README "Threading"): an index is shared by
        // threads (concurrent searches and counts), a writer moves between them
        fn shared<T: Send + Sync>() {}
        fn movable<T: Send>() {}
        shared::<LineIndex>();
        movable::<LineWriter>();
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let other = LineIndex::open(dir.path()).unwrap();
        let first = index.writer(50_000_000, 1).unwrap();
        for second in [index.writer(50_000_000, 1), other.writer(50_000_000, 1)] {
            let error = second.err().expect("second writer must fail");
            assert!(
                matches!(&error, crate::Error::Tantivy(tantivy::TantivyError::LockFailure(_, _))),
                "{error}"
            );
            assert!(error.to_string().contains("LockBusy"), "{error}");
        }
        drop(first);
        let mut w = other.writer(50_000_000, 1).unwrap();
        w.add(&doc(1, "alpha")).unwrap();
        w.commit(None).unwrap();
        // the other handle sees it after an explicit reload
        assert_eq!(hits(&index, "alpha"), 0);
        index.reload().unwrap();
        assert_eq!(hits(&index, "alpha"), 1);
    }

    /// An index with no segment (created, nothing committed yet) returns no
    /// hits instead of panicking (the catalog-order scan read segment 0),
    /// both flavours, blocking and streaming.
    #[test]
    fn search_on_an_empty_index_returns_no_hits() {
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let options = IndexOptions { positions, ..IndexOptions::default() };
            let index = LineIndex::create_sample(dir.path(), options).unwrap();
            assert_eq!(hits(&index, "alpha"), 0, "positions={positions}");
            let o = crate::test_syntax::opts_plain("alpha");
            let mut streamed = index.search_options_streaming(&o, None).unwrap();
            assert!(streamed.pull(usize::MAX, None).unwrap());
            assert!(streamed.hits.is_empty(), "positions={positions}");
        }
    }

    /// Issue #22: one reader for the index's life, reloaded by our writer.
    #[test]
    fn shared_reader_reloads_after_our_writes() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&doc(1, "alpha beta")).unwrap();
        w.commit(None).unwrap();
        // reused: no commit, same generation across searches and counts
        let g = index.reader.searcher().generation().generation_id();
        assert_eq!(hits(&index, "alpha"), 1);
        assert_eq!(index.num_lines().unwrap(), 1);
        assert_eq!(index.reader.searcher().generation().generation_id(), g);
        // a search started before a commit keeps its snapshot
        let before = index.search_options(&crate::test_syntax::opts_plain("alpha")).unwrap();
        let snapshot = index.reader.searcher();
        w.add(&doc(2, "alpha gamma")).unwrap();
        w.commit(None).unwrap();
        assert_eq!(before.hits.len(), 1);
        assert_eq!(snapshot.num_docs(), 1);
        // the next search and the count see the commit
        assert_eq!(hits(&index, "alpha"), 2);
        assert_eq!(index.num_lines().unwrap(), 2);
        // a delete, a rollback and the merge reload too
        w.delete(1);
        w.commit(None).unwrap();
        assert_eq!(index.num_lines().unwrap(), 1);
        w.add(&doc(3, "alpha")).unwrap();
        w.rollback().unwrap();
        assert_eq!(hits(&index, "alpha"), 1);
        w.add(&doc(4, "alpha delta")).unwrap();
        w.merge_all().unwrap();
        assert_eq!(hits(&index, "alpha"), 2);
        assert_eq!(index.reader.searcher().segment_readers().len(), 1);
        assert!(index.build_fm_sidecar().unwrap());
        assert!(index.has_fm_sidecar());
    }

    /// Bytes in `dir` and the segment ids that own files there (`<uuid>.*`,
    /// sidecars included).
    fn dir_state(dir: &Path) -> (u64, std::collections::BTreeSet<String>) {
        let mut bytes = 0;
        let mut ids = std::collections::BTreeSet::new();
        for e in fs::read_dir(dir).unwrap().flatten() {
            bytes += e.metadata().map_or(0, |m| m.len());
            let name = e.file_name().to_string_lossy().to_string();
            let stem = name.split('.').next().unwrap_or("");
            if stem.len() == 32 && stem.chars().all(|c| c.is_ascii_hexdigit()) {
                ids.insert(stem.to_string());
            }
        }
        (bytes, ids)
    }

    fn uuid(id: tantivy::index::SegmentId) -> String {
        id.uuid_string()
    }

    /// Issue #29: a merge left the old segments' files (and the old
    /// segment's FM sidecar) on disk for good: the shared reader still held
    /// them when tantivy collected garbage, and on Windows a mapped file
    /// cannot be deleted. Now the merge deletes them once no snapshot uses
    /// them; a search still holding an old snapshot keeps them until the
    /// next write or writer open after it ends.
    #[test]
    fn merge_deletes_the_old_segment_files() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let text: String = (0..400).map(|i| format!("word{i} alpha{} ", i % 37)).collect();
        // one merged segment with its sidecar, mapped by a search
        let mut w = index.writer(50_000_000, 1).unwrap();
        for i in 0..300 {
            w.add(&doc(i, &text)).unwrap();
            if i % 100 == 99 {
                w.commit(None).unwrap();
            }
        }
        w.merge_all().unwrap();
        assert!(index.build_fm_sidecar().unwrap());
        assert!(index.has_fm_sidecar()); // the sidecar is now mapped
        let old = uuid(index.reader.searcher().segment_readers()[0].segment_id());
        assert_eq!(hits(&index, "*lpha3"), 300);
        // more lines, then a merge while a search holds the old snapshot
        let mut w = index.writer(50_000_000, 1).unwrap();
        for i in 300..400 {
            w.add(&doc(i, &text)).unwrap();
        }
        w.commit(None).unwrap();
        let held = index.reader.searcher();
        let (before, _) = dir_state(dir.path());
        w.merge_all().unwrap();
        let (peak, ids) = dir_state(dir.path());
        let new = uuid(index.reader.searcher().segment_readers()[0].segment_id());
        // a held snapshot keeps working: its files are kept while it is
        // live (tantivy's inventory), or, once deleted, stay readable
        // through their open mappings (deleted while mapped on every OS)
        let count = held.search(&tantivy::query::AllQuery, &tantivy::collector::Count).unwrap();
        assert_eq!(count, 400);
        assert!(ids.contains(&new));
        drop(held);
        // the next writer open collects what the held search kept
        drop(index.writer(50_000_000, 1).unwrap());
        assert!(index.build_fm_sidecar().unwrap());
        let (after, ids) = dir_state(dir.path());
        assert!(!ids.contains(&old), "the old segment and its sidecar are gone");
        assert_eq!(ids, [new.clone()].into_iter().collect(), "only the merged segment remains");
        eprintln!("issue #29 fixture: before merge {before} B, after merge {peak} B, after cleanup {after} B");
        // without a held search the merge itself cleans up
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&doc(500, "alpha")).unwrap();
        w.commit(None).unwrap();
        w.merge_all().unwrap();
        let (_, ids) = dir_state(dir.path());
        let newest = uuid(index.reader.searcher().segment_readers()[0].segment_id());
        assert_eq!(ids, [newest].into_iter().collect(), "merge_all deletes the merged-away files and sidecar");
        // and a reopen sees a clean index
        drop(index);
        let index = LineIndex::open(dir.path()).unwrap();
        assert_eq!(hits(&index, "alpha"), 1);
    }

    /// Issue #22: a failed reload after a durable commit does not fail the
    /// commit; the old snapshot stays and the next search retries.
    #[test]
    fn failed_reload_after_commit_is_retried() {
        use std::sync::atomic::Ordering;
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&doc(1, "alpha")).unwrap();
        w.commit(None).unwrap();
        index.reader.test_fail_reload.store(true, Ordering::Release);
        w.add(&doc(2, "alpha")).unwrap();
        w.commit(Some("p2")).unwrap(); // durable: Ok although the reload failed
        assert!(index.reload_pending());
        assert_eq!(index.num_lines().unwrap(), 1); // previous snapshot, no error
        assert_eq!(hits(&index, "alpha"), 1);
        assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p2"));
        assert!(index.reload().is_err()); // the explicit reload reports it
        assert!(index.reload_pending()); // and the retry stays armed
        w.add(&doc(3, "alpha")).unwrap();
        w.rollback().unwrap(); // the rollback path follows the same rule
        assert!(index.reload_pending());
        index.reader.test_fail_reload.store(false, Ordering::Release);
        assert_eq!(hits(&index, "alpha"), 2); // retried and caught up
        assert!(!index.reload_pending());
        assert_eq!(index.num_lines().unwrap(), 2);
    }

    /// Issue #22: a write through ANOTHER handle is seen after `reload`.
    #[test]
    fn reload_sees_another_handles_commit() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let other = LineIndex::open(dir.path()).unwrap();
        let mut w = other.writer(50_000_000, 1).unwrap();
        w.add(&doc(1, "alpha")).unwrap();
        w.commit(None).unwrap();
        assert_eq!(other.num_lines().unwrap(), 1);
        assert_eq!(index.num_lines().unwrap(), 0); // no watcher
        index.reload().unwrap();
        assert_eq!(index.num_lines().unwrap(), 1);
        assert_eq!(hits(&index, "alpha"), 1);
    }

    /// Issue #7 A11: merge_all commits pending adds and deletes first and
    /// keeps the last committed payload.
    #[test]
    fn merge_all_commits_pending_changes() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&doc(1, "alpha beta")).unwrap();
        w.add(&doc(2, "gamma")).unwrap();
        w.commit(Some("p1")).unwrap();
        w.add(&doc(3, "delta")).unwrap();
        w.delete(2);
        w.merge_all().unwrap(); // no commit before it
        drop(index);
        let index = LineIndex::open(dir.path()).unwrap();
        assert_eq!(index.num_lines().unwrap(), 2);
        assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p1"));
    }

    /// Issue #19: the auto writer indexes, and a pressure signal drops its
    /// budget to the minimum (the flush itself is tantivy's
    /// `test_lowering_the_memory_budget_flushes_the_segment`).
    #[test]
    fn auto_writer_follows_the_load() {
        use crate::resources::{Load, MIN_BUDGET_PER_THREAD};
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer_auto().unwrap();
        assert!(w.num_threads() >= 1);
        w.simulate_load(Some(Load::Idle));
        assert!(w.memory_budget_per_thread() >= MIN_BUDGET_PER_THREAD);
        w.add(&doc(1, "alpha beta")).unwrap();
        w.simulate_load(Some(Load::Pressure));
        assert_eq!(w.memory_budget_per_thread(), MIN_BUDGET_PER_THREAD);
        w.add(&doc(2, "gamma")).unwrap();
        w.commit(None).unwrap();
        w.merge_all().unwrap();
        assert_eq!(index.num_lines().unwrap(), 2);
    }

    /// The disjoint full build: one indexing thread, every commit a segment
    /// of contiguous positions, 4 adjacent ones merged as it goes, then one
    /// segment in catalog order with every line.
    #[test]
    fn full_build_merges_disjoint_segments_as_it_goes() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer_auto().unwrap();
        assert_eq!(w.num_threads(), 1);
        for batch in 0..9u64 {
            for i in 0..3u64 {
                let id = batch * 3 + i + 1;
                w.add(&doc(id, "alpha beta")).unwrap();
            }
            w.commit(Some("p")).unwrap();
        }
        w.merge_all().unwrap();
        assert_eq!(index.num_lines().unwrap(), 27);
        assert_eq!(index.parts().num_segments().unwrap(), 1);
        assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p"));
    }

    /// Refresh: lines are searchable before the first commit, on this handle
    /// only, and nothing is committed by it.
    #[test]
    fn refresh_makes_lines_searchable_before_the_first_commit() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let other = LineIndex::open(dir.path()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        // nothing queued: a refresh is a no-op view of the (empty) commit
        w.refresh().unwrap();
        assert_eq!(index.num_lines().unwrap(), 0);
        w.add(&doc(1, "alpha beta")).unwrap();
        w.add(&doc(2, "gamma")).unwrap();
        assert_eq!(hits(&index, "alpha"), 0);
        w.refresh().unwrap();
        assert_eq!(index.num_lines().unwrap(), 2);
        assert_eq!(hits(&index, "alpha"), 1);
        assert_eq!(hits(&index, "alpha beta"), 1);
        assert_eq!(hits(&index, "gam*"), 1);
        // not committed: no payload, and another handle sees nothing
        assert_eq!(index.committed_payload().unwrap(), None);
        other.reload().unwrap();
        assert_eq!(other.num_lines().unwrap(), 0);
        // reloads of this handle keep the refreshed view
        index.reload().unwrap();
        index.release_memory().unwrap();
        assert_eq!(hits(&index, "alpha"), 1);
        // a second refresh adds to it
        w.add(&doc(3, "alpha")).unwrap();
        w.refresh().unwrap();
        assert_eq!(hits(&index, "alpha"), 2);
        // the commit publishes exactly that
        w.commit(Some("p")).unwrap();
        assert_eq!(hits(&index, "alpha"), 2);
        assert_eq!(index.num_lines().unwrap(), 3);
        other.reload().unwrap();
        assert_eq!(other.num_lines().unwrap(), 3);
        assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p"));
    }

    /// Refresh: a writer dropped without a commit (a cancelled build, or the
    /// state a crash leaves) takes its uncommitted lines with it.
    #[test]
    fn refresh_ends_when_the_writer_is_dropped_or_rolled_back() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&doc(1, "alpha")).unwrap();
        w.commit(Some("p1")).unwrap();
        w.add(&doc(2, "alpha")).unwrap();
        w.refresh().unwrap();
        assert_eq!(hits(&index, "alpha"), 2);
        w.rollback().unwrap();
        assert_eq!(hits(&index, "alpha"), 1);
        // the writer goes on after the rollback
        w.add(&doc(3, "alpha")).unwrap();
        w.add(&doc(4, "alpha")).unwrap();
        w.refresh().unwrap();
        assert_eq!(hits(&index, "alpha"), 3);
        drop(w);
        assert_eq!(hits(&index, "alpha"), 1);
        assert_eq!(index.num_lines().unwrap(), 1);
        // on disk there is only the commit, and a new writer builds on it
        drop(index);
        let index = LineIndex::open(dir.path()).unwrap();
        assert_eq!(index.num_lines().unwrap(), 1);
        assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p1"));
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&doc(5, "alpha")).unwrap();
        w.refresh().unwrap();
        assert_eq!(hits(&index, "alpha"), 2);
        w.commit(Some("p2")).unwrap();
        assert_eq!(hits(&index, "alpha"), 2);
    }

    /// Refresh during a per-book update: the deleted book's old lines are
    /// gone from the view and its new lines are there, as after the commit;
    /// a rollback brings the old lines back.
    #[test]
    fn refresh_shows_a_book_update_as_the_commit_will() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&doc(1, "alpha old")).unwrap();
        w.add(&doc(2, "beta old")).unwrap();
        w.commit(None).unwrap();
        w.delete_book(1).unwrap();
        // the delete alone, nothing flushed after it
        w.refresh().unwrap();
        assert_eq!(index.num_lines().unwrap(), 0);
        assert_eq!(hits(&index, "old"), 0);
        w.add(&doc(1, "alpha new")).unwrap();
        w.refresh().unwrap();
        assert_eq!(hits(&index, "old"), 0);
        assert_eq!(hits(&index, "new"), 1);
        assert_eq!(index.num_lines().unwrap(), 1);
        w.rollback().unwrap();
        assert_eq!(hits(&index, "old"), 2);
        assert_eq!(hits(&index, "new"), 0);
        // the same update, committed
        w.delete_book(1).unwrap();
        w.add(&doc(1, "alpha new")).unwrap();
        w.refresh().unwrap();
        w.commit(None).unwrap();
        assert_eq!(hits(&index, "old"), 0);
        assert_eq!(hits(&index, "new"), 1);
        assert_eq!(index.num_lines().unwrap(), 1);
    }

    /// Refresh inside the disjoint full build: every refresh shows all the
    /// lines fed so far while commits and the merges they start go on, and
    /// the finished index is the same one segment with every line.
    #[test]
    fn refresh_during_a_full_build_shows_every_line_fed() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer_auto().unwrap();
        for batch in 0..12u64 {
            for i in 0..3u64 {
                let id = batch * 3 + i + 1;
                w.add(&doc(id, "alpha beta")).unwrap();
            }
            w.refresh().unwrap();
            let fed = ((batch + 1) * 3) as usize;
            assert_eq!(index.num_lines().unwrap() as usize, fed);
            assert_eq!(hits(&index, "alpha"), fed);
            if batch % 3 == 2 {
                w.commit(Some("p")).unwrap();
                assert_eq!(hits(&index, "alpha"), fed);
            }
        }
        // lines fed after the last commit, refreshed, then the final merge
        w.add(&doc(37, "alpha beta")).unwrap();
        w.refresh().unwrap();
        assert_eq!(hits(&index, "alpha"), 37);
        w.merge_all().unwrap();
        assert_eq!(index.num_lines().unwrap(), 37);
        assert_eq!(hits(&index, "alpha"), 37);
        assert_eq!(index.parts().num_segments().unwrap(), 1);
        assert_eq!(index.committed_payload().unwrap().as_deref(), Some("p"));
    }

    /// Refresh under load: searches on other threads while lines are fed,
    /// refreshed and committed never fail and never see fewer lines than a
    /// search before them (no deletes); the end state is the last commit.
    #[test]
    fn refresh_while_other_threads_search() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let index = Arc::new(LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        // a failing assert below must stop the search threads, not hang the test
        struct StopOnDrop(Arc<AtomicBool>);
        impl Drop for StopOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let _stop_guard = StopOnDrop(stop.clone());
        let searchers: Vec<_> = (0..4)
            .map(|_| {
                let (index, stop) = (index.clone(), stop.clone());
                std::thread::spawn(move || {
                    let (mut last, mut runs) = (0usize, 0u64);
                    while !stop.load(Ordering::Acquire) {
                        let n = hits(&index, "alpha");
                        assert!(n >= last, "a search saw {n} lines after {last}");
                        last = n;
                        runs += 1;
                    }
                    runs
                })
            })
            .collect();
        let mut w = index.writer(50_000_000, 2).unwrap();
        for id in 1..=2000u64 {
            w.add(&doc(id, "alpha beta")).unwrap();
            if id % 100 == 0 {
                w.refresh().unwrap();
                assert_eq!(hits(&index, "alpha"), id as usize);
            }
            if id % 500 == 0 {
                w.commit(Some("p")).unwrap();
            }
        }
        stop.store(true, Ordering::Release);
        for s in searchers {
            assert!(s.join().unwrap() > 0, "every search thread ran");
        }
        drop(w);
        assert_eq!(hits(&index, "alpha"), 2000);
        assert_eq!(index.num_lines().unwrap(), 2000);
    }

    /// A refreshed view has its own order stamp, new at every refresh, so a
    /// resume across a refresh fails as stale; a commit gives the committed
    /// stamp again.
    #[test]
    fn refresh_gives_a_new_order_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&doc(1, "alpha")).unwrap();
        w.commit(None).unwrap();
        let committed = index.order_stamp().unwrap();
        w.add(&doc(2, "alpha")).unwrap();
        w.refresh().unwrap();
        let first = index.order_stamp().unwrap();
        assert_ne!(first, committed);
        assert_eq!(index.order_stamp().unwrap(), first, "stable while the view stays");
        w.add(&doc(3, "alpha")).unwrap();
        w.refresh().unwrap();
        let second = index.order_stamp().unwrap();
        assert_ne!(second, first);
        w.commit(None).unwrap();
        let after = index.order_stamp().unwrap();
        assert_ne!(after, second);
        drop(w);
        assert_eq!(index.order_stamp().unwrap(), after);
    }

    /// Refresh is refused on a user index (its documents registry is
    /// published by the commit), and the writer stays usable.
    #[test]
    fn refresh_is_refused_on_a_user_index() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_user_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        assert!(matches!(w.refresh(), Err(crate::Error::Unsupported(_))));
        w.commit(None).unwrap();
    }

    #[test]
    fn generic_accessors_read_fields_columns_and_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let f = index.fields();
        assert_eq!(index.field("line_id"), Some(f.line_id));
        assert_eq!(index.field("book_id"), Some(f.book_id));
        assert_eq!(index.field("no_such_field"), None);
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&scoped(1, 7, 10, Some(100))).unwrap();
        w.add(&scoped(2, 8, 20, Some(200))).unwrap();
        w.commit(None).unwrap();
        // a deleted (updated) doc is never read: line 1 re-added in a new segment
        w.delete(1);
        w.add(&scoped(1, 9, 30, Some(300))).unwrap();
        w.commit(None).unwrap();
        assert_eq!(index.searcher().num_docs(), 2);
        assert_eq!(index.column_values("book_id", &[1, 2, 3]).unwrap(), vec![vec![9], vec![8], vec![]]);
        assert_eq!(index.column_values("section_id", &[2, 1]).unwrap(), vec![vec![200], vec![300]]);
        assert!(index.column_values("no_such_field", &[1]).is_err());
        assert_eq!(index.first_values("line_hash", &[1, 2]).unwrap(), vec![0, 0]); // no hash column
    }

    #[test]
    fn extra_columns_are_written_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        let key = w.extra_field("chunk_key", ExtraKind::U64).unwrap().unwrap();
        assert!(w.extra_field("nope", ExtraKind::U64).unwrap().is_none());
        assert!(w.extra_field("chunk_key", ExtraKind::Text).is_err()); // wrong type
        assert!(w.extra_field("position", ExtraKind::U64).is_err()); // a role's field
        let mut line = doc(1, "alpha");
        line.extra = vec![(key, ExtraValue::U64s(vec![7, 9]))];
        w.add(&line).unwrap();
        let mut bad = doc(2, "beta");
        bad.extra = vec![(key, ExtraValue::Text("x".into()))];
        assert!(w.add(&bad).is_err());
        let mut role = doc(3, "gamma");
        role.extra = vec![(index.fields().position, ExtraValue::U64s(vec![1]))];
        assert!(w.add(&role).is_err());
        w.commit(None).unwrap();
        assert_eq!(index.column_values("chunk_key", &[1]).unwrap(), vec![vec![7, 9]]);
        assert_eq!(index.first_values("chunk_key", &[1, 5]).unwrap(), vec![7, 0]);
    }

    #[test]
    fn stored_text_reads_by_key_and_skips_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_user_sample(dir.path(), IndexOptions::default()).unwrap();
        let line = |text: &str| crate::user_docs::DocLine {
            text: text.into(),
            locator: 0,
            section_id: None,
            no_cross: false,
        };
        let mut w = index.writer(50_000_000, 1).unwrap();
        let book = w.put_document("k", "s1", &[line("alpha"), line("beta")]).unwrap();
        w.commit(None).unwrap();
        w.put_document("k", "s2", &[line("gamma")]).unwrap(); // replaces the document
        w.commit(None).unwrap();
        let docs = index.documents().unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].book_id, book);
        // the document's lines by the user-range ids line_texts reads
        let first = crate::user_docs::line_id(book - crate::user_docs::USER_ID_BASE, 0);
        let second = crate::user_docs::line_id(book - crate::user_docs::USER_ID_BASE, 1);
        let texts = index.stored_text("doc_text", &[first, second, 12345]).unwrap();
        assert_eq!(texts, vec![Some("gamma".to_string()), None, None]);
        assert_eq!(texts[..1], index.line_texts(&[first]).unwrap()[..]);
        assert!(index.stored_text("no_such_field", &[first]).is_err());
    }

    #[test]
    fn raw_payload_is_the_payload_as_stored() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        assert_eq!(index.raw_payload().unwrap(), None);
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&doc(1, "alpha")).unwrap();
        w.commit(Some("p1")).unwrap();
        assert_eq!(index.raw_payload().unwrap().as_deref(), Some("p1"));
        // a user index wraps the host payload with its registry
        let dir = tempfile::tempdir().unwrap();
        let user = LineIndex::create_user_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = user.writer(50_000_000, 1).unwrap();
        w.put_document("k", "s", &[]).unwrap();
        w.commit(Some("host")).unwrap();
        let raw = user.raw_payload().unwrap().unwrap();
        assert_ne!(raw, "host");
        assert_eq!(crate::user_docs::split_payload(Some(raw)).unwrap().0.as_deref(), Some("host"));
        assert_eq!(user.committed_payload().unwrap().as_deref(), Some("host"));
    }
}
