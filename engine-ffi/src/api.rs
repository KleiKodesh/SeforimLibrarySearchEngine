//! The simple C ABI (ABI 74): a handful of calls over opaque `u64` handles.
//!
//! Every call returns an `i32` status: 0 = ok, -1 = error (`se_error` tells
//! which). Control data (requests, replies, errors) is in the process's wire
//! format, JSON (default) or MessagePack (`se_set_wire_format(1)`, named maps
//! with the same keys): each request is decoded once, straight into its Rust
//! type, each reply encoded straight from its Rust value; nothing goes through
//! the other format or is parsed twice. Hot paths are binary (hit batches, locate output, positions, documents
//! columns, packed writer input). Every result buffer is an [`SeBytes`] freed
//! with `se_free`.
//!
//! | call | what |
//! |---|---|
//! | `se_about(out)` | JSON `{"abi","engine"}` |
//! | `se_open(path, opts, out_h)` | a line index, a user index or a documents index |
//! | `se_close(h)` | closes ANY handle (index, writer, session, matches, completion, matcher, progress, cancel) |
//! | `se_call(h, req, out)` | `{"op": ...}`: every operation that is not a search or a writer (see [`call`]); `h` = 0 for stateless ops |
//! | `se_search_open(h, req, cancel, out_s)` | one pass: counts + the first page decided before it returns |
//! | `se_next(s, max_hits, out)` | the next hits as a binary batch ([batch layout](#hit-batch-layout)) |
//! | `se_session_info(s, out)` | JSON: counts, info, group terms, progress |
//! | `se_session_call(s, req, out)` | session ops (locate, windows, positions, counts, ...) |
//! | `se_cancel_new(out_c)`, `se_cancel(c)`, `se_cancel_free(c)` | cancel tokens (any thread) |
//! | `se_writer_new(h, opts, out_w)` | a writer on an index handle |
//! | `se_writer_feed(w, kind, bytes, len)` | bulk input (`SE_FEED_*`) |
//! | `se_writer_op(w, req, out)` | writer ops (delete, refresh, rollback, documents, ...) |
//! | `se_writer_save(w, mode, opts, cancel, out)` | commit / merge and close / re-sort and close |
//! | `se_error(out)` | JSON `{"code","cancelled","message"}` of the thread's last error |
//! | `se_free(buf)` | frees any [`SeBytes`] |
//!
//! Names: `se_search`, `se_version`, `se_writer_open` / `_add` / `_commit` /
//! `_close` are taken by the old exports (kept until the hosts are ported),
//! hence `se_search_open`, `se_about`, `se_writer_new` / `_feed` / `_save`.
//!
//! # Hit batch layout
//!
//! `se_next` and the session op `page` return, little-endian:
//!
//! | offset | type | field |
//! |---|---|---|
//! | 0 | u32 | magic `0x31424553` (bytes `S E B 1`) |
//! | 4 | u16 | header size in bytes (48; arrays start there) |
//! | 6 | u16 | flags: bit 0 DONE (no hit follows this batch), bit 1 COUNTS_CHANGED, bit 2 TERMS_CHANGED (the group terms grew: read them with `se_session_info` / `group_terms`), bit 3 COUNTS_EXACT, bit 4 COMPLETE (every hit is taken in) |
//! | 8 | u32 | n = hits in this batch |
//! | 12 | u32 | field mask (`SE_HIT_*`) of the arrays that follow |
//! | 16 | u64 | index of the batch's first hit (in the search's order) |
//! | 24 | u64 | hits taken in so far |
//! | 32 | u64 | counts total (lines passing, so far; final when COUNTS_EXACT) |
//! | 40 | u32 | J = byte length of the trailing JSON block (0 = none) |
//! | 44 | u32 | reserved (0) |
//!
//! Then one array per set bit of the mask, in bit order, each padded with
//! zeros to a multiple of 8 bytes: `SE_HIT_POSITION` (1) u64 catalog position;
//! `SE_HIT_LINE` (2) u64 line id; `SE_HIT_BOOK` (4) u64 book (group) id;
//! `SE_HIT_NEXT_LINE` (8) u64 next line id of a cross-line hit (`u64::MAX`
//! none); `SE_HIT_SCORE` (16) f32 (NaN when the search has no scores);
//! `SE_HIT_WINDOW` (32) 3 x u32 per hit (matcher, left, right word positions;
//! `u32::MAX` x3 none; needs `"word_windows": true` in the search). Last, J
//! bytes in the wire format: the counts `{"total","books":[[book,lines]],"validated","exact"}`
//! when COUNTS_CHANGED.

use std::ptr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use seforim_engine::documents::{DocIndex, DocWriter, Matches};
use seforim_engine::{CancelToken, CompletionSession, LineIndex, LineWriter, SearchResult};

use user_docs::{UserDocsIndex, UserDocsWriter};

use crate::{ResortProgress, SeBuffer, SeLineRecord, UserIndex};

/// A buffer the engine owns: `ptr` valid for `len` bytes until `se_free`.
#[repr(C)]
pub struct SeBytes {
    pub ptr: *mut u8,
    pub len: usize,
}

impl SeBytes {
    fn from_vec(v: Vec<u8>) -> SeBytes {
        let b = v.into_boxed_slice();
        let len = b.len();
        SeBytes {
            ptr: Box::into_raw(b) as *mut u8,
            len,
        }
    }
}

/// Frees a buffer from any simple-ABI call (null / empty is a no-op).
///
/// # Safety
/// `buf` from this library, freed once.
#[no_mangle]
pub unsafe extern "C" fn se_free(buf: SeBytes) {
    if !buf.ptr.is_null() {
        drop(Box::from_raw(ptr::slice_from_raw_parts_mut(
            buf.ptr, buf.len,
        )));
    }
}

// ── handles ─────────────────────────────────────────────────────────────

/// The handle registry. Each handle holds its object in an `Arc`: a call
/// clones the `Arc` (so a concurrent `se_close` only unregisters it; the object
/// is freed when the last call holding it returns), and a child (writer,
/// session, matches, completion) keeps its parent alive the same way. Objects
/// that a call mutates are behind a per-handle `Mutex` (`insert_locked` /
/// `lock`): calls on one such handle run one at a time; shared objects (an
/// index, a cancel token) are read concurrently (`insert_shared` / `shared`).
/// Other modules (the semantic C ABI) register their own kinds the same way.
pub mod handles {
    use std::any::Any;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, MutexGuard};

    pub struct Slot {
        pub kind: &'static str,
        // Field order matters: Rust drops fields in declaration order, so
        // `obj` (whose Drop may reach into its parent, e.g. a vector set
        // closing on its index) must drop BEFORE `parent` lets the parent go.
        obj: Box<dyn Any + Send + Sync>,
        /// Keeps the parent object alive while this one lives.
        pub parent: Option<Arc<Slot>>,
    }

    static REG: Mutex<Option<HashMap<u64, Arc<Slot>>>> = Mutex::new(None);
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    fn reg() -> MutexGuard<'static, Option<HashMap<u64, Arc<Slot>>>> {
        REG.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn insert_obj(kind: &'static str, obj: Box<dyn Any + Send + Sync>, parent: u64) -> u64 {
        let parent = if parent == 0 { None } else { slot(parent).ok() };
        let h = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        reg()
            .get_or_insert_with(HashMap::new)
            .insert(h, Arc::new(Slot { kind, parent, obj }));
        h
    }

    /// Registers an object read concurrently (`&T` only); returns its handle
    /// (never 0, never reused). `parent` (0 = none) is kept alive by it.
    pub fn insert_shared<T: Any + Send + Sync>(kind: &'static str, v: T, parent: u64) -> u64 {
        insert_obj(kind, Box::new(v), parent)
    }

    /// Registers an object behind its own lock (calls on it run one at a time).
    pub fn insert_locked<T: Any + Send>(kind: &'static str, v: T, parent: u64) -> u64 {
        insert_obj(kind, Box::new(Mutex::new(v)), parent)
    }

    /// The live slot of a handle (a clone of its `Arc`).
    pub fn slot(h: u64) -> Result<Arc<Slot>, String> {
        reg()
            .as_ref()
            .and_then(|m| m.get(&h))
            .cloned()
            .ok_or_else(|| format!("invalid handle {h}"))
    }

    fn checked(h: u64, kinds: &[&str]) -> Result<Arc<Slot>, String> {
        let s = slot(h)?;
        if kinds.contains(&s.kind) {
            Ok(s)
        } else {
            Err(format!(
                "handle {h} is a {}, expected {}",
                s.kind,
                kinds.join(" or ")
            ))
        }
    }

    /// The kind of a live handle.
    pub fn kind(h: u64) -> Result<&'static str, String> {
        Ok(slot(h)?.kind)
    }

    /// Unregisters a handle; the object is freed once no call holds it.
    pub fn remove(h: u64) -> Result<Arc<Slot>, String> {
        reg()
            .as_mut()
            .and_then(|m| m.remove(&h))
            .ok_or_else(|| format!("invalid handle {h}"))
    }

    impl Slot {
        /// The shared object of this slot.
        pub fn get<T: Any>(&self) -> Result<&T, String> {
            self.obj
                .downcast_ref::<T>()
                .ok_or_else(|| format!("a {} handle does not hold that object", self.kind))
        }
        /// The locked object of this slot.
        pub fn locked<T: Any>(&self) -> Result<&Mutex<T>, String> {
            self.obj
                .downcast_ref::<Mutex<T>>()
                .ok_or_else(|| format!("a {} handle does not hold that object", self.kind))
        }
    }

    /// A shared object, alive while held.
    pub struct Shared<T: 'static> {
        p: *const T,
        _slot: Arc<Slot>,
    }
    impl<T> std::ops::Deref for Shared<T> {
        type Target = T;
        fn deref(&self) -> &T {
            // SAFETY: `p` points into the object `_slot` keeps alive
            unsafe { &*self.p }
        }
    }
    impl<T> Shared<T> {
        /// A part of the object (same lifetime).
        pub fn map<U>(self, f: impl FnOnce(&T) -> &U) -> Shared<U> {
            let p = f(&self) as *const U;
            Shared {
                p,
                _slot: self._slot,
            }
        }
        pub fn slot(&self) -> &Arc<Slot> {
            &self._slot
        }
    }

    /// The shared object of a handle of one of `kinds`.
    pub fn shared<T: Any>(h: u64, kinds: &[&str]) -> Result<Shared<T>, String> {
        let s = checked(h, kinds)?;
        let p = s.get::<T>()? as *const T;
        Ok(Shared { p, _slot: s })
    }

    /// A locked object, alive and locked while held.
    pub struct Held<T: 'static> {
        // dropped before `_slot` (field order): the lock is released first
        guard: MutexGuard<'static, T>,
        _slot: Arc<Slot>,
    }
    impl<T> std::ops::Deref for Held<T> {
        type Target = T;
        fn deref(&self) -> &T {
            &self.guard
        }
    }
    impl<T> std::ops::DerefMut for Held<T> {
        fn deref_mut(&mut self) -> &mut T {
            &mut self.guard
        }
    }
    impl<T> Held<T> {
        pub fn slot(&self) -> &Arc<Slot> {
            &self._slot
        }
    }

    /// Locks the object of a handle of one of `kinds` for the call.
    pub fn lock<T: Any>(h: u64, kinds: &[&str]) -> Result<Held<T>, String> {
        let s = checked(h, kinds)?;
        let m: *const Mutex<T> = s.locked::<T>()?;
        // SAFETY: the mutex lives in the object `s` keeps alive; the guard is
        // dropped before `s` (field order)
        let guard = unsafe { &*m }.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Held { guard, _slot: s })
    }

    /// The line index of an index or user index handle.
    pub fn line_index(h: u64) -> Result<Shared<seforim_engine::LineIndex>, String> {
        let s = checked(h, &[super::KIND_INDEX, super::KIND_USER])?;
        if s.kind == super::KIND_USER {
            let u = Shared::<crate::UserIndex> {
                p: s.get::<crate::UserIndex>()?,
                _slot: s,
            };
            Ok(u.map(|u| &*u.0))
        } else {
            let p = s.get::<seforim_engine::LineIndex>()? as *const _;
            Ok(Shared { p, _slot: s })
        }
    }
}

