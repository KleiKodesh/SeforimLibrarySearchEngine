//! Read-only reader for a Lucene 9.9+ / 10.x (default LZ4 stored fields) index holding byte (int8) vectors
//! in the flat vector format (`Lucene99FlatVectorsFormat`, also the raw
//! storage under `Lucene99HnswVectorsFormat`), plus the long-valued stored
//! fields that key each vector to the host's ids.
//!
//! A generic capability: the host names the vector fields and the stored
//! fields it needs; nothing here knows any application's field names. The
//! HNSW graph is not read: a search is an exact scan over every vector
//! (integer dot product with the row's own norm, cosine as Lucene computes
//! it for bytes), so the results do not depend on graph quality.
//!
//! Supported layout: one commit (`segments_N`, highest generation), one
//! segment, not compound, no deletions. Files are memory-mapped; the large
//! vector data file is checked by header and footer only (its checksum
//! would read the whole file), small files by their CRC32 too.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use memmap2::Mmap;
use rayon::prelude::*;

use crate::{Error, Result};

mod hnsw;

const CODEC_MAGIC: u32 = 0x3fd7_6c17;
const FOOTER_MAGIC: u32 = !CODEC_MAGIC;
const FOOTER_LEN: usize = 16;

fn bad(what: impl Into<String>) -> Error {
    Error::Format(format!("lucene: {}", what.into()))
}

/// A cursor over a byte slice with Lucene's encodings (data little-endian
/// since Lucene 9, codec headers and footers big-endian).
struct In<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> In<'a> {
    fn new(b: &'a [u8]) -> Self {
        In { b, p: 0 }
    }
    fn at(b: &'a [u8], p: usize) -> Self {
        In { b, p }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .p
            .checked_add(n)
            .filter(|e| *e <= self.b.len())
            .ok_or_else(|| bad("read past the end"))?;
        let s = &self.b[self.p..end];
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn be_u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn be_i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn le_u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn le_i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn le_i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn vlong(&mut self) -> Result<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.u8()?;
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(bad("bad vlong"))
    }
    fn vint(&mut self) -> Result<u32> {
        let v = self.vlong()?;
        u32::try_from(v).map_err(|_| bad("bad vint"))
    }
    fn string(&mut self) -> Result<String> {
        let n = self.vint()? as usize;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| bad("bad string"))
    }
    fn map_of_strings(&mut self) -> Result<Vec<(String, String)>> {
        let n = self.vint()?;
        (0..n)
            .map(|_| Ok((self.string()?, self.string()?)))
            .collect()
    }
    fn set_of_strings(&mut self) -> Result<Vec<String>> {
        let n = self.vint()?;
        (0..n).map(|_| self.string()).collect()
    }
    /// `CodecUtil.checkHeader`: returns the version.
    fn header(&mut self, codec: &str, min: u32, max: u32) -> Result<u32> {
        if self.be_u32()? != CODEC_MAGIC {
            return Err(bad(format!("{codec}: not a Lucene file")));
        }
        let name = self.string()?;
        if name != codec {
            return Err(bad(format!("expected codec {codec}, found {name}")));
        }
        let v = self.be_u32()?;
        if v < min || v > max {
            return Err(bad(format!("{codec}: version {v} outside {min}..={max}")));
        }
        Ok(v)
    }
    /// `CodecUtil.checkIndexHeader`: header + segment id + suffix.
    fn index_header(
        &mut self,
        codec: &str,
        min: u32,
        max: u32,
        id: Option<&[u8; 16]>,
        suffix: &str,
    ) -> Result<u32> {
        let v = self.header(codec, min, max)?;
        let got = self.take(16)?;
        if let Some(id) = id {
            if got != id {
                return Err(bad(format!("{codec}: file belongs to another segment")));
            }
        }
        let n = self.u8()? as usize;
        if self.take(n)? != suffix.as_bytes() {
            return Err(bad(format!("{codec}: wrong suffix")));
        }
        Ok(v)
    }
}

/// `CodecUtil` footer check; `crc` also verifies the checksum.
fn check_footer(b: &[u8], crc: bool) -> Result<()> {
    if b.len() < FOOTER_LEN {
        return Err(bad("file too short"));
    }
    let mut f = In::at(b, b.len() - FOOTER_LEN);
    if f.be_u32()? != FOOTER_MAGIC || f.be_u32()? != 0 {
        return Err(bad("bad footer"));
    }
    let want = f.be_i64()? as u64;
    if crc {
        let got = crc32fast::hash(&b[..b.len() - 8]) as u64;
        if got != want {
            return Err(bad("checksum mismatch"));
        }
    }
    Ok(())
}

fn map(path: &Path) -> Result<Mmap> {
    let f = File::open(path)?;
    // SAFETY: the index is read-only; the host must not rewrite it while open.
    Ok(unsafe { Mmap::map(&f)? })
}

fn read_small(path: &Path) -> Result<Vec<u8>> {
    let b = std::fs::read(path)?;
    check_footer(&b, true)?;
    Ok(b)
}

/// Lucene similarity of a vector field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Similarity {
    Euclidean,
    DotProduct,
    Cosine,
    MaxInnerProduct,
}

/// One segment's commit facts.
struct Commit {
    segment: String,
    id: [u8; 16],
    user_data: Vec<(String, String)>,
}

fn latest_commit(dir: &Path) -> Result<PathBuf> {
    let mut best: Option<(u64, PathBuf)> = None;
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(gen) = name.strip_prefix("segments_") else {
            continue;
        };
        let Ok(gen) = u64::from_str_radix(gen, 36) else {
            continue;
        };
        if best.as_ref().is_none_or(|(g, _)| gen > *g) {
            best = Some((gen, e.path()));
        }
    }
    best.map(|b| b.1)
        .ok_or_else(|| bad("no segments_N file (not a Lucene index)"))
}

fn read_commit(dir: &Path) -> Result<Commit> {
    let b = read_small(&latest_commit(dir)?)?;
    let mut r = In::new(&b);
    let format = r.header("segments", 9, 10)?;
    r.take(16)?;
    let n = r.u8()? as usize;
    r.take(n)?;
    let major = r.vint()?;
    let _ = (r.vint()?, r.vint()?, r.vint()?); // minor, bugfix, created major
    if !(9..=10).contains(&major) {
        return Err(bad(format!(
            "written by Lucene {major}, supported 9 and 10"
        )));
    }
    r.be_i64()?; // version
    r.vlong()?; // counter
    let segments = r.be_u32()?;
    if segments != 1 {
        return Err(bad(format!(
            "{segments} segments, expected one (force-merged)"
        )));
    }
    let _ = (r.vint()?, r.vint()?, r.vint()?); // min segment version
    let segment = r.string()?;
    let id: [u8; 16] = r.take(16)?.try_into().unwrap();
    let codec = r.string()?;
    let _ = codec;
    r.be_i64()?; // delGen
    let del = r.be_u32()?;
    let fi_gen = r.be_i64()?;
    let dv_gen = r.be_i64()?;
    let soft = r.be_u32()?;
    if del != 0 || soft != 0 {
        return Err(bad("the segment has deleted documents"));
    }
    if fi_gen != -1 || dv_gen != -1 {
        return Err(bad("the segment has field or doc-value updates"));
    }
    if format > 9 && r.u8()? == 1 {
        r.take(16)?;
    }
    r.set_of_strings()?;
    if r.be_u32()? != 0 {
        return Err(bad("the segment has doc-value updates"));
    }
    let user_data = r.map_of_strings()?;
    Ok(Commit {
        segment,
        id,
        user_data,
    })
}

