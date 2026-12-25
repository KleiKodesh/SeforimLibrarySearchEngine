//! Port of FtsLib `FmIndex.cs`: an FM-index over the term dictionary for
//! infix (`*x*`) and suffix (`*x`) lookups (FtsLib's fuzzy lookup is not
//! ported: fuzzy words take the Levenshtein walk). Returns
//! EXACT matching term rowids. Read through a memory map.
//!
//! Text: `SEP t0 SEP t1 ... SEP t(k-1) SEP END`, one code per char
//! (END=0, SEP=1, real chars 2.. in code-point order). The alphabet is the
//! distinct chars present (any Unicode scalar, astral included), so the
//! codes stay dense whatever the code points are.
//!
//! Suffix order: compare codes up to and including the first SEP/END
//! ("stop"); if equal, by text position. The position tie-break keeps
//! backward search valid when the pattern ends with SEP (suffix queries),
//! and backward search never steps through any other SEP. The one place LF
//! order and this order differ is the SEP range itself (rows "SEP t ..."
//! sorted by position, not by t), so nothing ever maps INTO it.
//!
//! Parts:
//! * BWT as a Huffman-shaped binary wavelet tree: one bitvector per internal
//!   node, each split into 64-byte rank blocks = u32 ones-before-block + 480
//!   data bits.
//! * Row → rowid section: for every suffix-array row, the rowid of the term
//!   its suffix starts in, bit-packed. A match is a contiguous row range →
//!   one sequential pass.
//!
//! Differences from FtsLib, both deliberate:
//! * Here the terms handed in are the dictionary's QUOTE-STRIPPED forms (FtsLib's
//!   terms carried no quotes), so two dictionary terms (רשי, רש"י) may share
//!   one text form. Duplicates are therefore allowed, and a match reads
//!   its rowids off the row → rowid section (FtsLib used a rank → rowid
//!   table, which assumes the text forms sort like the rowids; stripped
//!   forms do not).
//! * Rowid = dictionary ordinal + 1; the rank → rowid table is never written
//!   (flag bit 0 always set).
//!
//! File layout (little-endian), identical to FtsLib's 'FMI3':
//!   header  : magic u32, textLength u32, sigma u32, termCount u32,
//!             internalNodes u32, rowIdBits u32, bitvectorBytes u64,
//!             flags u32 (bit 0: rowid == rank + 1), reserved u32      [40 B]
//!   chars   : sigma x u16 (code -> char; 0 for END/SEP); sigma x u32 when
//!             flags bit 1 is set (a char outside the BMP is present; our
//!             extension: a BMP-only dictionary is written exactly as FtsLib's)
//!   C       : (sigma + 1) x u32
//!   nodes   : internalNodes x { left i32, right i32, bitLength u32, pad u32, offset u64 }
//!             child >= 0 = internal node index, child < 0 = leaf symbol -(code+1)
//!   bitvectors : bitvectorBytes
//!   rowIds  : textLength x rowIdBits, packed, + 8 zero bytes of padding
//!
//! Sections: [`file`](mod@file) (the `.fmi` sidecar file), [`expansion`] (expanding leading-`*`,
//! open-letter and substring words through it; fuzzy words take the Levenshtein walk, measured
//! as fast or faster in typespeed run 51282670253).

use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// 'FMI3'
pub const MAGIC: u32 = 0x3349_4D46;
/// A symbol code: END, SEP, then the alphabet's chars (16 bits: the
/// dictionary's alphabet passes 255 chars once every script is a word char).
type Code = u16;
const END_CODE: Code = 0;
const SEPARATOR_CODE: Code = 1;
const HEADER_BYTES: usize = 40;
const NODE_BYTES: usize = 24;
const RANK_BLOCK_BYTES: usize = 64;
const RANK_BLOCK_DATA_BITS: usize = (RANK_BLOCK_BYTES - 4) * 8; // 480
// Sort keys pack as many codes as fit in 64 bits at the width the alphabet
// needs (FtsLib `FmIndex`): 7 bits x 9 codes up to 128 symbols, 9 bits x 7
// codes up to 512. The key only speeds up the build sort; the order is the
// same at any key width.
fn sort_key_bits(sigma: usize) -> usize {
    (usize::BITS - (sigma.max(2) - 1).leading_zeros()) as usize
}
const FLAG_ROWID_IS_RANK_PLUS_ONE: u32 = 1;
/// The chars table holds u32 code points (a char outside the BMP is present).
const FLAG_WIDE_CHARS: u32 = 2;

/// Why an FM-index could not be built for a dictionary.
#[derive(Debug, Clone)]
pub struct FmBuildError(pub String);

impl std::fmt::Display for FmBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FmIndex: {}", self.0)
    }
}

// ── Build ─────────────────────────────────────────────────────────────

/// Builds the index bytes over `terms` (the text forms, in dictionary order;
/// term i has rowid i + 1). Every term must be non-empty; any Unicode
/// scalar is allowed, astral included (at most 65534 distinct chars).
pub fn build<'a>(terms: impl IntoIterator<Item = &'a str>) -> Result<Vec<u8>, FmBuildError> {
    build_cancellable(terms, None)
}

/// The message of a build stopped through its cancel flag.
pub const BUILD_CANCELLED: &str = "build cancelled";

/// [`build`], stopping between its stages once `cancel` is set (an engine
/// background build whose index was dropped): Err([`BUILD_CANCELLED`]).
pub fn build_cancellable<'a>(
    terms: impl IntoIterator<Item = &'a str>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<u8>, FmBuildError> {
    let terms: Vec<&str> = terms.into_iter().collect();
    build_streamed(|| Ok(terms.iter().map(|t| Ok(*t))), cancel)
}

