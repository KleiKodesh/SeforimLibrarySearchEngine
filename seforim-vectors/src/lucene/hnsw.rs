//! Lucene's HNSW graph (`Lucene99HnswVectorsFormat`, `.vem` / `.vex`) and its
//! search, ported step for step from Lucene 10.5 so a walk visits the same
//! nodes and keeps the same vectors as Lucene's own `searchNearestVectors`:
//! `HnswGraphSearcher` (entry point down the levels, then the beam on level
//! 0 with `Math.nextUp` bounds), `NeighborQueue`'s (score, node) encoding for
//! every tie, `TopKnnCollector`, the byte cosine score `(1 + cos) / 2`, and
//! the exhaustive pass Lucene takes instead when a filter keeps few vectors.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::{bad, In};
use crate::Result;

/// `DirectMonotonicReader.Meta` + its data.
struct Monotonic {
    shift: u32,
    mins: Vec<i64>,
    avgs: Vec<f32>,
    offsets: Vec<i64>,
    bpvs: Vec<u8>,
    /// Absolute start of the data in the file.
    base: usize,
}

impl Monotonic {
    fn load(r: &mut In, count: u64, shift: u32) -> Result<Monotonic> {
        if shift > 62 {
            return Err(bad("bad block shift"));
        }
        let blocks = count.div_ceil(1u64 << shift) as usize;
        let mut m = Monotonic { shift, mins: vec![], avgs: vec![], offsets: vec![], bpvs: vec![], base: 0 };
        for _ in 0..blocks {
            m.mins.push(r.le_i64()?);
            m.avgs.push(f32::from_bits(r.le_i32()? as u32));
            m.offsets.push(r.le_i64()?);
            let bpv = r.u8()?;
            if bpv > 64 || (bpv > 56 && bpv != 64) || *m.offsets.last().unwrap() < 0 {
                return Err(bad("bad monotonic block"));
            }
            m.bpvs.push(bpv);
        }
        Ok(m)
    }

    /// `DirectMonotonicReader.get` (`(long) (avg * blockIndex)` in float, as Java).
    fn get(&self, file: &[u8], index: u64) -> Result<i64> {
        let block = (index >> self.shift) as usize;
        let i = index & ((1u64 << self.shift) - 1);
        let bpv = *self.bpvs.get(block).ok_or_else(|| bad("monotonic index out of range"))? as u64;
        let delta = if bpv == 0 {
            0
        } else {
            let start = self.base.checked_add(self.offsets[block] as usize).ok_or_else(|| bad("bad monotonic offset"))?;
            let bit = i * bpv;
            let at = start + (bit >> 3) as usize;
            let mut word = [0u8; 8];
            let avail = file.len().saturating_sub(at).min(8);
            if avail == 0 {
                return Err(bad("monotonic data out of range"));
            }
            word[..avail].copy_from_slice(&file[at..at + avail]);
            let w = u64::from_le_bytes(word);
            if bpv == 64 {
                w as i64
            } else {
                ((w >> (bit & 7)) & ((1u64 << bpv) - 1)) as i64
            }
        };
        Ok(self.mins[block] + (self.avgs[block] * i as f32) as i64 + delta)
    }
}

/// One field's graph.
pub(super) struct Graph {
    m: usize,
    size: usize,
    /// Nodes of each level above 0, sorted.
    levels: Vec<Vec<u32>>,
    level_start: Vec<u64>,
    offsets: Monotonic,
    /// Graph data: absolute start in the `.vex` file.
    data: usize,
    group_varint: bool,
    pub(super) entry: u32,
}

pub(super) struct GraphMeta {
    pub number: u32,
    pub graph: Graph,
}

/// The fields of a `.vem` file (`Lucene99HnswVectorsReader.readFields`);
/// `vex_base` is where the `.vex` header ends (offsets in the meta are
/// absolute file positions).
pub(super) fn read_graph_meta(b: &[u8], suffix: &str, id: &[u8; 16]) -> Result<(Vec<GraphMeta>, u32)> {
    let mut r = In::new(b);
    let version = r.index_header("Lucene99HnswVectorsFormatMeta", 0, 1, Some(id), suffix)?;
    let mut out = Vec::new();
    loop {
        let number = r.le_i32()?;
        if number == -1 {
            break;
        }
        r.le_i32()?; // encoding
        r.le_i32()?; // similarity
        let index_offset = r.vlong()? as usize;
        r.vlong()?; // index length
        r.vint()?; // dims
        let size = r.le_i32()?;
        if size < 0 {
            return Err(bad("negative graph size"));
        }
        let size = size as usize;
        let m = r.vint()? as usize;
        if m == 0 || m > 512 {
            return Err(bad("bad graph max connections"));
        }
        let num_levels = r.vint()? as usize;
        let mut levels = Vec::new();
        let mut offsets_count = 0u64;
        for level in 0..num_levels {
            if level > 0 {
                let n = r.vint()? as usize;
                offsets_count += n as u64;
                let mut nodes = Vec::with_capacity(n);
                let mut prev = 0u32;
                for i in 0..n {
                    let d = r.vint()?;
                    prev = if i == 0 {
                        d
                    } else {
                        prev.checked_add(d).filter(|_| d > 0).ok_or_else(|| bad("graph level nodes not ascending"))?
                    };
                    if prev as usize >= size {
                        return Err(bad("graph node out of range"));
                    }
                    nodes.push(prev);
                }
                levels.push(nodes);
            } else {
                offsets_count += size as u64;
            }
        }
        let offsets = if offsets_count > 0 {
            let at = r.le_i64()? as usize;
            let shift = r.vint()?;
            let mut mono = Monotonic::load(&mut r, offsets_count, shift)?;
            r.le_i64()?; // length
            mono.base = at;
            mono
        } else {
            Monotonic { shift: 0, mins: vec![], avgs: vec![], offsets: vec![], bpvs: vec![], base: 0 }
        };
        let mut level_start = vec![0u64];
        for l in 1..num_levels {
            let prev = if l == 1 { size } else { levels[l - 2].len() };
            level_start.push(level_start[l - 1] + prev as u64);
        }
        if levels.iter().any(|l| l.is_empty()) || (size == 0 && num_levels > 1) {
            return Err(bad("empty graph level"));
        }
        let entry = if num_levels > 1 { levels[num_levels - 2][0] } else { 0 };
        out.push(GraphMeta {
            number: number as u32,
            graph: Graph { m, size, levels, level_start, offsets, data: index_offset, group_varint: version >= 1, entry },
        });
    }
    Ok((out, version))
}