fn read_max_doc(dir: &Path, c: &Commit) -> Result<u32> {
    let b = read_small(&dir.join(format!("{}.si", c.segment)))?;
    let mut r = In::new(&b);
    r.index_header("Lucene90SegmentInfo", 0, 0, Some(&c.id), "")?;
    r.take(12)?;
    if r.u8()? == 1 {
        r.take(12)?;
    }
    let n = r.le_i32()?;
    if n < 0 {
        return Err(bad("negative doc count"));
    }
    if r.u8()? == 1 {
        return Err(bad("compound segments are not supported"));
    }
    Ok(n as u32)
}

/// Field number -> name.
fn read_field_names(dir: &Path, c: &Commit) -> Result<HashMap<u32, String>> {
    let b = read_small(&dir.join(format!("{}.fnm", c.segment)))?;
    let mut r = In::new(&b);
    let format = r.index_header("Lucene94FieldInfos", 0, 2, Some(&c.id), "")?;
    let n = r.vint()?;
    let mut out = HashMap::new();
    for _ in 0..n {
        let name = r.string()?;
        let number = r.vint()?;
        r.u8()?; // bits
        r.u8()?; // index options
        r.u8()?; // doc values type
        if format >= 2 {
            r.u8()?; // skip index type
        }
        r.le_i64()?; // dv gen
        r.map_of_strings()?;
        let dims = r.vint()?;
        if dims != 0 {
            r.vint()?;
            r.vint()?;
        }
        r.vint()?; // vector dims
        r.u8()?; // encoding
        r.u8()?; // similarity
        out.insert(number, name);
    }
    Ok(out)
}

// ---------------------------------------------------------------- stored fields

/// `LZ4.decompress`: appends `len` bytes to `dest` (which may hold a dictionary).
fn lz4(r: &mut In, len: usize, dest: &mut Vec<u8>) -> Result<()> {
    let end = dest.len() + len;
    while dest.len() < end {
        let token = r.u8()? as usize;
        let mut lit = token >> 4;
        if lit == 0x0f {
            loop {
                let b = r.u8()?;
                lit += b as usize;
                if b != 0xff {
                    break;
                }
            }
        }
        dest.extend_from_slice(r.take(lit)?);
        if dest.len() >= end {
            break;
        }
        let dec = r.le_u16()? as usize;
        let mut m = token & 0x0f;
        if m == 0x0f {
            loop {
                let b = r.u8()?;
                m += b as usize;
                if b != 0xff {
                    break;
                }
            }
        }
        m += 4;
        if dec == 0 || dec > dest.len() {
            return Err(bad("bad LZ4 match"));
        }
        let from = dest.len() - dec;
        for i in 0..m {
            let v = dest[from + i];
            dest.push(v);
        }
    }
    if dest.len() != end {
        return Err(bad("LZ4 length mismatch"));
    }
    Ok(())
}

/// `LZ4WithPresetDictDecompressor.decompress` of a whole block of `len` bytes.
fn lz4_dict_block(r: &mut In, len: usize, out: &mut Vec<u8>) -> Result<()> {
    if len == 0 {
        return Ok(());
    }
    let dict_len = r.vint()? as usize;
    let block_len = r.vint()? as usize;
    if block_len == 0 {
        return Err(bad("bad LZ4 block length"));
    }
    r.vint()?; // compressed dictionary length
    let mut total = dict_len;
    while total < len {
        r.vint()?; // compressed block lengths
        total += block_len;
    }
    let mut buf = Vec::with_capacity(dict_len + block_len);
    if dict_len == 0 {
        r.u8()?; // an empty LZ4 stream still holds one token
    }
    lz4(r, dict_len, &mut buf)?;
    out.extend_from_slice(&buf[..dict_len.min(len)]);
    let mut done = dict_len;
    while done < len {
        let n = block_len.min(len - done);
        buf.truncate(dict_len);
        lz4(r, n, &mut buf)?;
        out.extend_from_slice(&buf[dict_len..]);
        done += block_len;
    }
    Ok(())
}

/// `StoredFieldsInts.readInts`.
fn read_ints(r: &mut In, count: usize, out: &mut Vec<u64>) -> Result<()> {
    out.clear();
    let bpv = r.u8()? as usize;
    if bpv == 0 {
        let v = r.vint()? as u64;
        out.resize(count, v);
        return Ok(());
    }
    if !matches!(bpv, 8 | 16 | 32) {
        return Err(bad(format!("{bpv} bits per value")));
    }
    let longs = 128 * bpv / 64;
    let per = 64 / bpv;
    let mask = if bpv == 64 {
        u64::MAX
    } else {
        (1u64 << bpv) - 1
    };
    let mut k = 0;
    while k + 128 <= count {
        let mut block = [0u64; 128];
        for i in 0..longs {
            let l = r.le_i64()? as u64;
            for j in 0..per {
                block[j * longs + i] = (l >> (64 - bpv * (j + 1))) & mask;
            }
        }
        out.extend_from_slice(&block);
        k += 128;
    }
    while k < count {
        out.push(match bpv {
            8 => r.u8()? as u64,
            16 => r.le_u16()? as u64,
            _ => r.le_i32()? as u32 as u64,
        });
        k += 1;
    }
    Ok(())
}

fn zigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

fn read_tlong(r: &mut In) -> Result<i64> {
    let h = r.u8()? as u64;
    let mut bits = h & 0x1f;
    if h & 0x20 != 0 {
        bits |= r.vlong()? << 5;
    }
    let l = zigzag(bits);
    Ok(match h & 0xc0 {
        0x40 => l * 1000,
        0x80 => l * 3_600_000,
        0xc0 => l * 86_400_000,
        _ => l,
    })
}

