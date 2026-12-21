//! The simple semantic C ABI (2026-12-21 design): three calls over the core's opaque u64 handles.
//!
//! - `se_sem_open(kind, path, opts, out_h)`: kind `vectors` (Otzaria's vector set opened on a line
//!   index), `hybrid` (a hybrid session on a line index), `knn` (a Lucene vector index),
//!   `query_model` (the query model), `coverage` (a coverage counter), `live_keys` (live keys for
//!   compaction).
//! - `se_sem_call(h, req, cancel, out)`: `{"op": "<name>", "args": {...}}` on a handle, or on
//!   handle 0 for the stateless ops. `op` comes first, `args` (absent for ops without any) after.
//! - `se_sem_embed(h, texts, as_passage, out)`: raw f32 out: u32 count, u32 dims (little-endian),
//!   then count x dims f32 little-endian.
//!
//! Wire format: requests (`opts`, `req`, `texts`) are read, and replies written, in the
//! process-wide wire format (`se_set_wire_format`: JSON or MessagePack named maps, same keys),
//! decoded straight into the Rust types and encoded straight from them: nothing is parsed or
//! encoded twice. Raw host rows (`content`) are a string in JSON or bin in MessagePack.
//!
//! Every call returns 0, or -1 with the thread's error set (`se_error`). Handles are the core's
//! (`se_close` closes them; close a vectors / hybrid handle before its index); buffers are the
//! core's `SeBytes` (`se_free`). The old exports stay (same bodies, shared functions) until the
//! hosts are ported.

use super::*;

use serde::{Deserialize, Serialize};

use crate::api::{handles, SeBytes, KIND_CANCEL};

pub const KIND_SEM_VECTORS: &str = "sem_vectors";
pub const KIND_SEM_HYBRID: &str = "sem_hybrid";
pub const KIND_SEM_KNN: &str = "sem_knn";
pub const KIND_SEM_QUERY_MODEL: &str = "sem_query_model";
pub const KIND_SEM_COVERAGE: &str = "sem_coverage";
pub const KIND_SEM_LIVE_KEYS: &str = "sem_live_keys";

// ── wire format ─────────────────────────────────────────────────────────

/// Whether the app speaks MessagePack (the process-wide wire format flag).
fn mp() -> bool {
    se_wire_format() == SE_WIRE_MSGPACK
}

/// Decodes `bytes` straight into `T` in the app's format (empty = `T::default()`).
fn de<T: serde::de::DeserializeOwned + Default>(bytes: &[u8]) -> Result<T, String> {
    if bytes.is_empty() || (!mp() && bytes.iter().all(u8::is_ascii_whitespace)) {
        return Ok(T::default());
    }
    if mp() {
        rmp_serde::from_slice(bytes).map_err(|e| format!("request: {e}"))
    } else {
        serde_json::from_slice(bytes).map_err(|e| format!("request: {e}"))
    }
}

/// Encodes `v` straight into the app's format.
fn en<T: Serialize + ?Sized>(v: &T) -> Result<Vec<u8>, String> {
    if mp() {
        rmp_serde::to_vec_named(v).map_err(|e| e.to_string())
    } else {
        serde_json::to_vec(v).map_err(|e| e.to_string())
    }
}

unsafe fn bytes<'a>(p: *const u8, len: usize) -> Result<&'a [u8], String> {
    if p.is_null() {
        return if len == 0 {
            Ok(&[])
        } else {
            Err("null request".into())
        };
    }
    Ok(std::slice::from_raw_parts(p, len))
}

unsafe fn put(out: *mut SeBytes, v: Vec<u8>) -> Result<(), String> {
    let out = out.as_mut().ok_or("null out")?;
    let b = v.into_boxed_slice();
    let len = b.len();
    *out = SeBytes {
        ptr: Box::into_raw(b) as *mut u8,
        len,
    };
    Ok(())
}

unsafe fn clear(out: *mut SeBytes) {
    if let Some(o) = out.as_mut() {
        *o = SeBytes {
            ptr: ptr::null_mut(),
            len: 0,
        };
    }
}

