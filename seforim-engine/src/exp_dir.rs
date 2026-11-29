//! BUILD EXPERIMENTS ONLY (`SEFORIM_EXP_READ_MODE`, see [`crate::experiments`]):
//! how the index files are READ while an index is built and merged, to
//! measure what the mmapped input segments add to the process's resident
//! memory. Without the variable [`open`] is exactly `MmapDirectory::open`.
//!
//! - `seq` (unix only): tantivy's own `MmapDirectory::open_with_madvice`
//!   with `MADV_SEQUENTIAL` on every mapping.
//! - `trim`: files are mapped as usual, and a background thread drops the
//!   mapped pages from the process's working set every 500 ms
//!   (unix `MADV_DONTNEED`, Windows `VirtualUnlock` on an unlocked range).
//!   The pages stay in the OS file cache; a later read faults them back in.
//! - `buffered`: no mapping at all; every read is a positional file read
//!   into a heap buffer (FtsLib style). Whole-file reads (term dictionary,
//!   fast fields) then sit on the heap instead of in mapped pages.

use std::fmt;
use std::fs::File;
use std::io;
use std::ops::{Deref, Range};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once, Weak};

use memmap2::Mmap;
use tantivy::directory::error::{
    DeleteError, LockError, OpenDirectoryError, OpenReadError, OpenWriteError,
};
use tantivy::directory::{
    Directory, DirectoryLock, FileHandle, Lock, MmapDirectory, OwnedBytes, WatchCallback,
    WatchHandle, WritePtr,
};
use tantivy::HasLen;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReadMode {
    Seq,
    Trim,
    Buffered,
}

/// The index directory for `dir`: `MmapDirectory::open` unless a read-mode
/// experiment is set.
pub fn open(dir: &Path) -> Result<Box<dyn Directory>, OpenDirectoryError> {
    match crate::experiments::read_mode() {
        None => Ok(Box::new(MmapDirectory::open(dir)?)),
        #[cfg(unix)]
        Some(ReadMode::Seq) => Ok(Box::new(MmapDirectory::open_with_madvice(
            dir,
            tantivy::directory::Advice::Sequential,
        )?)),
        #[cfg(not(unix))]
        Some(ReadMode::Seq) => Ok(Box::new(MmapDirectory::open(dir)?)),
        Some(mode) => Ok(Box::new(ExpDirectory {
            inner: MmapDirectory::open(dir)?,
            root: dir.to_path_buf(),
            mode,
        })),
    }
}

#[derive(Clone)]
struct ExpDirectory {
    inner: MmapDirectory,
    root: PathBuf,
    mode: ReadMode,
}

impl fmt::Debug for ExpDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExpDirectory({:?}, {:?})", self.root, self.mode)
    }
}

fn read_error(path: &Path, e: io::Error) -> OpenReadError {
    if e.kind() == io::ErrorKind::NotFound {
        OpenReadError::FileDoesNotExist(path.to_path_buf())
    } else {
        OpenReadError::wrap_io_error(e, path.to_path_buf())
    }
}

impl Directory for ExpDirectory {
    fn get_file_handle(&self, path: &Path) -> Result<Arc<dyn FileHandle>, OpenReadError> {
        let full = self.root.join(path);
        let file = File::open(&full).map_err(|e| read_error(path, e))?;
        let len = file.metadata().map_err(|e| read_error(path, e))?.len() as usize;
        if self.mode == ReadMode::Buffered || len == 0 {
            return Ok(Arc::new(PositionalFile { file, len }));
        }
        // SAFETY: tantivy's files are written once and never modified while
        // mapped (the same assumption as MmapDirectory).
        let map = Arc::new(unsafe { Mmap::map(&file) }.map_err(|e| read_error(path, e))?);
        register(&map);
        Ok(Arc::new(OwnedBytes::new(SharedMap(map))))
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

/// `buffered`: every read is a positional read into a new buffer.
#[derive(Debug)]
struct PositionalFile {
    file: File,
    len: usize,
}

impl HasLen for PositionalFile {
    fn len(&self) -> usize {
        self.len
    }
}

impl FileHandle for PositionalFile {
    fn read_bytes(&self, range: Range<usize>) -> io::Result<OwnedBytes> {
        let end = range.end.min(self.len);
        if range.start >= end {
            return Ok(OwnedBytes::empty());
        }
        let mut buf = vec![0u8; end - range.start];
        read_at(&self.file, &mut buf, range.start as u64)?;
        Ok(OwnedBytes::new(buf))
    }
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, offset)
}

#[cfg(windows)]
fn read_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    // seek_read is positional (does not share a cursor between threads)
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_read(buf, offset)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
        }
    }
    Ok(())
}

/// `trim`: a mapping shared by the file handle and the trimming thread.
struct SharedMap(Arc<Mmap>);

impl Deref for SharedMap {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

// SAFETY: the bytes live in the mapping, which does not move while the Arc lives.
unsafe impl stable_deref_trait::StableDeref for SharedMap {}

static MAPS: Mutex<Vec<Weak<Mmap>>> = Mutex::new(Vec::new());
static TRIMMER: Once = Once::new();

fn register(map: &Arc<Mmap>) {
    MAPS.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(map));
    TRIMMER.call_once(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let live: Vec<Arc<Mmap>> = {
                let mut maps = MAPS.lock().unwrap_or_else(|e| e.into_inner());
                maps.retain(|w| w.strong_count() > 0);
                maps.iter().filter_map(Weak::upgrade).collect()
            };
            for map in &live {
                drop_resident(map);
            }
        });
    });
}

#[cfg(unix)]
fn drop_resident(map: &Mmap) {
    // SAFETY: a read-only file mapping: dropped pages are read back from the file.
    let _ = unsafe { map.unchecked_advise(memmap2::UncheckedAdvice::DontNeed) };
}

#[cfg(windows)]
fn drop_resident(map: &Mmap) {
    // VirtualUnlock on pages that are not locked removes them from the working set
    unsafe {
        winapi::um::memoryapi::VirtualUnlock(map.as_ptr() as *mut _, map.len());
    }
}