/// Reads every document's long-valued stored fields named in `want` (by
/// field number) into `out[slot][doc]`; a document without the field keeps
/// `i64::MIN`.
fn read_stored_longs(
    dir: &Path,
    c: &Commit,
    max_doc: u32,
    want: &[u32],
    out: &mut [Vec<i64>],
) -> Result<()> {
    let meta = read_small(&dir.join(format!("{}.fdm", c.segment)))?;
    let mut m = In::new(&meta);
    m.index_header("Lucene90FieldsIndexMeta", 0, 1, Some(&c.id), "")?;
    let chunk_size = m.vint()? as usize;
    let data = map(&dir.join(format!("{}.fdt", c.segment)))?;
    check_footer(&data, false)?;
    let mut r = In::new(&data);
    r.index_header("Lucene90StoredFieldsFastData", 1, 1, Some(&c.id), "")?;
    for o in out.iter_mut() {
        o.clear();
        o.resize(max_doc as usize, i64::MIN);
    }
    let (mut fields, mut lens, mut bytes) = (Vec::new(), Vec::new(), Vec::new());
    let mut next = 0u32;
    while next < max_doc {
        let base = r.vint()?;
        let token = r.vint()?;
        let docs = (token >> 2) as usize;
        let sliced = token & 1 != 0;
        if base != next || docs == 0 || base as usize + docs > max_doc as usize {
            return Err(bad("stored fields chunk out of order"));
        }
        if docs == 1 {
            fields.clear();
            fields.push(r.vint()? as u64);
            lens.clear();
            lens.push(r.vint()? as u64);
        } else {
            read_ints(&mut r, docs, &mut fields)?;
            read_ints(&mut r, docs, &mut lens)?;
        }
        let total: usize = lens.iter().map(|l| *l as usize).sum();
        bytes.clear();
        if sliced {
            let mut done = 0;
            while done < total {
                let n = chunk_size.min(total - done);
                lz4_dict_block(&mut r, n, &mut bytes)?;
                done += n;
            }
        } else {
            lz4_dict_block(&mut r, total, &mut bytes)?;
        }
        if bytes.len() != total {
            return Err(bad("stored fields chunk length"));
        }
        let mut d = In::new(&bytes);
        for i in 0..docs {
            let doc = base as usize + i;
            let end = d.p + lens[i] as usize;
            for _ in 0..fields[i] {
                let info = d.vlong()?;
                let number = (info >> 3) as u32;
                let kind = info & 7;
                let slot = want.iter().position(|w| *w == number);
                match kind {
                    0 | 1 => {
                        let n = d.vint()? as usize;
                        d.take(n)?;
                    }
                    2 => {
                        let v = zigzag(d.vint()? as u64);
                        if let Some(s) = slot {
                            out[s][doc] = v;
                        }
                    }
                    3 => {
                        let b = d.u8()?;
                        if b == 0xff {
                            d.take(4)?;
                        } else if b & 0x80 == 0 {
                            d.take(3)?;
                        }
                    }
                    4 => {
                        let v = read_tlong(&mut d)?;
                        if let Some(s) = slot {
                            out[s][doc] = v;
                        }
                    }
                    5 => {
                        let b = d.u8()?;
                        if b == 0xff {
                            d.take(8)?;
                        } else if b == 0xfe {
                            d.take(4)?;
                        } else if b & 0x80 == 0 {
                            d.take(7)?;
                        }
                    }
                    _ => return Err(bad("unknown stored field type")),
                }
            }
            if d.p != end {
                return Err(bad("stored document length"));
            }
        }
        next = base + docs as u32;
    }
    Ok(())
}

// ---------------------------------------------------------------- flat vectors

struct FieldEntry {
    number: u32,
    similarity: Similarity,
    data_offset: u64,
    dims: usize,
    size: usize,
    disi_offset: i64,
    disi_length: i64,
    rank_power: i8,
}

fn read_vector_meta(b: &[u8], suffix: &str, c: &Commit) -> Result<Vec<FieldEntry>> {
    let mut r = In::new(b);
    r.index_header("Lucene99FlatVectorsFormatMeta", 0, 0, Some(&c.id), suffix)?;
    let mut out = Vec::new();
    loop {
        let number = r.le_i32()?;
        if number == -1 {
            break;
        }
        let encoding = r.le_i32()?;
        let similarity = match r.le_i32()? {
            0 => Similarity::Euclidean,
            1 => Similarity::DotProduct,
            2 => Similarity::Cosine,
            3 => Similarity::MaxInnerProduct,
            s => return Err(bad(format!("similarity {s}"))),
        };
        let data_offset = r.vlong()?;
        let data_length = r.vlong()?;
        let dims = r.vint()? as usize;
        let size = r.le_i32()?;
        if size < 0 {
            return Err(bad("negative vector count"));
        }
        let size = size as usize;
        let disi_offset = r.le_i64()?;
        let disi_length = r.le_i64()?;
        r.le_u16()?; // jump table entries
        let rank_power = r.u8()? as i8;
        if disi_offset > -1 {
            r.le_i64()?; // addresses offset
            let shift = r.vint()?;
            if shift > 62 {
                return Err(bad("bad block shift"));
            }
            let blocks = (size as u64).div_ceil(1u64 << shift);
            for _ in 0..blocks {
                r.take(8 + 4 + 8 + 1)?;
            }
            r.le_i64()?; // addresses length
        }
        let width = match encoding {
            0 => 1,
            1 => 4,
            e => return Err(bad(format!("vector encoding {e}"))),
        };
        if data_length != (size * dims * width) as u64 {
            return Err(bad("vector data length"));
        }
        if encoding == 0 {
            out.push(FieldEntry {
                number: number as u32,
                similarity,
                data_offset,
                dims,
                size,
                disi_offset,
                disi_length,
                rank_power,
            });
        }
    }
    Ok(out)
}

/// `IndexedDISI` read in order: the doc of every ord.
fn ord_to_doc(data: &[u8], f: &FieldEntry, max_doc: u32) -> Result<Vec<u32>> {
    match f.disi_offset {
        -1 if f.size == max_doc as usize => return Ok((0..f.size as u32).collect()),
        -1 => return Err(bad("dense vector field does not cover every document")),
        -2 => return Ok(Vec::new()),
        _ => {}
    }
    let start = f.disi_offset as usize;
    let end = start
        .checked_add(f.disi_length as usize)
        .filter(|e| *e <= data.len())
        .ok_or_else(|| bad("doc set out of range"))?;
    let mut r = In::new(&data[..end]);
    r.p = start;
    if f.rank_power != -1 && !(7..=15).contains(&f.rank_power) {
        return Err(bad("bad dense rank power"));
    }
    let rank_len = if f.rank_power == -1 {
        0
    } else {
        1024usize >> (f.rank_power as u32 - 7)
    };
    let mut out = Vec::with_capacity(f.size);
    while out.len() < f.size {
        let block = (r.le_u16()? as u32) << 16;
        let n = 1 + r.le_u16()? as usize;
        if n <= 4095 {
            for _ in 0..n {
                out.push(block | r.le_u16()? as u32);
            }
        } else if n == 65536 {
            out.extend(block..block + 65536);
        } else {
            r.take(rank_len)?;
            let bits = r.take(8192)?;
            let before = out.len();
            for (w, chunk) in bits.chunks_exact(8).enumerate() {
                let mut word = u64::from_le_bytes(chunk.try_into().unwrap());
                while word != 0 {
                    out.push(block | (w as u32 * 64 + word.trailing_zeros()));
                    word &= word - 1;
                }
            }
            if out.len() - before != n {
                return Err(bad("dense block count"));
            }
        }
    }
    if out.len() != f.size
        || out.windows(2).any(|w| w[0] >= w[1])
        || out.last().is_some_and(|d| *d >= max_doc)
    {
        return Err(bad("doc set does not match the vector count"));
    }
    Ok(out)
}