fn run(f: impl FnOnce() -> Result<(), String>) -> i32 {
    guard(-1, || f().map(|()| 0))
}

/// Raw bytes of a host row: a string (JSON: its UTF-8 bytes), bin (MessagePack) or an array of
/// bytes, read as they come.
#[derive(Default)]
pub(crate) struct RawBytes(pub Vec<u8>);

impl<'de> Deserialize<'de> for RawBytes {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = RawBytes;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a string, bytes or an array of bytes")
            }
            fn visit_str<E>(self, v: &str) -> Result<RawBytes, E> {
                Ok(RawBytes(v.as_bytes().to_vec()))
            }
            fn visit_string<E>(self, v: String) -> Result<RawBytes, E> {
                Ok(RawBytes(v.into_bytes()))
            }
            fn visit_bytes<E>(self, v: &[u8]) -> Result<RawBytes, E> {
                Ok(RawBytes(v.to_vec()))
            }
            fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<RawBytes, E> {
                Ok(RawBytes(v))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut s: A,
            ) -> Result<RawBytes, A::Error> {
                let mut v = Vec::with_capacity(s.size_hint().unwrap_or(0));
                while let Some(b) = s.next_element::<u8>()? {
                    v.push(b);
                }
                Ok(RawBytes(v))
            }
        }
        d.deserialize_any(V)
    }
}

// ── handles ─────────────────────────────────────────────────────────────

/// The line index of a core index / user index handle.
/// Held for the call (the index stays alive while held; a handle opened on it
/// keeps it alive as its parent).
fn index_of(h: Option<u64>) -> Result<handles::Shared<LineIndex>, String> {
    let h = h.ok_or("`index` (an index handle) is required")?;
    handles::line_index(h)
}

/// A cancel token handle (0 = none), cloned for the call.
unsafe fn cancel_of(c: u64) -> Result<Option<CancelToken>, String> {
    if c == 0 {
        return Ok(None);
    }
    Ok(Some((*handles::shared::<CancelToken>(c, &[KIND_CANCEL])?).clone()))
}

/// A vector set opened on a line index; closing the handle closes the set.
struct VectorsObj {
    index: usize,
}

impl Drop for VectorsObj {
    fn drop(&mut self) {
        unsafe { (*(self.index as *const LineIndex)).close_vectors() }
    }
}


/// The handle's object, locked for the call and kept alive while held.
fn obj<T: 'static>(h: u64, kind: &str) -> Result<handles::Held<T>, String> {
    handles::lock::<T>(h, &[kind])
}

fn register<T: Send + 'static>(kind: &'static str, v: T, parent: u64) -> u64 {
    handles::insert_locked(kind, v, parent)
}

