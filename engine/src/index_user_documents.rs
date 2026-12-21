//! The user indexes: host documents that are not in the library (a user's
//! folders of Word files and PDFs, attached libraries), kept in SEPARATE line
//! indexes with their own directories (issue #44). This module is built
//! on the engine's generic capabilities (Otzaria-out stage 7): a user index is
//! a plain `LineIndex` whose schema is the library's plus two host columns
//! (the stored text [`DOC_TEXT_FIELD`] and the path facet [`PATH_FIELD`]),
//! searched with a library through the engine's peer set
//! (`LineIndex::attach_peers`), its registry saved as a commit payload
//! section (`LineWriter::state`), its path prefixes resolved to book ids by a
//! `GroupResolver`, and its write rules set with `LineIndex::set_rules`.
//! The library index stays prebuilt and is never written by it. Any number
//! of user indexes are searched as ONE, with or without a library.
//!
//! A document is identified by its PATH (normalized, see [`normalize_path`]),
//! with a host stamp (to tell whether the file changed), its lines each with
//! a host locator (a PDF page, a paragraph number) and a flag telling whether
//! the line texts are stored in the index. Every line carries its path as an
//! indexed facet.
//!
//! The ids are derived here and must be unique across every index of a set
//! (the union's sort order, cross-line `position + 1`, bitmaps, per-book
//! counts): book id `USER_ID_BASE + n`, line id and position
//! `USER_ID_BASE + (n << USER_LINE_BITS) + line`, `n` = 40 bits of a hash of
//! the path ([`doc_number`]). The library's ids stay below [`USER_ID_BASE`].
//!
//! Open and create user indexes with [`open`] / [`create`] (or call [`init`]
//! on an index opened otherwise): they set the index's rules, resolver and
//! the process-wide pool of document numbers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use seforim_engine::index_schema::{FieldSpec, FieldType, SchemaSpec};
use seforim_engine::{Error, ExtraKind, ExtraValue, IndexExtension, IndexOptions, IndexRules, LineDoc, LineIndex, LineWriter, Result, WriterState};
use serde::{Deserialize, Serialize};

/// The first id of the user ids (2^62). Library line and book ids stay below.
pub const USER_ID_BASE: u64 = 1 << 62;
/// Bits of the line number inside a document's ids (4M lines per document).
pub const USER_LINE_BITS: u32 = 22;
/// Bits of the document number (a hash of its path, see [`doc_number`]).
pub const USER_DOC_BITS: u32 = 40;

/// The stored line text column a user index adds to the library's schema.
pub const DOC_TEXT_FIELD: &str = "doc_text";
/// The path facet column a user index adds to the library's schema.
pub const PATH_FIELD: &str = "path";
/// The fixed start of the error a user index of an older layout gives on
/// open (a contract: hosts match it, delete the directory, create the index
/// fresh and feed its documents again).
pub const REBUILD_PREFIX: &str = "index needs rebuild: ";
/// The commit payload section holding the registry.
const SECTION: &str = "user_docs";

/// True for an id of the user range.
pub fn is_user_id(id: u64) -> bool {
    (USER_ID_BASE..USER_ID_BASE << 1).contains(&id)
}

/// A document path in its one stored form: `\` becomes `/`, empty segments
/// (doubled or trailing separators) are dropped. Case is kept.
pub fn normalize_path(path: &str) -> String {
    path.split(['/', '\\']).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/")
}

/// The path's facet text (every ancestor folder is an indexed term).
fn path_facet(normalized: &str) -> String {
    format!("/{normalized}")
}

/// The document number of `path` (normalized): 40 bits of a fixed 64-bit
/// hash (FNV-1a + a finalizer), so the same path gets the same number in
/// any user index and no host or central authority chooses it. `salt`
/// re-hashes when the number is taken by another path in the same index.
pub fn doc_number(path: &str, salt: u64) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325 ^ salt.wrapping_mul(0x9e3779b97f4a7c15);
    for b in path.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h & ((1 << USER_DOC_BITS) - 1)
}