/// One vector field ready to scan.
struct VectorField {
    name: String,
    data: std::sync::Arc<Mmap>,
    offset: usize,
    similarity: Similarity,
    /// Per ord: the host's id and group (stored long fields).
    ids: Vec<i64>,
    groups: Vec<i64>,
    /// Per ord: the Lucene doc (ties between equal scores go to the lower doc).
    docs: Vec<u32>,
    /// Group -> its ords, ascending (filters read only their groups).
    by_group: HashMap<i64, Vec<u32>>,
    /// The field's HNSW graph and its `.vex` file, when the index has one.
    graph: Option<(hnsw::Graph, std::sync::Arc<Mmap>)>,
}

/// Facts about an opened set.
#[derive(Clone, Debug, serde::Serialize)]
pub struct LuceneSetInfo {
    pub dims: usize,
    /// Vectors per field, in the order the fields were asked for.
    pub fields: Vec<(String, usize)>,
    pub vectors: usize,
    pub documents: u32,
    /// The commit's user data (key, value).
    pub user_data: Vec<(String, String)>,
}

/// One scan result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LuceneHit {
    pub id: i64,
    pub group: i64,
    /// Cosine of the query and the stored vector, -1..=1.
    pub score: f32,
    /// Index of the field the vector is in (order of `open`).
    pub field: u16,
}

/// A Lucene index of byte vectors, opened read-only.
pub struct LuceneVectorSet {
    /// Docs of each group over the whole segment (Lucene's filter cost).
    docs_per_group: HashMap<i64, usize>,
    dims: usize,
    fields: Vec<VectorField>,
    documents: u32,
    user_data: Vec<(String, String)>,
}