// ── open ────────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
#[serde(default)]
struct VectorsOpen {
    index: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HybridOpen {
    index: Option<u64>,
    query: String,
    vector: Vec<f32>,
    options: HybridOptions,
    cancel: u64,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ModelOpen {
    graph: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CoverageOpen {
    cancel: u64,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LiveOpen {
    library_version: u32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct KnnOpen {
    vector_fields: Vec<String>,
    id_field: String,
    group_field: String,
}

/// Opens a semantic object; `*out_h` = its handle (close with `se_close`). `opts` per kind:
/// `vectors` {`index`} (`path` = the vector set; its info: op `info`), `hybrid` {`index`, `query`,
/// `vector`, `options`, `cancel`}, `knn` {`vector_fields`, `id_field`, `group_field`} (`path` =
/// the Lucene index), `query_model` {`graph`} (`path` = the model dir), `coverage` {`cancel`}
/// (`path` = the set dir), `live_keys` {`library_version`} (`path` = the set dir).
///
/// # Safety
/// `kind`, `path` valid for their lengths; `opts` for `opts_len` (null with 0); `out_h` writable.
#[no_mangle]
pub unsafe extern "C" fn se_sem_open(
    kind: *const u8,
    kind_len: usize,
    path: *const u8,
    path_len: usize,
    opts: *const u8,
    opts_len: usize,
    out_h: *mut u64,
) -> i32 {
    run(|| {
        let out_h = out_h.as_mut().ok_or("null out_h")?;
        let kind = str_arg(kind, kind_len)?;
        let path = str_arg(path, path_len)?;
        let opts = bytes(opts, opts_len)?;
        *out_h = match kind {
            "vectors" => {
                let o: VectorsOpen = de(opts)?;
                let index = index_of(o.index)?;
                (*index)
                    .open_vectors(std::path::Path::new(path))
                    .map_err(err)?;
                register(
                    KIND_SEM_VECTORS,
                    VectorsObj {
                        index: &*index as *const LineIndex as usize,
                    },
                    o.index.unwrap_or(0),
                )
            }
            "hybrid" => {
                let o: HybridOpen = de(opts)?;
                let index = index_of(o.index)?;
                let cancel = cancel_of(o.cancel)?;
                let s = (*index)
                    .hybrid_cancellable(&o.query, &o.vector, o.options, cancel.as_ref())
                    .map_err(err)?;
                register(KIND_SEM_HYBRID, s, o.index.unwrap_or(0))
            }
            "knn" => {
                let o: KnnOpen = de(opts)?;
                let fields: Vec<&str> = o.vector_fields.iter().map(String::as_str).collect();
                let set = seforim_vectors::lucene::LuceneVectorSet::open(
                    std::path::Path::new(path),
                    &fields,
                    &o.id_field,
                    &o.group_field,
                )
                .map_err(err)?;
                register(KIND_SEM_KNN, set, 0)
            }
            "query_model" => {
                let o: ModelOpen = de(opts)?;
                let graph = o.graph.as_deref().filter(|g| !g.is_empty());
                let m = semantic_query::QueryModel::open(std::path::Path::new(path), graph)
                    .map_err(err)?;
                register(KIND_SEM_QUERY_MODEL, m, 0)
            }
            #[cfg(feature = "otzaria")]
            "coverage" => {
                let o: CoverageOpen = de(opts)?;
                let cancel = cancel_of(o.cancel)?;
                let flag = cancel.as_ref().map(|t| t.flag());
                let c = seforim_vectors::coverage::CoverageCounter::open(
                    std::path::Path::new(path),
                    flag.as_deref(),
                )
                .map_err(install_err)?;
                register(KIND_SEM_COVERAGE, c, 0)
            }
            #[cfg(feature = "otzaria")]
            "live_keys" => {
                let o: LiveOpen = de(opts)?;
                let l = seforim_vectors::coverage::HostLiveKeys::open(
                    std::path::Path::new(path),
                    o.library_version,
                )
                .map_err(install_err)?;
                register(KIND_SEM_LIVE_KEYS, l, 0)
            }
            #[cfg(not(feature = "otzaria"))]
            "coverage" | "live_keys" => {
                let _ = (
                    CoverageOpen::default().cancel,
                    LiveOpen::default().library_version,
                );
                return Err("built without the otzaria feature".into());
            }
            other => return Err(format!("unknown semantic kind `{other}`")),
        };
        Ok(())
    })
}

// ── requests ────────────────────────────────────────────────────────────

/// A host row: line id, raw content as stored.
#[derive(Deserialize, Default)]
#[serde(default)]
struct RowIn {
    line_id: u64,
    content: RawBytes,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RowsArgs {
    rows: Vec<RowIn>,
    notes: Vec<NoteIn>,
    name: Option<String>,
}

#[cfg_attr(not(feature = "otzaria"), allow(dead_code))]
impl RowsArgs {
    /// The notes of a book (no `row`).
    fn book_notes(
        self,
    ) -> (
        Vec<RowIn>,
        Vec<seforim_vectors::chunker::BookNote>,
        Option<String>,
    ) {
        (
            self.rows,
            self.notes.into_iter().map(NoteIn::into_note).collect(),
            self.name,
        )
    }
    /// Host rows, each with its notes (`row` = its index in `rows`).
    fn host_rows(self) -> Result<Vec<HostRow>, String> {
        let mut rows: Vec<HostRow> = self
            .rows
            .into_iter()
            .map(|r| HostRow {
                line_id: r.line_id,
                raw: r.content.0,
                notes: Vec::new(),
            })
            .collect();
        for n in self.notes {
            let at = n.row.unwrap_or(-1);
            let i = usize::try_from(at)
                .ok()
                .filter(|&i| i < rows.len())
                .ok_or_else(|| format!("note row {at} is not a row of the call"))?;
            rows[i].notes.push(n.into_note());
        }
        Ok(rows)
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct SearchArgs {
    query: Vec<f32>,
    options: SemanticOptions,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct NearestArgs {
    points: Vec<Vec<f32>>,
    options: NearestOptions,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PageArgs {
    offset: u32,
    limit: u32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TextIn {
    line_id: u64,
    text: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TextsArgs {
    texts: Vec<TextIn>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct VectorArgs {
    vector: Vec<f32>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct OnArgs {
    on: bool,
}

/// A k-NN search: the query and [`crate::knn::SearchRequest`]'s fields, with its defaults.
#[derive(Deserialize)]
#[serde(default)]
struct KnnArgs {
    query: Vec<f32>,
    k: usize,
    fields: Vec<usize>,
    groups: Option<Vec<i64>>,
    exact_limit: usize,
    exact_share: usize,
}

impl Default for KnnArgs {
    fn default() -> Self {
        KnnArgs {
            query: Vec::new(),
            k: 150,
            fields: Vec::new(),
            groups: None,
            exact_limit: 100_000,
            exact_share: 8,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct QueryArgs {
    query: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TextListArgs {
    texts: Vec<String>,
    as_passage: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DirArgs {
    dir: String,
    opened_generation: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct InstallArgs {
    set_dir: String,
    segment: String,
    manifest: String,
    published_sha256: Option<String>,
    model_json: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CompactArgs {
    set_dir: String,
    policy: seforim_vectors::install::compact::CompactionPolicy,
    /// a live_keys handle
    live: u64,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ArtifactArgs {
    set_dir: String,
    model_json: String,
    graph_path: String,
    dims: usize,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct MovedArgs {
    query: Vec<f32>,
    relevant: Vec<Vec<f32>>,
    irrelevant: Vec<Vec<f32>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct OxvArgs {
    path: String,
    manifest: Option<String>,
    src: String,
    dst: String,
}

/// Every op: `{"op": name, "args": {...}}` (adjacently tagged: `op` first, then `args` decoded
/// straight into its type).
#[derive(Deserialize)]
#[cfg_attr(not(feature = "otzaria"), allow(dead_code))]
#[serde(tag = "op", content = "args", rename_all = "snake_case")]
enum Req {
    // vectors handle
    Info,
    Search(SearchArgs),
    Nearest(NearestArgs),
    AddRows(RowsArgs),
    LibraryChanged,
    // hybrid handle
    Page(PageArgs),
    Window(WindowArg),
    AddTexts(TextsArgs),
    SetVector(VectorArgs),
    SetLexicalCount(OnArgs),
    // knn handle (+ Info)
    Prefetch,
    Knn(KnnArgs),
    // query model handle
    Dims,
    Tokens(QueryArgs),
    TokensBatch(TextListArgs),
    TokenCounts(TextListArgs),
    // coverage handle
    #[cfg(feature = "otzaria")]
    AddBook(crate::semantic_aux::CoverageBook),
    AddBookRows(RowsArgs),
    CoveredBooks,
    Result,
    // stateless (handle 0)
    #[cfg(feature = "otzaria")]
    PassagePlan(crate::semantic_aux::PlanRequest),
    #[cfg(feature = "otzaria")]
    PassageMark(crate::semantic_aux::MarkRequest),
    #[cfg(feature = "otzaria")]
    PassageWindowTexts(crate::semantic_aux::WindowTextsRequest),
    VectorsDirInfo(DirArgs),
    VectorsVerify(DirArgs),
    VectorsRetirePrevious(DirArgs),
    VectorsBookLines(RowsArgs),
    VectorsInstall(InstallArgs),
    VectorsCompact(CompactArgs),
    ArtifactCheck(ArtifactArgs),
    MovedQuery(MovedArgs),
    OxvExpand(OxvArgs),
    OxvInfo(OxvArgs),
    OxvVerify(OxvArgs),
    QueryRuntimeInit(OxvArgs),
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct WindowArg {
    window: u32,
}

#[derive(Serialize)]
struct Empty {}

#[derive(Serialize)]
struct Count {
    count: u64,
}

#[derive(Serialize)]
struct Dims {
    dims: usize,
}

#[derive(Serialize)]
struct Moved {
    vector: Option<Vec<f32>>,
}

fn empty() -> Result<Vec<u8>, String> {
    en(&Empty {})
}

fn op_name(r: &Req) -> &'static str {
    match r {
        Req::Info => "info",
        Req::Search(_) => "search",
        Req::Nearest(_) => "nearest",
        Req::AddRows(_) => "add_rows",
        Req::LibraryChanged => "library_changed",
        Req::Page(_) => "page",
        Req::Window(_) => "window",
        Req::AddTexts(_) => "add_texts",
        Req::SetVector(_) => "set_vector",
        Req::SetLexicalCount(_) => "set_lexical_count",
        Req::Prefetch => "prefetch",
        Req::Knn(_) => "knn",
        Req::Dims => "dims",
        Req::Tokens(_) => "tokens",
        Req::TokensBatch(_) => "tokens_batch",
        Req::TokenCounts(_) => "token_counts",
        Req::AddBookRows(_) => "add_book_rows",
        Req::CoveredBooks => "covered_books",
        Req::Result => "result",
        _ => "this op",
    }
}

// ── call ────────────────────────────────────────────────────────────────

/// Runs an op on `h` (0 = the stateless ops); `cancel` = a cancel token handle (0 = none). The
/// reply goes to `*out` in the app's format (free with `se_free`).
///
/// # Safety
/// `req` valid for `req_len`; `out` writable.
#[no_mangle]
pub unsafe extern "C" fn se_sem_call(
    h: u64,
    req: *const u8,
    req_len: usize,
    cancel: u64,
    out: *mut SeBytes,
) -> i32 {
    clear(out);
    run(|| {
        if out.is_null() {
            return Err("null out".into());
        }
        let raw = bytes(req, req_len)?;
        let r: Req = if mp() {
            rmp_serde::from_slice(raw).map_err(|e| format!("request: {e}"))?
        } else {
            serde_json::from_slice(raw).map_err(|e| format!("request: {e}"))?
        };
        let cancel = cancel_of(cancel)?;
        let reply = if h == 0 {
            stateless(r, cancel.as_ref())?
        } else {
            let kind = handles::kind(h)?;
            match kind {
                KIND_SEM_VECTORS => vectors_op(&*obj::<VectorsObj>(h, kind)?, r, cancel.as_ref())?,
                KIND_SEM_HYBRID => {
                    hybrid_op(&mut *obj::<HybridSession>(h, kind)?, r, cancel.as_ref())?
                }
                KIND_SEM_KNN => knn_op(
                    &*obj::<seforim_vectors::lucene::LuceneVectorSet>(h, kind)?,
                    r,
                    cancel.as_ref(),
                )?,
                KIND_SEM_QUERY_MODEL => model_op(&*obj::<semantic_query::QueryModel>(h, kind)?, r)?,
                #[cfg(feature = "otzaria")]
                KIND_SEM_COVERAGE => coverage_op(
                    &mut *obj::<seforim_vectors::coverage::CoverageCounter>(h, kind)?,
                    r,
                )?,
                #[cfg(feature = "otzaria")]
                KIND_SEM_LIVE_KEYS => live_op(
                    &mut *obj::<seforim_vectors::coverage::HostLiveKeys>(h, kind)?,
                    r,
                )?,
                other => return Err(format!("handle {h} is a {other}, not a semantic handle")),
            }
        };
        put(out, reply)
    })
}

fn unknown(r: &Req, on: &str) -> String {
    format!("op `{}` is not an op of {on}", op_name(r))
}

unsafe fn vectors_op(
    v: &VectorsObj,
    r: Req,
    cancel: Option<&CancelToken>,
) -> Result<Vec<u8>, String> {
    let index = &*(v.index as *const LineIndex);
    match r {
        Req::Info => en(&index.vector_info().map_err(err)?),
        Req::Search(a) => en(&index
            .semantic_search(&a.query, &a.options, cancel)
            .map_err(err)?),
        Req::Nearest(a) => {
            let dims = a.points.first().map_or(0, Vec::len);
            if dims == 0 || a.points.iter().any(|p| p.len() != dims) {
                return Err("points: one dims for all, not 0".into());
            }
            en(&index
                .semantic_nearest(&a.points, &a.options, cancel)
                .map_err(err)?)
        }
        Req::AddRows(a) => {
            index.add_semantic_rows(a.host_rows()?).map_err(err)?;
            empty()
        }
        Req::LibraryChanged => {
            index.semantic_library_changed();
            empty()
        }
        r => Err(unknown(&r, "a vectors handle")),
    }
}

fn hybrid_op(
    s: &mut HybridSession,
    r: Req,
    cancel: Option<&CancelToken>,
) -> Result<Vec<u8>, String> {
    match r {
        Req::Page(a) => match s
            .page(a.offset, if a.limit == 0 { 20 } else { a.limit }, cancel)
            .map_err(err)?
        {
            HybridStep::Page(p) => en(&p),
            HybridStep::NeedTexts(ids) => en(&NeedTexts { need_texts: ids }),
            HybridStep::NeedRows(ids) => en(&NeedRows { need_rows: ids }),
        },
        Req::Window(a) => match s.window(a.window, cancel).map_err(err)? {
            HybridWindowStep::Window(w) => en(&w),
            HybridWindowStep::NeedTexts(ids) => en(&NeedTexts { need_texts: ids }),
            HybridWindowStep::NeedRows(ids) => en(&NeedRows { need_rows: ids }),
        },
        Req::AddTexts(a) => {
            s.add_texts(a.texts.into_iter().map(|t| (t.line_id, t.text)));
            empty()
        }
        Req::AddRows(a) => {
            s.add_rows(a.host_rows()?).map_err(err)?;
            empty()
        }
        Req::SetVector(a) => {
            s.set_vector(&a.vector).map_err(err)?;
            empty()
        }
        Req::SetLexicalCount(a) => {
            s.set_lexical_count(a.on);
            empty()
        }
        r => Err(unknown(&r, "a hybrid handle")),
    }
}

fn knn_op(
    set: &seforim_vectors::lucene::LuceneVectorSet,
    r: Req,
    cancel: Option<&CancelToken>,
) -> Result<Vec<u8>, String> {
    match r {
        Req::Info => en(&set.info()),
        Req::Prefetch => {
            let flag = cancel.map(|t| t.flag());
            en(&Count {
                count: set.prefetch(flag.as_deref()),
            })
        }
        Req::Knn(a) => {
            let q = seforim_vectors::lucene::quantize_int8(&a.query);
            let k = crate::knn::SearchRequest {
                k: a.k,
                fields: a.fields,
                groups: a.groups,
                exact_limit: a.exact_limit,
                exact_share: a.exact_share,
            };
            en(&crate::knn::knn_search_of(set, &q, k)?)
        }
        r => Err(unknown(&r, "a knn handle")),
    }
}

fn role(as_passage: bool) -> semantic_query::Role {
    if as_passage {
        semantic_query::Role::Passage
    } else {
        semantic_query::Role::Query
    }
}

fn model_op(m: &semantic_query::QueryModel, r: Req) -> Result<Vec<u8>, String> {
    match r {
        Req::Dims => en(&Dims {
            dims: m.dimension(),
        }),
        Req::Tokens(a) => en(&m.query_tokens(&a.query).map_err(err)?),
        Req::TokensBatch(a) => {
            let refs: Vec<&str> = a.texts.iter().map(String::as_str).collect();
            en(&m.tokens_batch(&refs, role(a.as_passage)).map_err(err)?)
        }
        Req::TokenCounts(a) => {
            let refs: Vec<&str> = a.texts.iter().map(String::as_str).collect();
            en(&m.query_token_counts(&refs).map_err(err)?)
        }
        r => Err(unknown(&r, "a query_model handle")),
    }
}

#[cfg(feature = "otzaria")]
fn coverage_op(
    c: &mut seforim_vectors::coverage::CoverageCounter,
    r: Req,
) -> Result<Vec<u8>, String> {
    match r {
        Req::AddBook(b) => {
            crate::semantic_aux::coverage_add_book_of(c, &b)?;
            empty()
        }
        Req::AddBookRows(a) => {
            let (rows, notes, name) = a.book_notes();
            let raw: Vec<&[u8]> = rows.iter().map(|r| r.content.0.as_slice()).collect();
            c.add_book_rows(name.as_deref(), &raw, &notes);
            empty()
        }
        Req::CoveredBooks => en(&c.covered_books()),
        Req::Result => en(&c.result()),
        r => Err(unknown(&r, "a coverage handle")),
    }
}

#[cfg(feature = "otzaria")]
fn live_op(l: &mut seforim_vectors::coverage::HostLiveKeys, r: Req) -> Result<Vec<u8>, String> {
    match r {
        Req::AddBookRows(a) => {
            let (rows, notes, name) = a.book_notes();
            let name = name.ok_or("`name` is required")?;
            let raw: Vec<&[u8]> = rows.iter().map(|r| r.content.0.as_slice()).collect();
            l.add_book_rows(&name, &raw, &notes);
            empty()
        }
        r => Err(unknown(&r, "a live_keys handle")),
    }
}

unsafe fn stateless(r: Req, cancel: Option<&CancelToken>) -> Result<Vec<u8>, String> {
    use std::path::Path;
    let flag = cancel.map(|t| t.flag());
    let flag = flag.as_deref();
    match r {
        #[cfg(feature = "otzaria")]
        Req::PassagePlan(a) => crate::semantic_aux::passage_plan_with(&a, |p| en(p))?,
        #[cfg(feature = "otzaria")]
        Req::PassageMark(a) => en(&crate::semantic_aux::passage_mark_of(&a)),
        #[cfg(feature = "otzaria")]
        Req::PassageWindowTexts(a) => en(&crate::semantic_aux::window_texts_of(&a)?),
        #[cfg(feature = "otzaria")]
        Req::VectorsBookLines(a) => {
            let (rows, notes, _) = a.book_notes();
            let raw: Vec<&[u8]> = rows.iter().map(|r| r.content.0.as_slice()).collect();
            en(&crate::semantic_aux::book_lines_of(&raw, &notes))
        }
        Req::VectorsDirInfo(a) => {
            en(&seforim_vectors::coverage::dir_info(Path::new(&a.dir)).map_err(install_err)?)
        }
        Req::VectorsVerify(a) => en(&seforim_vectors::install::scrub::scrub(
            Path::new(&a.dir),
            flag,
        )
        .map_err(install_err)?),
        Req::VectorsRetirePrevious(a) => {
            use seforim_vectors::install::retire;
            let r = match a.opened_generation {
                Some(g) => retire::retire_previous_for_open_generation(Path::new(&a.dir), g, flag),
                None => retire::retire_previous(Path::new(&a.dir), flag),
            }
            .map_err(install_err)?;
            en(&r)
        }
        Req::VectorsInstall(a) => {
            let opts = seforim_vectors::install::InstallOptions {
                published_sha256: a.published_sha256.as_deref().filter(|s| !s.is_empty()),
                expected_model_json: a.model_json.as_deref().filter(|s| !s.is_empty()),
                cancel: flag,
            };
            en(&seforim_vectors::install::install_with(
                Path::new(&a.set_dir),
                Path::new(&a.segment),
                &a.manifest,
                &opts,
            )
            .map_err(install_err)?)
        }
        Req::VectorsCompact(a) => {
            use seforim_vectors::install::compact;
            let live = if a.live == 0 {
                None
            } else {
                Some(obj::<seforim_vectors::coverage::HostLiveKeys>(
                    a.live,
                    KIND_SEM_LIVE_KEYS,
                )?)
            };
            let r = compact::compact(
                Path::new(&a.set_dir),
                &a.policy,
                live.as_deref().map(|l| l as &dyn compact::LiveKeySource),
                flag,
            )
            .map_err(install_err)?;
            en(&r)
        }
        Req::ArtifactCheck(a) => {
            let set = seforim_vectors::set::SegmentSet::open(Path::new(&a.set_dir))
                .map_err(install_err)?;
            seforim_vectors::model_package::check_artifact(
                &set,
                &a.model_json,
                Path::new(&a.graph_path),
                a.dims,
            )
            .map_err(install_err)?;
            empty()
        }
        Req::MovedQuery(a) => {
            let dims = a.query.len();
            if dims == 0
                || a.relevant
                    .iter()
                    .chain(&a.irrelevant)
                    .any(|v| v.len() != dims)
            {
                return Err("a query of 0 dims, or votes of other dims".into());
            }
            let rel: Vec<&[f32]> = a.relevant.iter().map(Vec::as_slice).collect();
            let irr: Vec<&[f32]> = a.irrelevant.iter().map(Vec::as_slice).collect();
            en(&Moved {
                vector: seforim_vectors::fusion::moved_query(&a.query, &rel, &irr),
            })
        }
        Req::OxvExpand(a) => en(&Count {
            count: seforim_vectors::oxv::expand_zst(Path::new(&a.src), Path::new(&a.dst))
                .map_err(err)? as u64,
        }),
        Req::OxvInfo(a) => en(&seforim_vectors::oxv::OxvFile::open(Path::new(&a.path))
            .map_err(err)?
            .info()),
        Req::OxvVerify(a) => en(&seforim_vectors::install::verify_segment_cancellable(
            Path::new(&a.path),
            a.manifest.as_deref().filter(|m| !m.is_empty()),
            flag,
        )
        .map_err(install_err)?),
        Req::QueryRuntimeInit(a) => {
            semantic_query::init_runtime(Path::new(&a.path)).map_err(err)?;
            empty()
        }
        r => Err(unknown(&r, "handle 0 (the stateless ops)")),
    }
}

// ── embed ───────────────────────────────────────────────────────────────

/// Embeds `texts` (an array of strings in the app's format) with a `query_model` handle, as
/// queries (`as_passage` 0) or stored passages (1). `*out`: u32 count, u32 dims, then
/// count x dims f32, all little-endian (free with `se_free`).
///
/// # Safety
/// `texts` valid for `len`; `out` writable.
#[no_mangle]
pub unsafe extern "C" fn se_sem_embed(
    h: u64,
    texts: *const u8,
    len: usize,
    as_passage: i32,
    out: *mut SeBytes,
) -> i32 {
    clear(out);
    run(|| {
        if out.is_null() {
            return Err("null out".into());
        }
        let role = match as_passage {
            0 => semantic_query::Role::Query,
            1 => semantic_query::Role::Passage,
            r => return Err(format!("role {r}: 0 = query, 1 = passage")),
        };
        let texts: Vec<String> = de(bytes(texts, len)?)?;
        let m = obj::<semantic_query::QueryModel>(h, KIND_SEM_QUERY_MODEL)?;
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        let dims = m.dimension();
        let vectors = m.embed_batch(&refs, role).map_err(err)?;
        let mut b = Vec::with_capacity(8 + vectors.len() * dims * 4);
        b.extend_from_slice(&(vectors.len() as u32).to_le_bytes());
        b.extend_from_slice(&(dims as u32).to_le_bytes());
        for (i, v) in vectors.iter().enumerate() {
            if v.len() != dims {
                return Err(format!(
                    "vector {i} has {} values, expected {dims}",
                    v.len()
                ));
            }
            for x in v {
                b.extend_from_slice(&x.to_le_bytes());
            }
        }
        put(out, b)
    })
}