impl Graph {
    pub(super) fn size(&self) -> usize {
        self.size
    }

    fn num_levels(&self) -> usize {
        self.levels.len() + 1
    }

    /// `OffHeapHnswGraph.seek` + reading every neighbour.
    fn neighbors(&self, vex: &[u8], level: usize, node: u32, out: &mut Vec<u32>) -> Result<()> {
        out.clear();
        let index = if level == 0 {
            node as u64
        } else {
            self.levels[level - 1].binary_search(&node).map_err(|_| bad("graph node not on its level"))? as u64
        };
        let at = self.offsets.get(vex, index + self.level_start[level])?;
        let at = usize::try_from(at).ok().and_then(|a| a.checked_add(self.data)).ok_or_else(|| bad("bad graph offset"))?;
        let mut r = In::at(vex, at);
        let count = r.vint()? as usize;
        if count > self.m * 2 {
            return Err(bad("too many neighbours"));
        }
        let mut sum = 0u32;
        if self.group_varint {
            let mut i = 0;
            while i + 4 <= count {
                let flag = r.u8()?;
                for k in 0..4 {
                    let n = ((flag >> (6 - 2 * k)) & 3) as usize + 1;
                    let mut v = 0u32;
                    for (j, b) in r.take(n)?.iter().enumerate() {
                        v |= (*b as u32) << (8 * j);
                    }
                    sum = sum.wrapping_add(v);
                    out.push(sum);
                }
                i += 4;
            }
            while i < count {
                sum = sum.wrapping_add(r.vint()?);
                out.push(sum);
                i += 1;
            }
        } else {
            for _ in 0..count {
                sum = sum.wrapping_add(r.vint()?);
                out.push(sum);
            }
        }
        if out.iter().any(|n| *n as usize >= self.size) {
            return Err(bad("neighbour out of range"));
        }
        Ok(())
    }
}

/// `NumericUtils.floatToSortableInt`.
fn sortable(score: f32) -> i32 {
    let bits = score.to_bits() as i32;
    bits ^ ((bits >> 31) & 0x7fff_ffff)
}

fn unsortable(v: i32) -> f32 {
    f32::from_bits((v ^ ((v >> 31) & 0x7fff_ffff)) as u32)
}

/// `NeighborQueue.encode` before the heap order is applied.
fn encode(node: u32, score: f32) -> i64 {
    ((sortable(score) as i64) << 32) | (!node as i64 & 0xffff_ffff)
}

fn decode_score(v: i64) -> f32 {
    unsortable((v >> 32) as i32)
}

fn decode_node(v: i64) -> u32 {
    !(v as u32)
}

/// Java's `Math.nextUp(float)`.
fn next_up(f: f32) -> f32 {
    if f.is_nan() || f == f32::INFINITY {
        return f;
    }
    if f == 0.0 {
        return f32::from_bits(1);
    }
    let b = f.to_bits();
    f32::from_bits(if f > 0.0 { b + 1 } else { b - 1 })
}

/// `TopKnnCollector` over docs (`OrdinalTranslatedKnnCollector`).
pub(super) struct TopK {
    k: usize,
    heap: BinaryHeap<Reverse<i64>>,
}