/// [`build_cancellable`] over a term source read TWICE (once for the alphabet and the
/// text length, once to write the text) instead of a list of every term held at once
/// (issue #20: the sidecar build reads the dictionary as a stream, so its peak memory
/// stays near a plain merge's). `terms` must yield the same terms both times (Err otherwise).
///
/// Memory (n = text length, about 7 codes per term): the text (2n bytes), the suffix
/// array as u32 (4n), the term starts (4 bytes per term), one first-code bucket's sort
/// keys at a time (16 bytes per suffix of the largest bucket), then the wavelet bits and
/// the output. Rowids are not stored per position: a row's rowid is found from the term
/// starts. The bytes are identical to the former all-in-memory build.
pub fn build_streamed<F, I, S>(
    mut terms: F,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<u8>, FmBuildError>
where
    F: FnMut() -> Result<I, FmBuildError>,
    I: Iterator<Item = Result<S, FmBuildError>>,
    S: AsRef<str>,
{
    let check = || match cancel {
        Some(c) if c.load(std::sync::atomic::Ordering::Relaxed) => Err(FmBuildError(BUILD_CANCELLED.into())),
        _ => Ok(()),
    };

    // Pass 1. Alphabet = the distinct chars present, in code-point order (code
    // order == ordinal for BMP text, as FtsLib's); the text length.
    let mut present = vec![false; 65536];
    let mut astral: Vec<u32> = Vec::new();
    let mut term_count = 0usize;
    let mut text_len = 2usize;
    for t in terms()? {
        let t = t?;
        let t = t.as_ref();
        if t.is_empty() {
            return Err(FmBuildError("empty term".into()));
        }
        if term_count % 65536 == 0 {
            check()?;
        }
        term_count += 1;
        for ch in t.chars() {
            let u = ch as u32;
            text_len += 1;
            if u < 65536 {
                present[u as usize] = true;
            } else {
                astral.push(u);
            }
        }
        text_len += 1;
        // keep the astral list short on a dictionary full of them
        if astral.len() > 1 << 16 {
            astral.sort_unstable();
            astral.dedup();
        }
    }
    astral.sort_unstable();
    astral.dedup();
    let mut code_of = vec![0 as Code; 65536];
    let mut char_of: Vec<u32> = vec![0, 0];
    for ch in 0..65536usize {
        if present[ch] {
            code_of[ch] = char_of.len() as Code;
            char_of.push(ch as u32);
        }
    }
    drop(present);
    let first_astral_code = char_of.len();
    char_of.extend_from_slice(&astral);
    if char_of.len() > Code::MAX as usize + 1 {
        return Err(FmBuildError(format!("{} distinct chars (at most 65534)", char_of.len() - 2)));
    }
    let wide = !astral.is_empty();
    let sigma = char_of.len();
    if text_len > i32::MAX as usize || term_count >= u32::MAX as usize {
        return Err(FmBuildError("text too long".into()));
    }

    check()?;
    // Pass 2. Text, and where each term starts (its SEP). A SEP carries the
    // FOLLOWING term's rowid (never read: every match range starts at a term
    // character; FtsLib stored 0 there); the last SEP and END carry 0.
    let n = text_len;
    let mut text = vec![0 as Code; n];
    let mut term_starts: Vec<u32> = Vec::with_capacity(term_count);
    let mut w = 0usize;
    let changed = || FmBuildError("the terms changed between the two passes".into());
    for t in terms()? {
        let t = t?;
        if term_starts.len() == term_count {
            return Err(changed());
        }
        if term_starts.len() % 65536 == 0 {
            check()?;
        }
        term_starts.push(w as u32);
        text[w] = SEPARATOR_CODE;
        w += 1;
        for ch in t.as_ref().chars() {
            if w >= n - 2 {
                return Err(changed());
            }
            let u = ch as u32;
            text[w] = if u < 65536 {
                code_of[u as usize]
            } else {
                match astral.binary_search(&u) {
                    Ok(k) => (first_astral_code + k) as Code,
                    Err(_) => return Err(changed()),
                }
            };
            if text[w] == 0 {
                return Err(changed());
            }
            w += 1;
        }
    }
    if term_starts.len() != term_count || w != n - 2 {
        return Err(changed());
    }
    drop(code_of);
    drop(astral);
    text[w] = SEPARATOR_CODE;
    w += 1;
    text[w] = END_CODE;
    let max_rowid = term_count as u32;
    let last_sep = n - 2;
    let rowid_of = |p: usize| -> u32 {
        if p >= last_sep {
            0
        } else {
            term_starts.partition_point(|&s| s as usize <= p) as u32
        }
    };

    let mut symbol_count = vec![0i64; sigma];
    for &b in &text {
        symbol_count[b as usize] += 1;
    }
    let mut c = vec![0u32; sigma + 1];
    for s in 0..sigma {
        c[s + 1] = c[s] + symbol_count[s] as u32;
    }

    check()?;
    let suffix_array = build_suffix_array(&text, sort_key_bits(sigma), &c, cancel)?;
    check()?;

    // Huffman-shaped wavelet tree over the BWT (read off the suffix array, never stored).
    let tree = HuffmanTree::build(&symbol_count);
    let mut node_bits: Vec<BitWriter> = (0..tree.left.len()).map(|_| BitWriter::default()).collect();
    for &p in &suffix_array {
        let p = p as usize;
        let sym = text[if p == 0 { n - 1 } else { p - 1 }];
        let nodes = &tree.path_nodes[sym as usize];
        let bits = &tree.path_bits[sym as usize];
        for d in 0..nodes.len() {
            node_bits[nodes[d]].append(bits[d]);
        }
    }
    drop(text);

    let rowid_bits = 32 - max_rowid.leading_zeros() as usize;

    check()?;
    // Serialize.
    let mut node_offsets = vec![0u64; node_bits.len()];
    let mut bitvector_bytes = 0u64;
    for (i, bits) in node_bits.iter().enumerate() {
        node_offsets[i] = bitvector_bytes;
        bitvector_bytes += (bits.count / RANK_BLOCK_DATA_BITS as u64 + 1) * RANK_BLOCK_BYTES as u64;
    }

    let char_bytes = if wide { 4 } else { 2 };
    let mut out = Vec::with_capacity(HEADER_BYTES + sigma * char_bytes + (sigma + 1) * 4 + node_bits.len() * NODE_BYTES
        + bitvector_bytes as usize + (n * rowid_bits + 7) / 8 + 8);
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&(sigma as u32).to_le_bytes());
    out.extend_from_slice(&(term_count as u32).to_le_bytes());
    out.extend_from_slice(&(node_bits.len() as u32).to_le_bytes());
    out.extend_from_slice(&(rowid_bits as u32).to_le_bytes());
    out.extend_from_slice(&bitvector_bytes.to_le_bytes());
    let flags = FLAG_ROWID_IS_RANK_PLUS_ONE | if wide { FLAG_WIDE_CHARS } else { 0 };
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for &ch in &char_of {
        if wide {
            out.extend_from_slice(&ch.to_le_bytes());
        } else {
            out.extend_from_slice(&(ch as u16).to_le_bytes());
        }
    }
    for v in &c {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for i in 0..node_bits.len() {
        out.extend_from_slice(&tree.left[i].to_le_bytes());
        out.extend_from_slice(&tree.right[i].to_le_bytes());
        out.extend_from_slice(&(node_bits[i].count as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&node_offsets[i].to_le_bytes());
    }
    for bits in &node_bits {
        write_rank_blocks(&mut out, bits);
    }
    drop(node_bits);

    // Row -> rowid section, bit-packed LSB first straight into the output.
    let mut acc = 0u64;
    let mut acc_bits = 0usize;
    for &p in &suffix_array {
        if rowid_bits > 0 {
            acc |= (rowid_of(p as usize) as u64 & ((1u64 << rowid_bits) - 1)) << acc_bits;
            acc_bits += rowid_bits;
            while acc_bits >= 8 {
                out.push(acc as u8);
                acc >>= 8;
                acc_bits -= 8;
            }
        }
    }
    if acc_bits > 0 {
        out.push(acc as u8);
    }
    out.extend_from_slice(&0u64.to_le_bytes()); // padding: the reader decodes with 8-byte loads
    Ok(out)
}

fn write_rank_blocks(out: &mut Vec<u8>, bits: &BitWriter) {
    let blocks = bits.count / RANK_BLOCK_DATA_BITS as u64 + 1;
    let mut ones_before = 0u32;
    for b in 0..blocks {
        let mut data = [0u8; RANK_BLOCK_BYTES - 4];
        let start = b * RANK_BLOCK_DATA_BITS as u64;
        let end = bits.count.min(start + RANK_BLOCK_DATA_BITS as u64);
        let mut ones = 0u32;
        // 64 bits at a time: the block's 480 data bits are 7 full words and a half.
        let mut k = 0usize;
        while start + (k as u64) * 64 < end {
            let width = (end - (start + k as u64 * 64)).min(64) as usize;
            let word = bits.get_bits(start + k as u64 * 64, width);
            ones += word.count_ones();
            for byte_index in 0..8 {
                if k * 8 + byte_index < data.len() {
                    data[k * 8 + byte_index] = (word >> (byte_index * 8)) as u8;
                }
            }
            k += 1;
        }
        out.extend_from_slice(&ones_before.to_le_bytes());
        out.extend_from_slice(&data);
        ones_before += ones;
    }
}

#[derive(Default)]
struct BitWriter {
    words: Vec<u64>,
    count: u64,
}

impl BitWriter {
    fn ensure(&mut self, bit_index: u64) {
        let need = (bit_index >> 6) as usize + 2;
        if self.words.len() < need {
            self.words.resize(need.max(self.words.len() * 2).max(1024), 0);
        }
    }

    fn append(&mut self, bit: bool) {
        self.ensure(self.count);
        if bit {
            self.words[(self.count >> 6) as usize] |= 1u64 << (self.count & 63);
        }
        self.count += 1;
    }

    /// `width` bits (1..=64) starting at bit `start`, LSB first.
    fn get_bits(&self, start: u64, width: usize) -> u64 {
        let offset = (start & 63) as usize;
        let w = (start >> 6) as usize;
        let mut value = self.words.get(w).copied().unwrap_or(0) >> offset;
        if offset != 0 {
            if let Some(&next) = self.words.get(w + 1) {
                value |= next << (64 - offset);
            }
        }
        if width == 64 {
            value
        } else {
            value & ((1u64 << width) - 1)
        }
    }
}

/// Huffman tree over the codes; internal nodes indexed 0..sigma-2, root last.
struct HuffmanTree {
    left: Vec<i32>,
    right: Vec<i32>,
    root: usize,
    path_nodes: Vec<Vec<usize>>,
    path_bits: Vec<Vec<bool>>,
}

impl HuffmanTree {
    fn build(frequency: &[i64]) -> HuffmanTree {
        let mut t = HuffmanTree {
            left: Vec::new(),
            right: Vec::new(),
            root: 0,
            path_nodes: Vec::new(),
            path_bits: Vec::new(),
        };
        // (weight, tie-break, child encoding): smallest first.
        let mut queue: BinaryHeap<Reverse<(i64, u32, i32)>> = BinaryHeap::new();
        let mut tie = 0u32;
        for (s, &f) in frequency.iter().enumerate() {
            queue.push(Reverse((f.max(1), tie, -(s as i32 + 1))));
            tie += 1;
        }
        while queue.len() > 1 {
            let Reverse((wa, _, a)) = queue.pop().unwrap();
            let Reverse((wb, _, b)) = queue.pop().unwrap();
            t.left.push(a);
            t.right.push(b);
            queue.push(Reverse((wa + wb, tie, (t.left.len() - 1) as i32)));
            tie += 1;
        }
        t.root = t.left.len() - 1;
        t.compute_paths(frequency.len());
        t
    }

    fn from_parts(left: Vec<i32>, right: Vec<i32>, sigma: usize) -> HuffmanTree {
        let root = left.len() - 1;
        let mut t = HuffmanTree {
            left,
            right,
            root,
            path_nodes: Vec::new(),
            path_bits: Vec::new(),
        };
        t.compute_paths(sigma);
        t
    }

    fn compute_paths(&mut self, sigma: usize) {
        self.path_nodes = vec![Vec::new(); sigma];
        self.path_bits = vec![Vec::new(); sigma];
        let mut nodes = Vec::new();
        let mut bits = Vec::new();
        self.walk(self.root, &mut nodes, &mut bits);
    }

    fn walk(&mut self, node: usize, nodes: &mut Vec<usize>, bits: &mut Vec<bool>) {
        for side in 0..2 {
            let child = if side == 0 { self.left[node] } else { self.right[node] };
            nodes.push(node);
            bits.push(side == 1);
            if child < 0 {
                let sym = (-child - 1) as usize;
                self.path_nodes[sym] = nodes.clone();
                self.path_bits[sym] = bits.clone();
            } else {
                self.walk(child as usize, nodes, bits);
            }
            nodes.pop();
            bits.pop();
        }
    }
}

/// Sorts all suffixes under the "compare up to the first stop, then by
/// position" order. Terms are short, so a packed 10-code key settles almost
/// every comparison; equal-key runs are finished with a direct comparison.
///
/// Blockwise (issue #20): the suffixes are first placed by their first code
/// (`c` = the bucket starts, positions ascending inside a bucket), then each
/// bucket is sorted on its own with its keys, so only one bucket's keys are in
/// memory at a time. The first code is the key's top field, so the order is
/// the one a single sort of every key gives.
fn build_suffix_array(
    text: &[Code],
    key_bits: usize,
    c: &[u32],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<Vec<u32>, FmBuildError> {
    let codes_per_key = 64 / key_bits;
    // codes from i up to and including the first SEP/END
    let distance_to_stop = |i: usize| -> usize {
        let mut j = i;
        while text[j] > SEPARATOR_CODE {
            j += 1;
        }
        j - i + 1
    };

    let mut suffix_array = vec![0u32; text.len()];
    let mut next: Vec<u32> = c[..c.len() - 1].to_vec();
    for (i, &code) in text.iter().enumerate() {
        let slot = &mut next[code as usize];
        suffix_array[*slot as usize] = i as u32;
        *slot += 1;
    }
    drop(next);

    let tail = |a: &u32, b: &u32| -> std::cmp::Ordering {
        let (a, b) = (*a as usize, *b as usize);
        let (la, lb) = (distance_to_stop(a), distance_to_stop(b));
        let common = la.min(lb);
        for k in codes_per_key..common {
            match text[a + k].cmp(&text[b + k]) {
                std::cmp::Ordering::Equal => {}
                other => return other,
            }
        }
        if la != lb {
            la.cmp(&lb)
        } else {
            a.cmp(&b)
        }
    };

    let mut keyed: Vec<(u64, u32)> = Vec::new();
    for bucket in 0..c.len() - 1 {
        let (start, end) = (c[bucket] as usize, c[bucket + 1] as usize);
        if end - start < 2 {
            continue;
        }
        if cancel.is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err(FmBuildError(BUILD_CANCELLED.into()));
        }
        let bucket_sa = &mut suffix_array[start..end];
        keyed.clear();
        keyed.reserve(bucket_sa.len());
        for &i in bucket_sa.iter() {
            let i = i as usize;
            let mut key = 0u64;
            for k in 0..codes_per_key {
                let code = text[i + k];
                key |= (code as u64) << (key_bits * (codes_per_key - 1 - k));
                if code <= SEPARATOR_CODE {
                    break;
                }
            }
            keyed.push((key, i as u32));
        }
        keyed.sort_unstable_by_key(|&(k, _)| k);
        for (slot, &(_, i)) in bucket_sa.iter_mut().zip(keyed.iter()) {
            *slot = i;
        }

        let mut run_start = 0usize;
        let len = keyed.len();
        while run_start < len {
            let mut run_end = run_start + 1;
            while run_end < len && keyed[run_end].0 == keyed[run_start].0 {
                run_end += 1;
            }
            if run_end - run_start > 1 {
                let stop_inside_key = distance_to_stop(bucket_sa[run_start] as usize) <= codes_per_key;
                let run = &mut bucket_sa[run_start..run_end];
                if stop_inside_key {
                    run.sort_unstable();
                } else {
                    run.sort_unstable_by(tail);
                }
            }
            run_start = run_end;
        }
    }
    Ok(suffix_array)
}

// ── Read ───────────────────────────────────────────────────────────────

/// An opened FM-index (over a memory map or an owned buffer).
pub struct FmIndex {
    data: Box<dyn AsRef<[u8]> + Send + Sync>,
    text_length: usize,
    term_count: u32,
    rowid_bits: usize,
    c: Vec<u32>,
    code_of: Vec<Code>, // 65536 entries; 0 = char not in alphabet
    astral: Vec<(u32, Code)>, // the alphabet's chars outside the BMP, sorted
    node_offset: Vec<u64>, // absolute file offset of each node's rank blocks
    path_nodes: Vec<Vec<usize>>,
    path_bits: Vec<Vec<bool>>,
    rowids_offset: u64,
    node_count: Vec<u64>, // bits in each node's bitvector
}

/// The wavelet tree of a sidecar being opened (issue #55 item 101): a tree
/// (every node reached once from the root, so no cycle), every symbol a leaf
/// once, the root counting the whole text, and each child counting the bits
/// its parent sends it (a leaf: its symbol's count in the C table). A corrupt
/// file is an Err here, never endless recursion or a read past the file.
fn check_tree(
    bytes: &[u8],
    left: &[i32],
    right: &[i32],
    node_offset: &[u64],
    node_count: &[u64],
    c: &[u32],
    text_length: usize,
) -> Result<(), FmBuildError> {
    let corrupt = || FmBuildError("corrupt wavelet tree".into());
    let nodes = left.len();
    let sigma = c.len() - 1;
    // the ones of node `n`'s whole bitvector: its last rank block
    let ones = |n: usize| -> u64 {
        let count = node_count[n] as usize;
        let block = count / RANK_BLOCK_DATA_BITS;
        let at = (node_offset[n] + (block * RANK_BLOCK_BYTES) as u64) as usize;
        let mut total = u64::from(u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()));
        let within = count - block * RANK_BLOCK_DATA_BITS;
        for k in 0..within.div_ceil(64) {
            let o = at + 4 + k * 8;
            let mut word = [0u8; 8];
            let avail = bytes.len().saturating_sub(o).min(8);
            word[..avail].copy_from_slice(&bytes[o..o + avail]);
            let mut w = u64::from_le_bytes(word);
            let bits = (within - k * 64).min(64);
            if bits < 64 {
                w &= (1u64 << bits) - 1;
            }
            total += u64::from(w.count_ones());
        }
        total
    };
    let mut node_seen = vec![false; nodes];
    let mut leaf_seen = vec![false; sigma];
    let root = nodes - 1;
    if node_count[root] != text_length as u64 {
        return Err(corrupt());
    }
    node_seen[root] = true;
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let one = ones(n);
        if one > node_count[n] {
            return Err(corrupt());
        }
        for (child, want) in [(left[n], node_count[n] - one), (right[n], one)] {
            if child < 0 {
                let sym = (-child - 1) as usize;
                if leaf_seen[sym] || u64::from(c[sym + 1] - c[sym]) != want {
                    return Err(corrupt());
                }
                leaf_seen[sym] = true;
            } else {
                let child = child as usize;
                if node_seen[child] || node_count[child] != want {
                    return Err(corrupt());
                }
                node_seen[child] = true;
                stack.push(child);
            }
        }
    }
    if node_seen.contains(&false) || leaf_seen.contains(&false) {
        return Err(corrupt());
    }
    Ok(())
}

