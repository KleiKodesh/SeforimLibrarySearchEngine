//! Prototype measurement (docs/SEMANTIC-HASH-PLAN.md), not the production
//! feature: Otzaria's exact scan over a `.oxv` base versus a compact file of
//! 256-bit sign hashes in IVF clusters scored asymmetrically (float query,
//! 32 per-byte lookup tables). Run on CI only (.github/workflows/hasheval.yml).
//!
//! `hash_eval build  --oxv F --queries Q --meta M --out DIR`
//!   exact scan per query (top 100, warm, Otzaria's thread default; the first
//!   20 queries also on one thread), the whole `.oxv` read unbuffered (cold
//!   read), then the hashes (sign of each dimension of `OxvFile::vector`, the
//!   decoded space the query is in), binary k-means and `DIR/compact.shx`.
//! `hash_eval search --queries Q --meta M --out DIR [--oxv F]` (F: slot labels)
//!   the compact searches (nprobe sweep, warm via mmap, cold via unbuffered
//!   reads of the probed clusters only) and the tables.
//!
//! Queries file (written by dart/otzaria_demo/bin/embed_queries.dart):
//! "HQV1", u32 count, u32 dims, then per query u64 line id, u8 kind (0 short,
//! 1 full), 3 pad bytes, f32 x dims. Meta: CSV line_id,book_id,line_index.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use memmap2::Mmap;
use rayon::prelude::*;
use seforim_vectors::oxv::OxvFile;
use seforim_vectors::scan::{default_scan_threads, ScanPenalties, ScanRequest};
use seforim_vectors::set::SegmentSet;

const DIMS: usize = 256;
const HB: usize = DIMS / 8; // hash bytes
const TOP: usize = 100;
const K: usize = 4096;
const SAMPLE: usize = 200_000;
const ITERS: usize = 10;
const SEED: u64 = 0x5EED_2026_1208;
const ALIGN: usize = 4096;
const NPROBES: [usize; 6] = [16, 32, 64, 128, 256, 4096];
/// Queries timed on one thread / read cold for the exhaustive probe (slow).
const SUBSET: usize = 20;
/// Rerank: compact candidates per query rescored with the full decoded vector (dot, as the
/// exact scan's float path), for these nprobe values and candidate depths.
const RERANK_NPROBES: [usize; 3] = [64, 128, 256];
const RERANK_DEPTHS: [usize; 2] = [500, 1000];

type R<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Query {
    line: u64,
    kind: u8,
    v: Vec<f32>,
}

fn main() -> R<()> {
    let args: Vec<String> = std::env::args().collect();
    let opt = |name: &str| -> Option<String> { args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned()) };
    let need = |name: &str| opt(name).ok_or_else(|| format!("missing {name}"));
    let queries = read_queries(Path::new(&need("--queries")?))?;
    let meta = read_meta(Path::new(&need("--meta")?))?;
    let out = PathBuf::from(need("--out")?);
    std::fs::create_dir_all(&out)?;
    match args.get(1).map(String::as_str) {
        Some("build") => build(Path::new(&need("--oxv")?), &queries, &meta, &out)?,
        Some("search") => search(&queries, &meta, &out, opt("--oxv").as_deref().map(Path::new))?,
        _ => return Err("usage: hash_eval build|search ...".into()),
    }
    println!("peak working set: {} MB", peak_ws() / 1_048_576);
    Ok(())
}

// ---------------------------------------------------------------- inputs

fn read_queries(path: &Path) -> R<Vec<Query>> {
    let b = std::fs::read(path)?;
    if &b[..4] != b"HQV1" {
        return Err("queries: bad magic".into());
    }
    let n = u32::from_le_bytes(b[4..8].try_into()?) as usize;
    let dims = u32::from_le_bytes(b[8..12].try_into()?) as usize;
    if dims != DIMS {
        return Err(format!("queries have {dims} dims, expected {DIMS}").into());
    }
    let rec = 12 + 4 * dims;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let r = &b[12 + i * rec..12 + (i + 1) * rec];
        let v: Vec<f32> = r[12..].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        let v = seforim_vectors::normalized(&v)?;
        out.push(Query { line: u64::from_le_bytes(r[..8].try_into()?), kind: r[8], v });
    }
    Ok(out)
}

/// line id -> (book name "id:<book>", line index)
fn read_meta(path: &Path) -> R<HashMap<u64, (String, u32)>> {
    let mut m = HashMap::new();
    for l in std::fs::read_to_string(path)?.lines() {
        let f: Vec<&str> = l.trim().split(',').collect();
        if f.len() == 3 {
            if let (Ok(id), Ok(book), Ok(ix)) = (f[0].parse::<u64>(), f[1].parse::<u64>(), f[2].parse::<u32>()) {
                m.insert(id, (format!("id:{book}"), ix));
            }
        }
    }
    Ok(m)
}