impl TopK {
    pub(super) fn new(k: usize) -> TopK {
        TopK { k, heap: BinaryHeap::with_capacity(k + 1) }
    }
    /// `insertWithOverflow`.
    pub(super) fn collect(&mut self, doc: u32, score: f32) -> bool {
        let v = encode(doc, score);
        if self.heap.len() < self.k {
            self.heap.push(Reverse(v));
            return true;
        }
        if v < self.heap.peek().unwrap().0 {
            return false;
        }
        self.heap.pop();
        self.heap.push(Reverse(v));
        true
    }
    pub(super) fn min_competitive(&self) -> f32 {
        if self.heap.len() >= self.k {
            decode_score(self.heap.peek().unwrap().0)
        } else {
            f32::NEG_INFINITY
        }
    }
    /// `topDocs`: best first.
    pub(super) fn into_sorted(self) -> Vec<(u32, f32)> {
        let mut v: Vec<i64> = self.heap.into_iter().map(|r| r.0).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v.into_iter().map(|e| (decode_node(e), decode_score(e))).collect()
    }
}

/// `HnswGraphSearcher.expectedVisitedNodes`.
pub(super) fn expected_visited(k: usize, graph_size: usize) -> usize {
    ((graph_size as f64).ln() * k as f64) as i64 as usize
}

/// The scorer: `score(ord)` is Lucene's `(1 + cosine) / 2`.
pub(super) trait Scorer {
    fn score(&self, ord: u32) -> f32;
    fn doc(&self, ord: u32) -> u32;
}

/// `HnswGraphSearcher.search` (default strategy: never the filtered searcher).
pub(super) fn search(graph: &Graph, vex: &[u8], scorer: &dyn Scorer, accept: Option<&dyn Fn(u32) -> bool>, top: &mut TopK) -> Result<()> {
    let size = graph.size;
    let mut visited = vec![0u64; size.div_ceil(64)];
    let get_and_set = |v: &mut Vec<u64>, n: u32| {
        let (w, b) = ((n / 64) as usize, 1u64 << (n % 64));
        let was = v[w] & b != 0;
        v[w] |= b;
        was
    };
    let mut nbrs = Vec::with_capacity(graph.m * 2);
    let mut bulk: Vec<(u32, f32)> = Vec::with_capacity(graph.m * 2);

    // findBestEntryPoint
    let mut ep = graph.entry;
    if graph.num_levels() > 1 {
        let mut cur = scorer.score(ep);
        for level in (1..graph.num_levels()).rev() {
            get_and_set(&mut visited, ep);
            let mut better = true;
            while better {
                better = false;
                graph.neighbors(vex, level, ep, &mut nbrs)?;
                bulk.clear();
                for &n in &nbrs {
                    if !get_and_set(&mut visited, n) {
                        bulk.push((n, scorer.score(n)));
                    }
                }
                let max = bulk.iter().fold(f32::NEG_INFINITY, |m, s| m.max(s.1));
                if max > cur {
                    for &(n, s) in &bulk {
                        if s > cur {
                            cur = s;
                            ep = n;
                            better = true;
                        }
                    }
                }
            }
        }
    }

    // searchLevel(0)
    visited.iter_mut().for_each(|w| *w = 0);
    let mut candidates: BinaryHeap<i64> = BinaryHeap::new();
    let s = scorer.score(ep);
    get_and_set(&mut visited, ep);
    candidates.push(encode(ep, s));
    if accept.is_none_or(|a| a(ep)) {
        top.collect(scorer.doc(ep), s);
    }
    let mut min_accepted = next_up(top.min_competitive());
    let mut explore_min = true;
    while let Some(&head) = candidates.peek() {
        let top_sim = decode_score(head);
        if top_sim < min_accepted {
            if explore_min && next_up(top_sim) == min_accepted {
                explore_min = false;
            } else {
                break;
            }
        }
        candidates.pop();
        graph.neighbors(vex, 0, decode_node(head), &mut nbrs)?;
        bulk.clear();
        for &n in &nbrs {
            if !get_and_set(&mut visited, n) {
                bulk.push((n, scorer.score(n)));
            }
        }
        let max = bulk.iter().fold(f32::NEG_INFINITY, |m, s| m.max(s.1));
        if !bulk.is_empty() && max > top.min_competitive() {
            for &(n, s) in &bulk {
                if s >= min_accepted {
                    candidates.push(encode(n, s));
                    if accept.is_none_or(|a| a(n)) && top.collect(scorer.doc(n), s) {
                        let old = min_accepted;
                        min_accepted = next_up(top.min_competitive());
                        if min_accepted > old {
                            explore_min = true;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbor_queue_ties_keep_the_lower_node() {
        let mut t = TopK::new(2);
        t.collect(5, 0.5);
        t.collect(3, 0.5);
        t.collect(4, 0.5); // full: 4 beats 5 (lower node wins a tie)
        assert_eq!(t.into_sorted(), vec![(3, 0.5), (4, 0.5)]);
        let mut c = BinaryHeap::new();
        c.push(encode(9, 0.7));
        c.push(encode(2, 0.7));
        assert_eq!(decode_node(c.pop().unwrap()), 2);
    }

    #[test]
    fn next_up_and_sortable() {
        assert!(next_up(0.5) > 0.5);
        assert_eq!(next_up(f32::NEG_INFINITY), f32::MIN);
        for f in [-1.5f32, -0.0, 0.0, 0.25, 7.0] {
            assert_eq!(unsortable(sortable(f)).to_bits(), f.to_bits());
        }
        assert!(sortable(-1.0) < sortable(0.5));
    }
}