/// The document numbers of every user index open in this process, so a put
/// picks a number free across ALL of them (not only its own index): a
/// collision between indexes searched together never reaches the host.
/// (An index written while the others were closed can still collide; a
/// re-put of the document then picks a free number, see `Registry::put`.)
pub(crate) mod pool {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{atomic::AtomicU64, Mutex};

    static NEXT_UID: AtomicU64 = AtomicU64::new(1);
    static POOL: Mutex<Option<HashMap<u64, Vec<(u64, String)>>>> = Mutex::new(None);
    /// Index directory -> the uid of the open index there (a writer knows
    /// its directory, not its index).
    static DIRS: Mutex<Option<HashMap<PathBuf, u64>>> = Mutex::new(None);

    pub(crate) fn new_uid(dir: &Path) -> u64 {
        let uid = NEXT_UID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        DIRS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(dir.to_path_buf(), uid);
        uid
    }

    /// The uid of the index open at `dir` (0: none, a writer of an index
    /// not opened through this crate).
    pub(crate) fn uid_of(dir: &Path) -> u64 {
        DIRS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(dir).copied()).unwrap_or(0)
    }

    fn with<R>(f: impl FnOnce(&mut HashMap<u64, Vec<(u64, String)>>) -> R) -> R {
        let mut g = POOL.lock().unwrap_or_else(|e| e.into_inner());
        f(g.get_or_insert_with(HashMap::new))
    }

    /// True when another document (a different path) of any open index has `no`.
    pub(crate) fn taken(no: u64, path: &str) -> bool {
        with(|p| p.get(&no).is_some_and(|v| v.iter().any(|(_, k)| k != path)))
    }

    pub(crate) fn add(uid: u64, no: u64, path: &str) {
        with(|p| {
            let v = p.entry(no).or_default();
            if !v.iter().any(|(u, k)| *u == uid && k == path) {
                v.push((uid, path.to_string()));
            }
        })
    }

    /// Replaces everything `uid` holds with the registry's documents.
    pub(crate) fn sync(uid: u64, reg: &super::Registry) {
        with(|p| {
            for v in p.values_mut() {
                v.retain(|(u, _)| *u != uid);
            }
            p.retain(|_, v| !v.is_empty());
            for (path, e) in &reg.docs {
                p.entry(e.no).or_default().push((uid, path.clone()));
            }
        })
    }

    pub(crate) fn drop_owner(uid: u64, dir: &Path) {
        with(|p| {
            for v in p.values_mut() {
                v.retain(|(u, _)| *u != uid);
            }
            p.retain(|_, v| !v.is_empty());
        });
        let mut dirs = DIRS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = dirs.as_mut() {
            if m.get(dir) == Some(&uid) {
                m.remove(dir);
            }
        }
    }
}

/// The user-docs state kept with an open user index (an engine extension):
/// its id in the pool and the parsed registry with the commit generation it
/// was read at.
#[derive(Default)]
struct UserState {
    owner: std::sync::Mutex<Option<(u64, PathBuf)>>,
    cache: std::sync::Mutex<Option<(u64, Arc<Registry>)>>,
}

impl IndexExtension for UserState {}

impl Drop for UserState {
    fn drop(&mut self) {
        if let Some((uid, dir)) = self.owner.get_mut().unwrap_or_else(|e| e.into_inner()).take() {
            pool::drop_owner(uid, &dir);
        }
    }
}

/// The schema of a user index over the library's `spec`: the library's
/// fields first (so its segments search together with the library's), then
/// the stored text and the path facet.
pub fn user_spec(library: &SchemaSpec) -> SchemaSpec {
    let mut spec = library.clone();
    let field = |name: &str, field_type, indexed, stored| FieldSpec {
        name: name.into(),
        field_type,
        indexed,
        fast: false,
        stored,
        positions: false,
        tokenizer: None,
    };
    spec.fields.push(field(DOC_TEXT_FIELD, FieldType::Text, false, true));
    spec.fields.push(field(PATH_FIELD, FieldType::Facet, true, false));
    spec
}

