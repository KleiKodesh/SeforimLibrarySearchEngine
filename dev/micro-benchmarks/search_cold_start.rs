//! Cold start: the first searches after the index's files left the OS page
//! cache, without and with tantivy's `PageWarmer` (`LineIndex::open` warms).
//!
//! ```text
//! cargo run --release -p micro-benchmarks --example search_cold_start -- build <dir> <lines>
//! cargo run --release -p micro-benchmarks --example search_cold_start -- run <dir> cold
//! cargo run --release -p micro-benchmarks --example search_cold_start -- run <dir> warm
//! ```
//!
//! `build` writes a synthetic line index (random letter words, positions,
//! merged, FM sidecar). `run` first drops the index's files from the page
//! cache (unix `posix_fadvise(DONTNEED)`; run each mode in its own process),
//! then opens the bare tantivy index with no warmer (`cold`) or warms it with
//! `tantivy::warm_pages` first (`warm`), and times term lookups and walks.
//!
//! On Windows the whole file cache is dropped instead: the modified pages are
//! flushed and the standby list emptied (`NtSetSystemInformation`, as RAMMap's
//! "Empty Standby List"; needs an elevated process). `purge` does only that.

use std::path::Path;
use std::time::Instant;

use seforim_engine::{IndexOptions, LineDoc, LineIndex};
use tantivy::index::SegmentComponent;
use tantivy::query::{FuzzyTermQuery, Query, RegexQuery, TermQuery};
use tantivy::schema::IndexRecordOption;
use tantivy::{Index, Term};

/// A small deterministic generator (no dependency).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// A word of 2..=7 letters from the 27 code points U+05D0..U+05EA (final forms included).
fn word(rng: &mut Rng) -> String {
    let len = 2 + (rng.next() % 6) as usize;
    (0..len).map(|_| char::from_u32(0x05D0 + (rng.next() % 27) as u32).unwrap()).collect()
}

fn build(dir: &Path, lines: u64) {
    std::fs::create_dir_all(dir).unwrap();
    let index = LineIndex::create_sample(dir, IndexOptions { positions: true, keep_marks: false }).unwrap();
    let mut writer = index.writer(1_000_000_000, 4).unwrap();
    let mut rng = Rng(0x9E3779B97F4A7C15);
    // a Zipf-like vocabulary: most words from a small common set, the rest rare
    let common: Vec<String> = (0..20_000).map(|_| word(&mut rng)).collect();
    let t = Instant::now();
    for i in 0..lines {
        let text: Vec<String> = (0..12)
            .map(|_| if rng.next() % 3 == 0 { word(&mut rng) } else { common[(rng.next() % 20_000) as usize].clone() })
            .collect();
        let doc = LineDoc {
            line_id: i,
            position: i,
            book_id: i / 2000,
            text: text.join(" "),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        };
        writer.add(&doc).unwrap();
    }
    writer.commit(None).unwrap();
    writer.merge_all().unwrap();
    index.build_fm_sidecar().unwrap();
    println!("built {lines} lines in {}, {:.1} MB", ms(t), dir_size(dir) as f64 / 1e6);
}

fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir).unwrap().flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

fn ms(t: Instant) -> String {
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    if ms < 1000.0 {
        format!("{ms:.1} ms")
    } else {
        format!("{:.2} min", ms / 60_000.0)
    }
}

/// Drops every file of `dir` from the page cache (clean pages only).
fn evict(dir: &Path) {
    #[cfg(windows)]
    {
        let _ = dir;
        windows_purge::purge_standby_list();
    }
    // macOS has no posix_fadvise: the workflow runs `sudo purge` instead
    #[cfg(all(unix, not(target_os = "linux")))]
    let _ = dir;
    #[cfg(target_os = "linux")]
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        use std::os::unix::io::AsRawFd;
        if let Ok(file) = std::fs::File::open(entry.path()) {
            unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        }
    }
}