impl LuceneVectorSet {
    /// Opens the index in `dir`: `vector_fields` are scanned, `id_field` and
    /// `group_field` are long stored fields read for every document.
    pub fn open(
        dir: &Path,
        vector_fields: &[&str],
        id_field: &str,
        group_field: &str,
    ) -> Result<LuceneVectorSet> {
        let commit = read_commit(dir)?;
        let documents = read_max_doc(dir, &commit)?;
        let names = read_field_names(dir, &commit)?;
        let number_of = |name: &str| {
            names
                .iter()
                .find(|(_, n)| n.as_str() == name)
                .map(|(k, _)| *k)
        };
        let id_no = number_of(id_field).ok_or_else(|| bad(format!("no field {id_field}")))?;
        let group_no =
            number_of(group_field).ok_or_else(|| bad(format!("no field {group_field}")))?;
        let mut stored = vec![Vec::new(), Vec::new()];
        read_stored_longs(dir, &commit, documents, &[id_no, group_no], &mut stored)?;

        let prefix = format!("{}_", commit.segment);
        let mut found: HashMap<String, (FieldEntry, std::sync::Arc<Mmap>)> = HashMap::new();
        let mut graphs_by_number = HashMap::new();
        for e in std::fs::read_dir(dir)? {
            let name = e?.file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".vemf") else {
                continue;
            };
            let Some(suffix) = stem.strip_prefix(&prefix) else {
                continue;
            };
            let meta = read_small(&dir.join(&name))?;
            let data = map(&dir.join(format!("{stem}.vec")))?;
            check_footer(&data, false)?;
            In::new(&data).index_header(
                "Lucene99FlatVectorsFormatData",
                0,
                0,
                Some(&commit.id),
                suffix,
            )?;
            let data = std::sync::Arc::new(data);
            let vem = dir.join(format!("{stem}.vem"));
            if vem.exists() {
                let (graphs, version) = hnsw::read_graph_meta(&read_small(&vem)?, suffix, &commit.id)?;
                let vex = map(&dir.join(format!("{stem}.vex")))?;
                check_footer(&vex, false)?;
                In::new(&vex).index_header("Lucene99HnswVectorsFormatIndex", version, version, Some(&commit.id), suffix)?;
                let vex = std::sync::Arc::new(vex);
                for g in graphs {
                    graphs_by_number.insert(g.number, (g.graph, vex.clone()));
                }
            }
            for f in read_vector_meta(&meta, suffix, &commit)? {
                if let Some(n) = names.get(&f.number) {
                    found.insert(n.clone(), (f, data.clone()));
                }
            }
        }
        let mut fields = Vec::new();
        let mut dims = 0;
        for name in vector_fields {
            let (f, data) = found
                .remove(*name)
                .ok_or_else(|| bad(format!("no byte vector field {name}")))?;
            if dims != 0 && f.dims != dims {
                return Err(bad("vector fields of different dimensions"));
            }
            dims = f.dims;
            let end = f.data_offset as usize + f.size * f.dims;
            if end > data.len() {
                return Err(bad("vector data out of range"));
            }
            let docs = ord_to_doc(&data, &f, documents)?;
            let ids = docs
                .iter()
                .map(|d| stored[0][*d as usize])
                .collect::<Vec<_>>();
            let groups = docs
                .iter()
                .map(|d| stored[1][*d as usize])
                .collect::<Vec<_>>();
            if ids.contains(&i64::MIN) {
                return Err(bad(format!("a vector without {id_field}")));
            }
            fields.push(VectorField {
                name: name.to_string(),
                data,
                offset: f.data_offset as usize,
                similarity: f.similarity,
                ids,
                by_group: {
                    let mut m: HashMap<i64, Vec<u32>> = HashMap::new();
                    for (ord, g) in groups.iter().enumerate() {
                        m.entry(*g).or_default().push(ord as u32);
                    }
                    m
                },
                groups,
                graph: match graphs_by_number.remove(&f.number) {
                    Some((g, _)) if g.size() != docs.len() => return Err(bad(format!("graph of {name} does not match its vectors"))),
                    g => g,
                },
                docs,
            });
        }
        if dims == 0 {
            return Err(bad("no vectors"));
        }
        let mut docs_per_group: HashMap<i64, usize> = HashMap::new();
        for g in &stored[1] {
            *docs_per_group.entry(*g).or_default() += 1;
        }
        Ok(LuceneVectorSet {
            docs_per_group,
            dims,
            fields,
            documents,
            user_data: commit.user_data,
        })
    }

    pub fn dims(&self) -> usize {
        self.dims
    }

    /// Reads every page of the graphs and vectors once, so the first
    /// searches do not wait on the disk (run it on a background thread
    /// after `open`; searches may run meanwhile). Returns the bytes touched.
    pub fn prefetch(&self, cancel: Option<&AtomicBool>) -> u64 {
        let mut maps: Vec<&Mmap> = Vec::new();
        for f in &self.fields {
            if let Some((_, vex)) = &f.graph {
                if !maps.iter().any(|m| std::ptr::eq(*m, &**vex)) {
                    maps.push(vex);
                }
            }
        }
        for f in &self.fields {
            if !maps.iter().any(|m| std::ptr::eq(*m, &*f.data)) {
                maps.push(&f.data);
            }
        }
        let mut sum = 0u64;
        let mut touched = 0u64;
        for m in maps {
            for chunk in m.chunks(1 << 20) {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return touched;
                }
                for page in chunk.chunks(4096) {
                    sum = sum.wrapping_add(page[0] as u64);
                }
                touched += chunk.len() as u64;
            }
        }
        std::hint::black_box(sum);
        touched
    }

    pub fn info(&self) -> LuceneSetInfo {
        LuceneSetInfo {
            dims: self.dims,
            fields: self
                .fields
                .iter()
                .map(|f| (f.name.clone(), f.ids.len()))
                .collect(),
            vectors: self.fields.iter().map(|f| f.ids.len()).sum(),
            documents: self.documents,
            user_data: self.user_data.clone(),
        }
    }

    /// The stored vector of `(field, ord)` (for checks).
    pub fn vector(&self, field: usize, ord: usize) -> &[i8] {
        let f = &self.fields[field];
        let s = &f.data[f.offset + ord * self.dims..f.offset + (ord + 1) * self.dims];
        // SAFETY: u8 and i8 have the same layout.
        unsafe { std::slice::from_raw_parts(s.as_ptr() as *const i8, s.len()) }
    }

    /// Every vector's (field, ord, id, group).
    pub fn for_each_key(&self, mut f: impl FnMut(usize, usize, i64, i64)) {
        for (fi, field) in self.fields.iter().enumerate() {
            for (ord, (id, g)) in field.ids.iter().zip(&field.groups).enumerate() {
                f(fi, ord, *id, *g);
            }
        }
    }

    /// Exact cosine scan: the `top` best vectors for `query` (any scale),
    /// optionally only those whose group passes `keep_group`. Every field
    /// is scanned; ties keep the lower (field, ord). The query is quantized
    /// to int8 (scale 127 / max |v|, the scale Pardes's int8 vectors use) and each
    /// row's score is dot / (|q| |row|) in integers.
    pub fn search(
        &self,
        query: &[f32],
        top: usize,
        keep_group: Option<&(dyn Fn(i64) -> bool + Sync)>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<LuceneHit>> {
        if query.len() != self.dims {
            return Err(Error::Invalid(format!(
                "query has {} dims, the set {}",
                query.len(),
                self.dims
            )));
        }
        let max = query.iter().fold(0f32, |m, v| m.max(v.abs()));
        if !(max.is_finite() && max > 0.0) {
            return Err(Error::Invalid("a zero or non-finite vector".into()));
        }
        let q: Vec<i8> = query
            .iter()
            .map(|v| (v * 127.0 / max).round().clamp(-127.0, 127.0) as i8)
            .collect();
        let qn = (q.iter().map(|v| (*v as i64) * (*v as i64)).sum::<i64>() as f64).sqrt();
        if top == 0 {
            return Ok(Vec::new());
        }
        const BLOCK: usize = 8192;
        let mut jobs = Vec::new();
        for (fi, f) in self.fields.iter().enumerate() {
            if f.similarity != Similarity::Cosine {
                return Err(bad(format!("field {} is not cosine", f.name)));
            }
            let mut s = 0;
            while s < f.ids.len() {
                jobs.push((fi, s, (s + BLOCK).min(f.ids.len())));
                s += BLOCK;
            }
        }
        let dims = self.dims;
        let parts: Vec<Vec<(f32, u16, u32)>> = jobs
            .par_iter()
            .map(|&(fi, s, e)| {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return Vec::new();
                }
                let f = &self.fields[fi];
                let rows = &f.data[f.offset + s * dims..f.offset + e * dims];
                let mut best: Vec<(f32, u16, u32)> = Vec::new();
                let mut floor = f32::NEG_INFINITY;
                for (i, row) in rows.chunks_exact(dims).enumerate() {
                    let ord = s + i;
                    if let Some(k) = keep_group {
                        if !k(f.groups[ord]) {
                            continue;
                        }
                    }
                    let (dot, norm) = dot_norm(&q, row);
                    if norm == 0 {
                        continue;
                    }
                    let score = (dot as f64 / (qn * (norm as f64).sqrt())) as f32;
                    if best.len() >= top && score <= floor {
                        continue;
                    }
                    best.push((score, fi as u16, ord as u32));
                    if best.len() >= top * 2 {
                        trim(&mut best, top);
                        floor = best.last().unwrap().0;
                    }
                }
                trim(&mut best, top);
                best
            })
            .collect();
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(Error::Cancelled);
        }
        let mut all: Vec<_> = parts.into_iter().flatten().collect();
        trim(&mut all, top);
        Ok(all
            .into_iter()
            .map(|(score, fi, ord)| {
                let f = &self.fields[fi as usize];
                LuceneHit {
                    id: f.ids[ord as usize],
                    group: f.groups[ord as usize],
                    score,
                    field: fi,
                }
            })
            .collect())
    }
}

/// `OnnxEmbeddingProvider.quantizeInt8` (Pardes): `round(v * 127 / max|v|)`
/// in float, Java's `roundToInt` (half up), clamped to -128..=127.
pub fn quantize_int8(v: &[f32]) -> Vec<i8> {
    let max = v.iter().fold(0f32, |m, x| if x.abs() > m { x.abs() } else { m });
    if max == 0.0 {
        return vec![0; v.len()];
    }
    v.iter()
        .map(|x| {
            let q = (x * 127f32 / max) as f64;
            ((q + 0.5).floor().clamp(-128.0, 127.0)) as i8
        })
        .collect()
}

/// Lucene's byte cosine (`VectorUtil.cosine`) as the score `(1 + cos) / 2`.
#[inline]
fn lucene_cosine_score(q: &[i8], row: &[u8]) -> f32 {
    let (mut sum, mut n1, mut n2) = (0i32, 0i32, 0i32);
    for (a, b) in q.iter().zip(row) {
        let (a, b) = (*a as i32, *b as i8 as i32);
        sum += a * b;
        n1 += a * a;
        n2 += b * b;
    }
    let cos = (sum as f64 / ((n1 as f64) * (n2 as f64)).sqrt()) as f32;
    (1f32 + cos) / 2f32
}