impl FmIndex {
    /// Opens from any byte container (an `Mmap`, a `Vec<u8>`).
    pub fn open(data: Box<dyn AsRef<[u8]> + Send + Sync>) -> Result<FmIndex, FmBuildError> {
        let bytes: &[u8] = (*data).as_ref();
        if bytes.len() < HEADER_BYTES {
            return Err(FmBuildError("file too short".into()));
        }
        let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
        if u32_at(0) != MAGIC {
            return Err(FmBuildError("bad magic".into()));
        }
        let text_length = u32_at(4) as usize;
        let sigma = u32_at(8) as usize;
        let term_count = u32_at(12);
        let internal_nodes = u32_at(16) as usize;
        let rowid_bits = u32_at(20) as usize;
        let bitvector_bytes = u64_at(24);
        let flags = u32_at(32);
        if flags & !(FLAG_ROWID_IS_RANK_PLUS_ONE | FLAG_WIDE_CHARS) != 0 {
            return Err(FmBuildError("unknown format flags".into()));
        }
        let char_bytes: usize = if flags & FLAG_WIDE_CHARS != 0 { 4 } else { 2 };
        // A corrupt or truncated file must be an Err, never a panic.
        let tables = HEADER_BYTES as u64
            + char_bytes as u64 * sigma as u64
            + 4 * (sigma as u64 + 1)
            + NODE_BYTES as u64 * internal_nodes as u64;
        if !(2..=65536).contains(&sigma)
            || internal_nodes + 1 != sigma
            || !(1..=32).contains(&rowid_bits)
            || tables + bitvector_bytes > bytes.len() as u64
        {
            return Err(FmBuildError("corrupt header".into()));
        }

        let mut pos = HEADER_BYTES;
        let mut code_of = vec![0 as Code; 65536];
        let mut astral: Vec<(u32, Code)> = Vec::new();
        for code in 0..sigma {
            let ch = if char_bytes == 4 {
                u32_at(pos)
            } else {
                u32::from(u16::from_le_bytes(bytes[pos..pos + 2].try_into().unwrap()))
            };
            if code as Code > SEPARATOR_CODE {
                if ch < 65536 {
                    code_of[ch as usize] = code as Code;
                } else if char::from_u32(ch).is_some() {
                    astral.push((ch, code as Code));
                } else {
                    return Err(FmBuildError("corrupt chars table".into()));
                }
            }
            pos += char_bytes;
        }
        astral.sort_unstable();
        let mut c = vec![0u32; sigma + 1];
        for v in c.iter_mut() {
            *v = u32_at(pos);
            pos += 4;
        }
        let bitvectors_start = pos as u64 + (internal_nodes * NODE_BYTES) as u64;
        // the C table: ascending, from 0 to the text length
        if c[0] != 0 || c[sigma] as usize != text_length || c.windows(2).any(|w| w[0] > w[1]) {
            return Err(FmBuildError("corrupt C table".into()));
        }
        let mut left = Vec::with_capacity(internal_nodes);
        let mut right = Vec::with_capacity(internal_nodes);
        let mut node_offset = Vec::with_capacity(internal_nodes);
        let mut node_count = Vec::with_capacity(internal_nodes);
        for _ in 0..internal_nodes {
            left.push(u32_at(pos) as i32);
            right.push(u32_at(pos + 4) as i32);
            let count = u32_at(pos + 8) as u64;
            let offset = u64_at(pos + 16);
            // the node's rank blocks lie inside the bitvector section
            let size = (count / RANK_BLOCK_DATA_BITS as u64 + 1) * RANK_BLOCK_BYTES as u64;
            if offset.checked_add(size).is_none_or(|end| end > bitvector_bytes) {
                return Err(FmBuildError("corrupt node table".into()));
            }
            node_offset.push(bitvectors_start + offset);
            node_count.push(count);
            pos += NODE_BYTES;
        }
        if left
            .iter()
            .chain(right.iter())
            .any(|&c| c >= internal_nodes as i32 || c < -(sigma as i32))
        {
            return Err(FmBuildError("corrupt node table".into()));
        }
        check_tree(bytes, &left, &right, &node_offset, &node_count, &c, text_length)?;
        let tree = HuffmanTree::from_parts(left, right, sigma);
        let rowids_offset = bitvectors_start + bitvector_bytes;
        let packed_bytes = (text_length as u64 * rowid_bits as u64 + 7) / 8;
        if (rowids_offset + packed_bytes + 8) as usize > bytes.len() {
            return Err(FmBuildError("file truncated".into()));
        }
        Ok(FmIndex {
            text_length,
            term_count,
            rowid_bits,
            c,
            code_of,
            astral,
            node_offset,
            path_nodes: tree.path_nodes,
            path_bits: tree.path_bits,
            rowids_offset,
            node_count,
            data,
        })
    }

    /// Reads the whole file once and checks what [`Self::open`] does not
    /// (issue #55 item 105): every rank block's running count of ones, and
    /// every row's id within the term count. A sidecar build keeps an existing
    /// file only when this passes. O(file size).
    pub fn verify(&self) -> Result<(), FmBuildError> {
        for (node, &count) in self.node_count.iter().enumerate() {
            let blocks = count / RANK_BLOCK_DATA_BITS as u64 + 1;
            let mut ones = 0u64;
            for b in 0..blocks {
                let at = self.node_offset[node] + b * RANK_BLOCK_BYTES as u64;
                if u64::from(self.u32_at(at)) != ones {
                    return Err(FmBuildError("corrupt rank blocks".into()));
                }
                let start = b * RANK_BLOCK_DATA_BITS as u64;
                let bits = (count - start).min(RANK_BLOCK_DATA_BITS as u64) as usize;
                for k in 0..bits.div_ceil(64) {
                    let mut w = self.u64_at(at + 4 + (k * 8) as u64);
                    let left = (bits - k * 64).min(64);
                    if left < 64 {
                        w &= (1u64 << left) - 1;
                    }
                    ones += u64::from(w.count_ones());
                }
            }
        }
        if (0..self.text_length).any(|row| self.rowid_at_row(row) > self.term_count) {
            return Err(FmBuildError("corrupt row ids".into()));
        }
        Ok(())
    }

    /// The code of `ch`; 0 when it is not in the alphabet.
    #[inline]
    fn code(&self, ch: char) -> Code {
        let u = ch as u32;
        if u < 65536 {
            self.code_of[u as usize]
        } else {
            self.astral.binary_search_by_key(&u, |&(c, _)| c).map_or(0, |i| self.astral[i].1)
        }
    }

    /// Number of terms the index was built over.
    pub fn term_count(&self) -> u32 {
        self.term_count
    }

    /// The sidecar's bytes (a file mapping when opened from disk).
    #[inline]
    pub(crate) fn bytes(&self) -> &[u8] {
        (*self.data).as_ref()
    }

    #[inline]
    fn u32_at(&self, o: u64) -> u32 {
        let b = self.bytes();
        u32::from_le_bytes(b[o as usize..o as usize + 4].try_into().unwrap())
    }

    /// 8-byte little-endian load, zero-padded past the end.
    #[inline]
    fn u64_at(&self, o: u64) -> u64 {
        let b = self.bytes();
        let o = o as usize;
        if o + 8 <= b.len() {
            u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
        } else {
            let mut buf = [0u8; 8];
            let avail = b.len().saturating_sub(o);
            buf[..avail].copy_from_slice(&b[o..o + avail]);
            u64::from_le_bytes(buf)
        }
    }