/// Creates a fresh user index in `dir` over the library's schema `library`
/// (see [`user_spec`]). Its documents are written with
/// [`UserDocsWriter::put_document`] and it is searched together with a
/// library through [`UserDocsIndex::attach_user_indexes`].
pub fn create(dir: &Path, library: &SchemaSpec) -> Result<LineIndex> {
    let index = LineIndex::create(dir, &user_spec(library))?;
    init(&index)?;
    Ok(index)
}

/// Tests: a user index on the engine's sample schema.
#[doc(hidden)]
pub fn create_sample(dir: &Path, options: IndexOptions) -> Result<LineIndex> {
    create(dir, &seforim_engine::index_schema::sample_line_spec(options.positions, options.keep_marks))
}

/// Opens an existing user index (an error when `dir` holds another kind).
pub fn open(dir: &Path) -> Result<LineIndex> {
    let index = LineIndex::open(dir)?;
    if !index.is_user_index() {
        return Err(Error::Unsupported("the index is not a user index".into()));
    }
    init(&index)?;
    Ok(index)
}

/// Turns an open index into a user index of this process when it is one
/// (no effect otherwise): its rules (no full build, refresh or re-sort; it
/// reads as a peer), its path-prefix resolver and its documents in the pool
/// of document numbers. [`create`] and [`open`] call it.
pub fn init(index: &LineIndex) -> Result<()> {
    if !index.is_user_index() {
        return Ok(());
    }
    // the registry layout before stage 7 (its own payload wrapper): not read,
    // the host rebuilds (re-putting into it would duplicate every line)
    if index.raw_payload()?.is_some_and(|p| p.starts_with("\u{1}se-user-docs:")) {
        return Err(Error::Unsupported(format!("{REBUILD_PREFIX}the user index was written by an older engine")));
    }
    index.set_rules(IndexRules { full_build: false, refresh: false, resort: false, peer: true });
    index.set_group_resolver(Some(Arc::new(PathResolver)));
    let state = index.extension::<UserState>();
    let uid = {
        let mut owner = state.owner.lock().unwrap_or_else(|e| e.into_inner());
        match owner.as_ref() {
            Some((uid, _)) => *uid,
            None => {
                let dir = index.dir().to_path_buf();
                let uid = pool::new_uid(&dir);
                *owner = Some((uid, dir));
                uid
            }
        }
    };
    pool::sync(uid, &*registry(index)?);
    Ok(())
}

/// The committed registry of a user index (empty on an index with none).
/// Cached per reader generation: the registry rides in the commit payload
/// (megabytes on a big folder), so it is parsed only when the reader moved
/// to another commit.
fn registry(index: &LineIndex) -> Result<Arc<Registry>> {
    let state = index.extension::<UserState>();
    let generation = index.searcher().generation().generation_id();
    let mut cache = state.cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((stamp, r)) = cache.as_ref() {
        if *stamp == generation {
            return Ok(r.clone());
        }
    }
    let r = Arc::new(parse_registry(index.payload_section(SECTION)?)?);
    *cache = Some((generation, r.clone()));
    Ok(r)
}

fn parse_registry(section: Option<String>) -> Result<Registry> {
    match section {
        None => Ok(Registry::default()),
        Some(s) => serde_json::from_str::<Registry>(&s)
            .map(Registry::reindex)
            .map_err(|e| Error::Unsupported(format!("malformed user documents registry: {e}"))),
    }
}

/// The path-prefix filter of a search (`path_prefixes`): the book ids of the
/// documents under each prefix.
struct PathResolver;

impl seforim_engine::GroupResolver for PathResolver {
    fn groups_under(&self, index: &LineIndex, prefixes: &[String]) -> Result<Vec<u64>> {
        let reg = registry(index)?;
        Ok(prefixes.iter().flat_map(|p| reg.books_under(p)).collect())
    }
}