pub const KIND_INDEX: &str = "index";
pub const KIND_USER: &str = "user_index";
pub const KIND_DOCS: &str = "documents";
pub const KIND_WRITER: &str = "writer";
pub const KIND_DOCS_WRITER: &str = "documents_writer";
pub const KIND_SESSION: &str = "session";
pub const KIND_MATCHES: &str = "matches";
pub const KIND_COMPLETION: &str = "completion";
pub const KIND_MATCHER: &str = "matcher";
pub const KIND_PROGRESS: &str = "progress";
pub const KIND_CANCEL: &str = "cancel";

use handles::{line_index, Held};

/// A cancel token of a handle (0 = none), cloned for the call.
fn cancel_of(c: u64) -> Result<Option<CancelToken>, String> {
    if c == 0 {
        return Ok(None);
    }
    Ok(Some(
        (*handles::shared::<CancelToken>(c, &[KIND_CANCEL])?).clone(),
    ))
}

// ── wire format / errors / calls ────────────────────────────────────────

/// A request decoded ONCE, straight from the process's wire format (JSON or
/// MessagePack, `se_set_wire_format`) into its Rust type. Empty is an error.
///
/// # Safety
/// `p` valid for `len` bytes (null with 0).
pub(crate) unsafe fn request<T: DeserializeOwned>(p: *const u8, len: usize) -> Result<T, String> {
    if p.is_null() || len == 0 {
        return Err("empty request".into());
    }
    crate::in_value(p, len).map_err(|e| format!("invalid request: {e}"))
}

/// Options decoded once as [`request`]; empty (no bytes, or blank JSON) = `T::default()`.
///
/// # Safety
/// As [`request`].
pub(crate) unsafe fn options<T: DeserializeOwned + Default>(
    p: *const u8,
    len: usize,
) -> Result<T, String> {
    crate::in_value_or_default(p, len).map_err(|e| format!("invalid options: {e}"))
}

/// A reply encoded straight from its Rust value into the wire format.
pub(crate) fn reply<T: Serialize + ?Sized>(v: &T) -> Result<Vec<u8>, String> {
    if crate::msgpack() {
        rmp_serde::to_vec_named(v).map_err(|e| e.to_string())
    } else {
        serde_json::to_vec(v).map_err(|e| e.to_string())
    }
}

/// A one-key reply object `{k: v}`.
fn one<T: Serialize>(k: &'static str, v: T) -> Result<Vec<u8>, String> {
    reply(&std::iter::once((k, v)).collect::<std::collections::BTreeMap<_, _>>())
}

/// An empty reply object `{}`.
fn empty() -> Result<Vec<u8>, String> {
    reply(&std::collections::BTreeMap::<&str, u8>::new())
}

/// Runs a simple-ABI call: panics caught, the error recorded for `se_error`.
/// An error an old export already recorded keeps its code.
pub(crate) fn run(f: impl FnOnce() -> Result<(), String>) -> i32 {
    crate::LAST_ERROR.with(|e| *e.borrow_mut() = Default::default());
    crate::LAST_CANCELLED.with(|c| c.set(false));
    crate::LAST_CODE.with(|c| c.set(crate::SE_ERROR_NONE));
    crate::PENDING_CODE.with(|c| c.set(crate::SE_ERROR_NONE));
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            if last_message() != e || crate::LAST_CODE.with(|c| c.get()) == crate::SE_ERROR_NONE {
                crate::set_error(e);
            }
            -1
        }
        Err(_) => {
            crate::set_error("internal panic in seforim engine");
            -1
        }
    }
}

fn last_message() -> String {
    crate::LAST_ERROR.with(|e| e.borrow().to_string_lossy().into_owned())
}

/// The error an old export recorded.
fn last_err() -> String {
    let m = last_message();
    if m.is_empty() {
        "unknown error".into()
    } else {
        m
    }
}

/// The thread's last error `{"code","cancelled","message"}` in the wire format
/// (`code`: 0 none, 1 other, 2 cancelled, 3 stale resume, 4 needs rebuild, 5
/// newer engine). Returns 0, -1 for a null `out`.
///
/// # Safety
/// `out` valid or null.
#[no_mangle]
pub unsafe extern "C" fn se_error(out: *mut SeBytes) -> i32 {
    #[derive(Serialize)]
    struct E {
        code: i32,
        cancelled: bool,
        message: String,
    }
    let Some(out) = out.as_mut() else { return -1 };
    let e = E {
        code: crate::LAST_CODE.with(|c| c.get()),
        cancelled: crate::LAST_CANCELLED.with(|c| c.get()),
        message: last_message(),
    };
    *out = SeBytes::from_vec(reply(&e).unwrap_or_default());
    0
}

/// `{"abi": SE_ABI_VERSION, "engine": "<crate version>", "wire": "json" |
/// "msgpack"}` in the wire format.
///
/// # Safety
/// `out` valid.
#[no_mangle]
pub unsafe extern "C" fn se_about(out: *mut SeBytes) -> i32 {
    #[derive(Serialize)]
    struct About {
        abi: u32,
        engine: &'static str,
        wire: &'static str,
    }
    run(|| {
        let wire = if crate::msgpack() { "msgpack" } else { "json" };
        put(
            out,
            reply(&About {
                abi: crate::SE_ABI_VERSION,
                engine: env!("CARGO_PKG_VERSION"),
                wire,
            })?,
        )
    })
}

unsafe fn put(out: *mut SeBytes, bytes: Vec<u8>) -> Result<(), String> {
    *out.as_mut().ok_or("null out")? = SeBytes::from_vec(bytes);
    Ok(())
}

unsafe fn put_h(out: *mut u64, h: u64) -> Result<(), String> {
    *out.as_mut().ok_or("null out")? = h;
    Ok(())
}

fn st(r: i64) -> Result<i64, String> {
    if r < 0 {
        Err(last_err())
    } else {
        Ok(r)
    }
}

/// An old export's u32 buffer as little-endian bytes (freed).
unsafe fn sebuf(b: SeBuffer) -> Result<Vec<u8>, String> {
    if b.data.is_null() {
        let m = last_message();
        if !m.is_empty() {
            return Err(m);
        }
        return Ok(Vec::new());
    }
    let out = le32(std::slice::from_raw_parts(b.data, b.len));
    crate::se_buffer_free(b);
    Ok(out)
}

fn le64(v: &[u64]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}
fn le32(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Texts as the pointer / length arrays the old exports take.
struct Texts {
    ptrs: Vec<*const u8>,
    lens: Vec<usize>,
}
fn texts(t: &[String]) -> Texts {
    Texts {
        ptrs: t.iter().map(|s| s.as_ptr()).collect(),
        lens: t.iter().map(String::len).collect(),
    }
}
fn opt_texts(t: &[Option<String>]) -> Texts {
    Texts {
        ptrs: t
            .iter()
            .map(|s| s.as_ref().map_or(ptr::null(), |s| s.as_ptr()))
            .collect(),
        lens: t
            .iter()
            .map(|s| s.as_ref().map_or(0, String::len))
            .collect(),
    }
}

// ── open / close ────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct OpenOpts {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    create: bool,
    #[serde(default)]
    schema: Option<seforim_engine::schema::SchemaSpec>,
    #[serde(default)]
    fm_auto_repair: Option<bool>,
}

