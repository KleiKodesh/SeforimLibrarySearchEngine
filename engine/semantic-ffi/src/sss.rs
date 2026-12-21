//! C ABI over SeforimSemanticSearch (the submodule `engine/SeforimSemanticSearch`, crate
//! `seforim-semantic`): every public capability of its host API as `se_sss_*`.
//! Built into this crate's opt-in library (not shipped); kept in this folder,
//! apart from the full-text C ABI. Requests and results are the API's own types in the wire
//! format (`se_set_wire_format`: JSON or MessagePack), as the rest of the ABI.
//!
//! Errors: the usual null / -1 with `se_last_error()`; `se_sss_last_error()` gives the same
//! error as `{"kind", "message", ...}` (kinds: invalid, not_found, engine, update, io,
//! network, rate_limited (+ `reset_at_unix`), insufficient_space (+ `needed`, `available`),
//! busy, onnx_runtime_unavailable, model_missing, cancelled; fulltext: the full-text side of a
//! combined search).

use std::cell::RefCell;
use std::ffi::{c_char, CString};
use std::path::PathBuf;
use std::ptr;
use std::time::{Duration, UNIX_EPOCH};

use seforim_semantic::{
    CancellationToken, CompactPolicy, Engine, Error, HighlightRequest, NearestRequest,
    OpenRequest, ReleaseSource, SearchRequest, SimilarRequest, Update, UpdateRequest,
};

use engine_ffi::{guard, in_value, in_value_or_default, out_value, str_arg};

thread_local! {
    static SSS_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

/// Runs `f` like engine-ffi's `guard`, keeping the API error's kind for `se_sss_last_error`.
pub(crate) fn sss_guard<T>(fallback: T, f: impl FnOnce() -> Result<T, Failure>) -> T {
    SSS_ERROR.with(|e| *e.borrow_mut() = None);
    let mut detail = None;
    let out = guard(fallback, || {
        f().map_err(|failure| {
            let message = failure.message();
            detail = Some(failure.json());
            message
        })
    });
    if let Some(json) = detail {
        SSS_ERROR.with(|e| *e.borrow_mut() = CString::new(json).ok());
    }
    out
}

/// A failure of a call: the API's error, or a bad argument at the boundary.
pub(crate) enum Failure {
    Api(Error),
    Arg(String),
    /// The full-text side of a combined search failed (kind `fulltext`).
    FullText(String),
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Failure::Api(e)
    }
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Failure::Arg(e)
    }
}

impl From<&str> for Failure {
    fn from(e: &str) -> Self {
        Failure::Arg(e.to_owned())
    }
}

impl Failure {
    fn message(&self) -> String {
        match self {
            Failure::Api(e) => e.to_string(),
            Failure::Arg(m) | Failure::FullText(m) => m.clone(),
        }
    }

    fn json(&self) -> String {
        let message = self.message();
        let kind = if matches!(self, Failure::FullText(_)) { "fulltext" } else { "invalid" };
        let mut v = serde_json::json!({ "kind": kind, "message": message });
        if let Failure::Api(e) = self {
            v["kind"] = match e {
                Error::Invalid(_) => "invalid",
                Error::NotFound(_) => "not_found",
                Error::Engine(_) => "engine",
                Error::Update(_) => "update",
                Error::Io(_) => "io",
                Error::Network(_) => "network",
                Error::RateLimited { .. } => "rate_limited",
                Error::InsufficientSpace { .. } => "insufficient_space",
                Error::Busy(_) => "busy",
                Error::OnnxRuntimeUnavailable(_) => "onnx_runtime_unavailable",
                Error::ModelMissing(_) => "model_missing",
                Error::Cancelled => "cancelled",
            }
            .into();
            match e {
                Error::RateLimited { reset_at, .. } => {
                    v["reset_at_unix"] = reset_at
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .into();
                }
                Error::InsufficientSpace { needed, available } => {
                    v["needed"] = (*needed).into();
                    v["available"] = (*available).into();
                }
                _ => {}
            }
        }
        v.to_string()
    }
}

pub(crate) fn out<T: serde::Serialize + ?Sized>(v: &T) -> Result<*mut c_char, Failure> {
    out_value(v).map_err(Failure::Arg)
}

unsafe fn path_arg(p: *const u8, len: usize) -> Result<PathBuf, Failure> {
    Ok(PathBuf::from(str_arg(p, len)?))
}

/// `cancel` may be null (the call cannot be cancelled).
pub(crate) unsafe fn token(cancel: *const CancellationToken) -> CancellationToken {
    cancel.as_ref().cloned().unwrap_or_default()
}

pub(crate) unsafe fn engine<'a>(e: *const Engine) -> Result<&'a Engine, Failure> {
    e.as_ref().ok_or_else(|| "null engine".into())
}

/// The last `se_sss_*` error as JSON (`{"kind", "message", ...}`), or null when the last
/// `se_sss_*` call on this thread did not fail. Owned by the thread: do not free.
#[no_mangle]
pub extern "C" fn se_sss_last_error() -> *const c_char {
    SSS_ERROR.with(|e| e.borrow().as_ref().map_or(ptr::null(), |s| s.as_ptr()))
}