struct FieldScorer<'a> {
    q: &'a [i8],
    rows: &'a [u8],
    dims: usize,
    docs: &'a [u32],
}

impl hnsw::Scorer for FieldScorer<'_> {
    fn score(&self, ord: u32) -> f32 {
        let at = ord as usize * self.dims;
        lucene_cosine_score(self.q, &self.rows[at..at + self.dims])
    }
    fn doc(&self, ord: u32) -> u32 {
        self.docs[ord as usize]
    }
}

/// `java.util.PriorityQueue` with a comparator: the same array, so its
/// iteration order is Java's (Pardes sorts it stably).
struct JavaPq<T, F: Fn(&T, &T) -> std::cmp::Ordering> {
    q: Vec<T>,
    cmp: F,
}

impl<T: Copy, F: Fn(&T, &T) -> std::cmp::Ordering> JavaPq<T, F> {
    fn offer(&mut self, x: T) {
        let mut k = self.q.len();
        self.q.push(x);
        while k > 0 {
            let parent = (k - 1) >> 1;
            let e = self.q[parent];
            if (self.cmp)(&x, &e) != std::cmp::Ordering::Less {
                break;
            }
            self.q[k] = e;
            k = parent;
        }
        self.q[k] = x;
    }
    fn poll(&mut self) -> Option<T> {
        let n = self.q.len();
        if n == 0 {
            return None;
        }
        let result = self.q[0];
        let x = self.q.pop().unwrap();
        let n = n - 1;
        if n > 0 {
            let mut k = 0;
            let half = n >> 1;
            while k < half {
                let mut child = 2 * k + 1;
                let right = child + 1;
                if right < n && (self.cmp)(&self.q[child], &self.q[right]) == std::cmp::Ordering::Greater {
                    child = right;
                }
                if (self.cmp)(&x, &self.q[child]) != std::cmp::Ordering::Greater {
                    break;
                }
                self.q[k] = self.q[child];
                k = child;
            }
            self.q[k] = x;
        }
        Some(result)
    }
}

/// Java's `HashMap<Integer, _>` iteration order for keys inserted in
/// `order`: by bucket of the final table, then insertion order.
fn java_hashmap_order(keys: &[u32]) -> Vec<usize> {
    let mut cap = 16usize;
    while keys.len() > cap * 3 / 4 {
        cap *= 2;
    }
    let mut idx: Vec<usize> = (0..keys.len()).collect();
    idx.sort_by_key(|&i| {
        let h = keys[i] as i32;
        let hash = (h ^ ((h as u32) >> 16) as i32) as u32 as usize;
        (hash & (cap - 1), i)
    });
    idx
}

/// Options of [`LuceneVectorSet::search_knn`].
#[derive(Clone, Debug, Default)]
pub struct KnnOptions {
    /// Results wanted (Pardes: 150).
    pub k: usize,
    /// Indexes of the fields to search (order of `open`); empty: all.
    pub fields: Vec<usize>,
    /// Only vectors of these groups (Pardes: books); None: all.
    pub groups: Option<std::collections::HashSet<i64>>,
    /// A filter keeping at most `min(exact_limit, vectors / exact_share)` of
    /// a field's vectors is scored exhaustively (Pardes: 100,000 and 8).
    pub exact_limit: usize,
    pub exact_share: usize,
}

/// The result of [`LuceneVectorSet::search_knn`].
#[derive(Clone, Debug, Default)]
pub struct KnnResult {
    /// Best first; `score` is Lucene's `(1 + cos) / 2`.
    pub hits: Vec<LuceneHit>,
    /// A field's graph walk returned fewer than `k` (unfiltered: the short
    /// list is kept, as Pardes does without seeds).
    pub short: bool,
}

impl LuceneVectorSet {
    /// Pardes's dense search (`IndependentSemanticSearch.search`) over the
    /// stored HNSW graphs: per field Lucene's `searchNearestVectors` (or the
    /// exhaustive pass for a small filter), then the best score per doc
    /// over the fields, the top `k`, ordered as Pardes orders them.
    pub fn search_knn(&self, query: &[i8], options: &KnnOptions) -> Result<KnnResult> {
        if query.len() != self.dims {
            return Err(Error::Invalid(format!("query has {} dims, the set {}", query.len(), self.dims)));
        }
        if query.iter().all(|v| *v == 0) {
            return Err(Error::Invalid("a zero query vector".into()));
        }
        let k = options.k;
        let mut result = KnnResult::default();
        if k == 0 {
            return Ok(result);
        }
        let fields: Vec<usize> = if options.fields.is_empty() { (0..self.fields.len()).collect() } else { options.fields.clone() };
        // doc -> best score, in Java HashMap insertion order
        let mut order: Vec<u32> = Vec::new();
        let mut best: HashMap<u32, (f32, usize, usize)> = HashMap::new();
        for &fi in &fields {
            let f = self.fields.get(fi).ok_or_else(|| Error::Invalid(format!("no field {fi}")))?;
            let rows = &f.data[f.offset..f.offset + f.ids.len() * self.dims];
            let scorer = FieldScorer { q: query, rows, dims: self.dims, docs: &f.docs };
            // the filter's ords, ascending, and a bitset of them
            let kept: Option<(Vec<u32>, Vec<u64>)> = options.groups.as_ref().map(|groups| {
                let mut ords: Vec<u32> = groups.iter().filter_map(|g| f.by_group.get(g)).flatten().copied().collect();
                ords.sort_unstable();
                let mut bits = vec![0u64; f.ids.len().div_ceil(64)];
                for o in &ords {
                    bits[(*o / 64) as usize] |= 1 << (o % 64);
                }
                (ords, bits)
            });
            let keep = |ord: u32| kept.as_ref().is_none_or(|(_, b)| b[(ord / 64) as usize] & (1 << (ord % 64)) != 0);
            let found: Vec<(u32, f32)> = 'field: {
                if let Some((ords, _)) = &kept {
                    let limit = options.exact_limit.min(f.ids.len() / options.exact_share.max(1));
                    if ords.len() <= limit {
                        break 'field exact(&scorer, ords, k);
                    }
                }
                // AcceptDocs.cost(): the filter's docs over the segment, any field
                let cost = options.groups.as_ref().map(|g| g.iter().filter_map(|x| self.docs_per_group.get(x)).sum());
                let walked = walk(f, &scorer, kept.as_ref().map(|_| &keep as &dyn Fn(u32) -> bool), cost, k, self.documents)?;
                if walked.len() >= k {
                    break 'field walked;
                }
                result.short = true;
                if let Some((ords, _)) = &kept {
                    break 'field exact(&scorer, ords, k);
                }
                walked
            };
            for (doc, score) in found {
                let ord = f.docs.binary_search(&doc).map_err(|_| bad("doc without a vector"))?;
                match best.get_mut(&doc) {
                    Some(e) => {
                        if score > e.0 {
                            *e = (score, fi, ord);
                        }
                    }
                    None => {
                        order.push(doc);
                        best.insert(doc, (score, fi, ord));
                    }
                }
            }
        }
        let mut entries: Vec<u32> = java_hashmap_order(&order).into_iter().map(|i| order[i]).collect();
        entries.sort_by(|a, b| best[b].0.total_cmp(&best[a].0)); // stable, as sortedByDescending
        entries.truncate(k);
        let mut seen = std::collections::HashSet::new();
        result.hits = entries
            .into_iter()
            .filter(|doc| {
                let (_, fi, ord) = best[doc];
                seen.insert(self.fields[fi].ids[ord]) // Pardes's seenLineIds
            })
            .map(|doc| {
                let (score, fi, ord) = best[&doc];
                let f = &self.fields[fi];
                LuceneHit { id: f.ids[ord], group: f.groups[ord], score, field: fi as u16 }
            })
            .collect();
        Ok(result)
    }
}