/// Opens (or with `"create": true` creates, wiping the directory) an index.
/// `opts` (wire format, may be empty): `{"kind": "lines" (default) | "user" |
/// "documents", "create": false, "schema": {...} (the host's schema spec,
/// required to create), "fm_auto_repair": bool (lines; optional)}`.
///
/// # Safety
/// `path` valid for `path_len`, `opts` for `opts_len`; `out_h` valid.
#[no_mangle]
pub unsafe extern "C" fn se_open(
    path: *const u8,
    path_len: usize,
    opts: *const u8,
    opts_len: usize,
    out_h: *mut u64,
) -> i32 {
    run(|| {
        let o: OpenOpts = options(opts, opts_len)?;
        let dir = std::path::PathBuf::from(crate::str_arg(path, path_len)?);
        let kind = o.kind.as_deref().unwrap_or("lines");
        if o.create && o.schema.is_none() {
            return Err("create needs `schema`".into());
        }
        let spec = match o.schema {
            Some(s) => {
                s.validate().map_err(crate::err)?;
                Some(s)
            }
            None => None,
        };
        let h = match kind {
            "lines" => {
                let index = match spec {
                    Some(s) if o.create => LineIndex::create(&dir, &s).map_err(crate::err)?,
                    _ => {
                        let index = LineIndex::open(&dir).map_err(crate::err)?;
                        user_docs::init(&index).map_err(crate::err)?;
                        index
                    }
                };
                handles::insert_shared(KIND_INDEX, index, 0)
            }
            "user" => {
                let index = match spec {
                    Some(s) if o.create => user_docs::create(&dir, &s).map_err(crate::err)?,
                    _ => {
                        let index = LineIndex::open(&dir).map_err(crate::err)?;
                        if !index.is_user_index() {
                            return Err(format!(
                                "{} is a library index, not a user index",
                                dir.display()
                            ));
                        }
                        user_docs::init(&index).map_err(crate::err)?;
                        index
                    }
                };
                handles::insert_shared(KIND_USER, UserIndex(std::sync::Arc::new(index)), 0)
            }
            "documents" => {
                let index = match spec {
                    Some(s) if o.create => DocIndex::create(&dir, s).map_err(crate::err)?,
                    _ => DocIndex::open(&dir).map_err(crate::err)?,
                };
                handles::insert_shared(KIND_DOCS, index, 0)
            }
            k => return Err(format!("unknown index kind `{k}`")),
        };
        if let Some(on) = o.fm_auto_repair {
            if let Err(e) = line_index(h).map(|i| i.set_fm_auto_repair(on)) {
                close_handle(h);
                return Err(e);
            }
        }
        put_h(out_h, h)
    })
}

fn close_handle(h: u64) -> bool {
    handles::remove(h).is_ok()
}

/// Closes any handle (index, writer (uncommitted work dropped), session,
/// matches, completion, matcher, progress, cancel token, semantic handles).
/// The object is freed once no running call holds it; a child (writer,
/// session, ...) keeps its index alive. 0, -1 for an unknown handle.
#[no_mangle]
pub extern "C" fn se_close(h: u64) -> i32 {
    run(|| {
        if close_handle(h) {
            Ok(())
        } else {
            Err(format!("invalid handle {h}"))
        }
    })
}

// ── cancel ──────────────────────────────────────────────────────────────

/// A new cancel token handle (pass it to searches, writer saves, ops taking
/// `"cancel"`). Free with `se_cancel_free` (a search holding it keeps its own
/// reference).
///
/// # Safety
/// `out_c` valid.
#[no_mangle]
pub unsafe extern "C" fn se_cancel_new(out_c: *mut u64) -> i32 {
    run(|| {
        put_h(
            out_c,
            handles::insert_shared(KIND_CANCEL, CancelToken::new(), 0),
        )
    })
}

/// Cancels a token (any thread, returns at once): the searches and calls
/// holding it stop with a cancelled error (`se_error` code 2).
#[no_mangle]
pub extern "C" fn se_cancel(c: u64) -> i32 {
    run(|| {
        handles::shared::<CancelToken>(c, &[KIND_CANCEL])?.cancel();
        Ok(())
    })
}

/// Frees a cancel token handle.
#[no_mangle]
pub extern "C" fn se_cancel_free(c: u64) -> i32 {
    run(|| {
        handles::shared::<CancelToken>(c, &[KIND_CANCEL])?;
        close_handle(c);
        Ok(())
    })
}

// ── se_call ─────────────────────────────────────────────────────────────

