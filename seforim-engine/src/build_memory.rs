//! Memory of a FULL index build (the auto writer, [`crate::LineIndex::writer_auto`]):
//! two measures that keep the build's resident memory low without changing
//! what is written (memexp run 46315698852, Linux + Windows runners).
//!
//! - **Trimmed mappings.** tantivy reads index files through mmap. While a
//!   build merges as it goes, every input segment it reads stays resident in
//!   the process's working set until the mapping goes, so the merges' input
//!   added hundreds of MB to the build's peak. [`TrimDirectory`] is
//!   tantivy's own [`MmapDirectory`] (same cache, locks and watches) that
//!   records every mapping it hands out; while a full-build writer is open
//!   ([`BuildTrim`]) a thread drops those pages from the working set every
//!   500 ms (unix `MADV_DONTNEED`, Windows `VirtualUnlock` on an unlocked
//!   range). The pages stay in the OS file cache; a later read faults them
//!   back in at no disk cost. With no build open it does nothing, so
//!   searches read the files exactly as plain mmap.
//! - **Heap release.** The indexing arenas are freed at the last commit;
//!   [`release_heap`] hands that memory back to the OS before the final
//!   merge and before the FM sidecar (glibc `malloc_trim(0)`, Windows
//!   `HeapCompact` of the process heap), so the two peaks do not stack.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, Weak};

use tantivy::directory::error::{
    DeleteError, LockError, OpenDirectoryError, OpenReadError, OpenWriteError,
};
use tantivy::directory::{
    Directory, DirectoryLock, FileHandle, Lock, MmapDirectory, WatchCallback, WatchHandle, WritePtr,
};
use tantivy::HasLen;

/// The index directory for `dir`: [`MmapDirectory`] plus the mapping
/// registry the build trimmer reads.
pub fn open(dir: &Path) -> Result<Box<dyn Directory>, OpenDirectoryError> {
    Ok(Box::new(TrimDirectory {
        inner: MmapDirectory::open(dir)?,
    }))
}

/// [`MmapDirectory`] that records its mappings for the build trimmer.
#[derive(Clone, Debug)]
pub struct TrimDirectory {
    inner: MmapDirectory,
}

impl Directory for TrimDirectory {
    fn get_file_handle(&self, path: &Path) -> Result<Arc<dyn FileHandle>, OpenReadError> {
        let handle = self.inner.get_file_handle(path)?;
        let len = handle.len();
        if len > 0 {
            // the whole file as one slice of the mapping (no copy): its start
            // is the mapping's start, page aligned
            if let Ok(bytes) = handle.read_bytes(0..len) {
                register(&handle, bytes.as_slice().as_ptr() as usize, len);
            }
        }
        Ok(handle)
    }
    fn delete(&self, path: &Path) -> Result<(), DeleteError> {
        self.inner.delete(path)
    }
    fn exists(&self, path: &Path) -> Result<bool, OpenReadError> {
        self.inner.exists(path)
    }
    fn open_write(&self, path: &Path) -> Result<WritePtr, OpenWriteError> {
        self.inner.open_write(path)
    }
    fn atomic_read(&self, path: &Path) -> Result<Vec<u8>, OpenReadError> {
        self.inner.atomic_read(path)
    }
    fn atomic_write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.inner.atomic_write(path, data)
    }
    fn sync_directory(&self) -> io::Result<()> {
        self.inner.sync_directory()
    }
    fn acquire_lock(&self, lock: &Lock) -> Result<DirectoryLock, LockError> {
        self.inner.acquire_lock(lock)
    }
    fn watch(&self, watch_callback: WatchCallback) -> tantivy::Result<WatchHandle> {
        self.inner.watch(watch_callback)
    }
}

/// A mapping by its start address: the handle that keeps it mapped (weak:
/// the registry never keeps a file mapped, so merged-away files can go) and
/// its length.
type Maps = HashMap<usize, (Weak<dyn FileHandle>, usize)>;

static MAPS: Mutex<Option<Maps>> = Mutex::new(None);
/// Full-build writers open now ([`BuildTrim`]).
static BUILDS: AtomicUsize = AtomicUsize::new(0);
static TRIMMER: Once = Once::new();

fn register(handle: &Arc<dyn FileHandle>, start: usize, len: usize) {
    let mut maps = MAPS.lock().unwrap_or_else(|e| e.into_inner());
    let maps = maps.get_or_insert_with(HashMap::new);
    // a search-only process never trims: keep the registry small
    if maps.len() >= 4096 {
        maps.retain(|_, (w, _)| w.strong_count() > 0);
    }
    maps.insert(start, (Arc::downgrade(handle), len));
}

/// Held by a full-build writer: while any is alive, the trimmer drops the
/// index mappings' pages from the working set every 500 ms.
pub struct BuildTrim(());

impl BuildTrim {
    pub fn start() -> BuildTrim {
        BUILDS.fetch_add(1, Ordering::SeqCst);
        TRIMMER.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("index build trimmer".into())
                .spawn(|| loop {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    if BUILDS.load(Ordering::SeqCst) == 0 {
                        continue;
                    }
                    // upgraded handles keep their mappings alive while we advise them
                    let live: Vec<(Arc<dyn FileHandle>, usize, usize)> = {
                        let mut maps = MAPS.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(maps) = maps.as_mut() else { continue };
                        maps.retain(|_, (w, _)| w.strong_count() > 0);
                        maps.iter()
                            .filter_map(|(&start, (w, len))| Some((w.upgrade()?, start, *len)))
                            .collect()
                    };
                    for (_handle, start, len) in &live {
                        drop_resident(*start, *len);
                    }
                });
        });
        BuildTrim(())
    }
}

impl Drop for BuildTrim {
    fn drop(&mut self) {
        BUILDS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(unix)]
fn drop_resident(start: usize, len: usize) {
    // SAFETY: a live read-only file mapping (its handle is held by the
    // caller): dropped pages are read back from the file on the next access.
    unsafe {
        libc::madvise(start as *mut libc::c_void, len, libc::MADV_DONTNEED);
    }
}

#[cfg(windows)]
fn drop_resident(start: usize, len: usize) {
    // VirtualUnlock on pages that are not locked removes them from the
    // working set (they stay in the standby list / file cache)
    unsafe {
        winapi::um::memoryapi::VirtualUnlock(start as *mut _, len);
    }
}

#[cfg(not(any(unix, windows)))]
fn drop_resident(_start: usize, _len: usize) {}

/// Hands freed heap memory back to the OS (glibc `malloc_trim(0)` on Linux,
/// `HeapCompact` of the process heap on Windows; elsewhere nothing).
pub fn release_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
    #[cfg(windows)]
    unsafe {
        winapi::um::heapapi::HeapCompact(winapi::um::heapapi::GetProcessHeap(), 0);
    }
}