fn run(dir: &Path, warm: bool) {
    evict(dir);
    let t = Instant::now();
    let index = Index::open_in_dir(dir).unwrap();
    let reader = index.reader().unwrap();
    let searcher = reader.searcher();
    println!("open: {}", ms(t));
    if warm {
        let t = Instant::now();
        let bytes = tantivy::warm_pages(
            &searcher,
            &[SegmentComponent::Terms, SegmentComponent::FastFields, SegmentComponent::FieldNorms],
        );
        println!("warm_pages: {:.1} MB in {}", bytes as f64 / 1e6, ms(t));
    }
    let text = index.schema().get_field("text").unwrap();
    let mut rng = Rng(42);
    let queries: Vec<(&str, Box<dyn Query>)> = vec![
        ("term", Box::new(TermQuery::new(Term::from_field_text(text, &word(&mut rng)), IndexRecordOption::Basic))),
        ("term", Box::new(TermQuery::new(Term::from_field_text(text, &word(&mut rng)), IndexRecordOption::Basic))),
        ("regex .*x.*", Box::new(RegexQuery::from_pattern(&format!(".*{}.*", word(&mut rng)), text).unwrap())),
        ("fuzzy 1", Box::new(FuzzyTermQuery::new(Term::from_field_text(text, &word(&mut rng)), 1, true))),
    ];
    for (name, query) in queries {
        let t = Instant::now();
        let count = searcher.search(query.as_ref(), &tantivy::collector::Count).unwrap();
        println!("{name}: {count} hits, {}", ms(t));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("build") => build(Path::new(&args[1]), args[2].parse().unwrap()),
        Some("purge") => {
            #[cfg(windows)]
            windows_purge::purge_standby_list();
        }
        Some("run") => run(Path::new(&args[1]), args[2] == "warm"),
        _ => eprintln!("usage: build <dir> <lines> | run <dir> cold|warm | purge (windows)"),
    }
}

/// Windows: flush the modified page list and empty the standby list, so file
/// pages are read from disk again (RAMMap's "Empty Standby List").
#[cfg(windows)]
mod windows_purge {
    use std::ffi::c_void;

    #[repr(C)]
    struct Luid {
        low: u32,
        high: i32,
    }
    #[repr(C)]
    struct TokenPrivileges {
        count: u32,
        luid: Luid,
        attributes: u32,
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn LookupPrivilegeValueW(system: *const u16, name: *const u16, luid: *mut Luid) -> i32;
        fn AdjustTokenPrivileges(
            token: *mut c_void,
            disable_all: i32,
            new: *const TokenPrivileges,
            len: u32,
            old: *mut c_void,
            ret_len: *mut u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetLastError() -> u32;
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtSetSystemInformation(class: i32, info: *const c_void, len: u32) -> i32;
    }

    const TOKEN_ADJUST_PRIVILEGES: u32 = 0x20;
    const TOKEN_QUERY: u32 = 0x8;
    const SE_PRIVILEGE_ENABLED: u32 = 2;
    const SYSTEM_MEMORY_LIST_INFORMATION: i32 = 80;
    const MEMORY_FLUSH_MODIFIED_LIST: u32 = 3;
    const MEMORY_PURGE_STANDBY_LIST: u32 = 4;

    fn enable(privilege: &str) -> bool {
        let name: Vec<u16> = privilege.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let mut token = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let mut luid = Luid { low: 0, high: 0 };
            if LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid) == 0 {
                return false;
            }
            let tp = TokenPrivileges { count: 1, luid, attributes: SE_PRIVILEGE_ENABLED };
            AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut()) != 0
                && GetLastError() == 0
        }
    }

    pub fn purge_standby_list() {
        assert!(enable("SeProfileSingleProcessPrivilege"), "cannot enable SeProfileSingleProcessPrivilege (run elevated)");
        for (name, command) in [("flush modified", MEMORY_FLUSH_MODIFIED_LIST), ("purge standby", MEMORY_PURGE_STANDBY_LIST)] {
            let status = unsafe {
                NtSetSystemInformation(SYSTEM_MEMORY_LIST_INFORMATION, &command as *const u32 as *const c_void, 4)
            };
            assert!(status >= 0, "{name}: NTSTATUS {status:#x}");
        }
        eprintln!("file cache dropped (modified list flushed, standby list emptied)");
    }
}