/// The user documents API on an index (the library leading a set, or a user
/// index).
pub trait UserDocsIndex {
    /// True for a user index (its schema has the user columns).
    fn is_user_index(&self) -> bool;
    /// The user documents of every user index of the set (this one when it
    /// is a user index, the attached ones), by book id.
    fn documents(&self) -> Result<Vec<DocInfo>>;
    /// Where each line comes from: the document path, locator and whether
    /// its text is stored, for an id of the user range of any index of the
    /// set; None for a library line or an unknown id.
    fn line_sources(&self, line_ids: &[u64]) -> Result<Vec<Option<LineSource>>>;
    /// The stored texts of user lines, None for a line without one: a library
    /// line, an unknown id, or a line of a document indexed without its text
    /// (`line_sources` says `stored: false`; the host reads those from the
    /// file by locator, as it reads the library's from seforim.db).
    fn line_texts(&self, line_ids: &[u64]) -> Result<Vec<Option<String>>>;
    /// The attached user indexes.
    fn user_indexes(&self) -> Vec<Arc<LineIndex>>;
    /// [`Self::attach_user_indexes`] with at most one index (None detaches).
    fn attach_user_index(&self, user: Option<Arc<LineIndex>>) -> Result<()>;
    /// Attaches a SET of user indexes (issue #44; replaces the earlier set,
    /// empty detaches) as the index's peers: a search with `Sources::All`
    /// (the default) reads this index and every attached one as ONE index;
    /// `Sources::Peers` (JSON `user`) reads the user indexes of the set alone.
    /// A user index can lead the set. Every index must have this one's
    /// options and extend its fields, and no document may be in two indexes
    /// (the same path, or a path-number collision: re-put the document in one).
    fn attach_user_indexes(&self, users: Vec<Arc<LineIndex>>) -> Result<()>;
}

/// The user indexes holding documents: this one when it is a user index,
/// then the attached ones.
fn holders(index: &LineIndex) -> Vec<Arc<LineIndex>> {
    index.peers().into_iter().filter(|p| p.is_user_index()).collect()
}

impl UserDocsIndex for LineIndex {
    fn is_user_index(&self) -> bool {
        self.field(DOC_TEXT_FIELD).is_some() && self.field(PATH_FIELD).is_some()
    }

    fn documents(&self) -> Result<Vec<DocInfo>> {
        let attached = holders(self);
        let own = self.is_user_index().then_some(self);
        let mut out = Vec::new();
        for ix in own.into_iter().chain(attached.iter().map(|a| a.as_ref())) {
            out.extend(registry(ix)?.infos());
        }
        out.sort_by_key(|d| d.book_id);
        Ok(out)
    }

    fn line_sources(&self, line_ids: &[u64]) -> Result<Vec<Option<LineSource>>> {
        let attached = holders(self);
        let own = self.is_user_index().then_some(self);
        let regs = own.into_iter().chain(attached.iter().map(|a| a.as_ref())).map(registry).collect::<Result<Vec<_>>>()?;
        Ok(line_ids.iter().map(|&id| regs.iter().find_map(|r| r.resolve(id))).collect())
    }

    fn line_texts(&self, line_ids: &[u64]) -> Result<Vec<Option<String>>> {
        let attached = holders(self);
        let own = self.is_user_index().then_some(self);
        let members: Vec<&LineIndex> = own.into_iter().chain(attached.iter().map(|a| a.as_ref())).collect();
        let regs = members.iter().map(|ix| registry(ix)).collect::<Result<Vec<_>>>()?;
        let mut out = Vec::with_capacity(line_ids.len());
        for &id in line_ids {
            let mut text = None;
            if let Some(i) = regs.iter().position(|r| r.resolve(id).is_some_and(|s| s.stored)) {
                text = members[i].stored_text(DOC_TEXT_FIELD, &[id])?.pop().flatten();
            }
            out.push(text);
        }
        Ok(out)
    }

    fn user_indexes(&self) -> Vec<Arc<LineIndex>> {
        self.peers()
    }

    fn attach_user_index(&self, user: Option<Arc<LineIndex>>) -> Result<()> {
        self.attach_user_indexes(user.into_iter().collect())
    }