// ── Cancellation ────────────────────────────────────────────────────────

/// A cancellation token for the calls that take one. Free with `se_sss_cancel_free`.
#[no_mangle]
pub extern "C" fn se_sss_cancel_new() -> *mut CancellationToken {
    Box::into_raw(Box::new(CancellationToken::new()))
}

/// Cancels from any thread; a running call stops with kind `cancelled`.
///
/// # Safety
/// `cancel` from `se_sss_cancel_new`, live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_cancel(cancel: *const CancellationToken) {
    if let Some(c) = cancel.as_ref() {
        c.cancel();
    }
}

/// # Safety
/// `cancel` from `se_sss_cancel_new`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_sss_cancel_free(cancel: *mut CancellationToken) {
    if !cancel.is_null() {
        drop(Box::from_raw(cancel));
    }
}

// ── Opening ─────────────────────────────────────────────────────────────

/// Opens an installed set: `{"vectors_dir", "onnx_runtime"?, "scan_threads"?}`. Null on error.
///
/// # Safety
/// `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_open(request: *const u8, request_len: usize) -> *mut Engine {
    sss_guard(ptr::null_mut(), || {
        let r: OpenRequest = in_value(request, request_len)?;
        let engine = Engine::open(r)?;
        Ok(Box::into_raw(Box::new(engine)))
    })
}

/// # Safety
/// `engine` from `se_sss_open`, no call running on it, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_sss_close(engine: *mut Engine) {
    if !engine.is_null() {
        drop(Box::from_raw(engine));
    }
}

/// What `vectors_dir` holds without opening it (`VectorsInfo`), or `null` (the JSON value)
/// when nothing is installed. Null pointer on error.
///
/// # Safety
/// `dir` valid for `dir_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_vectors_info(dir: *const u8, dir_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&Engine::vectors_info(&path_arg(dir, dir_len)?)?))
}

/// Coverage of the installed set at `dir` against its key file (`Coverage`).
///
/// # Safety
/// `dir` valid for `dir_len`; `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_coverage(dir: *const u8, dir_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&Engine::coverage(&path_arg(dir, dir_len)?, &token(cancel))?))
}

/// The books the set at `dir` covers (`CoveredBooks`).
///
/// # Safety
/// `dir` valid for `dir_len`; `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_covered_books(dir: *const u8, dir_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&Engine::covered_books(&path_arg(dir, dir_len)?, &token(cancel))?))
}

/// A cheap stamp of what `se_sss_covered_books` would return (a string or `null`).
///
/// # Safety
/// `dir` valid for `dir_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_covered_books_stamp(dir: *const u8, dir_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&Engine::covered_books_stamp(&path_arg(dir, dir_len)?)?))
}

/// The span of window `window` of `text` in UTF-16 units (`{"start", "end"}`), or `null`.
///
/// # Safety
/// `text` valid for `text_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_window_span(text: *const u8, text_len: usize, window: u8) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let span = seforim_semantic::window_span(str_arg(text, text_len)?, window);
        out(&span.map(|r| serde_json::json!({ "start": r.start, "end": r.end })))
    })
}

// ── An open engine ──────────────────────────────────────────────────────

/// The library version the open set is for; -1 on error.
///
/// # Safety
/// `engine` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_library_version(engine_: *const Engine) -> i64 {
    sss_guard(-1, || Ok(engine(engine_)?.library_version()? as i64))
}

/// `Info` of the open set.
///
/// # Safety
/// `engine` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_info(engine_: *const Engine) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.info()?))
}

/// `ModelInfo` of the query model.
///
/// # Safety
/// `engine` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_model_info(engine_: *const Engine) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.model_info()))
}

/// Takes up a newer installed generation (`ReloadResult`).
///
/// # Safety
/// `engine` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_reload(engine_: *const Engine) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.reload()?))
}

/// Search by text: `SearchRequest` `{"query", "k", "offset", "books"?}` → `SearchResult`.
///
/// # Safety
/// `engine` live, `request` valid for `request_len`, `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_search(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: SearchRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.search(&r, &token(cancel))?)
    })
}

/// Lines like a line: `SimilarRequest` `{"book_id", "line_index", "k", "books"?}` → `SearchResult`.
///
/// # Safety
/// As `se_sss_search`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_similar(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: SimilarRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.similar(&r, &token(cancel))?)
    })
}

/// Nearest lines to points (texts or vectors): `NearestRequest` → `NearestResponse`.
///
/// # Safety
/// As `se_sss_search`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_nearest(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: NearestRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.nearest(&r, &token(cancel))?)
    })
}

#[derive(serde::Deserialize)]
struct Texts {
    texts: Vec<String>,
    #[serde(default)]
    as_passage: bool,
}

/// Embeds texts: `{"texts": [...], "as_passage": false}` → `[[f32...]...]`.
///
/// # Safety
/// As `se_sss_search`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_embed(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: Texts = in_value(request, request_len)?;
        let texts: Vec<&str> = r.texts.iter().map(String::as_str).collect();
        out(&engine(engine_)?.embed(&texts, r.as_passage, &token(cancel))?)
    })
}