/// Every operation that is not a search or a writer: `req` = `{"op": ...,
/// args}` in the wire format, decoded straight into the op of the handle's
/// kind; reply in `out` (wire format, or BINARY where listed).
///
/// Stateless (`h` = 0): `exists {path}` -> `{"exists"}`; `user_id_base` ->
/// `{"value"}`; `reduce_paired_readings {query}` -> `{"query"}`;
/// `find_all_matches {text, words, flags}` -> BINARY u32 triples (start,
/// length, term) as `se_find_all_matches`; `progress_new` -> `{"handle"}`;
/// with the `otzaria` feature: `matcher_open {request}` (the `se_matcher_open`
/// request) -> `{"handle"}` (0 = nothing to match), `sanitize_query {query}`,
/// `user_regex_plan {pattern}` (as `se_text_helper`), `book_content_fingerprint
/// {rows: [row], notes}` -> `{"fingerprint": u64 | null}` (a row = raw content
/// as stored: text, MessagePack bin or JSON `{"base64": ...}`). Always:
/// `thread_background {on}` puts the CALLING thread into (or out of) the OS
/// background mode, as se_thread_background_begin / _end (nesting-safe, pair
/// on the same thread).
///
/// Line / user index: `info`, `num_lines`, `reload`, `release_memory`,
/// `order_stamp` -> `{"stamp"}`, `merge_start {books?, record?}` ->
/// `{"started"}`, `merge_state` -> `{"running","pending"}`, `merge_wait`,
/// `merge_stop`, `fm_build` -> `{"built"}`, `fm_status` ->
/// `{"has","rebuilding","problem"}`, `fm_auto_repair {on}`, `scope_of {key}` /
/// `scope_before {group, sort}` -> `{"value": u64 | null}`, `line_hashes {ids}`
/// -> BINARY u64 per id, `line_texts {ids}`, `line_sources {ids}`,
/// `documents`, `attach_users {users: [handles]}` (empty detaches),
/// `completion_open {options}` -> `{"handle"}`.
///
/// Completion: `set_text {text}`, `add_texts {texts: [[id, text]], missing:
/// [ids]}`, `next {cancel?}` -> the `se_completion_next` value. Matcher: `find
/// {text}`. Progress: `get` -> `{"stage","done","total"}`.
///
/// Documents index: `info`, `reload`, `terms {field, prefix, limit}`, `search
/// {query, request?, cancel?}` -> `{"handle", "count"}` (a matches handle).
/// Matches: `count`; BINARY: `addresses` (u64 per match), `scores` (f32 per
/// match, empty without scores), `numbers {column}` (u32 count per match, then
/// the u64 values), `blobs {column}` (u32 count per match, u32 length per
/// value, then the bytes), `positions {term}` (u32 count per match, then the
/// u32 positions), `presence` / `flags` (u32 words per match, then the u64
/// words); `document {address}`.
///
/// # Safety
/// `req` valid for `req_len`; `out` valid.
#[no_mangle]
pub unsafe extern "C" fn se_call(h: u64, req: *const u8, req_len: usize, out: *mut SeBytes) -> i32 {
    run(|| {
        let bytes = if h == 0 {
            stateless(request(req, req_len)?)?
        } else {
            match handles::kind(h)? {
                KIND_INDEX | KIND_USER => index_op(h, request(req, req_len)?)?,
                KIND_COMPLETION => completion_op(h, request(req, req_len)?)?,
                #[cfg(feature = "otzaria")]
                KIND_MATCHER => match request::<MatcherOp>(req, req_len)? {
                    MatcherOp::Find { text } => {
                        let m = handles::lock::<crate::otzaria_text::DisplayMatcher>(
                            h,
                            &[KIND_MATCHER],
                        )?;
                        let found = match &*m {
                            crate::otzaria_text::DisplayMatcher::UserRegex(m) => {
                                m.find_matches(&text)
                            }
                        };
                        reply(&crate::otzaria_text::matches_out(found))?
                    }
                },
                KIND_PROGRESS => match request::<ProgressOp>(req, req_len)? {
                    ProgressOp::Get => {
                        #[derive(Serialize)]
                        struct P {
                            stage: u32,
                            done: u64,
                            total: u64,
                        }
                        let mut v = P {
                            stage: 0,
                            done: 0,
                            total: 0,
                        };
                        let p = handles::shared::<ResortProgress>(h, &[KIND_PROGRESS])?;
                        crate::se_resort_progress_get(&*p, &mut v.stage, &mut v.done, &mut v.total);
                        reply(&v)?
                    }
                },
                KIND_DOCS => docs_op(h, request(req, req_len)?)?,
                KIND_MATCHES => matches_op(h, request(req, req_len)?)?,
                k => return Err(format!("no se_call ops for a {k} handle")),
            }
        };
        put(out, bytes)
    })
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum StatelessOp {
    Exists {
        path: String,
    },
    UserIdBase,
    ReducePairedReadings {
        query: String,
    },
    FindAllMatches {
        text: String,
        words: Vec<String>,
        #[serde(default)]
        flags: u32,
    },
    ProgressNew,
    #[cfg(feature = "otzaria")]
    MatcherOpen {
        request: crate::otzaria_text::MatcherRequest,
    },
    #[cfg(feature = "otzaria")]
    SanitizeQuery {
        query: String,
    },
    #[cfg(feature = "otzaria")]
    UserRegexPlan {
        pattern: String,
    },
    ThreadBackground {
        on: bool,
    },
    #[cfg(feature = "otzaria")]
    BookContentFingerprint {
        rows: Vec<Row>,
        #[serde(default)]
        notes: Vec<crate::otzaria_text::NoteArg>,
    },
}

unsafe fn stateless(op: StatelessOp) -> Result<Vec<u8>, String> {
    match op {
        StatelessOp::Exists { path } => {
            one("exists", LineIndex::exists(std::path::Path::new(&path)))
        }
        StatelessOp::UserIdBase => one("value", user_docs::USER_ID_BASE),
        StatelessOp::ReducePairedReadings { query } => {
            one("query", seforim_engine::reduce_paired_readings(&query))
        }
        StatelessOp::FindAllMatches { text, words, flags } => {
            let t = texts(&words);
            Ok(sebuf(crate::se_find_all_matches(
                text.as_ptr(),
                text.len(),
                t.ptrs.as_ptr(),
                t.lens.as_ptr(),
                words.len(),
                flags,
            ))?)
        }
        StatelessOp::ProgressNew => one(
            "handle",
            handles::insert_shared(KIND_PROGRESS, ResortProgress::default(), 0),
        ),
        #[cfg(feature = "otzaria")]
        StatelessOp::MatcherOpen { request } => {
            let h = crate::otzaria_text::open_matcher(request)
                .map_or(0, |m| handles::insert_locked(KIND_MATCHER, m, 0));
            one("handle", h)
        }
        #[cfg(feature = "otzaria")]
        StatelessOp::SanitizeQuery { query } => reply(&crate::otzaria_text::text_helper(
            crate::otzaria_text::TextRequest::SanitizeQuery { query },
        )),
        #[cfg(feature = "otzaria")]
        StatelessOp::UserRegexPlan { pattern } => reply(&crate::otzaria_text::text_helper(
            crate::otzaria_text::TextRequest::UserRegexPlan { pattern },
        )),
        #[cfg(feature = "otzaria")]
        StatelessOp::BookContentFingerprint { rows, notes } => one(
            "fingerprint",
            crate::otzaria_text::book_fingerprint(rows.iter().map(|r| r.0.as_slice()), notes),
        ),
        StatelessOp::ThreadBackground { on } => {
            if on {
                seforim_engine::resources::begin_background();
            } else {
                seforim_engine::resources::end_background();
            }
            empty()
        }
    }
}

/// One row of raw content AS STORED (bytes, not necessarily UTF-8): a text
/// string (its UTF-8 bytes), MessagePack `bin`, or `{"base64": "..."}`
/// (JSON's way to send bytes). Decoded once, here.
pub(crate) struct Row(pub(crate) Vec<u8>);

impl<'de> Deserialize<'de> for Row {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Row;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a row: text, bytes or {\"base64\": text}")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Row, E> {
                Ok(Row(v.as_bytes().to_vec()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Row, E> {
                Ok(Row(v.into_bytes()))
            }
            fn visit_bytes<E: serde::de::Error>(self, v: &[u8]) -> Result<Row, E> {
                Ok(Row(v.to_vec()))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, v: Vec<u8>) -> Result<Row, E> {
                Ok(Row(v))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<Row, A::Error> {
                let mut out = None;
                while let Some(k) = m.next_key::<String>()? {
                    if k != "base64" || out.is_some() {
                        return Err(serde::de::Error::custom(format!(
                            "unexpected row key `{k}`"
                        )));
                    }
                    let s: String = m.next_value()?;
                    out = Some(base64_decode(&s).map_err(serde::de::Error::custom)?);
                }
                out.map(Row)
                    .ok_or_else(|| serde::de::Error::custom("row map without `base64`"))
            }
        }
        d.deserialize_any(V)
    }
}

/// Standard base64 (padding optional).
fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|&c| c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("invalid base64 byte {c}")),
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum IndexOp {
    Info,
    NumLines,
    Reload,
    ReleaseMemory,
    OrderStamp,
    MergeStart {
        #[serde(default)]
        books: Option<Vec<u64>>,
        #[serde(default)]
        record: bool,
    },
    MergeState,
    MergeWait,
    MergeStop,
    FmBuild,
    FmStatus,
    FmAutoRepair {
        on: bool,
    },
    ScopeOf {
        key: u64,
    },
    ScopeBefore {
        group: u64,
        sort: u64,
    },
    LineHashes {
        ids: Vec<u64>,
    },
    LineTexts {
        ids: Vec<u64>,
    },
    LineSources {
        ids: Vec<u64>,
    },
    Documents,
    AttachUsers {
        users: Vec<u64>,
    },
    CompletionOpen {
        #[serde(default)]
        options: Option<seforim_engine::CompletionOptions>,
    },
}

unsafe fn index_op(h: u64, op: IndexOp) -> Result<Vec<u8>, String> {
    let ix = line_index(h)?;
    let e = crate::err;
    match op {
        IndexOp::Info => reply(&crate::index_info(&ix)?),
        IndexOp::NumLines => one("num_lines", ix.num_lines().map_err(e)? as u64),
        IndexOp::Reload => {
            ix.reload().map_err(e)?;
            empty()
        }
        IndexOp::ReleaseMemory => {
            ix.release_memory().map_err(e)?;
            empty()
        }
        IndexOp::OrderStamp => one("stamp", ix.search_order_stamp().map_err(e)?),
        IndexOp::MergeStart { books, record } => {
            if record {
                ix.record_background_merge(books).map_err(e)?;
                return one("started", false);
            }
            one("started", ix.start_background_merge(books).map_err(e)?)
        }
        IndexOp::MergeState => {
            #[derive(Serialize)]
            struct S {
                running: bool,
                pending: bool,
            }
            reply(&S {
                running: ix.background_merge_running(),
                pending: ix.background_merge_pending(),
            })
        }
        IndexOp::MergeWait => {
            ix.wait_background_merge().map_err(e)?;
            empty()
        }
        IndexOp::MergeStop => {
            ix.stop_background_merge();
            empty()
        }
        IndexOp::FmBuild => one("built", ix.build_fm_sidecar().map_err(e)?),
        IndexOp::FmStatus => {
            let p: *const LineIndex = &*ix;
            #[derive(Serialize)]
            struct F {
                has: bool,
                rebuilding: bool,
                problem: Option<String>,
            }
            let has = st(crate::se_index_has_fm_sidecar(p) as i64)? == 1;
            let rebuilding = st(crate::se_index_fm_sidecar_rebuilding(p) as i64)? == 1;
            reply(&F {
                has,
                rebuilding,
                problem: ix.fm_sidecar_problem(),
            })
        }
        IndexOp::FmAutoRepair { on } => {
            ix.set_fm_auto_repair(on);
            empty()
        }
        IndexOp::ScopeOf { key } => one("value", ix.scope_of(key).map_err(e)?),
        IndexOp::ScopeBefore { group, sort } => {
            one("value", ix.scope_before(group, sort).map_err(e)?)
        }
        IndexOp::LineHashes { ids } => Ok(le64(&crate::line_hashes(&ix, &ids)?)),
        IndexOp::LineTexts { ids } => reply(&ix.line_texts(&ids).map_err(e)?),
        IndexOp::LineSources { ids } => reply(&ix.line_sources(&ids).map_err(e)?),
        IndexOp::Documents => reply(&ix.documents().map_err(e)?),
        IndexOp::AttachUsers { users } => {
            let mut set = Vec::with_capacity(users.len());
            for u in users {
                set.push(handles::shared::<UserIndex>(u, &[KIND_USER])?.0.clone());
            }
            ix.attach_user_indexes(set).map_err(e)?;
            empty()
        }
        IndexOp::CompletionOpen { options } => {
            let s = ix.completion(options.unwrap_or_default());
            one("handle", handles::insert_locked(KIND_COMPLETION, s, h))
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum CompletionOp {
    SetText {
        text: String,
    },
    AddTexts {
        #[serde(default)]
        texts: Vec<(u64, String)>,
        #[serde(default)]
        missing: Vec<u64>,
    },
    Next {
        #[serde(default)]
        cancel: u64,
    },
}

fn completion_op(h: u64, op: CompletionOp) -> Result<Vec<u8>, String> {
    let mut s = handles::lock::<CompletionSession>(h, &[KIND_COMPLETION])?;
    match op {
        CompletionOp::SetText { text } => {
            s.set_text(&text);
            empty()
        }
        CompletionOp::AddTexts { texts, missing } => {
            s.add_texts(
                texts
                    .into_iter()
                    .map(|(id, t)| (id, Some(t)))
                    .chain(missing.into_iter().map(|id| (id, None))),
            );
            empty()
        }
        CompletionOp::Next { cancel } => {
            let parent = s
                .slot()
                .parent
                .clone()
                .ok_or("the completion has no index")?;
            let ix: &LineIndex = match parent.kind {
                KIND_USER => &parent.get::<UserIndex>()?.0,
                _ => parent.get::<LineIndex>()?,
            };
            let token = cancel_of(cancel)?;
            reply(&s.next(ix, token.as_ref()).map_err(crate::err)?)
        }
    }
}

#[cfg(feature = "otzaria")]
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum MatcherOp {
    Find { text: String },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ProgressOp {
    Get,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum DocsOp {
    Info,
    Reload,
    Terms {
        field: String,
        #[serde(default)]
        prefix: String,
        #[serde(default)]
        limit: u64,
    },
    Search {
        query: seforim_engine::documents::DocQuery,
        #[serde(default)]
        request: Option<seforim_engine::documents::MatchRequest>,
        #[serde(default)]
        cancel: u64,
    },
}

fn docs_op(h: u64, op: DocsOp) -> Result<Vec<u8>, String> {
    let ix = handles::shared::<DocIndex>(h, &[KIND_DOCS])?;
    match op {
        DocsOp::Info => reply(&crate::documents::docs_info(&ix)?),
        DocsOp::Reload => {
            ix.reload().map_err(crate::err)?;
            empty()
        }
        DocsOp::Terms {
            field,
            prefix,
            limit,
        } => reply(
            &ix.terms(&field, &prefix, limit as usize)
                .map_err(crate::err)?,
        ),
        DocsOp::Search {
            query,
            request,
            cancel,
        } => {
            let token = cancel_of(cancel)?;
            let m = ix
                .search_cancellable(&query, &request.unwrap_or_default(), token.as_ref())
                .map_err(crate::err)?;
            #[derive(Serialize)]
            struct R {
                handle: u64,
                count: usize,
            }
            let count = m.addresses.len();
            reply(&R {
                handle: handles::insert_shared(KIND_MATCHES, m, h),
                count,
            })
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum MatchesOp {
    Count,
    Addresses,
    Scores,
    Numbers { column: u32 },
    Blobs { column: u32 },
    Positions { term: u32 },
    Presence,
    Flags,
    Document { address: u64 },
}

fn matches_op(h: u64, op: MatchesOp) -> Result<Vec<u8>, String> {
    use seforim_engine::documents::ColumnValues;
    let mm = handles::shared::<Matches>(h, &[KIND_MATCHES])?;
    let mm: &Matches = &mm;
    match op {
        MatchesOp::Count => one("count", mm.addresses.len()),
        MatchesOp::Addresses => Ok(le64(&mm.addresses)),
        MatchesOp::Scores => Ok(mm.scores.iter().flat_map(|x| x.to_le_bytes()).collect()),
        MatchesOp::Numbers { column } => match crate::documents::column(mm, column)? {
            ColumnValues::Numbers(v) => {
                let mut out = le32(&v.counts);
                out.extend(le64(&v.values));
                Ok(out)
            }
            _ => Err(format!("column {column} is not numeric")),
        },
        MatchesOp::Blobs { column } => {
            let (c, l, b): (Vec<u32>, Vec<u32>, Vec<u8>) =
                match crate::documents::column(mm, column)? {
                    ColumnValues::Numbers(_) => return Err(format!("column {column} is numeric")),
                    ColumnValues::Strings(v) => (
                        v.iter().map(|x| x.len() as u32).collect(),
                        v.iter().flatten().map(|s| s.len() as u32).collect(),
                        v.iter()
                            .flatten()
                            .flat_map(|s| s.as_bytes().iter().copied())
                            .collect(),
                    ),
                    ColumnValues::Bytes(v) => (
                        v.iter().map(|x| x.len() as u32).collect(),
                        v.iter().flatten().map(|s| s.len() as u32).collect(),
                        v.iter().flatten().flatten().copied().collect(),
                    ),
                };
            let mut out = le32(&c);
            out.extend(le32(&l));
            out.extend(b);
            Ok(out)
        }
        MatchesOp::Positions { term } => {
            let p = mm
                .positions
                .get(term as usize)
                .ok_or_else(|| format!("no term {term}"))?;
            let mut out = le32(&p.counts);
            out.extend(le32(&p.values));
            Ok(out)
        }
        MatchesOp::Presence | MatchesOp::Flags => {
            let (words, v) = if matches!(op, MatchesOp::Presence) {
                (mm.presence_words, &mm.presence)
            } else {
                (mm.flag_words, &mm.flags)
            };
            let mut out = (words as u32).to_le_bytes().to_vec();
            out.extend(le64(v));
            Ok(out)
        }
        MatchesOp::Document { address } => {
            let held = handles::shared::<Matches>(h, &[KIND_MATCHES])?;
            let parent = held
                .slot()
                .parent
                .clone()
                .ok_or("the matches have no documents index")?;
            reply(
                &parent
                    .get::<DocIndex>()?
                    .document(mm, address)
                    .map_err(crate::err)?,
            )
        }
    }
}

// ── search sessions ─────────────────────────────────────────────────────

pub const SE_HIT_POSITION: u32 = 1;
pub const SE_HIT_LINE: u32 = 2;
pub const SE_HIT_BOOK: u32 = 4;
pub const SE_HIT_NEXT_LINE: u32 = 8;
pub const SE_HIT_SCORE: u32 = 16;
pub const SE_HIT_WINDOW: u32 = 32;
const SE_HIT_ALL: u32 = 63;

pub const SE_BATCH_DONE: u16 = 1;
pub const SE_BATCH_COUNTS_CHANGED: u16 = 2;
pub const SE_BATCH_TERMS_CHANGED: u16 = 4;
pub const SE_BATCH_COUNTS_EXACT: u16 = 8;
pub const SE_BATCH_COMPLETE: u16 = 16;
pub const SE_BATCH_MAGIC: u32 = 0x3142_4553;
pub const SE_BATCH_HEADER: usize = 48;

/// A search session: the search plus the reading cursor of `se_next`.
pub struct Session {
    pub(crate) result: SearchResult,
    cursor: usize,
    fields: u32,
    last_counts: Option<seforim_engine::HitCounts>,
    last_terms: usize,
    /// The search's cancel token (a clone: its flag is atomic, never behind the session lock).
    cancel: Option<CancelToken>,
}

fn terms_len(r: &SearchResult) -> usize {
    r.session.group_terms().iter().map(Vec::len).sum()
}

/// The hit fields of a request: a `SE_HIT_*` mask (absent = position, line, book).
fn field_mask(f: Option<u32>) -> Result<u32, String> {
    match f {
        None => Ok(SE_HIT_POSITION | SE_HIT_LINE | SE_HIT_BOOK),
        Some(m) if m & !SE_HIT_ALL != 0 => Err(format!("unknown hit fields {m:#x}")),
        Some(m) => Ok(m),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchOpen {
    search: seforim_engine::SearchOptions,
    #[serde(default)]
    fields: Option<u32>,
    #[serde(default)]
    first_page: Option<u64>,
}

/// Starts a search on an index handle. `req` (wire format): `{"search": <the
/// SearchOptions: words + flags ("terms") and the options>, "fields": a
/// `SE_HIT_*` mask (default position | line | book), "first_page": N (default
/// 100)}`, decoded once straight into its struct. One pass: returns once the first `first_page` hits are
/// decided (or the search is complete); the counts (`se_session_info`) come
/// from the same pass and never shrink; the rest streams in while the host
/// reads with `se_next`. `cancel` = a cancel handle (0 = none): cancelling
/// stops the stream and the session's later calls.
///
/// # Safety
/// `req` valid for `req_len`; `out_s` valid.
#[no_mangle]
pub unsafe extern "C" fn se_search_open(
    h: u64,
    req: *const u8,
    req_len: usize,
    cancel: u64,
    out_s: *mut u64,
) -> i32 {
    run(|| {
        let r: SearchOpen = request(req, req_len)?;
        let index = line_index(h)?;
        let fields = field_mask(r.fields)?;
        let token = cancel_of(cancel)?;
        let mut result = index
            .search_options_streaming(&r.search, token.clone())
            .map_err(crate::err)?;
        result
            .pull(r.first_page.unwrap_or(100) as usize, None)
            .map_err(crate::err)?;
        let s = Session {
            result,
            cursor: 0,
            fields,
            last_counts: None,
            last_terms: 0,
            cancel: token,
        };
        put_h(out_s, handles::insert_locked(KIND_SESSION, s, h))
    })
}

/// The session, locked for the call.
/// A session for a call; a cancelled session's later calls end as cancelled
/// (code 2), even when its stream had already finished.
fn session(s: u64) -> Result<Held<Session>, String> {
    let sess = handles::lock::<Session>(s, &[KIND_SESSION])?;
    if sess.cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
        return Err(crate::err(seforim_engine::Error::Cancelled));
    }
    Ok(sess)
}

/// Writes a batch of hits `[start, start + n)` (taken in already).
fn write_batch(
    s: &mut Session,
    start: usize,
    n: usize,
    fields: u32,
    track: bool,
) -> Result<Vec<u8>, String> {
    let r = &s.result;
    let hits = &r.hits[start..start + n];
    let counts = r.counts();
    let mut flags = 0u16;
    let mut tail = Vec::new();
    if r.is_complete() {
        flags |= SE_BATCH_COMPLETE;
        if start + n >= r.hits.len() {
            flags |= SE_BATCH_DONE;
        }
    }
    if counts.exact {
        flags |= SE_BATCH_COUNTS_EXACT;
    }
    if !track || s.last_counts.as_ref() != Some(&counts) {
        flags |= SE_BATCH_COUNTS_CHANGED;
        tail = reply(&counts)?;
    }
    if track {
        let t = terms_len(r);
        if t != s.last_terms {
            flags |= SE_BATCH_TERMS_CHANGED;
        }
        s.last_terms = t;
    }
    let mut out = Vec::with_capacity(SE_BATCH_HEADER + n * 40 + tail.len());
    out.extend_from_slice(&SE_BATCH_MAGIC.to_le_bytes());
    out.extend_from_slice(&(SE_BATCH_HEADER as u16).to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&fields.to_le_bytes());
    out.extend_from_slice(&(start as u64).to_le_bytes());
    out.extend_from_slice(&(r.hits.len() as u64).to_le_bytes());
    out.extend_from_slice(&counts.total.to_le_bytes());
    out.extend_from_slice(&(tail.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let pad = |out: &mut Vec<u8>| {
        while out.len() % 8 != 0 {
            out.push(0);
        }
    };
    if fields & SE_HIT_POSITION != 0 {
        hits.iter()
            .for_each(|h| out.extend_from_slice(&h.position.to_le_bytes()));
    }
    if fields & SE_HIT_LINE != 0 {
        hits.iter()
            .for_each(|h| out.extend_from_slice(&h.line_id.to_le_bytes()));
    }
    if fields & SE_HIT_BOOK != 0 {
        hits.iter()
            .for_each(|h| out.extend_from_slice(&h.book_id.to_le_bytes()));
    }
    if fields & SE_HIT_NEXT_LINE != 0 {
        hits.iter()
            .for_each(|h| out.extend_from_slice(&h.next_line_id.unwrap_or(u64::MAX).to_le_bytes()));
    }
    if fields & SE_HIT_SCORE != 0 {
        let sc = r.scores();
        for i in start..start + n {
            let v: f32 = sc.and_then(|x| x.get(i)).copied().unwrap_or(f32::NAN);
            out.extend_from_slice(&v.to_le_bytes());
        }
        pad(&mut out);
    }
    if fields & SE_HIT_WINDOW != 0 {
        let w = r.word_windows(start, n).map_err(crate::err)?;
        for i in 0..n {
            let (a, b, c) = w.get(i).map_or((u32::MAX, u32::MAX, u32::MAX), |w| {
                (w.matcher, w.left, w.right)
            });
            for x in [a, b, c] {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        pad(&mut out);
    }
    out.extend_from_slice(&tail);
    if track {
        s.last_counts = Some(counts);
    }
    Ok(out)
}

/// The next hits after the session's cursor, at most `max_hits` (0 = every hit
/// taken in so far, waiting for none), as a binary batch (layout: module
/// docs). Blocks until `max_hits` more hits are decided or the search is
/// complete; a batch with DONE set is the last. Cancellation ends it with a
/// cancelled error.
///
/// # Safety
/// `out` valid; the session not used by another thread during the call.
#[no_mangle]
pub unsafe extern "C" fn se_next(s: u64, max_hits: u64, out: *mut SeBytes) -> i32 {
    run(|| {
        let mut sess = session(s)?;
        let want = if max_hits == 0 {
            0
        } else {
            sess.cursor
                .saturating_add(max_hits.min(usize::MAX as u64) as usize)
        };
        if max_hits > 0 {
            sess.result.pull(want, None).map_err(crate::err)?;
        } else {
            sess.result
                .pull(0, Some(std::time::Duration::ZERO))
                .map_err(crate::err)?;
        }
        let have = sess.result.hits.len();
        let end = if max_hits == 0 { have } else { want.min(have) };
        let start = sess.cursor.min(end);
        let fields = sess.fields;
        let b = write_batch(&mut sess, start, end - start, fields, true)?;
        sess.cursor = end;
        put(out, b)
    })
}

/// The session's state in the wire format: `{"counts": {total, books,
/// validated, exact}, "info": {notices, truncated, declined, order_stamp},
/// "group_terms": [[term]], "hits_in": N, "complete": bool, "cursor": N,
/// "count_needs_text": bool}`.
///
/// # Safety
/// `out` valid.
#[no_mangle]
pub unsafe extern "C" fn se_session_info(s: u64, out: *mut SeBytes) -> i32 {
    #[derive(Serialize)]
    struct Info<'a> {
        counts: seforim_engine::HitCounts,
        info: seforim_engine::SearchInfo,
        group_terms: &'a [Vec<String>],
        hits_in: usize,
        complete: bool,
        cursor: usize,
        count_needs_text: bool,
    }
    run(|| {
        let mut sess = session(s)?;
        sess.result
            .pull(0, Some(std::time::Duration::ZERO))
            .map_err(crate::err)?;
        let r = &sess.result;
        let v = Info {
            counts: r.counts(),
            info: r.info(),
            group_terms: r.session.group_terms(),
            hits_in: r.hits.len(),
            complete: r.is_complete(),
            cursor: sess.cursor,
            count_needs_text: r.count_needs_text(),
        };
        put(out, reply(&v)?)
    })
}

#[derive(Deserialize)]
struct LocateHit {
    #[serde(default = "minus_one")]
    hit: i64,
    lines: Vec<(u64, String)>,
}
fn minus_one() -> i64 {
    -1
}
fn all() -> u64 {
    u64::MAX
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum SessionOp {
    Page {
        #[serde(default)]
        offset: u64,
        #[serde(default = "all")]
        count: u64,
        #[serde(default)]
        fields: Option<u32>,
    },
    Windows {
        #[serde(default)]
        offset: u64,
        #[serde(default = "all")]
        count: u64,
    },
    Scores {
        #[serde(default)]
        offset: u64,
        #[serde(default = "all")]
        count: u64,
    },
    Pull {
        #[serde(default)]
        min_hits: u64,
        #[serde(default = "neg")]
        timeout_ms: i64,
    },
    SetMatchMode {
        mode: u32,
    },
    TakeNewTerms,
    GroupTerms,
    Counts,
    Info,
    CountNeedsText,
    Locate {
        texts: Vec<String>,
    },
    CountBatch {
        texts: Vec<String>,
    },
    LocatePairs {
        items: Vec<(String, Option<String>)>,
    },
    CountBatchPairs {
        items: Vec<(String, Option<String>)>,
    },
    FinishWindows {
        items: Vec<([u32; 3], String, Option<String>)>,
    },
    LocateLines {
        hits: Vec<LocateHit>,
    },
    HitPositions {
        line_ids: Vec<u64>,
    },
}
fn neg() -> i64 {
    -1
}

/// Session ops (`req` = `{"op": ..., args}` in the wire format). BINARY
/// replies: `page {offset, count, fields?}` (a hit batch of taken-in hits, the
/// cursor not moved), `windows {offset, count}` (3 x u32 per hit), `scores
/// {offset, count}` (f32 per hit), `locate {texts}`, `locate_lines {hits:
/// [{"hit": i | -1, "lines": [[id, text]]}]}`, `locate_pairs {items: [[text,
/// next | null]]}`, `finish_windows {items: [[[matcher, left, right], text,
/// next | null]]}` (the u32 output of `se_search_locate_batch` / `_lines` /
/// `_pairs` / `_finish_windows`), `hit_positions {line_ids}` (as
/// `se_search_hit_positions`). Wire-format replies: `pull {min_hits,
/// timeout_ms}` -> `{"complete"}`, `set_match_mode {mode}`, `take_new_terms`,
/// `group_terms`, `counts`, `info`, `count_needs_text` -> `{"needs_text"}`,
/// `count_batch {texts}` / `count_batch_pairs {items}` -> `{"passed"}`.
///
/// # Safety
/// `req` valid for `req_len`; `out` valid.
#[no_mangle]
pub unsafe extern "C" fn se_session_call(
    s: u64,
    req: *const u8,
    req_len: usize,
    out: *mut SeBytes,
) -> i32 {
    run(|| {
        let op: SessionOp = request(req, req_len)?;
        let bytes = session_op(s, op)?;
        put(out, bytes)
    })
}

unsafe fn session_op(s: u64, op: SessionOp) -> Result<Vec<u8>, String> {
    let mut sess = session(s)?;
    let sr: *mut SearchResult = &mut sess.result;
    let clamp = |c: u64| c.min(usize::MAX as u64) as usize;
    match op {
        SessionOp::Page {
            offset,
            count,
            fields,
        } => {
            let len = sess.result.hits.len();
            let start = clamp(offset).min(len);
            let end = start.saturating_add(clamp(count)).min(len);
            let fields = if fields.is_none() {
                sess.fields
            } else {
                field_mask(fields)?
            };
            write_batch(&mut sess, start, end - start, fields, false)
        }
        SessionOp::Windows { offset, count } => {
            let w = sess
                .result
                .word_windows(clamp(offset), clamp(count))
                .map_err(crate::err)?;
            Ok(w.iter()
                .flat_map(|w| [w.matcher, w.left, w.right])
                .flat_map(u32::to_le_bytes)
                .collect())
        }
        SessionOp::Scores { offset, count } => {
            let Some(sc) = sess.result.scores() else {
                return Ok(Vec::new());
            };
            let a = clamp(offset).min(sc.len());
            let b = a.saturating_add(clamp(count)).min(sc.len());
            Ok(sc[a..b].iter().flat_map(|x| x.to_le_bytes()).collect())
        }
        SessionOp::Pull {
            min_hits,
            timeout_ms,
        } => {
            let timeout =
                (timeout_ms >= 0).then(|| std::time::Duration::from_millis(timeout_ms as u64));
            one(
                "complete",
                sess.result
                    .pull(clamp(min_hits), timeout)
                    .map_err(crate::err)?,
            )
        }
        SessionOp::SetMatchMode { mode } => {
            st(crate::se_search_set_match_mode(sr, mode) as i64)?;
            empty()
        }
        SessionOp::TakeNewTerms => reply(&sess.result.session.take_new_terms()),
        SessionOp::GroupTerms => reply(sess.result.session.group_terms()),
        SessionOp::Counts => reply(&sess.result.counts()),
        SessionOp::Info => reply(&sess.result.info()),
        SessionOp::CountNeedsText => one("needs_text", sess.result.count_needs_text()),
        SessionOp::Locate { texts: t } => {
            let a = texts(&t);
            sebuf(crate::se_search_locate_batch(
                sr,
                a.ptrs.as_ptr(),
                a.lens.as_ptr(),
                t.len(),
            ))
        }
        SessionOp::CountBatch { texts: t } => {
            let a = texts(&t);
            one(
                "passed",
                st(crate::se_search_count_batch(
                    sr,
                    a.ptrs.as_ptr(),
                    a.lens.as_ptr(),
                    t.len(),
                ))?,
            )
        }
        SessionOp::LocatePairs { items } => {
            let (l, n): (Vec<String>, Vec<Option<String>>) = items.into_iter().unzip();
            let (a, b) = (texts(&l), opt_texts(&n));
            sebuf(crate::se_search_locate_pairs(
                sr,
                a.ptrs.as_ptr(),
                a.lens.as_ptr(),
                b.ptrs.as_ptr(),
                b.lens.as_ptr(),
                l.len(),
            ))
        }
        SessionOp::CountBatchPairs { items } => {
            let (l, n): (Vec<String>, Vec<Option<String>>) = items.into_iter().unzip();
            let (a, b) = (texts(&l), opt_texts(&n));
            one(
                "passed",
                st(crate::se_search_count_batch_pairs(
                    sr,
                    a.ptrs.as_ptr(),
                    a.lens.as_ptr(),
                    b.ptrs.as_ptr(),
                    b.lens.as_ptr(),
                    l.len(),
                ))?,
            )
        }
        SessionOp::FinishWindows { items } => {
            let w: Vec<u32> = items.iter().flat_map(|x| x.0).collect();
            let mut l = Vec::with_capacity(items.len());
            let mut n = Vec::with_capacity(items.len());
            for (_, t, nx) in items {
                l.push(t);
                n.push(nx);
            }
            let (a, b) = (texts(&l), opt_texts(&n));
            sebuf(crate::se_search_finish_windows(
                sr,
                w.as_ptr(),
                a.ptrs.as_ptr(),
                a.lens.as_ptr(),
                b.ptrs.as_ptr(),
                b.lens.as_ptr(),
                l.len(),
            ))
        }
        SessionOp::LocateLines { hits } => {
            let hit_idx: Vec<i64> = hits.iter().map(|h| h.hit).collect();
            let counts: Vec<usize> = hits.iter().map(|h| h.lines.len()).collect();
            let mut line_ids = Vec::new();
            let mut t = Vec::new();
            for h in hits {
                for (id, text) in h.lines {
                    line_ids.push(id);
                    t.push(text);
                }
            }
            let a = texts(&t);
            sebuf(crate::se_search_locate_lines(
                sr,
                hit_idx.as_ptr(),
                counts.as_ptr(),
                counts.len(),
                line_ids.as_ptr(),
                a.ptrs.as_ptr(),
                a.lens.as_ptr(),
            ))
        }
        SessionOp::HitPositions { line_ids } => sebuf(crate::se_search_hit_positions(
            sr,
            line_ids.as_ptr(),
            line_ids.len(),
        )),
    }
}

// ── writers ─────────────────────────────────────────────────────────────

/// `se_writer_feed` kind: an array of lines `[{"line_id","position",
/// "book_id","text","scope_key"?,"no_cross"?}]` in the wire format (line index).
pub const SE_FEED_LINES: u32 = 1;
/// `se_writer_feed` kind: packed lines: u64 LE count, then `count` 48-byte
/// `SeLineRecord`s (as `se_writer_add_lines`), then the texts concatenated
/// (UTF-8, each record's `text_len` bytes in order).
pub const SE_FEED_LINES_PACKED: u32 = 2;
/// `se_writer_feed` kind: an array of documents in the wire format (documents
/// index, as `se_docs_writer_add`).
pub const SE_FEED_DOCS: u32 = 3;
/// `se_writer_feed` kind: a binary documents batch (as `se_docs_writer_add_batch`).
pub const SE_FEED_DOCS_BATCH: u32 = 4;

/// `se_writer_save` mode: commit (`opts`: `{"payload": string}`, optional).
pub const SE_SAVE_COMMIT: u32 = 0;
/// `se_writer_save` mode: merge to one segment and close the writer (line index).
pub const SE_SAVE_MERGE_AND_CLOSE: u32 = 1;
/// `se_writer_save` mode: re-sort into a new catalog order and close (`opts`:
/// `{"books": [ids], "progress": handle}`); reply `{"lines"}`.
pub const SE_SAVE_RESORT_AND_CLOSE: u32 = 2;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WriterOpts {
    #[serde(default)]
    auto: Option<bool>,
    #[serde(default)]
    heap_bytes: Option<u64>,
    #[serde(default)]
    threads: Option<u64>,
    #[serde(default)]
    low_priority: bool,
}

/// A writer on an index handle. Line / user index `opts`: `{"auto": bool,
/// "heap_bytes": N, "threads": N, "low_priority": bool}` (default: auto when
/// neither heap_bytes nor threads is given). Documents index: `{"heap_bytes":
/// N (default 64 MB), "threads": N (default 1)}`. Close with `se_close` (drops
/// uncommitted work) or a closing save mode. The index must stay open.
///
/// # Safety
/// `opts` valid for `opts_len`; `out_w` valid.
#[no_mangle]
pub unsafe extern "C" fn se_writer_new(
    h: u64,
    opts: *const u8,
    opts_len: usize,
    out_w: *mut u64,
) -> i32 {
    run(|| {
        let o: WriterOpts = options(opts, opts_len)?;
        let w = match handles::kind(h)? {
            KIND_INDEX | KIND_USER => {
                let ix = line_index(h)?;
                let heap = o.heap_bytes.unwrap_or(0) as usize;
                let threads = o.threads.unwrap_or(0) as usize;
                let writer = if o
                    .auto
                    .unwrap_or(o.heap_bytes.is_none() && o.threads.is_none())
                {
                    ix.writer_auto().map_err(crate::err)?
                } else {
                    ix.writer_with(heap, threads, o.low_priority)
                        .map_err(crate::err)?
                };
                handles::insert_locked(KIND_WRITER, Some(crate::with_app_rules(writer)?), h)
            }
            KIND_DOCS => {
                let ix = handles::shared::<DocIndex>(h, &[KIND_DOCS])?;
                let w = ix
                    .writer(
                        o.heap_bytes.unwrap_or(64 << 20) as usize,
                        o.threads.unwrap_or(1) as usize,
                    )
                    .map_err(crate::err)?;
                handles::insert_locked(KIND_DOCS_WRITER, w, h)
            }
            k => return Err(format!("handle {h} is a {k}, expected an index")),
        };
        put_h(out_w, w)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FeedLine {
    line_id: u64,
    position: u64,
    book_id: u64,
    text: String,
    #[serde(default)]
    scope_key: Option<u64>,
    #[serde(default)]
    no_cross: bool,
}

/// Bulk input (`SE_FEED_*`). Lines are queued until a save; on an error the
/// lines before the failing one stay queued (roll back to drop them; the error
/// starts with `record N: `).
///
/// # Safety
/// `bytes` valid for `len`.
#[no_mangle]
pub unsafe extern "C" fn se_writer_feed(w: u64, kind: u32, bytes: *const u8, len: usize) -> i32 {
    run(|| match kind {
        SE_FEED_LINES => {
            let mut held = line_writer(w)?;
            let lw = held.as_mut().ok_or("the writer is closed")?;
            let lines: Vec<FeedLine> =
                crate::in_value(bytes, len).map_err(|e| format!("invalid lines: {e}"))?;
            for (i, l) in lines.into_iter().enumerate() {
                let doc = seforim_engine::LineDoc {
                    line_id: crate::check_id("line_id", l.line_id)?,
                    position: crate::check_id("position", l.position)?,
                    book_id: crate::check_id("book_id", l.book_id)?,
                    text: l.text,
                    scope_key: match l.scope_key {
                        Some(k) => Some(crate::check_id("scope_key", k)?),
                        None => None,
                    },
                    no_cross: l.no_cross,
                    extra: Vec::new(),
                };
                crate::check_line_ids(&doc)
                    .and_then(|_| lw.add(&doc).map_err(crate::err))
                    .map_err(|e| format!("record {i}: {e}"))?;
            }
            Ok(())
        }
        SE_FEED_LINES_PACKED => {
            let mut held = line_writer(w)?;
            let lw: *mut LineWriter = held.as_mut().ok_or("the writer is closed")?;
            let data: &[u8] = if bytes.is_null() || len == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(bytes, len)
            };
            if data.len() < 8 {
                return Err("packed lines: missing count".into());
            }
            let count = u64::from_le_bytes(data[..8].try_into().unwrap()) as usize;
            let rec = std::mem::size_of::<SeLineRecord>();
            let need = count
                .checked_mul(rec)
                .and_then(|n| n.checked_add(8))
                .ok_or("packed lines: count too large")?;
            if data.len() < need {
                return Err("packed lines: shorter than its records".into());
            }
            let mut records = Vec::with_capacity(count);
            for i in 0..count {
                let b = &data[8 + i * rec..8 + (i + 1) * rec];
                let q = |k: usize| u64::from_le_bytes(b[k * 8..k * 8 + 8].try_into().unwrap());
                records.push(SeLineRecord {
                    line_id: q(0),
                    position: q(1),
                    book_id: q(2),
                    scope_key: q(3),
                    text_len: q(4),
                    flags: u32::from_le_bytes(b[40..44].try_into().unwrap()),
                    reserved: u32::from_le_bytes(b[44..48].try_into().unwrap()),
                });
            }
            let t = &data[need..];
            st(crate::se_writer_add_lines(
                lw,
                records.as_ptr(),
                count,
                t.as_ptr(),
                t.len(),
            ))?;
            Ok(())
        }
        SE_FEED_DOCS | SE_FEED_DOCS_BATCH => {
            let mut held = handles::lock::<DocWriter>(w, &[KIND_DOCS_WRITER])?;
            let dw: *mut DocWriter = &mut *held;
            let r = if kind == SE_FEED_DOCS {
                crate::se_docs_writer_add(dw, bytes, len)
            } else {
                crate::se_docs_writer_add_batch(dw, bytes, len)
            };
            st(r)?;
            Ok(())
        }
        k => Err(format!("unknown feed kind {k}")),
    })
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WriterOp {
    Delete {
        #[serde(default)]
        line_id: Option<u64>,
        #[serde(default)]
        query: Option<seforim_engine::documents::DocQuery>,
    },
    DeleteBook {
        book_id: u64,
    },
    Refresh,
    Rollback,
    Merge,
    ScopeOf {
        key: u64,
    },
    ScopeBefore {
        group: u64,
        sort: u64,
    },
    MemoryBudget,
    ChunkKeys {
        line_ids: Vec<u64>,
        rows: Vec<Row>,
        #[serde(default)]
        notes: Vec<crate::semantic_vectors::NoteIn>,
    },
    PutDocument {
        document: crate::PutDoc,
    },
    DocBegin {
        document: crate::BeginDoc,
    },
    DocLines {
        lines: Vec<user_docs::DocLine>,
    },
    DocEnd,
    DeleteDocuments {
        paths: Vec<String>,
    },
}

/// Writer ops (`req` = `{"op": ..., args}` in the wire format). Line / user
/// index writer: `delete {line_id}`, `delete_book {book_id}`, `refresh`,
/// `rollback`, `scope_of {key}` / `scope_before {group, sort}` -> `{"value"}`,
/// `memory_budget` -> `{"bytes"}`, `chunk_keys {line_ids, rows: [row],
/// notes}` (rows as `book_content_fingerprint`) (as `se_writer_book_chunk_keys`); user documents: `put_document
/// {document}` -> `{"book_id"}`, `doc_begin {document}` -> `{"book_id"}`,
/// `doc_lines {lines}` -> `{"lines"}`, `doc_end` -> `{"lines"}`,
/// `delete_documents {paths}` -> `{"deleted"}`. Documents writer: `delete
/// {query}`, `rollback`, `merge`.
///
/// # Safety
/// `req` valid for `req_len`; `out` valid.
#[no_mangle]
pub unsafe extern "C" fn se_writer_op(
    w: u64,
    req: *const u8,
    req_len: usize,
    out: *mut SeBytes,
) -> i32 {
    run(|| {
        let op: WriterOp = request(req, req_len)?;
        let bytes = writer_op(w, op)?;
        put(out, bytes)
    })
}

unsafe fn writer_op(w: u64, op: WriterOp) -> Result<Vec<u8>, String> {
    let kind = handles::kind(w)?;
    let e = crate::err;
    if kind == KIND_DOCS_WRITER {
        let mut held = handles::lock::<DocWriter>(w, &[KIND_DOCS_WRITER])?;
        let dw = &mut *held;
        match op {
            WriterOp::Delete { query: Some(q), .. } => match q {
                seforim_engine::documents::DocQuery::All => dw.delete_all(),
                q => dw.delete(&q),
            }
            .map_err(e)?,
            WriterOp::Rollback => dw.rollback().map_err(e)?,
            WriterOp::Merge => dw.merge_all().map_err(e)?,
            _ => return Err(format!("not an op of a {kind} (or a missing `query`)")),
        }
        return empty();
    }
    if kind != KIND_WRITER {
        return Err(format!("handle {w} is a {kind}, expected a writer"));
    }
    let mut held = line_writer(w)?;
    let lw = held.as_mut().ok_or("the writer is closed")?;
    let lwp: *mut LineWriter = lw;
    match op {
        WriterOp::Delete {
            line_id: Some(id), ..
        } => {
            st(crate::se_writer_delete(lwp, id) as i64)?;
            empty()
        }
        WriterOp::DeleteBook { book_id } => {
            st(crate::se_writer_delete_book(lwp, book_id) as i64)?;
            empty()
        }
        WriterOp::Refresh => {
            lw.refresh().map_err(e)?;
            empty()
        }
        WriterOp::Rollback => {
            st(crate::se_writer_rollback(lwp) as i64)?;
            empty()
        }
        WriterOp::ScopeOf { key } => one("value", lw.scope_of(key).map_err(e)?),
        WriterOp::ScopeBefore { group, sort } => {
            one("value", lw.scope_before(group, sort).map_err(e)?)
        }
        WriterOp::MemoryBudget => one("bytes", lw.memory_budget_per_thread() as u64),
        WriterOp::ChunkKeys {
            line_ids,
            rows,
            notes,
        } => {
            if rows.len() != line_ids.len() {
                return Err("`rows` and `line_ids` differ in length".into());
            }
            for &l in &line_ids {
                crate::check_id("line_id", l)?;
            }
            let notes: Vec<_> = notes
                .into_iter()
                .map(crate::semantic_vectors::NoteIn::into_note)
                .collect();
            let rows: Vec<&[u8]> = rows.iter().map(|r| r.0.as_slice()).collect();
            #[cfg(feature = "otzaria")]
            otzaria_semantic::set_book_chunk_keys(lw, &line_ids, &rows, &notes).map_err(e)?;
            #[cfg(not(feature = "otzaria"))]
            return Err(format!(
                "built without the otzaria feature ({} rows, {} notes)",
                rows.len(),
                notes.len()
            ));
            #[cfg(feature = "otzaria")]
            empty()
        }
        WriterOp::PutDocument { document: d } => one(
            "book_id",
            lw.put_document_opts(&d.path, &d.stamp, &d.lines, d.store_text)
                .map_err(e)? as i64,
        ),
        WriterOp::DocBegin { document: d } => one(
            "book_id",
            lw.begin_document(&d.path, &d.stamp, d.store_text)
                .map_err(e)? as i64,
        ),
        WriterOp::DocLines { lines } => {
            one("lines", lw.add_document_lines(&lines).map_err(e)? as i64)
        }
        WriterOp::DocEnd => one("lines", lw.end_document().map_err(e)? as i64),
        WriterOp::DeleteDocuments { paths } => {
            one("deleted", lw.delete_documents(&paths).map_err(e)? as i64)
        }
        _ => Err(format!("not an op of a {kind} (or a missing `line_id`)")),
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct SaveOpts {
    #[serde(default)]
    payload: Option<String>,
    #[serde(default)]
    books: Vec<u64>,
    #[serde(default)]
    progress: u64,
}

/// A line writer, locked for the call (`None` once a closing save took it).
fn line_writer(w: u64) -> Result<Held<Option<LineWriter>>, String> {
    handles::lock::<Option<LineWriter>>(w, &[KIND_WRITER])
}

/// Takes the writer out of its handle (a closing save) and unregisters it.
fn take_writer(w: u64) -> Result<Box<LineWriter>, String> {
    let writer = line_writer(w)?.take().ok_or("the writer is closed")?;
    let _ = handles::remove(w);
    Ok(Box::new(writer))
}

/// Saves a writer (`SE_SAVE_*`). `opts` (wire format, may be empty); `cancel` =
/// a cancel handle for the re-sort (0 = none); `out` (may be null) gets the
/// reply (`{}`, or `{"lines"}` for a re-sort). The closing modes consume the
/// writer handle even on error.
///
/// # Safety
/// `opts` valid for `opts_len`; `out` valid or null.
#[no_mangle]
pub unsafe extern "C" fn se_writer_save(
    w: u64,
    mode: u32,
    opts: *const u8,
    opts_len: usize,
    cancel: u64,
    out: *mut SeBytes,
) -> i32 {
    run(|| {
        let o: SaveOpts = options(opts, opts_len)?;
        let kind = handles::kind(w)?;
        let mut lines = None;
        match (kind, mode) {
            (KIND_WRITER, SE_SAVE_COMMIT) => line_writer(w)?
                .as_mut()
                .ok_or("the writer is closed")?
                .commit(o.payload.as_deref())
                .map_err(crate::err)?,
            (KIND_DOCS_WRITER, SE_SAVE_COMMIT) => {
                handles::lock::<DocWriter>(w, &[KIND_DOCS_WRITER])?
                    .commit(o.payload.as_deref())
                    .map_err(crate::err)?
            }
            (KIND_WRITER, SE_SAVE_MERGE_AND_CLOSE) => {
                let writer = take_writer(w)?;
                // the old export consumes the writer
                st(crate::se_writer_merge_and_close(Box::into_raw(writer)) as i64)?;
            }
            (KIND_WRITER, SE_SAVE_RESORT_AND_CLOSE) => {
                let progress = if o.progress == 0 {
                    None
                } else {
                    Some(handles::shared::<ResortProgress>(
                        o.progress,
                        &[KIND_PROGRESS],
                    )?)
                };
                let token = if cancel == 0 {
                    None
                } else {
                    Some(handles::shared::<CancelToken>(cancel, &[KIND_CANCEL])?)
                };
                let writer = take_writer(w)?;
                let n = crate::se_writer_resort_and_close(
                    Box::into_raw(writer),
                    o.books.as_ptr(),
                    o.books.len(),
                    token
                        .as_deref()
                        .map_or(ptr::null(), |t| t as *const CancelToken),
                    progress
                        .as_deref()
                        .map_or(ptr::null(), |p| p as *const ResortProgress),
                );
                lines = Some(st(n)?);
            }
            (k, m) => return Err(format!("save mode {m} is not for a {k}")),
        }
        if !out.is_null() {
            put(
                out,
                match lines {
                    Some(n) => one("lines", n)?,
                    None => empty()?,
                },
            )?;
        }
        Ok(())
    })
}