    /// Ones in the node's bitvector before position i: one 64-byte block.
    fn rank1(&self, node: usize, i: usize) -> usize {
        let block = i / RANK_BLOCK_DATA_BITS;
        let within = i - block * RANK_BLOCK_DATA_BITS;
        let b = self.node_offset[node] + (block * RANK_BLOCK_BYTES) as u64;
        let mut ones = self.u32_at(b) as usize;
        let words = b + 4;
        let full_words = within >> 6;
        for k in 0..full_words {
            ones += self.u64_at(words + (k * 8) as u64).count_ones() as usize;
        }
        let rest = within & 63;
        if rest != 0 {
            ones += (self.u64_at(words + (full_words * 8) as u64) & ((1u64 << rest) - 1)).count_ones() as usize;
        }
        ones
    }

    /// Occurrences of `code` in BWT[0, row): one rank per code bit.
    fn occ(&self, code: Code, mut row: usize) -> usize {
        let nodes = &self.path_nodes[code as usize];
        let bits = &self.path_bits[code as usize];
        for d in 0..nodes.len() {
            let ones = self.rank1(nodes[d], row);
            row = if bits[d] { ones } else { row - ones };
        }
        row
    }

    #[inline]
    fn rowid_at_row(&self, row: usize) -> u32 {
        let mask = (1u64 << self.rowid_bits) - 1;
        let bit = row as u64 * self.rowid_bits as u64;
        ((self.u64_at(self.rowids_offset + (bit >> 3)) >> (bit & 7)) & mask) as u32
    }

    /// Backward search. None when the pattern does not occur.
    fn find_row_range(&self, pattern: &[char], must_end_term: bool) -> Option<(usize, usize)> {
        let (mut first, mut end) = (0usize, self.text_length);
        let start_k = pattern.len() as isize - if must_end_term { 0 } else { 1 };
        let mut k = start_k;
        while k >= 0 {
            let code = if k as usize == pattern.len() {
                SEPARATOR_CODE // only when must_end_term
            } else {
                let code = self.code(pattern[k as usize]);
                if code == 0 {
                    return None;
                }
                code
            };
            first = self.c[code as usize] as usize + self.occ(code, first);
            end = self.c[code as usize] as usize + self.occ(code, end);
            if first >= end {
                return None;
            }
            k -= 1;
        }
        Some((first, end))
    }

    /// Sorted distinct rowids of terms containing `pattern` (`must_end_term`:
    /// terms ending with it). Backward search, then one pass over the packed
    /// row → rowid entries of the whole match range.
    pub fn find_row_ids(&self, pattern: &str, must_end_term: bool) -> Vec<u32> {
        let chars: Vec<char> = pattern.chars().collect();
        if chars.is_empty() {
            return Vec::new();
        }
        let Some((first, end)) = self.find_row_range(&chars, must_end_term) else {
            return Vec::new();
        };
        let mut ids: Vec<u32> = (first..end).map(|row| self.rowid_at_row(row)).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

pub mod file {
//! The FM-index sidecar of a line index: `<segment-id>.fmi` next to the
//! segment it was built from, over the dictionary's quote- and mark-stripped
//! term forms (rowid = ordinal + 1; on an index that keeps marks the
//! vocalized spellings of a word are rows of the same text). Built after the merge into one segment;
//! loaded lazily and memory-mapped on the first search that expands through it (leading `*`, open letters, substring).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use tantivy::schema::Field;
use tantivy::index::SegmentId;

use crate::index::fm_index::{self, FmIndex};
use crate::{Error, Result};

/// File name of the sidecar for a segment.
pub fn sidecar_path(dir: &Path, segment: SegmentId) -> PathBuf {
    dir.join(format!("{}.fmi", segment.uuid_string()))
}

/// Deletes the sidecars (`<segment>.fmi`) of segments not in `live` (issue
/// #29: a merge left the old segment's sidecar behind). Best effort: a file
/// still mapped by a running search cannot be deleted on Windows and is
/// retried at the next write's garbage collection.
pub(crate) fn remove_dead_sidecars(dir: &Path, live: &[SegmentId]) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let live: Vec<String> = live.iter().map(|id| format!("{}.fmi", id.uuid_string())).collect();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.ends_with(".fmi") && !live.iter().any(|l| l == name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The FM text form of a dictionary term: its quotes and marks dropped
/// (FtsLib's terms carried neither). Candidates found through it are
/// verified against the real term, so this only widens the candidate set,
/// never the result.
pub fn text_form(term: &str) -> String {
    term.chars()
        .filter(|&c| !crate::tokenizer::character_classifier::is_term_quote(c) && !crate::tokenizer::character_classifier::is_term_mark(c))
        .collect()
}

/// True when `path` holds a sound sidecar built over `num_terms` terms: it
/// opens, has that term count and passes [`FmIndex::verify`] (a damaged file
/// is rebuilt, issue #55 item 105).
fn sidecar_matches(path: &Path, num_terms: usize) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    // SAFETY: see `FmCache::get`.
    let Ok(map) = (unsafe { memmap2::Mmap::map(&file) }) else { return false };
    FmIndex::open(Box::new(map)).is_ok_and(|fm| fm.term_count() as usize == num_terms && fm.verify().is_ok())
}

/// Builds the sidecar for `index`'s single segment and removes stale ones.
/// Idempotent: a sidecar that already matches the segment is kept as is.
/// Returns true when a sidecar is in place; false (nothing built, searches
/// use the walk) when the index has several segments or has no terms. Err
/// when the sidecar cannot be built (I/O failure, a dictionary the FM-index
/// cannot hold): never a silent skip, the host reports it.
pub fn build(searcher: &tantivy::Searcher, text: Field, dir: &Path) -> Result<bool> {
    build_cancellable(searcher, text, dir, None)
}

/// Removes the temp files of sidecar builds that never finished (a process
/// stopped mid-build): `<segment>.fmi.<pid>-<n>.tmp` (and the older
/// `<segment>.fmi.tmp`). A build holds an OS lock on its temp file while it
/// writes it, so a file that is locked belongs to a live build (in this or
/// another process) and is left alone. Best effort.
pub(crate) fn remove_leftover_temps(dir: &Path) {
    use fs4::fs_std::FileExt;
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let temp = path.file_name().and_then(|n| n.to_str()).is_some_and(is_temp_name);
        if !temp || !path.is_file() {
            continue;
        }
        // a file just created may not be locked yet (create, then lock):
        // a temp younger than a few seconds is never a leftover
        let young = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().map_or(true, |age| age < LEFTOVER_MIN_AGE));
        if young {
            continue;
        }
        let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(&path) else { continue };
        // a live build holds the lock: skip its file
        if !matches!(FileExt::try_lock_exclusive(&file), Ok(true)) {
            continue;
        }
        let _ = FileExt::unlock(&file);
        drop(file);
        let _ = std::fs::remove_file(path);
    }
}

/// A temp file younger than this is never removed as a leftover. Locks are
/// per open file on Windows and Unix `flock`; on NFS (emulated with
/// per-process `fcntl` locks) a same-process live temp is protected by this
/// age only.
const LEFTOVER_MIN_AGE: std::time::Duration = std::time::Duration::from_secs(10);

/// True for the name of a sidecar build's temp file.
fn is_temp_name(name: &str) -> bool {
    (name.contains(".fmi.") || name.contains(".atomic.")) && name.ends_with(".tmp")
}

/// A temp name no other build uses: the process id and a per-process counter.
fn temp_path(path: &Path) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    path.with_extension(format!("fmi.{}-{n}.tmp", std::process::id()))
}

/// Writes `bytes` to a fresh temp file next to `path` under an exclusive OS
/// lock (so no cleanup removes it meanwhile) and moves it over `path`.
fn publish(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use fs4::fs_std::FileExt;
    use std::io::Write;
    let tmp = temp_path(path);
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        FileExt::lock_exclusive(&file)?;
        file.write_all(bytes)?;
        file.sync_data()?;
        // still locked while it takes the sidecar's name
        replace_file(&tmp, path)?;
        let _ = FileExt::unlock(&file);
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// [`build`] that stops once `cancel` is set (Err, nothing written).
pub(crate) fn build_cancellable(
    searcher: &tantivy::Searcher,
    text: Field,
    dir: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<bool> {
    let cancelled = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    let segments = searcher.segment_readers();
    if segments.len() != 1 {
        return Ok(false);
    }
    let segment = &segments[0];
    let dict = segment.inverted_index(text)?;
    let dict = dict.terms();
    if dict.num_terms() == 0 {
        return Ok(false);
    }
    let path = sidecar_path(dir, segment.segment_id());
    if sidecar_matches(&path, dict.num_terms()) {
        return Ok(true);
    }
    if cancelled() {
        return Err(Error::Unsupported(format!("FM sidecar not built: {}", fm_index::BUILD_CANCELLED)));
    }
    // Issue #20: the dictionary is streamed twice (alphabet pass, text pass) instead of
    // holding every term form at once, so the build's peak stays near a plain merge's.
    let unread = std::cell::RefCell::new(None);
    let forms = || -> std::result::Result<_, fm_index::FmBuildError> {
        let mut stream = dict.stream().map_err(|e| {
            let told = fm_index::FmBuildError(e.to_string());
            unread.replace(Some(Error::Io(e)));
            told
        })?;
        Ok(std::iter::from_fn(move || {
            if !stream.advance() {
                return None;
            }
            Some(
                std::str::from_utf8(stream.key())
                    .map(text_form)
                    .map_err(|_| fm_index::FmBuildError("a dictionary term is not UTF-8".into())),
            )
        }))
    };
    let bytes = fm_index::build_streamed(forms, cancel)
        .map_err(|e| unread.take().unwrap_or(Error::Unsupported(e.to_string())).within("FM sidecar not built"))?;

    // a temp file left by a build that never finished goes first
    remove_leftover_temps(dir);
    // publish atomically: the new file is complete before it takes the
    // sidecar's name, so a search sees the old file (or none), never half
    publish(&path, &bytes)?;
    // then the sidecars of segments the index no longer has go: never one
    // that meta.json lists (another process may have published the index's
    // newer segment and its sidecar while this snapshot was older)
    let mut live = searcher.index().searchable_segment_ids()?;
    live.push(segment.segment_id());
    remove_dead_sidecars(dir, &live);
    Ok(true)
}

/// Moves `from` over `to` (the rule of tantivy's `MmapDirectory` atomic
/// write, issue #7): `fs::rename` replaces the target; on Windows an
/// access-denied or sharing-violation error (a reader or a virus scan holding
/// the file for a moment) is retried with growing delays for about 500 ms.
/// Every small file the engine replaces beside an index goes through it.
pub(crate) fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    retry_held(|| std::fs::rename(from, to))
}

/// Deletes `path` with [`replace_file`]'s Windows retry (a missing file is
/// an `Ok`).
pub(crate) fn remove_file(path: &Path) -> std::io::Result<()> {
    retry_held(|| match std::fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    })
}