/// `LeafReader.searchNearestVectors` -> `Lucene99HnswVectorsReader.search`.
fn walk(f: &VectorField, scorer: &FieldScorer, accept: Option<&dyn Fn(u32) -> bool>, cost: Option<usize>, k: usize, max_doc: u32) -> Result<Vec<(u32, f32)>> {
    let n = f.ids.len();
    let k = k.min(n);
    if k == 0 {
        return Ok(Vec::new());
    }
    let mut top = hnsw::TopK::new(k);
    let graph_size = if f.graph.is_some() { n } else { 0 };
    // AcceptDocs cost: live docs -> maxDoc; a filter -> its doc count
    let cost = cost.unwrap_or(max_doc as usize);
    let filtered = cost.min(graph_size);
    let do_hnsw = k < n && graph_size > 0 && hnsw::expected_visited(k, graph_size) < filtered;
    if do_hnsw {
        let (g, vex) = f.graph.as_ref().unwrap();
        hnsw::search(g, vex, scorer, accept, &mut top)?;
    } else {
        use hnsw::Scorer;
        for ord in 0..n as u32 {
            if accept.is_none_or(|a| a(ord)) {
                top.collect(scorer.doc(ord), scorer.score(ord));
            }
        }
    }
    Ok(top.into_sorted())
}

/// Pardes's `exactSearch`: every kept vector scored, its PriorityQueue
/// (worst first: lower score, then higher doc) kept as Java keeps it.
fn exact(scorer: &FieldScorer, ords: &[u32], k: usize) -> Vec<(u32, f32)> {
    use hnsw::Scorer;
    let cmp = |a: &(u32, f32), b: &(u32, f32)| {
        // Kotlin compareBy { score } on boxed Float: Float.compare
        java_float_cmp(a.1, b.1).then(b.0.cmp(&a.0))
    };
    let mut pq = JavaPq { q: Vec::with_capacity(k + 1), cmp };
    for &ord in ords {
        let s = scorer.score(ord);
        let doc = scorer.doc(ord);
        if pq.q.len() < k {
            pq.offer((doc, s));
        } else if s > pq.q[0].1 {
            pq.poll();
            pq.offer((doc, s));
        }
    }
    let mut v = pq.q;
    v.sort_by(|a, b| java_float_cmp(b.1, a.1)); // stable, sortedByDescending
    v
}

/// `Float.compare`.
fn java_float_cmp(a: f32, b: f32) -> std::cmp::Ordering {
    a.partial_cmp(&b).unwrap_or_else(|| a.is_nan().cmp(&b.is_nan())).then_with(|| {
        let (x, y) = (a.to_bits() as i32, b.to_bits() as i32);
        if a == b { x.cmp(&y) } else { std::cmp::Ordering::Equal }
    })
}

fn trim(v: &mut Vec<(f32, u16, u32)>, top: usize) {
    v.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    v.truncate(top);
}

/// Integer dot product of the query and a row, and the row's squared norm.
#[inline]
fn dot_norm(q: &[i8], row: &[u8]) -> (i32, i32) {
    let mut dot = 0i32;
    let mut norm = 0i32;
    for (a, b) in q.iter().zip(row) {
        let b = *b as i8 as i32;
        dot += *a as i32 * b;
        norm += b * b;
    }
    (dot, norm)
}

#[cfg(test)]
mod lucene_tests {
    use super::*;

    #[test]
    fn lz4_literals_and_overlapping_match() {
        // token: 1 literal + match of 4+3=7 bytes at distance 1, then 0 literals end.
        let src = [0x13u8, b'a', 1, 0, 0x10, b'b'];
        let mut out = Vec::new();
        lz4(&mut In::new(&src), 9, &mut out).unwrap();
        assert_eq!(out, b"aaaaaaaab");
    }

    #[test]
    fn read_ints_blocks_and_tail() {
        // 130 values at 8 bits: one block of 16 longs, then 2 single bytes.
        let mut b = vec![8u8];
        let mut want = vec![0u64; 130];
        for i in 0..16 {
            let mut l = 0u64;
            for j in 0..8 {
                let v = (i * 8 + j) as u64;
                want[j * 16 + i] = v;
                l |= v << (64 - 8 * (j + 1));
            }
            b.extend_from_slice(&l.to_le_bytes());
        }
        b.extend_from_slice(&[200, 201]);
        want[128] = 200;
        want[129] = 201;
        let mut out = Vec::new();
        read_ints(&mut In::new(&b), 130, &mut out).unwrap();
        assert_eq!(out, want);
    }

    #[test]
    fn tlong_and_zigzag() {
        assert_eq!(zigzag(0), 0);
        assert_eq!(zigzag(1), -1);
        assert_eq!(zigzag(2), 1);
        // 5 with no time encoding: zigzag 10 fits in 5 bits.
        assert_eq!(read_tlong(&mut In::new(&[10])).unwrap(), 5);
        // a large value through the continuation vlong.
        let v: i64 = 123_456_789;
        let z = (v as u64) << 1;
        let mut b = vec![(z & 0x1f) as u8 | 0x20];
        let mut rest = z >> 5;
        loop {
            let byte = (rest & 0x7f) as u8;
            rest >>= 7;
            if rest == 0 {
                b.push(byte);
                break;
            }
            b.push(byte | 0x80);
        }
        assert_eq!(read_tlong(&mut In::new(&b)).unwrap(), v);
    }