/// Each text's length as a query in model tokens: `{"texts": [...]}` → `QueryTokens`.
///
/// # Safety
/// `engine` live, `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_query_tokens(engine_: *const Engine, request: *const u8, request_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: Texts = in_value(request, request_len)?;
        let texts: Vec<&str> = r.texts.iter().map(String::as_str).collect();
        out(&engine(engine_)?.query_tokens(&texts)?)
    })
}

/// Highlights: `{"query", "texts": [...]}` → `[{"start", "end", "score"} | null, ...]`.
///
/// # Safety
/// As `se_sss_search`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_highlights(engine_: *const Engine, request: *const u8, request_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: HighlightRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.highlights(&r, &token(cancel))?)
    })
}

/// The highlights ready now (cached), and which are pending: `QuickHighlights`.
///
/// # Safety
/// `engine` live, `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_highlights_now(engine_: *const Engine, request: *const u8, request_len: usize) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let r: HighlightRequest = in_value(request, request_len)?;
        out(&engine(engine_)?.highlights_now(&r)?)
    })
}

/// Compacts the set when the policy says so: `CompactPolicy` (all optional) → `CompactResult`.
///
/// # Safety
/// `engine` live, `policy` valid for `policy_len` (empty = defaults), `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_compact(engine_: *const Engine, policy: *const u8, policy_len: usize, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || {
        let p: CompactPolicy = in_value_or_default(policy, policy_len)?;
        out(&engine(engine_)?.compact(&p, &token(cancel))?)
    })
}

/// Checks every byte of the set: `VerifyResult`.
///
/// # Safety
/// `engine` live, `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_verify(engine_: *const Engine, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.verify(&token(cancel))?))
}

/// Removes the generation before the open one: `RetireResult`.
///
/// # Safety
/// `engine` live, `cancel` null or live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_retire_previous(engine_: *const Engine, cancel: *const CancellationToken) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&engine(engine_)?.retire_previous(&token(cancel))?))
}

// ── Updates ─────────────────────────────────────────────────────────────

#[derive(serde::Deserialize)]
struct UpdateIn {
    vectors_dir: PathBuf,
    library_version: u32,
    #[serde(default)]
    library_tag: Option<String>,
    catalog_url: String,
    api_base: String,
    #[serde(default)]
    web_base: Option<String>,
    #[serde(default)]
    cached_releases: Option<String>,
    /// Waits before each retry of a cut download, in milliseconds; absent = the defaults.
    #[serde(default)]
    network_retry_delays_ms: Option<Vec<u64>>,
    /// Retry while another install holds the set, after this many ms; absent = the
    /// default; negative = fail with kind `busy` instead.
    #[serde(default)]
    busy_retry_delay_ms: Option<i64>,
}

/// Starts an update check on its own thread (`Engine::check_for_updates`):
/// `{"vectors_dir", "library_version", "library_tag"?, "catalog_url", "api_base",
/// "web_base"?, "cached_releases"?, "network_retry_delays_ms"?, "busy_retry_delay_ms"?}`.
/// Poll `se_sss_update_progress`, `se_sss_update_cancel`, then `se_sss_update_wait`; free
/// with `se_sss_update_free` (cancels and waits). Null on error.
///
/// # Safety
/// `request` valid for `request_len`.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_start(request: *const u8, request_len: usize) -> *mut Update {
    sss_guard(ptr::null_mut(), || {
        let r: UpdateIn = in_value(request, request_len)?;
        let mut u = UpdateRequest::new(
            r.vectors_dir,
            r.library_version,
            r.catalog_url,
            ReleaseSource { api_base: r.api_base, web_base: r.web_base, cached_releases: r.cached_releases },
        );
        u.library_tag = r.library_tag;
        if let Some(d) = r.network_retry_delays_ms {
            u.network_retry_delays = d.into_iter().map(Duration::from_millis).collect();
        }
        match r.busy_retry_delay_ms {
            Some(ms) if ms < 0 => u.busy_retry_delay = None,
            Some(ms) => u.busy_retry_delay = Some(Duration::from_millis(ms as u64)),
            None => {}
        }
        Ok(Box::into_raw(Box::new(Engine::check_for_updates(u))))
    })
}

/// The check's `Progress` now.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_progress(update: *const Update) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&update.as_ref().ok_or("null update")?.progress()))
}

/// Asks the check to stop.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_cancel(update: *const Update) {
    if let Some(u) = update.as_ref() {
        u.cancel();
    }
}

/// Blocks until the check ends: its `UpdateOutcome` (once), or null with the error.
///
/// # Safety
/// `update` live.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_wait(update: *const Update) -> *mut c_char {
    sss_guard(ptr::null_mut(), || out(&update.as_ref().ok_or("null update")?.wait()?))
}

/// Cancels the check if it runs, waits, frees.
///
/// # Safety
/// `update` from `se_sss_update_start`, not freed twice.
#[no_mangle]
pub unsafe extern "C" fn se_sss_update_free(update: *mut Update) {
    if !update.is_null() {
        drop(Box::from_raw(update));
    }
}