/// Writes `bytes` to `path` atomically: a temp file beside it, then
/// [`replace_file`] (a reader sees the old file or the new one, never half).
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // `.atomic.`: a temp a killed process left is removed at the next open
    // (remove_leftover_temps; held under an OS lock while written)
    let tmp = path.with_file_name(format!(
        "{}.atomic.{}-{n}.tmp",
        path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        std::process::id()
    ));
    let write = || -> std::io::Result<()> {
        use fs4::fs_std::FileExt;
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        let _ = FileExt::try_lock_exclusive(&file);
        file.write_all(bytes)?;
        // on disk before the rename names it: a readable file after a power loss
        file.sync_data()?;
        let _ = FileExt::unlock(&file);
        Ok(())
    };
    let result = write().and_then(|()| replace_file(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Runs `op`; on Windows an access-denied or sharing-violation error is
/// retried with growing delays for about 500 ms.
fn retry_held(mut op: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        const DELAYS_MS: [u64; 7] = [5, 10, 20, 40, 75, 150, 200];
        let mut attempt = 0;
        loop {
            match op() {
                Ok(()) => return Ok(()),
                Err(err) if matches!(err.raw_os_error(), Some(5) | Some(32)) && attempt < DELAYS_MS.len() => {
                    std::thread::sleep(std::time::Duration::from_millis(DELAYS_MS[attempt]));
                    attempt += 1;
                }
                Err(err) => return Err(err),
            }
        }
    }
    #[cfg(not(windows))]
    {
        op()
    }
}

/// The engine's own mending of the sidecar: when a search finds the sidecar
/// of a qualifying index (one segment, a non-empty dictionary) missing or
/// unusable, ONE background build starts (a thread in the OS background
/// mode); searches keep running as walks (same results) until the new file
/// is published, then the next search picks it up.
///
/// - At most one build per index at a time; `build_lock` also serializes
///   it with an explicit `build_fm_sidecar`.
/// - Once per problem: an attempt that leaves no sidecar (a failure, or
///   nothing to build) is recorded against the segment and never retried
///   automatically for it; a new segment (commit, merge) or an explicit
///   `build_fm_sidecar` clears the record. The reason shows in
///   `fm_sidecar_problem`.
/// - Never while a `LineWriter` of this index is open (after a merge to one
///   segment the writer is gone and the next search starts it), nor while
///   another process updates the index: the build takes the directory's
///   cross-process update lock (phase `sidecar`) and yields it to a taker
///   that asks (it publishes by rename and touches only `.fmi` files).
/// - Read-only index directories: the build fails, the reason is recorded,
///   searches stay on the walk.
pub(crate) struct Repair {
    /// Off: no automatic build (`LineIndex::set_fm_auto_repair`).
    auto: AtomicBool,
    /// Open writers of this index.
    writers: AtomicUsize,
    state: Mutex<RepairState>,
    /// Held by every sidecar build (background or explicit).
    pub(crate) build_lock: Mutex<()>,
    /// Set when the index is dropped: a running background build stops at
    /// its next check. A drop never joins the thread, so it cannot delay a
    /// drop or the process exit; `LineIndex::close_wait` joins it (the thread
    /// is one of the index's `Threads`).
    pub(crate) cancel: AtomicBool,
    /// How many background builds were started ([`FmSidecarStats`]).
    pub(crate) starts: AtomicUsize,
    /// How many background builds stopped for another process's update.
    pub(crate) yields: AtomicUsize,
}

#[derive(Default)]
struct RepairState {
    running: bool,
    /// The last automatic attempt that left no sidecar: its segment and,
    /// when it failed, the reason.
    attempted: Option<(SegmentId, Option<String>)>,
    /// No automatic build starts before this time: the last attempt was
    /// put off (another holder of the update lock, a snapshot older than
    /// the disk, or a yield to another process's update).
    retry_after: Option<std::time::Instant>,
}

/// How long the automatic build waits after it was put off.
const PUT_OFF: std::time::Duration = std::time::Duration::from_secs(5);

impl Repair {
    pub(crate) fn new(auto: bool) -> Repair {
        Repair {
            auto: AtomicBool::new(auto),
            writers: AtomicUsize::new(0),
            state: Mutex::new(RepairState::default()),
            build_lock: Mutex::new(()),
            cancel: AtomicBool::new(false),
            starts: AtomicUsize::new(0),
            yields: AtomicUsize::new(0),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, RepairState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn set_auto(&self, on: bool) {
        self.auto.store(on, Ordering::Release);
    }

    /// True while a background build runs.
    pub(crate) fn running(&self) -> bool {
        self.state().running
    }

    /// Why the last automatic build for `segment` left no sidecar.
    pub(crate) fn failure(&self, segment: SegmentId) -> Option<String> {
        match &self.state().attempted {
            Some((id, reason)) if *id == segment => reason.clone(),
            _ => None,
        }
    }

    /// Forgets the attempt record (an explicit build).
    pub(crate) fn reset(&self) {
        self.state().attempted = None;
    }

    /// Registers an open writer until the guard drops.
    pub(crate) fn writer_guard(self: &Arc<Self>) -> WriterGuard {
        self.writers.fetch_add(1, Ordering::AcqRel);
        WriterGuard(self.clone())
    }

    /// Starts the background build when `searcher`'s index qualifies and
    /// nothing forbids it (see [`Repair`]). Never blocks the caller.
    pub(crate) fn maybe_start(
        self: &Arc<Self>,
        cache: &Arc<FmCache>,
        searcher: &tantivy::Searcher,
        text: Field,
        dir: &Path,
        threads: &crate::index::lines::Threads,
    ) {
        if !self.auto.load(Ordering::Acquire)
            || self.writers.load(Ordering::Acquire) > 0
            || self.cancel.load(Ordering::Relaxed)
        {
            return;
        }
        let segments = searcher.segment_readers();
        if segments.len() != 1 {
            return;
        }
        let segment = segments[0].segment_id();
        if !segments[0].inverted_index(text).is_ok_and(|i| i.terms().num_terms() > 0) {
            return;
        }
        {
            let mut state = self.state();
            if state.running || state.attempted.as_ref().is_some_and(|(id, _)| *id == segment) {
                return;
            }
            if state.retry_after.is_some_and(|t| std::time::Instant::now() < t) {
                return;
            }
            state.running = true;
        }
        self.starts.fetch_add(1, Ordering::Relaxed);
        let repair = self.clone();
        let cache = cache.clone();
        let searcher = searcher.clone();
        let dir = dir.to_path_buf();
        let spawned = threads.spawn("seforim-fm-repair", move || {
            crate::throttle::begin_background();
            let outcome = repair.build_in_background(&cache, &searcher, text, &dir);
            crate::throttle::end_background();
            let mut state = repair.state();
            state.running = false;
            match outcome {
                Outcome::Done => {}
                Outcome::PutOff => state.retry_after = Some(std::time::Instant::now() + PUT_OFF),
                Outcome::NoSidecar(reason) => state.attempted = Some((segment, reason)),
            }
        });
        if let Err(e) = spawned {
            let mut state = self.state();
            state.running = false;
            state.attempted = Some((segment, Some(format!("FM sidecar rebuild could not start: {e}"))));
        }
    }

    /// The build itself (see [`Outcome`]).
    ///
    /// Across processes: it runs only as the sole holder of the update lock
    /// (phase `sidecar`; never during an update here or in another process),
    /// only over the snapshot the disk holds (a stale one is the host's to
    /// reload), and it YIELDS: a taker in another process that asks
    /// ([`crate::index::locks::update::yield_wanted`]) stops it at its next
    /// check, and the lock is released for that taker.
    fn build_in_background(&self, cache: &FmCache, searcher: &tantivy::Searcher, text: Field, dir: &Path) -> Outcome {
        use crate::index::locks::update;
        let _build = self.build_lock.lock().unwrap_or_else(|e| e.into_inner());
        // the index was dropped (or is closing) while this build waited to
        // start: nothing to take the update lock for
        if self.cancel.load(Ordering::Relaxed) {
            return Outcome::Done;
        }
        // a writer opened after this check is harmless: the file is named by
        // this snapshot's segment and published atomically
        if self.writers.load(Ordering::Acquire) > 0 {
            return Outcome::Done;
        }
        // an explicit build that ran first may have mended it already
        // (and a search may map the fresh file: do not rename over it)
        if matches!(cache.lookup(dir, searcher, text), FmLookup::Ready(_)) {
            return Outcome::Done;
        }
        // a leftover request (its taker gave up or ended) is removed here
        let _ = update::yield_wanted(dir);
        let lock = match update::try_take_alone(dir, update::Phase::Sidecar) {
            Ok(Some(lock)) => lock,
            // held (an update here or elsewhere: it builds when it ends)
            Ok(None) => return Outcome::PutOff,
            Err(e) => return Outcome::NoSidecar(Some(format!("FM sidecar rebuild failed: {e}"))),
        };
        // only the snapshot the disk holds (under the lock: nobody changes it now)
        let current = searcher.segment_readers().iter().map(|s| s.segment_id()).collect::<Vec<_>>();
        match searcher.index().searchable_segment_ids() {
            Ok(on_disk) if on_disk == current => {}
            _ => return Outcome::PutOff,
        }
        // drop any cached mapping of the file being replaced
        cache.clear();
        // stops on the index's drop or a taker's request
        let stop = AtomicBool::new(false);
        let finished = AtomicBool::new(false);
        let yielded = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !finished.load(Ordering::Acquire) {
                    if self.cancel.load(Ordering::Relaxed) {
                        stop.store(true, Ordering::Release);
                        return;
                    }
                    if update::yield_wanted(dir) {
                        yielded.store(true, Ordering::Release);
                        stop.store(true, Ordering::Release);
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(YIELD_POLL_MS));
                }
            });
            let result = build_cancellable(searcher, text, dir, Some(&stop));
            finished.store(true, Ordering::Release);
            result
        });
        drop(lock);
        // the next search re-reads the published file
        cache.clear();
        if self.cancel.load(Ordering::Relaxed) {
            // the index was dropped: nothing to record
            return Outcome::Done;
        }
        if yielded.load(Ordering::Acquire) && result.is_err() {
            self.yields.fetch_add(1, Ordering::Relaxed);
            return Outcome::PutOff;
        }
        match result {
            Ok(true) => Outcome::Done,
            Ok(false) => Outcome::NoSidecar(None),
            Err(e) => Outcome::NoSidecar(Some(format!("FM sidecar rebuild failed: {e}"))),
        }
    }
}

/// How often a running automatic build looks for a taker's request.
const YIELD_POLL_MS: u64 = 20;

/// What an automatic build did.
enum Outcome {
    /// A sidecar is in place, a writer opened meanwhile, or the index was
    /// dropped: nothing recorded, the next search decides again.
    Done,
    /// Put off for [`PUT_OFF`]: the update lock was held, the snapshot was
    /// older than the disk, or the build yielded to another process.
    PutOff,
    /// The attempt left no sidecar (the reason when it failed): recorded,
    /// never retried for this segment.
    NoSidecar(Option<String>),
}