    #[test]
    fn dot_norm_signed() {
        let q = [1i8, -2, 3];
        let row = [255u8, 2, 0]; // -1, 2, 0
        assert_eq!(dot_norm(&q, &row), (-1 - 4, 1 + 4));
    }

    /// Pardes's search compared with Lucene's (a reference file of
    /// `query mode line_id score` lines from `Ref.java`).
    #[test]
    fn knn_matches_lucene_if_given() {
        let (Ok(dir), Ok(probe), Ok(reference)) =
            (std::env::var("SEFORIM_LUCENE_TEST_DIR"), std::env::var("SEFORIM_LUCENE_PROBE"), std::env::var("SEFORIM_LUCENE_REF"))
        else {
            return;
        };
        let set = LuceneVectorSet::open(Path::new(&dir), &["vec", "vec_base"], "line_id", "book_id").unwrap();
        let b = std::fs::read(probe).unwrap();
        let dims = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
        let mut want: HashMap<(usize, String), Vec<(i64, u32)>> = HashMap::new();
        for line in std::fs::read_to_string(reference).unwrap().lines() {
            let p: Vec<&str> = line.split(' ').collect();
            want.entry((p[0].parse().unwrap(), p[1].to_string())).or_default().push((p[2].parse().unwrap(), p[3].parse::<f32>().unwrap().to_bits()));
        }
        let queries = want.keys().map(|k| k.0).max().unwrap() + 1;
        let large: std::collections::HashSet<i64> = (0..9000).filter(|i| i % 3 == 0).collect();
        let small: std::collections::HashSet<i64> = (100..120).collect();
        let (mut same, mut total, mut ms) = (0, 0, Vec::new());
        for qi in 0..queries {
            let at = 8 + qi * (8 + dims * 4);
            let f: Vec<f32> = b[at + 8..at + 8 + dims * 4].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
            let q = quantize_int8(&f);
            for mode in ["all", "base", "large", "small"] {
                let o = KnnOptions {
                    k: 150,
                    fields: if mode == "base" { vec![1] } else { vec![] },
                    groups: match mode { "large" => Some(large.clone()), "small" => Some(small.clone()), _ => None },
                    exact_limit: 100_000,
                    exact_share: 8,
                };
                let t = std::time::Instant::now();
                let got = set.search_knn(&q, &o).unwrap();
                ms.push((mode, t.elapsed().as_secs_f64() * 1000.0));
                let got: Vec<(i64, u32)> = got.hits.iter().map(|h| (h.id, h.score.to_bits())).collect();
                total += 1;
                if got == want[&(qi, mode.to_string())] {
                    same += 1;
                } else {
                    let w = &want[&(qi, mode.to_string())];
                    let common = got.iter().filter(|g| w.contains(g)).count();
                    eprintln!("differs: query {qi} {mode}: {} vs {} hits, {common} in common", got.len(), w.len());
                }
            }
        }
        for mode in ["all", "base", "large", "small"] {
            let v: Vec<f64> = ms.iter().filter(|m| m.0 == mode).map(|m| m.1).collect();
            let mut s = v.clone();
            s.sort_by(f64::total_cmp);
            eprintln!("{mode}: median {:.1} ms, max {:.1} ms", s[s.len() / 2], s[s.len() - 1]);
        }
        eprintln!("identical result lists: {same} / {total}");
        assert_eq!(same, total);
    }

    /// Runs on a real index when `SEFORIM_LUCENE_TEST_DIR` names one (CI).
    #[test]
    fn real_index_if_given() {
        let Ok(dir) = std::env::var("SEFORIM_LUCENE_TEST_DIR") else {
            return;
        };
        let t = std::time::Instant::now();
        let set =
            LuceneVectorSet::open(Path::new(&dir), &["vec", "vec_base"], "line_id", "book_id")
                .unwrap();
        let open_ms = t.elapsed().as_millis();
        let info = set.info();
        eprintln!(
            "open {open_ms} ms {:?}",
            (
                info.dims,
                &info.fields,
                info.vectors,
                info.documents,
                &info.user_data
            )
        );
        for (field, ord) in [(0usize, 7usize), (0, 4_000_000), (1, 100_000)] {
            let q: Vec<f32> = set.vector(field, ord).iter().map(|v| *v as f32).collect();
            let t = std::time::Instant::now();
            let hits = set.search(&q, 150, None, None).unwrap();
            eprintln!("scan {} ms top {:?}", t.elapsed().as_millis(), &hits[..2]);
            assert!(hits[0].score > 0.999, "{hits:?}");
            let t = std::time::Instant::now();
            let few = set.search(&q, 150, Some(&|g| g % 50 == 0), None).unwrap();
            eprintln!(
                "filtered scan {} ms, {} hits",
                t.elapsed().as_millis(),
                few.len()
            );
        }
        // Lines embedded by the host from a seforim.db (u32 n, u32 dims, then
        // i64 line id + f32[dims] each): their own stored vector should be the
        // closest, which proves the id mapping and that the ids fit that DB.
        let Ok(probe) = std::env::var("SEFORIM_LUCENE_PROBE") else {
            return;
        };
        let b = std::fs::read(probe).unwrap();
        let n = u32::from_le_bytes(b[0..4].try_into().unwrap()) as usize;
        let dims = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
        let mut by_id = HashMap::new();
        set.for_each_key(|f, o, id, _| {
            by_id.insert(id, (f, o));
        });
        let (mut own_sum, mut top1, mut top10, mut missing, mut rand_sum) = (0f64, 0, 0, 0, 0f64);
        for i in 0..n {
            let at = 8 + i * (8 + dims * 4);
            let id = i64::from_le_bytes(b[at..at + 8].try_into().unwrap());
            let q: Vec<f32> = b[at + 8..at + 8 + dims * 4]
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
                .collect();
            let Some(&(f, o)) = by_id.get(&id) else {
                missing += 1;
                continue;
            };
            let cos = |v: &[i8]| {
                let (d, n) = v.iter().zip(&q).fold((0f64, 0f64), |(d, n), (a, b)| {
                    (d + *a as f64 * *b as f64, n + (*a as f64).powi(2))
                });
                d / n.sqrt() / q.iter().map(|x| (*x as f64).powi(2)).sum::<f64>().sqrt()
            };
            own_sum += cos(set.vector(f, o));
            rand_sum += cos(set.vector(0, (i * 7919) % 4_000_000));
            let hits = set.search(&q, 10, None, None).unwrap();
            if hits[0].id == id {
                top1 += 1;
            }
            if hits.iter().any(|h| h.id == id) {
                top10 += 1;
            }
        }
        let k = (n - missing) as f64;
        eprintln!("probe: {n} lines, {missing} without a vector, own cosine {:.4}, random cosine {:.4}, own vector top1 {top1}, top10 {top10}", own_sum / k, rand_sum / k);
    }
}