    fn attach_user_indexes(&self, users: Vec<Arc<LineIndex>>) -> Result<()> {
        let mut seen: BTreeMap<u64, String> = Default::default();
        let mut tally = |ix: &LineIndex| -> Result<()> {
            for (path, e) in &registry(ix)?.docs {
                if let Some(other) = seen.insert(e.no, path.clone()) {
                    return Err(Error::Unsupported(if other == *path {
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
                return Err(Error::Unsupported("an attached index is not a user index (user_docs::create)".into()));
            }
            if !std::ptr::eq(Arc::as_ptr(u), self) {
                tally(u)?;
            }
        }
        // options, schema and self-attachment: the engine's peer checks
        self.attach_peers(users)
    }
}

/// The registry with a writer's queued document changes (the writer state:
/// saved as the payload section by the commit, dropped by a rollback).
struct DocsState {
    uid: u64,
    reg: Registry,
    /// The committed registry, for the pool after a rollback.
    committed: Registry,
    /// The document being streamed (begin_document .. end_document).
    open: Option<OpenDoc>,
}

/// A document streamed in batches: its registry entry is already recorded
/// (its number and old lines settled by `begin_document`); each batch adds
/// lines and extends the entry's line count and locator runs.
struct OpenDoc {
    path: String,
    no: u64,
    facet: String,
    store_text: bool,
}

impl WriterState for DocsState {
    fn before_commit(&self) -> Result<()> {
        match &self.open {
            Some(d) => Err(Error::Unsupported(format!("the document {} is open: end_document before the commit", d.path))),
            None => Ok(()),
        }
    }
    fn payload_section(&self) -> Option<(String, String)> {
        Some((SECTION.into(), serde_json::to_string(&self.reg).expect("registry serializes")))
    }
    fn after_commit(&mut self) {
        // the pool follows the committed registry (frees numbers of deleted / renumbered documents)
        pool::sync(self.uid, &self.reg);
    }
    fn after_rollback(&mut self) {
        pool::sync(self.uid, &self.committed);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
    fn as_any_mut_ref(&self) -> &dyn std::any::Any {
        self
    }
}

/// The user documents API on a user index's writer.
pub trait UserDocsWriter {
    /// [`Self::put_document_opts`] with the line texts stored.
    fn put_document(&mut self, key: &str, stamp: &str, lines: &[DocLine]) -> Result<u64>;
    /// Adds or replaces the user document at path `key` (normalized with
    /// [`normalize_path`]): its old lines are deleted and `lines` added, with
    /// `stamp` recorded for [`UserDocsIndex::documents`]. `store_text` false
    /// indexes the text without keeping it (the host reads it from the file
    /// by locator). Returns the document's book id (kept when it replaces).
    /// Visible after `commit`, which writes the registry atomically with the
    /// lines. User index only.
    fn put_document_opts(&mut self, key: &str, stamp: &str, lines: &[DocLine], store_text: bool) -> Result<u64>;
    /// Starts a STREAMED put of the document at `key` (same semantics as
    /// [`Self::put_document_opts`], its lines fed by
    /// [`Self::add_document_lines`] in batches and closed by
    /// [`Self::end_document`]): the document's number is settled and its old
    /// lines deleted here. Returns its book id. One open document per
    /// writer: a begin, put, delete or commit while one is open is an error
    /// (a rollback drops it with everything queued).
    fn begin_document(&mut self, key: &str, stamp: &str, store_text: bool) -> Result<u64>;
    /// Adds the next lines of the open document: their indexes continue
    /// across batches, a `scope_key` is an index within the whole document
    /// (at most the line's own). A batch is checked whole before any line is
    /// added (an error adds none; the document stays open). Returns the
    /// document's line count so far.
    fn add_document_lines(&mut self, lines: &[DocLine]) -> Result<u64>;
    /// Ends the open document (its registry entry is complete); returns its
    /// line count. Visible after `commit`.
    fn end_document(&mut self) -> Result<u64>;
    /// Deletes the user documents at these paths (unknown paths are
    /// skipped); returns how many were indexed. Visible after `commit`.
    fn delete_documents(&mut self, keys: &[String]) -> Result<usize>;
}

fn no_open_document(state: &DocsState) -> Result<()> {
    match &state.open {
        Some(d) => Err(Error::Unsupported(format!("the document {} is open: end_document first (one open document per writer)", d.path))),
        None => Ok(()),
    }
}

/// The writer's user columns and registry state (an error on a writer of
/// another kind of index).
fn docs_state(w: &mut LineWriter) -> Result<&mut DocsState> {
    w.state(|w| {
        let not_user = || Error::Unsupported("documents go into a user index (user_docs::create), never into the library".into());
        if w.extra_field(DOC_TEXT_FIELD, ExtraKind::Text).ok().flatten().is_none() {
            return Err(not_user());
        }
        let committed = parse_registry(w.committed_section(SECTION)?)?;
        Ok(DocsState { uid: pool::uid_of(w.dir()), reg: committed.clone(), committed, open: None })
    })
}

impl UserDocsWriter for LineWriter {
    fn put_document(&mut self, key: &str, stamp: &str, lines: &[DocLine]) -> Result<u64> {
        self.put_document_opts(key, stamp, lines, true)
    }

    fn put_document_opts(&mut self, key: &str, stamp: &str, lines: &[DocLine], store_text: bool) -> Result<u64> {
        // checked before anything changes (a refused put leaves the index as it was)
        check_line_count(lines.len() as u64)?;
        check_scope_keys(lines, 0)?;
        let book = self.begin_document(key, stamp, store_text)?;
        if let Err(e) = self.add_document_lines(lines).and_then(|_| self.end_document()) {
            // not left open: later puts, deletes and commits are not refused for it (a rollback drops what was queued)
            if let Ok(state) = docs_state(self) {
                state.open = None;
            }
            return Err(e);
        }
        Ok(book)
    }

    fn begin_document(&mut self, key: &str, stamp: &str, store_text: bool) -> Result<u64> {
        if self.extra_field(DOC_TEXT_FIELD, ExtraKind::Text)?.is_none() || self.extra_field(PATH_FIELD, ExtraKind::Facet)?.is_none() {
            return Err(Error::Unsupported("documents go into a user index (user_docs::create), never into the library".into()));
        }
        let path = normalize_path(key);
        let state = docs_state(self)?;
        no_open_document(state)?;
        let uid = state.uid;
        let (no, old) = state.reg.put(&path, stamp, &[], store_text, &pool::taken)?;
        state.open = Some(OpenDoc { path: path.clone(), no, facet: path_facet(&path), store_text });
        if let Some(old) = old {
            self.delete_book(USER_ID_BASE + old)?;
        }
        pool::add(uid, no, &path);
        Ok(USER_ID_BASE + no)
    }

    fn add_document_lines(&mut self, lines: &[DocLine]) -> Result<u64> {
        let (Some(text_field), Some(path_field)) =
            (self.extra_field(DOC_TEXT_FIELD, ExtraKind::Text)?, self.extra_field(PATH_FIELD, ExtraKind::Facet)?)
        else {
            return Err(Error::Unsupported("documents go into a user index (user_docs::create), never into the library".into()));
        };
        let state = docs_state(self)?;
        let Some(open) = state.open.as_ref() else {
            return Err(Error::Unsupported("no open document: begin_document first".into()));
        };
        let (no, facet, store_text) = (open.no, open.facet.clone(), open.store_text);
        let path = open.path.clone();
        let entry = state.reg.docs.get(&path).expect("the open document's entry");
        let first = entry.lines;
        check_line_count(first + lines.len() as u64)?;
        check_scope_keys(lines, first)?;
        let total = first + lines.len() as u64;
        let book = USER_ID_BASE + no;
        // scopes: the host's value (the index of the line opening the scope)
        for (i, l) in lines.iter().enumerate() {
            let id = line_id(no, first + i as u64);
            let mut extra = vec![(path_field, ExtraValue::Facet(facet.clone()))];
            if store_text {
                extra.push((text_field, ExtraValue::Text(l.text.clone())));
            }
            let doc = LineDoc {
                line_id: id,
                position: id,
                book_id: book,
                text: l.text.clone(),
                scope_key: Some(l.scope_key.map_or(id, |k| line_id(no, k))),
                no_cross: l.no_cross,
                extra,
            };
            self.add(&doc)?;
        }
        // the registry counts the batch only once every line is queued: an engine error part way leaves it as it was
        // (the lines already queued go with a rollback)
        let entry = docs_state(self)?.reg.docs.get_mut(&path).expect("the open document's entry");
        for (i, l) in lines.iter().enumerate() {
            if entry.loc.last().is_none_or(|r| r.1 != l.locator) {
                entry.loc.push((first + i as u64, l.locator));
            }
        }
        entry.lines = total;
        Ok(total)
    }

    fn end_document(&mut self) -> Result<u64> {
        let state = docs_state(self)?;
        let Some(open) = state.open.take() else {
            return Err(Error::Unsupported("no open document: begin_document first".into()));
        };
        Ok(state.reg.docs[&open.path].lines)
    }

    fn delete_documents(&mut self, keys: &[String]) -> Result<usize> {
        let state = docs_state(self)?;
        no_open_document(state)?;
        let docs = &mut state.reg;
        let mut gone = Vec::new();
        for k in keys {
            if let Some(no) = docs.remove(&normalize_path(k)) {
                gone.push(no);
            }
        }
        for &no in &gone {
            self.delete_book(USER_ID_BASE + no)?;
        }
        Ok(gone.len())
    }
}

/// A document holds fewer than `1 << USER_LINE_BITS` lines.
fn check_line_count(lines: u64) -> Result<()> {
    if lines >= 1 << USER_LINE_BITS {
        return Err(Error::Unsupported(format!("a document has at most {} lines", (1u64 << USER_LINE_BITS) - 1)));
    }
    Ok(())
}

/// Each line's scope key is at most its own index in the document (the
/// batch's first line has index `first`).
fn check_scope_keys(lines: &[DocLine], first: u64) -> Result<()> {
    for (i, l) in lines.iter().enumerate() {
        let i = first + i as u64;
        if let Some(k) = l.scope_key.filter(|&k| k > i) {
            return Err(Error::Unsupported(format!(
                "document line {i}: scope_key {k} is after the line (it is the index of the line opening its scope)"
            )));
        }
    }
    Ok(())
}

/// One line of a host document.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocLine {
    pub text: String,
    /// The host's locator of the line (e.g. a 1-based PDF page).
    #[serde(default)]
    pub locator: u64,
    /// The line's scope (same-section search), the host's value: the
    /// 0-based index, within this document, of the line that opens the
    /// line's scope (at most the line's own index); `None` = the line opens
    /// its own scope. The engine stores that line's id as the scope key and
    /// applies no rule of its own (the hosts' `ScopeKeys` rule: a new scope at
    /// each heading line and wherever the host's page changes).
    #[serde(default)]
    pub scope_key: Option<u64>,
    /// As [`seforim_engine::LineDoc::no_cross`].
    #[serde(default)]
    pub no_cross: bool,
}

/// A document of the user index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocInfo {
    /// The document's normalized path.
    #[serde(rename = "path")]
    pub key: String,
    pub stamp: String,
    pub book_id: u64,
    pub lines: u64,
    /// Whether the index stores the line texts (`line_texts`); when not, the
    /// host reads them from the file by locator.
    pub stored: bool,
}

/// Where a user line comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSource {
    /// The document's normalized path.
    #[serde(rename = "path")]
    pub key: String,
    pub locator: u64,
    /// The line's number in its document (0-based).
    pub line: u64,
    /// As [`DocInfo::stored`]: false = the host supplies this line's text.
    pub stored: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Entry {
    /// Whether `doc_text` holds the line texts.
    #[serde(default = "yes")]
    pub stored: bool,
    pub no: u64,
    pub stamp: String,
    pub lines: u64,
    /// Locator runs: `(first line, locator)`, ascending.
    pub loc: Vec<(u64, u64)>,
}

impl Entry {
    fn locator(&self, line: u64) -> u64 {
        match self.loc.partition_point(|r| r.0 <= line) {
            0 => 0,
            i => self.loc[i - 1].1,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Registry {
    pub docs: BTreeMap<String, Entry>,
    /// Document number -> key (rebuilt on load).
    #[serde(skip)]
    pub by_no: BTreeMap<u64, String>,
}

impl Registry {
    pub(crate) fn reindex(mut self) -> Self {
        self.by_no = self.docs.iter().map(|(k, e)| (e.no, k.clone())).collect();
        self
    }

    pub(crate) fn infos(&self) -> Vec<DocInfo> {
        let mut out: Vec<DocInfo> = self
            .docs
            .iter()
            .map(|(k, e)| DocInfo { key: k.clone(), stamp: e.stamp.clone(), book_id: USER_ID_BASE + e.no, lines: e.lines, stored: e.stored })
            .collect();
        out.sort_by_key(|d| d.book_id);
        out
    }

    pub(crate) fn resolve(&self, line_id: u64) -> Option<LineSource> {
        if !is_user_id(line_id) {
            return None;
        }
        let rel = line_id - USER_ID_BASE;
        let (no, line) = (rel >> USER_LINE_BITS, rel & ((1 << USER_LINE_BITS) - 1));
        let key = self.by_no.get(&no)?;
        let e = &self.docs[key];
        (line < e.lines).then(|| LineSource { key: key.clone(), locator: e.locator(line), line, stored: e.stored })
    }

    /// Records the document at `path` (normalized by the caller) with its
    /// lines; returns its number and the number it had when it replaces an
    /// indexed document (None for a new one). A new number is salted until
    /// it is free in this index and, through `taken`, in every other open
    /// user index; a replaced document whose number is now taken by another
    /// path gets a fresh one (its old lines go with the old number).
    pub(crate) fn put(
        &mut self,
        path: &str,
        stamp: &str,
        lines: &[DocLine],
        stored: bool,
        taken: &dyn Fn(u64, &str) -> bool,
    ) -> Result<(u64, Option<u64>)> {
        check_line_count(lines.len() as u64)?;
        if path.is_empty() {
            return Err(Error::Unsupported("a document needs a path".into()));
        }
        let old = self.docs.get(path).map(|e| e.no);
        let no = match old {
            Some(n) if !taken(n, path) => n,
            _ => {
                let mut salt = 0;
                loop {
                    let no = doc_number(path, salt);
                    if self.by_no.get(&no).is_none_or(|k| k == path) && !taken(no, path) {
                        break no;
                    }
                    salt += 1;
                    if salt > 100_000 {
                        return Err(Error::Unsupported("no free document number for this path".into()));
                    }
                }
            }
        };
        if let Some(o) = old.filter(|o| *o != no) {
            self.by_no.remove(&o);
        }
        let mut loc: Vec<(u64, u64)> = Vec::new();
        for (i, l) in lines.iter().enumerate() {
            if loc.last().is_none_or(|r| r.1 != l.locator) {
                loc.push((i as u64, l.locator));
            }
        }
        self.docs.insert(path.to_string(), Entry { stored, no, stamp: stamp.to_string(), lines: lines.len() as u64, loc });
        self.by_no.insert(no, path.to_string());
        Ok((no, old))
    }

    /// The book ids of the documents under `prefix` (a folder or a file
    /// path, matched on whole segments; empty = every document).
    pub(crate) fn books_under(&self, prefix: &str) -> Vec<u64> {
        let p = normalize_path(prefix);
        self.docs
            .iter()
            .filter(|(k, _)| p.is_empty() || **k == p || (k.starts_with(&p) && k.as_bytes()[p.len()] == b'/'))
            .map(|(_, e)| USER_ID_BASE + e.no)
            .collect()
    }

    pub(crate) fn remove(&mut self, key: &str) -> Option<u64> {
        let e = self.docs.remove(key)?;
        self.by_no.remove(&e.no);
        Some(e.no)
    }
}

/// The line id of line `line` of document number `no`: unique across every
/// user index (see the module docs).
pub fn line_id(no: u64, line: u64) -> u64 {
    USER_ID_BASE + (no << USER_LINE_BITS) + line
}