/// An open writer of the index (see [`Repair`]).
pub(crate) struct WriterGuard(Arc<Repair>);

impl Drop for WriterGuard {
    fn drop(&mut self) {
        self.0.writers.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The sidecar state of an index, as a search sees it.
pub enum FmLookup {
    /// A sidecar built over the current single segment's dictionary.
    Ready(Arc<FmIndex>),
    /// No sidecar (none built, or the index has several segments).
    Missing,
    /// A sidecar file for the segment exists but cannot be used (corrupt,
    /// truncated, an unknown format, or built over another dictionary):
    /// searches fall back to the walk and carry
    /// [`NOTICE_FM_SIDECAR_UNUSABLE`]; rebuilding the sidecar fixes it.
    Unusable(String),
}

/// The notice a search carries when the index's FM sidecar exists but cannot
/// be used: the words it would expand ran as walks (same results, slower).
/// Rebuild the sidecar (`build_fm_sidecar`) to fix it.
pub const NOTICE_FM_SIDECAR_UNUSABLE: &str = "fm_sidecar_unusable";

/// What the cache knows about a segment's sidecar file.
enum Cached {
    Ready(Arc<FmIndex>),
    /// Found unusable; valid while the file keeps this identity (size,
    /// modification time), so a broken file is not re-opened on every search.
    Unusable { identity: (u64, Option<std::time::SystemTime>), reason: String },
}

/// The identity of a file for the unusable cache: its size and mtime.
fn file_identity(path: &Path) -> std::io::Result<(u64, Option<std::time::SystemTime>)> {
    let meta = std::fs::metadata(path)?;
    Ok((meta.len(), meta.modified().ok()))
}

/// What [`FmCache`] holds under its lock.
#[derive(Default)]
struct CacheState {
    /// The last answer, for the segment it belongs to.
    entry: Option<(SegmentId, Cached)>,
    /// The segment whose sidecar one caller is opening now (single flight:
    /// concurrent callers wait for its answer instead of opening it again).
    loading: Option<SegmentId>,
    /// Bumped by [`FmCache::clear`]: an open that started before a clear
    /// does not store its (possibly stale) answer.
    generation: u64,
}

/// Lazily opened sidecar, keyed by the segment it belongs to (a reload to
/// another segment re-checks). Single flight (issue #30): one caller opens
/// the file, callers arriving meanwhile wait for its answer (ready or
/// unusable alike); the lock is never held while the file is opened.
#[derive(Default)]
pub struct FmCache {
    inner: Mutex<CacheState>,
    /// Signalled when a `loading` open finishes.
    loaded: Condvar,
    /// How many times a sidecar file was opened and checked
    /// ([`FmSidecarStats`]).
    pub(crate) opens: std::sync::atomic::AtomicUsize,
}

/// What the FM sidecar of an index did since the index was opened
/// ([`LineIndex::fm_sidecar_stats`](crate::LineIndex::fm_sidecar_stats)), for
/// a host's diagnostics: a cached sidecar is opened once per segment, and an
/// unusable one is not re-read until the file changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FmSidecarStats {
    /// Times a sidecar file was opened and checked.
    pub opens: usize,
    /// Background rebuilds the engine started (see
    /// [`LineIndex::set_fm_auto_repair`](crate::LineIndex::set_fm_auto_repair)).
    pub rebuilds_started: usize,
    /// Background rebuilds that stopped to let another process update the
    /// index (see [`Repair`]).
    pub rebuilds_yielded: usize,
}

impl FmCache {
    /// The sidecar for the index's current single segment, if the index has
    /// one segment, the file exists, and it was built over this dictionary.
    pub fn get(&self, dir: &Path, searcher: &tantivy::Searcher, text: Field) -> Option<Arc<FmIndex>> {
        match self.lookup(dir, searcher, text) {
            FmLookup::Ready(fm) => Some(fm),
            FmLookup::Missing | FmLookup::Unusable(_) => None,
        }
    }

    /// Drops the cached sidecar when it belongs to a segment that is no
    /// longer in `live` (after a merge), so its mapping is released and the
    /// file can be deleted (Windows cannot delete a mapped file, issue #29).
    pub fn forget_unless(&self, live: &[SegmentId]) {
        let mut state = self.state();
        if state.entry.as_ref().is_some_and(|(id, _)| !live.contains(id)) {
            state.entry = None;
            state.generation += 1;
        }
    }

    /// Forgets what is cached (after a sidecar build).
    pub fn clear(&self) {
        let mut state = self.state();
        state.entry = None;
        state.generation += 1;
    }

    fn state(&self) -> std::sync::MutexGuard<'_, CacheState> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The cached answer for `id`, if it still holds.
    fn cached(state: &CacheState, id: SegmentId, path: &Path) -> Option<FmLookup> {
        let (cached_id, cached) = state.entry.as_ref()?;
        if *cached_id != id {
            return None;
        }
        match cached {
            Cached::Ready(fm) => Some(FmLookup::Ready(fm.clone())),
            Cached::Unusable { identity, reason } => match file_identity(path) {
                Ok(now) if now == *identity => Some(FmLookup::Unusable(reason.clone())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(FmLookup::Missing),
                _ => None,
            },
        }
    }

    /// [`get`](Self::get), telling a missing sidecar from an unusable one.
    /// An unusable file is remembered with its identity (size, mtime) and
    /// checked again only when the file changes, the index moves to another
    /// segment, or a sidecar build clears the cache.
    pub fn lookup(&self, dir: &Path, searcher: &tantivy::Searcher, text: Field) -> FmLookup {
        self.lookup_cancellable(dir, searcher, text, None)
    }

    /// [`lookup`](Self::lookup) whose wait for another caller's open of the
    /// same sidecar stops when `cancel` is cancelled (the answer is then
    /// `Missing`; the caller sees its own cancellation next).
    pub(crate) fn lookup_cancellable(
        &self,
        dir: &Path,
        searcher: &tantivy::Searcher,
        text: Field,
        cancel: Option<&crate::CancelToken>,
    ) -> FmLookup {
        let segments = searcher.segment_readers();
        if segments.len() != 1 {
            return FmLookup::Missing;
        }
        let segment = &segments[0];
        let id = segment.segment_id();
        let path = sidecar_path(dir, id);
        let mut state = self.state();
        let generation = loop {
            if let Some(found) = Self::cached(&state, id, &path) {
                return found;
            }
            if state.loading != Some(id) {
                break state.generation;
            }
            if cancel.is_some_and(|t| t.is_cancelled()) {
                return FmLookup::Missing;
            }
            // the token has no waker: wake now and then to check it
            state = self
                .loaded
                .wait_timeout(state, std::time::Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        };
        // this caller opens; the others wait for its answer
        state.loading = Some(id);
        drop(state);
        let flight = Flight { cache: self, id };
        let (result, bad_file) = self.open(&path, segment, text);
        let cached = match &result {
            FmLookup::Ready(fm) => Some(Cached::Ready(fm.clone())),
            // only a bad FILE is remembered as bad; a passing I/O error is
            // asked again by the next search (issue #55 item 106)
            FmLookup::Unusable(reason) if bad_file => file_identity(&path)
                .ok()
                .map(|identity| Cached::Unusable { identity, reason: reason.clone() }),
            FmLookup::Unusable(_) | FmLookup::Missing => None,
        };
        let mut state = self.state();
        if state.generation == generation {
            state.entry = cached.map(|c| (id, c));
        }
        drop(state);
        drop(flight);
        result
    }

    /// Opens and checks the sidecar file of `segment`. The flag: an
    /// `Unusable` answer is the file's own fault (its content), not an I/O
    /// error that may pass.
    fn open(&self, path: &Path, segment: &tantivy::SegmentReader, text: Field) -> (FmLookup, bool) {
        self.opens.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (FmLookup::Missing, false),
            Err(e) => return (FmLookup::Unusable(format!("cannot open {}: {e}", path.display())), false),
        };
        // SAFETY: the file is only ever replaced through rename of a new file;
        // an open mapping keeps the old inode alive.
        let map = match unsafe { memmap2::Mmap::map(&file) } {
            Ok(map) => map,
            Err(e) => return (FmLookup::Unusable(format!("cannot map {}: {e}", path.display())), false),
        };
        let fm = match FmIndex::open(Box::new(map)) {
            Ok(fm) => fm,
            Err(e) => return (FmLookup::Unusable(format!("{}: {e}", path.display())), true),
        };
        let num_terms = match segment.inverted_index(text) {
            Ok(inverted) => inverted.terms().num_terms(),
            Err(e) => return (FmLookup::Unusable(format!("dictionary: {e}")), false),
        };
        if fm.term_count() as usize != num_terms {
            return (
                FmLookup::Unusable(format!(
                    "{}: built over {} terms, the dictionary has {num_terms}",
                    path.display(),
                    fm.term_count()
                )),
                true,
            );
        }
        (FmLookup::Ready(Arc::new(fm)), true)
    }
}

/// Ends a single-flight open (also on a panic): clears the loading mark and
/// wakes the waiters.
struct Flight<'a> {
    cache: &'a FmCache,
    id: SegmentId,
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        let mut state = self.cache.state();
        if state.loading == Some(self.id) {
            state.loading = None;
        }
        drop(state);
        self.cache.loaded.notify_all();
    }
}
}