// ---------------------------------------------------------------- helpers

fn fmt_ms(ms: f64) -> String {
    if ms < 1000.0 {
        format!("{ms:.1} ms")
    } else {
        format!("{:.2} min", ms / 60000.0)
    }
}

fn mean(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

fn p95(v: &[f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s[((0.95 * s.len() as f64).ceil() as usize).clamp(1, s.len()) - 1]
}

fn ms_since(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

#[cfg(windows)]
fn peak_ws() -> u64 {
    #[repr(C)]
    struct Pmc {
        cb: u32,
        faults: u32,
        peak_ws: usize,
        ws: usize,
        a: usize,
        b: usize,
        c: usize,
        d: usize,
        e: usize,
        f: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(p: isize, c: *mut Pmc, cb: u32) -> i32;
    }
    let mut c: Pmc = unsafe { std::mem::zeroed() };
    c.cb = std::mem::size_of::<Pmc>() as u32;
    // SAFETY: a plain Win32 call on this process with a correctly sized struct.
    unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
    }
    c.peak_ws as u64
}

#[cfg(not(windows))]
fn peak_ws() -> u64 {
    0
}

/// A file opened with FILE_FLAG_NO_BUFFERING: reads bypass the OS cache.
fn open_unbuffered(path: &Path) -> R<File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.custom_flags(0x2000_0000);
    }
    Ok(o.open(path)?)
}

#[cfg(windows)]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    // ONE call: an unbuffered handle needs an aligned offset, length and buffer, and a
    // short read at end of file must not be followed by a read at an unaligned offset
    use std::os::windows::fs::FileExt;
    f.seek_read(buf, off)
}

#[cfg(not(windows))]
fn read_at(f: &File, buf: &mut [u8], off: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    f.read_at(buf, off)
}

/// A sector-aligned buffer.
struct Aligned {
    v: Vec<u8>,
    off: usize,
    len: usize,
}

impl Aligned {
    fn new(len: usize) -> Aligned {
        let v = vec![0u8; len + ALIGN];
        let off = (ALIGN - v.as_ptr() as usize % ALIGN) % ALIGN;
        Aligned { v, off, len }
    }
    fn buf(&mut self) -> &mut [u8] {
        &mut self.v[self.off..self.off + self.len]
    }
}

fn align_up(x: usize) -> usize {
    x.div_ceil(ALIGN) * ALIGN
}

// ---------------------------------------------------------------- hashes + scoring

fn sign_hash(v: &[f32]) -> [u64; 4] {
    let mut w = [0u64; 4];
    for (d, x) in v.iter().enumerate() {
        if *x > 0.0 {
            w[d / 64] |= 1 << (d % 64);
        }
    }
    w
}

fn hash_bytes(w: &[u64; 4]) -> [u8; HB] {
    let mut b = [0u8; HB];
    for (i, x) in w.iter().enumerate() {
        b[i * 8..i * 8 + 8].copy_from_slice(&x.to_le_bytes());
    }
    b
}

#[inline]
fn hamming(a: &[u64; 4], b: &[u64; 4]) -> u32 {
    (a[0] ^ b[0]).count_ones() + (a[1] ^ b[1]).count_ones() + (a[2] ^ b[2]).count_ones() + (a[3] ^ b[3]).count_ones()
}

fn nearest(h: &[u64; 4], cents: &[[u64; 4]]) -> u16 {
    let mut best = (u32::MAX, 0usize);
    for (i, c) in cents.iter().enumerate() {
        let d = hamming(h, c);
        if d < best.0 {
            best = (d, i);
        }
    }
    best.1 as u16
}

type Lut = Vec<[f32; 256]>;

/// lut[j][b] = sum over the 8 bits i of b: +q[8j+i] when set, -q[8j+i] otherwise.
fn lut(q: &[f32]) -> Lut {
    (0..HB)
        .map(|j| {
            let mut t = [0f32; 256];
            for (b, v) in t.iter_mut().enumerate() {
                let mut s = 0f32;
                for i in 0..8 {
                    let x = q[8 * j + i];
                    s += if (b >> i) & 1 == 1 { x } else { -x };
                }
                *v = s;
            }
            t
        })
        .collect()
}

#[inline]
fn score(lut: &Lut, h: &[u8]) -> f32 {
    let mut s = 0f32;
    for j in 0..HB {
        s += lut[j][h[j] as usize];
    }
    s
}