pub mod expansion {
//! Expanding leading-`*` wildcards (and open-letter and substring words)
//! through the FM-index sidecar instead of an FST walk (FtsLib's
//! `IsFmWildcard` / `ExpandWildcardWithFm`). Fuzzy words take the
//! Levenshtein walk (FtsLib's `ExpandFuzzy` through the sidecar was no
//! faster: typespeed run 51282670253).
//!
//! The sidecar only finds CANDIDATES (its text is the quote-stripped form of
//! each term). Every candidate is verified with the very automaton the walk
//! would have run, and the cap is applied with the walk's ordering, so the
//! result is the same term list the walk returns, found in a fraction of the
//! time: the walk visits every dictionary branch for a leading `*`, the
//! sidecar's backward search touches only the matching rows.

use std::cmp::Reverse;

use crate::tokenizer::character_classifier::strip_term_marks;
use crate::search::_wildcard::WildcardAutomaton;
use crate::search::term_expansion::ignore_nikud::{strip_mark_bytes, zero_width_chars};
use tantivy::termdict::TermDictionary;
use tantivy::InvertedIndexReader;

use crate::index::fm_index::FmIndex;
use crate::index::fm_index::file::text_form;
use crate::{CancelToken, Result};

/// FtsLib `IsFmWildcard`: the leading-star shape the sidecar answers
/// exactly. No `?`, one literal core with `*` only at the start (suffix) or
/// at both ends (infix), core of at least [`FM_CORE_MIN_CHARS`] letters: a
/// one-letter core (no FtsLib anchor minimum, appendix F) runs the walk,
/// measured 3x faster there than the sidecar (same terms either way). The core must be
/// representable in the sidecar's text: with the quote transparent the
/// pattern's quotes are dropped first; otherwise a quoted core goes to the
/// walk.
pub fn fm_wildcard_shape(pattern: &str, ignore_quotes: bool) -> Option<(String, bool)> {
    let stripped: String;
    let pattern = if ignore_quotes {
        stripped = pattern.chars().filter(|&c| !crate::tokenizer::character_classifier::is_term_quote(c)).collect();
        stripped.as_str()
    } else {
        pattern
    };
    if pattern.contains('?') || !pattern.starts_with('*') {
        return None;
    }
    // A vocalized pattern's typed marks: the sidecar's text is mark-free, so
    // the core is searched without them (the walk's automaton verifies them).
    let core = strip_term_marks(pattern.trim_matches('*'));
    let core: &str = &core;
    if core.chars().count() < FM_CORE_MIN_CHARS
        || core.contains('*')
        || core.contains(['"', '\''])
    {
        return None;
    }
    Some((core.to_string(), !pattern.ends_with('*')))
}

/// The dictionary term with rowid `rowid` (= ordinal + 1).
fn term_of(dict: &TermDictionary, rowid: u32, buf: &mut Vec<u8>) -> Result<bool> {
    buf.clear();
    Ok(dict.ord_to_term((rowid - 1) as u64, buf)?)
}

/// `keep` of each dictionary term of `rows` (rowids), in `rows`' order,
/// the terms that pass. Many rows: read in contiguous ranges on the search
/// pool (an ordinal's term is a walk from the dictionary's root, the
/// expansion's main cost for a common core).
fn terms_of<T: Send>(
    dict: &TermDictionary,
    rows: &[u32],
    cancel: Option<&CancelToken>,
    keep: impl Fn(&[u8]) -> Option<T> + Sync,
) -> Result<Vec<T>> {
    let range = |rows: &[u32]| -> Result<Vec<T>> {
        let mut buf = Vec::new();
        let mut out = Vec::new();
        for (i, &rowid) in rows.iter().enumerate() {
            check_cancel(i, cancel)?;
            if term_of(dict, rowid, &mut buf)? {
                out.extend(keep(&buf));
            }
        }
        Ok(out)
    };
    let pool = crate::search::searcher::pool::search_pool();
    if rows.len() < PARALLEL_ROWS_MIN || pool.current_num_threads() < 2 {
        return range(rows);
    }
    use rayon::prelude::*;
    let size = rows.len().div_ceil(pool.current_num_threads() * 2);
    let parts: Vec<Result<Vec<T>>> = pool.install(|| rows.par_chunks(size).map(range).collect());
    let mut out = Vec::new();
    for part in parts {
        out.extend(part?);
    }
    Ok(out)
}

/// A filtered search's term check (NE-013): `(part, term)` true when the term
/// has a line in the search's scope in that part's index; candidates outside
/// it do not count for the cap ([`scoped_to_cap`]).
pub type InScope<'a> = &'a (dyn Fn(usize, &[u8]) -> Result<bool> + Sync);

/// The candidates of `got` in the scope. Each check reads the term's postings
/// to the scope's ranges: many candidates are checked on the search pool, and
/// a cancelled search stops within 1024 candidates (issue #55 item 35).
fn scoped(got: Vec<Candidate>, in_scope: InScope<'_>, cancel: Option<&CancelToken>) -> Result<Vec<Candidate>> {
    let keep = |got: Vec<Candidate>| -> Result<Vec<Candidate>> {
        let mut out = Vec::with_capacity(got.len());
        for (i, x) in got.into_iter().enumerate() {
            check_cancel(i, cancel)?;
            if x.in_scope || in_scope(x.part, &x.term)? {
                out.push(x);
            }
        }
        Ok(out)
    };
    let pool = crate::search::searcher::pool::search_pool();
    if got.len() < PARALLEL_SCOPE_MIN || pool.current_num_threads() < 2 {
        return keep(got);
    }
    use rayon::prelude::*;
    let size = got.len().div_ceil(pool.current_num_threads() * 2);
    let mut chunks: Vec<Vec<Candidate>> = Vec::new();
    let mut rest = got.into_iter().peekable();
    while rest.peek().is_some() {
        chunks.push(rest.by_ref().take(size).collect());
    }
    let parts: Vec<Result<Vec<Candidate>>> = pool.install(|| chunks.into_par_iter().map(keep).collect());
    let mut out = Vec::new();
    for part in parts {
        out.extend(part?);
    }
    Ok(out)
}

/// A verified candidate: a dictionary term of the search's `part`-th index.
struct Candidate {
    /// The walk's cap rank; None: not read, or the walk has none.
    rank: Option<u32>,
    part: usize,
    term: Vec<u8>,
    /// Already found in the search's scope.
    in_scope: bool,
}

impl Candidate {
    fn new(part: usize, term: &[u8]) -> Self {
        Candidate { rank: None, part, term: term.to_vec(), in_scope: false }
    }
}

/// The walk's cap rank, see [`expand_cores`].
type Rank<'a> = &'a dyn Fn(&[u8]) -> u32;

/// Reads the ranks of `got` not read yet; a cancelled search stops within
/// 1024 candidates.
fn read_ranks(got: &mut [Candidate], rank: Option<Rank<'_>>, cancel: Option<&CancelToken>) -> Result<()> {
    let Some(rank) = rank else { return Ok(()) };
    for (i, c) in got.iter_mut().enumerate() {
        check_cancel(i, cancel)?;
        if c.rank.is_none() {
            c.rank = Some(rank(&c.term));
        }
    }
    Ok(())
}

/// The candidates of `got` in the scope that a cap of `cap` forms
/// depends on, so [`cap_like_the_walk`] answers as over every one in it.
/// The cut keeps the lowest (rank, length) first: the candidates are checked
/// level by level in that order, and once the levels read whole hold more
/// than `cap` forms no later one can enter it (issue #55 item 35). Of the
/// later ones only these still count: the variants (quoted, vocalized) of a
/// form already found, which share its slot, and the pinned terms.
///
/// A rank runs one or more automata over the term, one thread, for every
/// candidate: worth it only when the cap overflows in the scope. So a sample
/// is checked first; when it says that the terms in the scope fit the cap
/// (e.g. a one-book filter), every candidate must be checked anyway and none
/// is ranked here. A wrong guess costs time only, never a term.
fn scoped_to_cap(
    mut got: Vec<Candidate>,
    cap: usize,
    marked_terms: bool,
    pinned: &[Vec<u8>],
    rank: Option<Rank<'_>>,
    in_scope: InScope<'_>,
    cancel: Option<&CancelToken>,
) -> Result<Vec<Candidate>> {
    if got.len() <= cap {
        return scoped(got, in_scope, cancel);
    }
    if rank.is_some() {
        let all = got.len();
        let step = all.div_ceil(PARALLEL_SCOPE_MIN);
        let (mut sample, mut rest) = (Vec::new(), Vec::new());
        for (i, c) in got.into_iter().enumerate() {
            let side = if i % step == 0 { &mut sample } else { &mut rest };
            side.push(c);
        }
        let sampled = sample.len();
        let mut found = scoped(sample, in_scope, cancel)?;
        if (found.len() as u128) * (all as u128) <= (cap as u128) * (sampled as u128) {
            found.extend(scoped(rest, in_scope, cancel)?);
            return Ok(found);
        }
        for c in &mut found {
            c.in_scope = true;
        }
        rest.append(&mut found);
        got = rest;
        read_ranks(&mut got, rank, cancel)?;
    }
    let zero_width = zero_width_chars(marked_terms);
    got.sort_by_cached_key(|c| (c.rank, zero_width.term_len(&c.term)));
    let level = |c: &Candidate| (c.rank, zero_width.term_len(&c.term));
    let mut forms: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut got = got.into_iter();
    while !got.as_slice().is_empty() && forms.len() <= cap {
        let left = got.as_slice();
        // at least the terms still missing to overflow the cap, and enough for
        // the search pool, to the end of their level
        let mut end = (cap - forms.len()).saturating_add(1).max(PARALLEL_SCOPE_MIN).min(left.len());
        let last = level(&left[end - 1]);
        end += left[end..].partition_point(|c| level(c) == last);
        let kept = scoped(got.by_ref().take(end).collect(), in_scope, cancel)?;
        forms.extend(kept.iter().map(|c| zero_width.strip(&c.term).into_owned()));
        out.extend(kept);
    }
    let later = got.filter(|c| pinned.contains(&c.term) || forms.contains(&*zero_width.strip(&c.term))).collect();
    out.extend(scoped(later, in_scope, cancel)?);
    Ok(out)
}

/// The kept terms of the verified candidates `got` and whether the cap left
/// any out: ranked, limited to the scope and cut as the walk does.
/// The rank only orders a cut: it is read only when the candidates overflow
/// the cap (more terms than the cap; the cut itself counts forms, as the
/// walk).
#[allow(clippy::too_many_arguments)]
fn capped(
    parts: &[(&FmIndex, &InvertedIndexReader)],
    mut got: Vec<Candidate>,
    cap: usize,
    marked_terms: bool,
    pinned: &[Vec<u8>],
    rank: Option<Rank<'_>>,
    cancel: Option<&CancelToken>,
    in_scope: Option<InScope<'_>>,
) -> Result<(Vec<Vec<u8>>, bool)> {
    if let Some(in_scope) = in_scope {
        got = scoped_to_cap(got, cap, marked_terms, pinned, rank, in_scope, cancel)?;
    }
    if got.len() > cap {
        read_ranks(&mut got, rank, cancel)?;
    }
    let ranked = got.into_iter().map(|c| (c.rank.unwrap_or(0), c.term)).collect();
    cap_like_the_walk(parts, ranked, cap, marked_terms, pinned)
}

/// Candidates at or above this count are checked against a scope on the
/// search pool ([`scoped`]).
const PARALLEL_SCOPE_MIN: usize = 1024;

/// Rows at or above this count are read on the search pool ([`terms_of`]).
const PARALLEL_ROWS_MIN: usize = 4096;

/// [`expand_substring`] reads its rows in blocks of this many.
const SUBSTRING_BLOCK_ROWS: usize = 64 * 1024;

/// Keeps the best `cap` slots of `ranked` under the walk's order: lowest
/// rank, then shortest (quotes zero-width, and marks on an index that keeps
/// them), then highest doc count, then the stripped bytes. As in the walk's
/// cap, a term and its quoted or vocalized variants are ONE slot (FtsLib's
/// index stored only the quote-free term), ranked by their summed doc count;
/// a kept slot keeps all of them. `pinned` (the walk's pinned terms, e.g. a
/// word's exact typed form and its quote-free twin) always keep a slot when
/// they match, taken from the worst kept slot, as the walk's
/// `capped_terms`. Also returns whether the cap left out a matching term
/// (the walk's truncation flag).
fn cap_like_the_walk(
    parts: &[(&FmIndex, &InvertedIndexReader)],
    mut ranked: Vec<(u32, Vec<u8>)>,
    cap: usize,
    marked_terms: bool,
    pinned: &[Vec<u8>],
) -> Result<(Vec<Vec<u8>>, bool)> {
    // several indexes (issue #44): a term found in more than one keeps its best rank
    if parts.len() > 1 {
        ranked.sort_unstable_by(|a, b| (&a.1, a.0).cmp(&(&b.1, b.0)));
        ranked.dedup_by(|a, b| a.1 == b.1);
    }
    let zero_width = zero_width_chars(marked_terms);
    let mut forms: std::collections::HashMap<Vec<u8>, (u32, usize, u64, Vec<Vec<u8>>)> =
        std::collections::HashMap::new();
    for (rank, term) in &ranked {
        let form = zero_width.strip(term).into_owned();
        let slot = forms
            .entry(form)
            .or_insert((u32::MAX, zero_width.term_len(term), 0, Vec::new()));
        slot.0 = slot.0.min(*rank);
        slot.3.push(term.clone());
    }
    if forms.len() <= cap {
        ranked.sort_unstable_by(|a, b| a.1.cmp(&b.1));
        return Ok((ranked.into_iter().map(|(_, t)| t).collect(), false));
    }
    let mut slots: Vec<(u32, usize, Reverse<u64>, Vec<u8>, Vec<Vec<u8>>)> =
        forms.into_iter().map(|(form, (rank, chars, _, terms))| (rank, chars, Reverse(0), form, terms)).collect();
    // Doc counts only break ties at the cut: the slots ranked (rank,
    // length) like the last kept one are the only ones read (one dictionary
    // lookup per form there, none elsewhere).
    slots.sort_unstable_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    if cap == 0 {
        return Ok((Vec::new(), true));
    }
    // a pinned slot pushes out the worst kept ones: the tie-break covers them too
    let first = cap.saturating_sub(pinned.len() + 1);
    let (low, cut) = ((slots[first].0, slots[first].1), (slots[cap - 1].0, slots[cap - 1].1));
    let lo = slots.partition_point(|s| (s.0, s.1) < low);
    let hi = slots.partition_point(|s| (s.0, s.1) <= cut);
    slots.truncate(hi);
    for slot in &mut slots[lo..] {
        slot.2 = Reverse(slot_doc_freq(parts, &slot.4)?);
    }
    slots[lo..].sort_unstable_by(|a, b| (a.0, a.1, a.2, &a.3).cmp(&(b.0, b.1, b.2, &b.3)));
    slots.truncate(cap);
    // Pinned terms: a pin matches when it is a verified candidate (= the
    // walk's automaton accepts it and the dictionary has it).
    for pin in pinned {
        let form = zero_width.strip(pin);
        if slots.iter().any(|s| s.3.as_slice() == &*form) || !ranked.iter().any(|(_, t)| t == pin) {
            continue;
        }
        if cap == 0 {
            break;
        }
        if slots.len() >= cap {
            slots.truncate(cap - 1);
        }
        slots.insert(0, (0, 0, Reverse(0), form.into_owned(), vec![pin.clone()]));
    }
    let mut terms: Vec<Vec<u8>> = slots.into_iter().flat_map(|s| s.4).collect();
    terms.sort_unstable();
    Ok((terms, true))
}

/// The lines holding any of a slot's terms (a term and its quoted or
/// vocalized variants): FtsLib's count of the one quote- and mark-free term
/// its dictionary held, so a line with two of the forms counts once. One
/// term: its doc count; several: their postings read and the docs counted
/// once each (only the slots tied at the cap's cut get here).
fn slot_doc_freq(parts: &[(&FmIndex, &InvertedIndexReader)], terms: &[Vec<u8>]) -> Result<u64> {
    let mut total = 0u64;
    for (_, inverted) in parts {
        let dict = inverted.terms();
        let infos: Vec<_> = terms.iter().filter_map(|t| dict.get(t).transpose()).collect::<std::io::Result<_>>()?;
        if infos.len() <= 1 {
            total += infos.first().map_or(0, |i| u64::from(i.doc_freq));
            continue;
        }
        let mut docs = Vec::new();
        for info in &infos {
            let mut postings = inverted.read_postings_from_terminfo(info, tantivy::schema::IndexRecordOption::Basic)?;
            let mut doc = tantivy::DocSet::doc(&postings);
            while doc != tantivy::TERMINATED {
                docs.push(doc);
                doc = tantivy::DocSet::advance(&mut postings);
            }
        }
        docs.sort_unstable();
        docs.dedup();
        total += docs.len() as u64;
    }
    Ok(total)
}

/// Every 1024 candidates (the first included), stops a cancelled search.
fn check_cancel(i: usize, cancel: Option<&CancelToken>) -> Result<()> {
    if i % 1024 == 0 {
        CancelToken::check(cancel)?;
    }
    Ok(())
}

/// The shortest core an open-letter word walk sends to the sidecar
/// ([`expand_cores`]); a shorter one runs the walk (same terms either way).
pub const FM_CORE_MIN_CHARS: usize = 2;

/// FtsLib `ExpandWildcardWithFm`, verified: the terms the wildcard walk
/// would match, capped like the walk. `core`/`suffix_only` from
/// [`fm_wildcard_shape`]; `automaton` the walk's (built on mark-free text:
/// with `marked_terms` a candidate is verified on its mark-free bytes, as
/// the walk reads it through `MarkFree`; a vocalized pattern's automaton
/// reads the marks itself, so it verifies the marked term).
pub fn expand_wildcard(
    parts: &[(&FmIndex, &InvertedIndexReader)],
    automaton: &WildcardAutomaton,
    core: &str,
    suffix_only: bool,
    cap: usize,
    marked_terms: bool,
    cancel: Option<&CancelToken>,
    in_scope: Option<InScope<'_>>,
) -> Result<(Vec<Vec<u8>>, bool)> {
    let mut kept = Vec::new();
    for (part, &(fm, inverted)) in parts.iter().enumerate() {
        let rows = fm.find_row_ids(core, suffix_only);
        let got = terms_of(inverted.terms(), &rows, cancel, |term| {
            let ok = if marked_terms && !automaton.requires_marks() {
                automaton.accepts(&strip_mark_bytes(term))
            } else {
                automaton.accepts(term)
            };
            ok.then(|| Candidate::new(part, term))
        })?;
        kept.extend(got);
    }
    capped(parts, kept, cap, marked_terms, &[], None, cancel, in_scope)
}

/// An Otzaria open-letter word walk (advanced prefixes / suffixes, part of
/// word, with any other option, typos included) through the sidecar: every term
/// holding one of `cores` (the walk's
/// [`substring_cores`](crate::HebrewWalkQuery::substring_cores)) in
/// its quote- and mark-free form is a candidate, verified with the walk's
/// own automaton (`accepts`) and capped like the walk (`pinned`: the walk's
/// pinned exact forms; `rank`: the walk's cap rank, e.g. a ktiv word's
/// fewest ktiv changes, so FM cuts where the walk cuts). None when a core is shorter than
/// [`FM_CORE_MIN_CHARS`] (the walk runs then: a path choice, not a limit).
pub fn expand_cores(
    parts: &[(&FmIndex, &InvertedIndexReader)],
    accepts: &(dyn Fn(&[u8]) -> bool + Sync),
    cores: &[String],
    cap: usize,
    marked_terms: bool,
    pinned: &[Vec<u8>],
    rank: Option<&dyn Fn(&[u8]) -> u32>,
    cancel: Option<&CancelToken>,
    in_scope: Option<InScope<'_>>,
) -> Result<Option<(Vec<Vec<u8>>, bool)>> {
    let mut anchors: Vec<String> = cores.iter().map(|c| text_form(c)).collect();
    if anchors.is_empty() || anchors.iter().any(|a| a.chars().count() < FM_CORE_MIN_CHARS) {
        return Ok(None);
    }
    anchors.sort_unstable();
    anchors.dedup();
    let mut kept = Vec::new();
    for (part, &(fm, inverted)) in parts.iter().enumerate() {
        let mut rows: Vec<u32> = anchors.iter().flat_map(|a| fm.find_row_ids(a, false)).collect();
        rows.sort_unstable();
        rows.dedup();
        kept.extend(terms_of(inverted.terms(), &rows, cancel, |term| {
            accepts(term).then(|| Candidate::new(part, term))
        })?);
    }
    Ok(Some(capped(parts, kept, cap, marked_terms, pinned, rank, cancel, in_scope)?))
}

/// FtsLib `FindSubstringCandidates`' fragment group (issue G-K1): EVERY
/// dictionary term containing `fragment` at any place, of any length, read
/// off the sidecar with no affix budget (`FmIndex.FindRowIds(fragment,
/// false)`). The sidecar's text is quote- and mark-free, so the fragment is
/// searched in that form. FtsLib counts its dictionary's terms, which are
/// quote-free and mark-free: here a term's quote- and mark-free form is
/// the one counted (a quoted twin and its plain term count once). Over `cap`: the terms the walk's cap
/// keeps and `true` (the caller declines or flags truncation); with
/// `decline` no term is returned once the count is over.
pub fn expand_substring(
    parts: &[(&FmIndex, &InvertedIndexReader)],
    fragment: &str,
    cap: usize,
    marked_terms: bool,
    decline: bool,
    cancel: Option<&CancelToken>,
) -> Result<(Vec<Vec<u8>>, bool)> {
    let core = text_form(fragment);
    if core.is_empty() {
        return Ok((Vec::new(), false));
    }
    // FtsLib's dictionary holds one quote-free (mark-free) term per form,
    // so it counts forms: a quoted twin and its plain term are one, and
    // the rows are read to count them. A row count within the cap is
    // within it in forms too.
    let zero_width = zero_width_chars(marked_terms);
    let mut kept: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut counted: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
    let mut over = false;
    for &(fm, inverted) in parts {
        let rows = fm.find_row_ids(&core, false);
        // read in blocks, so a decline stops soon after the count goes over
        for block in rows.chunks(SUBSTRING_BLOCK_ROWS) {
            for term in terms_of(inverted.terms(), block, cancel, |term| Some(term.to_vec()))? {
                counted.insert(zero_width.strip(&term).into_owned());
                kept.push((0, term));
                if counted.len() > cap {
                    over = true;
                    if decline {
                        return Ok((Vec::new(), true)); // declined: no term needed
                    }
                }
            }
        }
    }
    if !over {
        kept.sort_unstable_by(|a, b| a.1.cmp(&b.1));
        kept.dedup_by(|a, b| a.1 == b.1);
        return Ok((kept.into_iter().map(|(_, t)| t).collect(), false));
    }
    let (terms, _) = cap_like_the_walk(parts, kept, cap, marked_terms, &[])?;
    Ok((terms, true))
}
}