#[derive(Clone, Copy, PartialEq)]
struct Hit {
    score: f32,
    slot: u32,
}
impl Eq for Hit {}
impl Ord for Hit {
    /// Greater = worse (lower score, then higher slot): the heap's top is the worst kept.
    fn cmp(&self, o: &Self) -> Ordering {
        o.score.total_cmp(&self.score).then(self.slot.cmp(&o.slot))
    }
}
impl PartialOrd for Hit {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

struct Top {
    k: usize,
    heap: BinaryHeap<Hit>,
}

impl Top {
    fn new(k: usize) -> Top {
        Top { k, heap: BinaryHeap::with_capacity(k + 1) }
    }
    #[inline]
    fn push(&mut self, h: Hit) {
        if self.heap.len() < self.k {
            self.heap.push(h);
        } else if h < *self.heap.peek().unwrap() {
            self.heap.pop();
            self.heap.push(h);
        }
    }
    fn merge(mut self, o: Top) -> Top {
        for h in o.heap {
            self.push(h);
        }
        self
    }
    fn sorted(self) -> Vec<Hit> {
        self.heap.into_sorted_vec()
    }
}

// ---------------------------------------------------------------- build

fn build(oxv: &Path, queries: &[Query], meta: &HashMap<u64, (String, u32)>, out: &Path) -> R<()> {
    let threads = default_scan_threads();
    println!("== build: {} queries, scan threads {threads}, cores {}", queries.len(), std::thread::available_parallelism().map_or(1, |c| c.get()));

    // cold read of the whole .oxv, unbuffered
    let size = std::fs::metadata(oxv)?.len();
    let t = Instant::now();
    {
        let f = open_unbuffered(oxv)?;
        let mut buf = Aligned::new(16 << 20);
        let mut off = 0u64;
        while off < size {
            let n = read_at(&f, buf.buf(), off)?;
            if n == 0 {
                break;
            }
            off += n as u64;
        }
    }
    let cold_read_ms = ms_since(t);
    println!("oxv {} MB read unbuffered (FILE_FLAG_NO_BUFFERING, 16 MiB reads): {}", size / 1_048_576, fmt_ms(cold_read_ms));

    // the exact scan
    let set = SegmentSet::open(oxv)?;
    let pen = ScanPenalties { window: 0.0, alias: 0.0 };
    let req = |t: usize| ScanRequest { top_k: TOP, books: None, threads: t };
    set.scan(&queries[0].v, &req(threads), pen, None)?; // warm-up (pages in memory)
    let mut ex = BufWriter::new(File::create(out.join("exact.bin"))?);
    let mut warm = Vec::new();
    for q in queries {
        let t = Instant::now();
        let hits = set.scan(&q.v, &req(threads), pen, None)?;
        let ms = ms_since(t);
        warm.push(ms);
        ex.write_all(&(hits.len() as u32).to_le_bytes())?;
        for h in &hits {
            ex.write_all(&h.slot.to_le_bytes())?;
        }
        ex.write_all(&ms.to_le_bytes())?;
    }
    ex.flush()?;
    let mut one = Vec::new();
    for q in queries.iter().take(SUBSET) {
        let t = Instant::now();
        set.scan(&q.v, &req(1), pen, None)?;
        one.push(ms_since(t));
    }
    println!("exact scan warm: mean {} p95 {}; one thread ({} queries): mean {} p95 {}", fmt_ms(mean(&warm)), fmt_ms(p95(&warm)), one.len(), fmt_ms(mean(&one)), fmt_ms(p95(&one)));
    std::fs::write(out.join("exact-meta.txt"), format!("{} {} {} {} {}\n", size, cold_read_ms, mean(&one), p95(&one), threads))?;
    drop(set);

    // hashes
    let f = OxvFile::open(oxv)?;
    if f.dims() != DIMS {
        return Err(format!("set has {} dims", f.dims()).into());
    }
    let n = f.slot_count() as usize;
    println!("set: kind {}, slots {n}, release {}", f.kind(), f.release_tag());
    let t_build = Instant::now();
    let t = Instant::now();
    let hashes: Vec<[u64; 4]> = (0..n as u32).into_par_iter().map(|s| sign_hash(&f.vector(s))).collect();
    let hash_ms = ms_since(t);
    println!("decode + sign {n} slots ({} rayon threads): {}", rayon::current_num_threads(), fmt_ms(hash_ms));

    // the source lines' own slots (primary records whose book and hint are the line's book and line index)
    let mut wanted: HashMap<&str, HashMap<u32, Vec<u32>>> = HashMap::new();
    for q in queries {
        if let Some((book, ix)) = meta.get(&q.line) {
            wanted.entry(book.as_str()).or_default().entry(*ix).or_default();
        }
    }
    for s in 0..n as u32 {
        let (book, hint, _) = f.slot_record(s);
        if let Some(b) = wanted.get_mut(book) {
            if let Some(v) = b.get_mut(&hint) {
                v.push(s);
            }
        }
    }
    let mut own = String::new();
    let mut seen = std::collections::HashSet::new();
    for q in queries {
        if !seen.insert(q.line) {
            continue;
        }
        let slots = meta.get(&q.line).and_then(|(b, ix)| wanted.get(b.as_str()).and_then(|m| m.get(ix))).cloned().unwrap_or_default();
        own.push_str(&format!("{}", q.line));
        for s in slots {
            own.push_str(&format!(" {s}"));
        }
        own.push('\n');
    }
    let found = own.lines().filter(|l| l.split_whitespace().count() > 1).count();
    println!("own slots (slot book + hint == line's book + lineIndex): found for {found} of {} query lines{}", seen.len(), if found == 0 { "  WARNING: none, own-rank columns will be empty" } else { "" });
    std::fs::write(out.join("own.txt"), own)?;

    // binary k-means on a sample
    let t = Instant::now();
    let mut rng = SEED;
    let mut next = || {
        rng = rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let sample: Vec<[u64; 4]> = (0..SAMPLE.min(n)).map(|_| hashes[(next() % n as u64) as usize]).collect();
    let mut cents: Vec<[u64; 4]> = sample.iter().take(K).copied().collect();
    for it in 0..ITERS {
        let assign: Vec<u16> = sample.par_iter().map(|h| nearest(h, &cents)).collect();
        let mut counts = vec![[0u32; DIMS]; K];
        let mut sizes = vec![0u32; K];
        let mut moved = 0u64;
        for (h, &a) in sample.iter().zip(&assign) {
            let a = a as usize;
            sizes[a] += 1;
            for d in 0..DIMS {
                if h[d / 64] >> (d % 64) & 1 == 1 {
                    counts[a][d] += 1;
                }
            }
        }
        let mut empty = 0;
        for c in 0..K {
            if sizes[c] == 0 {
                empty += 1;
                continue;
            }
            let mut w = [0u64; 4];
            for d in 0..DIMS {
                if 2 * counts[c][d] > sizes[c] {
                    w[d / 64] |= 1 << (d % 64);
                }
            }
            moved += hamming(&w, &cents[c]) as u64;
            cents[c] = w;
        }
        println!("k-means iteration {}: centroid bits changed {moved}, empty clusters {empty}", it + 1);
    }
    let kmeans_ms = ms_since(t);
    let t = Instant::now();
    let assign: Vec<u16> = hashes.par_iter().map(|h| nearest(h, &cents)).collect();
    let assign_ms = ms_since(t);

    // the file: header (4 KiB), centroids, directory, clusters each 4 KiB aligned (hashes then slot ids)
    let t = Instant::now();
    let mut sizes = vec![0usize; K];
    for &a in &assign {
        sizes[a as usize] += 1;
    }
    let mut starts = vec![0usize; K + 1];
    for c in 0..K {
        starts[c + 1] = starts[c] + sizes[c];
    }
    let mut order = vec![0u32; n];
    let mut fill = starts.clone();
    for (s, &a) in assign.iter().enumerate() {
        order[fill[a as usize]] = s as u32;
        fill[a as usize] += 1;
    }
    let cent_off = ALIGN;
    let dir_off = cent_off + K * HB;
    let mut cur = align_up(dir_off + K * 12);
    let mut dir = Vec::with_capacity(K);
    for &sz in &sizes {
        dir.push((cur as u64, sz as u32));
        cur = align_up(cur + sz * (HB + 4));
    }
    let path = out.join("compact.shx");
    let mut w = BufWriter::with_capacity(8 << 20, File::create(&path)?);
    let mut head = vec![0u8; ALIGN];
    head[..8].copy_from_slice(b"SHXPROT1");
    head[8..12].copy_from_slice(&(DIMS as u32).to_le_bytes());
    head[12..16].copy_from_slice(&(K as u32).to_le_bytes());
    head[16..24].copy_from_slice(&(n as u64).to_le_bytes());
    w.write_all(&head)?;
    for c in &cents {
        w.write_all(&hash_bytes(c))?;
    }
    let mut pos = dir_off;
    for (off, cnt) in &dir {
        w.write_all(&off.to_le_bytes())?;
        w.write_all(&cnt.to_le_bytes())?;
        pos += 12;
    }
    for c in 0..K {
        let (off, _) = dir[c];
        w.write_all(&vec![0u8; off as usize - pos])?;
        pos = off as usize;
        let slots = &order[starts[c]..starts[c + 1]];
        for &s in slots {
            w.write_all(&hash_bytes(&hashes[s as usize]))?;
        }
        for &s in slots {
            w.write_all(&s.to_le_bytes())?;
        }
        pos += slots.len() * (HB + 4);
    }
    w.write_all(&vec![0u8; align_up(pos) - pos])?;
    w.flush()?;
    drop(w);
    let write_ms = ms_since(t);
    let total_ms = ms_since(t_build);
    let fsize = std::fs::metadata(&path)?.len();
    let (mn, mx) = (sizes.iter().min().unwrap(), sizes.iter().max().unwrap());
    let mut ss = sizes.clone();
    ss.sort_unstable();
    println!(
        "compact build: decode+sign {}, k-means (k {K}, sample {SAMPLE}, {ITERS} iterations) {}, assign all {}, write {}; total {}",
        fmt_ms(hash_ms),
        fmt_ms(kmeans_ms),
        fmt_ms(assign_ms),
        fmt_ms(write_ms),
        fmt_ms(total_ms)
    );
    println!("compact.shx {:.1} MB (oxv {:.1} MB); cluster sizes min {mn} median {} max {mx}", fsize as f64 / 1_048_576.0, ss[K / 2], size as f64 / 1_048_576.0);
    std::fs::write(out.join("build-meta.txt"), format!("{fsize} {total_ms} {hash_ms} {kmeans_ms} {assign_ms} {write_ms}\n"))?;
    Ok(())
}

// ---------------------------------------------------------------- search

struct Shx {
    map: Mmap,
    cents: Vec<u8>,
    dir: Vec<(usize, usize)>,
}

impl Shx {
    fn cluster<'a>(&self, b: &'a [u8], c: usize) -> (&'a [u8], &'a [u8]) {
        let n = self.dir[c].1;
        (&b[..n * HB], &b[n * HB..n * (HB + 4)])
    }
}

fn score_cluster(lut: &Lut, hashes: &[u8], slots: &[u8], top: &mut Top) {
    for (h, s) in hashes.chunks_exact(HB).zip(slots.chunks_exact(4)) {
        top.push(Hit { score: score(lut, h), slot: u32::from_le_bytes(s.try_into().unwrap()) });
    }
}

fn probes(shx: &Shx, lut: &Lut, nprobe: usize) -> Vec<usize> {
    let mut cs: Vec<(f32, usize)> = shx.cents.chunks_exact(HB).enumerate().map(|(i, h)| (score(lut, h), i)).collect();
    cs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    cs.truncate(nprobe);
    cs.into_iter().map(|(_, i)| i).collect()
}

fn warm_search(shx: &Shx, q: &[f32], nprobe: usize, par: bool) -> Vec<u32> {
    warm_search_depth(shx, q, nprobe, par, TOP)
}

fn warm_search_depth(shx: &Shx, q: &[f32], nprobe: usize, par: bool, depth: usize) -> Vec<u32> {
    let lut = lut(q);
    let ps = probes(shx, &lut, nprobe);
    let run = |c: usize, mut top: Top| {
        let (off, n) = shx.dir[c];
        let (h, s) = shx.cluster(&shx.map[off..off + n * (HB + 4)], c);
        score_cluster(&lut, h, s, &mut top);
        top
    };
    let top = if par {
        ps.par_iter().fold(|| Top::new(depth), |t, &c| run(c, t)).reduce(|| Top::new(depth), Top::merge)
    } else {
        ps.iter().fold(Top::new(depth), |t, &c| run(c, t))
    };
    top.sorted().into_iter().map(|h| h.slot).collect()
}

/// The probed clusters read with unbuffered aligned reads (no page cache); centroids and directory in memory.
fn cold_search(shx: &Shx, file: &File, q: &[f32], nprobe: usize) -> (Vec<u32>, u64) {
    cold_search_depth(shx, file, q, nprobe, TOP)
}

fn cold_search_depth(shx: &Shx, file: &File, q: &[f32], nprobe: usize, depth: usize) -> (Vec<u32>, u64) {
    let lut = lut(q);
    let ps = probes(shx, &lut, nprobe);
    let (top, bytes) = ps
        .par_iter()
        .fold(
            || (Top::new(depth), 0u64),
            |(mut top, bytes), &c| {
                let (off, n) = shx.dir[c];
                let len = align_up(n * (HB + 4));
                if len == 0 {
                    return (top, bytes);
                }
                let mut buf = Aligned::new(len);
                read_at(file, buf.buf(), off as u64).expect("unbuffered read");
                let (h, s) = shx.cluster(buf.buf(), c);
                score_cluster(&lut, h, s, &mut top);
                (top, bytes + len as u64)
            },
        )
        .reduce(|| (Top::new(depth), 0), |a, b| (a.0.merge(b.0), a.1 + b.1));
    (top.sorted().into_iter().map(|h| h.slot).collect(), bytes)
}

/// The candidates rescored with their full decoded vectors (dot with the float query); top 100.
fn rerank(f: &OxvFile, q: &[f32], cands: &[u32], par: bool) -> Vec<u32> {
    let sc = |&s: &u32| Hit { score: f.vector(s).iter().zip(q).map(|(a, b)| a * b).sum(), slot: s };
    let top = if par {
        cands.par_iter().fold(|| Top::new(TOP), |mut t, s| { t.push(sc(s)); t }).reduce(|| Top::new(TOP), Top::merge)
    } else {
        cands.iter().fold(Top::new(TOP), |mut t, s| { t.push(sc(s)); t })
    };
    top.sorted().into_iter().map(|h| h.slot).collect()
}

/// Cold rerank I/O: the 4 KiB pages holding each candidate's vector (and scale) read
/// unbuffered from the oxv, distinct pages once; returns bytes read. The scores are then
/// computed from the mapping (same bytes), so decode cost matches the warm path.
fn cold_pages(f: &OxvFile, file: &File, cands: &[u32]) -> u64 {
    let mut pages: Vec<u64> = Vec::with_capacity(cands.len() * 2);
    for &s in cands {
        let (off, len, scale) = f.slot_vector_location(s);
        let mut p = off / ALIGN as u64;
        while p * (ALIGN as u64) < off + len as u64 {
            pages.push(p);
            p += 1;
        }
        if let Some(so) = scale {
            pages.push(so / ALIGN as u64);
        }
    }
    pages.sort_unstable();
    pages.dedup();
    pages
        .par_iter()
        .map(|&p| {
            let mut buf = Aligned::new(ALIGN);
            read_at(file, buf.buf(), p * ALIGN as u64).expect("unbuffered read");
            ALIGN as u64
        })
        .sum()
}

struct Row {
    name: String,
    r10: f64,
    r100: f64,
    own: [usize; 4], // with own slots, rank 1, in top 10, in top 100
    warm: Vec<f64>,
    one: Vec<f64>,
    cold: Vec<f64>,
    bytes: f64,
}

fn recall(a: &[u32], truth: &[u32], k: usize) -> f64 {
    let t: std::collections::HashSet<u32> = truth.iter().take(k).copied().collect();
    if t.is_empty() {
        return 1.0;
    }
    a.iter().take(k).filter(|s| t.contains(s)).count() as f64 / t.len() as f64
}

fn own_rank(list: &[u32], own: &[u32]) -> Option<usize> {
    list.iter().position(|s| own.contains(s)).map(|p| p + 1)
}

fn search(queries: &[Query], meta: &HashMap<u64, (String, u32)>, out: &Path, oxv: Option<&Path>) -> R<()> {
    let threads = default_scan_threads();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build()?;
    // exact results
    let eb = std::fs::read(out.join("exact.bin"))?;
    let mut exact: Vec<(Vec<u32>, f64)> = Vec::new();
    let mut p = 0;
    while p < eb.len() {
        let n = u32::from_le_bytes(eb[p..p + 4].try_into()?) as usize;
        p += 4;
        let s = eb[p..p + 4 * n].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        p += 4 * n;
        exact.push((s, f64::from_le_bytes(eb[p..p + 8].try_into()?)));
        p += 8;
    }
    if exact.len() != queries.len() {
        return Err("exact.bin does not match the queries".into());
    }
    let em: Vec<f64> = std::fs::read_to_string(out.join("exact-meta.txt"))?.split_whitespace().map(|x| x.parse().unwrap()).collect();
    let (oxv_size, cold_read_ms, one_mean, one_p95) = (em[0], em[1], em[2], em[3]);
    let bm: Vec<f64> = std::fs::read_to_string(out.join("build-meta.txt"))?.split_whitespace().map(|x| x.parse().unwrap()).collect();
    let mut own: HashMap<u64, Vec<u32>> = HashMap::new();
    for l in std::fs::read_to_string(out.join("own.txt"))?.lines() {
        let mut it = l.split_whitespace().map(|x| x.parse::<u64>().unwrap());
        if let Some(id) = it.next() {
            own.insert(id, it.map(|x| x as u32).collect());
        }
    }
    let _ = meta;

    // the compact file
    let path = out.join("compact.shx");
    let file = File::open(&path)?;
    // SAFETY: read only; the file is not rewritten while mapped.
    let map = unsafe { Mmap::map(&file)? };
    if &map[..8] != b"SHXPROT1" {
        return Err("compact.shx: bad magic".into());
    }
    let k = u32::from_le_bytes(map[12..16].try_into()?) as usize;
    let cents = map[ALIGN..ALIGN + k * HB].to_vec();
    let d0 = ALIGN + k * HB;
    let dir = (0..k)
        .map(|c| {
            let at = d0 + c * 12;
            (u64::from_le_bytes(map[at..at + 8].try_into().unwrap()) as usize, u32::from_le_bytes(map[at + 8..at + 12].try_into().unwrap()) as usize)
        })
        .collect();
    let fsize = map.len() as f64;
    let shx = Shx { map, cents, dir };
    // warm the page cache: touch every page
    let t = Instant::now();
    let mut sum = 0u64;
    for i in (0..shx.map.len()).step_by(4096) {
        sum = sum.wrapping_add(shx.map[i] as u64);
    }
    println!("compact.shx {:.1} MB paged in (warm) {} ({sum})", fsize / 1_048_576.0, fmt_ms(ms_since(t)));
    let unbuf = open_unbuffered(&path)?;

    let kinds = [(0u8, "short (first 5 words)"), (1u8, "full line")];
    let mut rows: Vec<(u8, Row)> = Vec::new();
    let mut lists64: HashMap<usize, Vec<u32>> = HashMap::new();
    let mut lists_rr: HashMap<usize, Vec<u32>> = HashMap::new();
    for (kind, _) in kinds {
        let idx: Vec<usize> = (0..queries.len()).filter(|&i| queries[i].kind == kind).collect();
        // exact row
        let mut r = Row { name: "exact scan (oxv)".into(), r10: 1.0, r100: 1.0, own: [0; 4], warm: vec![], one: vec![one_mean, one_p95], cold: vec![], bytes: oxv_size };
        for &i in &idx {
            r.warm.push(exact[i].1);
            r.cold.push(cold_read_ms + exact[i].1);
            tally(&mut r.own, &exact[i].0, own.get(&queries[i].line));
        }
        rows.push((kind, r));
        for &np in &NPROBES {
            let np = np.min(k);
            let mut r = Row { name: if np == k { format!("compact nprobe {np} (all)") } else { format!("compact nprobe {np}") }, r10: 0.0, r100: 0.0, own: [0; 4], warm: vec![], one: vec![], cold: vec![], bytes: 0.0 };
            let mut bytes = Vec::new();
            for (j, &i) in idx.iter().enumerate() {
                let q = &queries[i].v;
                pool.install(|| warm_search(&shx, q, np, true)); // warm-up of this query's clusters
                let t = Instant::now();
                let list = pool.install(|| warm_search(&shx, q, np, true));
                r.warm.push(ms_since(t));
                let t = Instant::now();
                warm_search(&shx, q, np, false);
                r.one.push(ms_since(t));
                if np < k || j < SUBSET {
                    let t = Instant::now();
                    let (_, b) = pool.install(|| cold_search(&shx, &unbuf, q, np));
                    r.cold.push(ms_since(t));
                    bytes.push(b as f64);
                }
                r.r10 += recall(&list, &exact[i].0, 10);
                r.r100 += recall(&list, &exact[i].0, 100);
                tally(&mut r.own, &list, own.get(&queries[i].line));
                if np == 64 {
                    lists64.insert(i, list);
                }
            }
            r.r10 /= idx.len().max(1) as f64;
            r.r100 /= idx.len().max(1) as f64;
            r.bytes = mean(&bytes);
            rows.push((kind, r));
        }
    }

    // rerank pass (oxv mapped only now, after the compact timings)
    {
        let fx = match oxv {
            Some(p) => OxvFile::open(p)?,
            None => return Err("search needs --oxv for the rerank rows".into()),
        };
        let oxv_unbuf = open_unbuffered(oxv.unwrap())?;
        for (kind, _) in kinds {
            let idx: Vec<usize> = (0..queries.len()).filter(|&i| queries[i].kind == kind).collect();
            for &np in &RERANK_NPROBES {
                for &depth in &RERANK_DEPTHS {
                    let np = np.min(k);
                    let mut r = Row { name: format!("compact nprobe {np} + rerank {depth}"), r10: 0.0, r100: 0.0, own: [0; 4], warm: vec![], one: vec![], cold: vec![], bytes: 0.0 };
                    let mut bytes = Vec::new();
                    for &i in &idx {
                        let q = &queries[i].v;
                        // warm-up: this query's clusters and candidate pages
                        let c = pool.install(|| warm_search_depth(&shx, q, np, true, depth));
                        pool.install(|| rerank(&fx, q, &c, true));
                        let t = Instant::now();
                        let list = pool.install(|| {
                            let c = warm_search_depth(&shx, q, np, true, depth);
                            rerank(&fx, q, &c, true)
                        });
                        r.warm.push(ms_since(t));
                        let t = Instant::now();
                        let c1 = warm_search_depth(&shx, q, np, false, depth);
                        rerank(&fx, q, &c1, false);
                        r.one.push(ms_since(t));
                        let t = Instant::now();
                        let b = pool.install(|| {
                            let (c, b1) = cold_search_depth(&shx, &unbuf, q, np, depth);
                            let b2 = cold_pages(&fx, &oxv_unbuf, &c);
                            rerank(&fx, q, &c, true);
                            b1 + b2
                        });
                        r.cold.push(ms_since(t));
                        bytes.push(b as f64);
                        r.r10 += recall(&list, &exact[i].0, 10);
                        r.r100 += recall(&list, &exact[i].0, 100);
                        tally(&mut r.own, &list, own.get(&queries[i].line));
                        if np == 128 && depth == 1000 {
                            lists_rr.insert(i, list);
                        }
                    }
                    r.r10 /= idx.len().max(1) as f64;
                    r.r100 /= idx.len().max(1) as f64;
                    r.bytes = mean(&bytes);
                    rows.push((kind, r));
                }
            }
        }
    }
    println!("rerank rows: candidates = compact top {RERANK_DEPTHS:?} rescored by dot(float query, decoded oxv vector), top 100 kept; cold adds unbuffered 4 KiB page reads of each candidate's vector (+ scale) from the oxv");

    // tables
    println!();
    println!("== compact file {:.1} MB vs oxv {:.1} MB ({:.1}%); build total {} (decode+sign {}, k-means {}, assign {}, write {})", fsize / 1_048_576.0, oxv_size / 1_048_576.0, 100.0 * fsize / oxv_size, fmt_ms(bm[1]), fmt_ms(bm[2]), fmt_ms(bm[3]), fmt_ms(bm[4]), fmt_ms(bm[5]));
    println!("threads {threads} (Otzaria's default: half the cores, at most 8); cold = unbuffered reads (FILE_FLAG_NO_BUFFERING): exact = whole-oxv read {} + warm scan; compact = probed clusters only (centroids + directory in memory)", fmt_ms(cold_read_ms));
    println!("exact one-thread column: first {SUBSET} queries of all kinds; compact nprobe all cold: first {SUBSET} queries of each kind");
    for (kind, label) in kinds {
        let n = queries.iter().filter(|q| q.kind == kind).count();
        println!();
        println!("-- {label}: {n} queries --");
        println!("| method | recall@10 | recall@100 | own slot found | own rank 1 | own in top10 | own in top100 | warm mean | warm p95 | 1-thread mean | 1-thread p95 | cold mean | cold p95 | MB read/query |");
        println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
        for (_, r) in rows.iter().filter(|(k, _)| *k == kind) {
            let (om, op) = if r.name.starts_with("exact") { (r.one[0], r.one[1]) } else { (mean(&r.one), p95(&r.one)) };
            let f = r.own[0].max(1) as f64;
            println!(
                "| {} | {:.3} | {:.3} | {}/{} | {:.1}% | {:.1}% | {:.1}% | {} | {} | {} | {} | {} | {} | {:.1} |",
                r.name,
                r.r10,
                r.r100,
                r.own[0],
                n,
                100.0 * r.own[1] as f64 / f,
                100.0 * r.own[2] as f64 / f,
                100.0 * r.own[3] as f64 / f,
                fmt_ms(mean(&r.warm)),
                fmt_ms(p95(&r.warm)),
                fmt_ms(om),
                fmt_ms(op),
                fmt_ms(mean(&r.cold)),
                fmt_ms(p95(&r.cold)),
                r.bytes / 1_048_576.0
            );
        }
    }

    // side by side
    println!();
    println!("== side by side, top 10 (slot = book:hint/window), exact vs compact nprobe 64 vs compact nprobe 128 + rerank 1000; * = in exact's top 10 (exact: in compact's)");
    // slot labels read after every timing (the oxv opened only now)
    let f = match oxv {
        Some(p) => Some(OxvFile::open(p)?),
        None => None,
    };
    let label = |s: u32| f.as_ref().map(|f| { let (b, h, w) = f.slot_record(s); format!("{b}:{h}/{w}") }).unwrap_or_default();
    let picks: Vec<usize> = (0..queries.len()).filter(|&i| queries[i].kind == 0).take(3).chain((0..queries.len()).filter(|&i| queries[i].kind == 1).take(2)).collect();
    for i in picks {
        let q = &queries[i];
        let e: Vec<u32> = exact[i].0.iter().take(10).copied().collect();
        let c: Vec<u32> = lists64.get(&i).map(|l| l.iter().take(10).copied().collect()).unwrap_or_default();
        let rr: Vec<u32> = lists_rr.get(&i).map(|l| l.iter().take(10).copied().collect()).unwrap_or_default();
        let ov = e.iter().filter(|s| c.contains(s)).count();
        let ov2 = e.iter().filter(|s| rr.contains(s)).count();
        println!("query line {} ({}), overlap {ov}/10, rerank overlap {ov2}/10, own slots {:?}", q.line, if q.kind == 0 { "short" } else { "full" }, own.get(&q.line).cloned().unwrap_or_default());
        for r in 0..10 {
            let cell = |l: &[u32], other: &[u32]| match l.get(r) {
                Some(s) => format!("{}{} {}", if other.contains(s) { "*" } else { " " }, s, label(*s)),
                None => "-".into(),
            };
            println!("  {:>2}. exact {:<36} compact {:<36} rerank {}", r + 1, cell(&e, &c), cell(&c, &e), cell(&rr, &e));
        }
    }
    Ok(())
}

fn tally(own_counts: &mut [usize; 4], list: &[u32], own: Option<&Vec<u32>>) {
    let Some(o) = own.filter(|o| !o.is_empty()) else { return };
    own_counts[0] += 1;
    if let Some(r) = own_rank(list, o) {
        own_counts[1] += (r == 1) as usize;
        own_counts[2] += (r <= 10) as usize;
        own_counts[3] += (r <= 100) as usize;
    }
}
