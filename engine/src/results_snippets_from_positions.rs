//! Snippets located from the index positions (an index built with
//! positions): the engine already knows, from the postings, at which word
//! positions of a line the query's matched terms sit, so the locator need
//! not hash every word of the text to find them.
//!
//! Per batch, each line's doc is known (a hit's doc is kept from the
//! search; any other line is found by its `line_id`), and every matched term
//! of the session (the sinks' terms of the main query, the phrase
//! alternatives and the text-level negatives, numbered once) is read from
//! the postings ONCE per segment, seeking through the batch's sorted doc
//! ids. Each line then gets its sorted `(position, term id)` list, and the
//! locator scans the text once, without normalized strings or hashing,
//! stopping after the last word a window can use
//! ([`SnippetWindowLocator::tokenize_positioned`](crate::SnippetWindowLocator::tokenize_positioned)).
//! The window rules are the same code as the text path, so the snippets are
//! identical; a text that disagrees with its positions falls back to the
//! text path.

use std::collections::HashMap;
use std::sync::Arc;

use crate::PreparedQueryGroups;
use tantivy::postings::{Postings, TermInfo};
use tantivy::schema::{Field, IndexRecordOption};
use tantivy::{DocId, DocSet, Searcher, Term, TERMINATED};

use crate::Result;

/// `u32::MAX`: no ordinal.
pub(crate) const NONE: u32 = u32::MAX;

/// [`PositionSource::pays_off`]: reading the positions pays off on a batch
/// whose texts average more than `MIN_LINE_BYTES + BYTES_PER_TERM * terms`
/// bytes. The text work it saves (hashing every word, the scan past the last
/// matched word) grows with the line; reading the postings grows with the
/// matched terms. Measured on the full library (README, "Snippets from
/// positions"): long lines with up to a few hundred terms win (15-28% at
/// 4000 lines, up to 14% at 256), short lines (a common single word) and
/// broad expansions (a capped walk, a word with all its prefixes) lose.
const MIN_LINE_BYTES: usize = 1500;
const BYTES_PER_TERM: usize = 2;

/// A line's live doc: (segment ordinal, doc id).
pub(crate) type DocKey = (u32, DocId);

/// One line's matched words: sorted `(position, term id)`.
pub(crate) type Occurrences = Vec<(u32, u32)>;

/// The postings of the `marked` line flag ([`MARKED_LINE`](crate::index_lines::MARKED_LINE):
/// the lines holding an attached mark) in `segment`; None when no line has it.
pub(crate) fn marked_postings(
    segment: &tantivy::SegmentReader,
    field: Field,
) -> Result<Option<tantivy::postings::SegmentPostings>> {
    let term = Term::from_field_u64(field, crate::index_lines::MARKED_LINE);
    Ok(segment.inverted_index(field)?.read_postings(&term, IndexRecordOption::Basic)?)
}

/// A search's matched terms and the postings to read their positions from.
#[derive(Clone)]
pub(crate) struct PositionSource {
    searcher: Searcher,
    text: Field,
    line_id: Field,
    /// Every matched term of the session, by term id.
    pub terms: Arc<[String]>,
    /// Per matcher: term id -> ordinal in its prepared groups (or NONE).
    pub matcher_maps: Arc<[Vec<u32>]>,
    /// Per negative filter, the same.
    pub negative_maps: Arc<[Vec<u32>]>,
    /// Each hit's (line id, segment, doc), aligned with the hits.
    pub hit_docs: Vec<(u64, u32, DocId)>,
    /// Hits located from the text because their positions could not be
    /// used (a line not in the index, a text that disagrees with them).
    pub fallbacks: Arc<std::sync::atomic::AtomicUsize>,
    /// Per segment, each term's info (looked up on first use).
    term_infos: Vec<Option<Arc<[Option<TermInfo>]>>>,
}

impl PositionSource {
    pub(crate) fn new<'a>(
        searcher: Searcher,
        text: Field,
        line_id: Field,
        matchers: impl Iterator<Item = &'a PreparedQueryGroups>,
        negatives: impl Iterator<Item = &'a PreparedQueryGroups>,
    ) -> PositionSource {
        let matchers: Vec<&PreparedQueryGroups> = matchers.collect();
        let negatives: Vec<&PreparedQueryGroups> = negatives.collect();
        let mut ids: HashMap<&str, u32> = HashMap::new();
        let mut terms: Vec<String> = Vec::new();
        for p in matchers.iter().chain(&negatives) {
            for o in 0..p.term_count() {
                let t = p.term_at(o);
                if !ids.contains_key(t) {
                    ids.insert(t, terms.len() as u32);
                    terms.push(t.to_string());
                }
            }
        }
        let map = |p: &PreparedQueryGroups| {
            let mut m = vec![NONE; terms.len()];
            for o in 0..p.term_count() {
                m[ids[p.term_at(o)] as usize] = o as u32;
            }
            m
        };
        let matcher_maps: Vec<Vec<u32>> = matchers.iter().map(|p| map(p)).collect();
        let negative_maps: Vec<Vec<u32>> = negatives.iter().map(|p| map(p)).collect();
        let segments = searcher.segment_readers().len();
        PositionSource {
            searcher,
            text,
            line_id,
            terms: terms.into(),
            matcher_maps: matcher_maps.into(),
            negative_maps: negative_maps.into(),
            hit_docs: Vec::new(),
            fallbacks: Arc::default(),
            term_infos: vec![None; segments],
        }
    }

    /// Each line's live doc, or None (not in the index). `lines`: (line id,
    /// the hit index the line is known to be, if any).
    pub(crate) fn docs_of(&self, lines: &[(u64, Option<usize>)]) -> Result<Vec<Option<DocKey>>> {
        let mut out: Vec<Option<DocKey>> = lines
            .iter()
            .map(|&(id, hit)| hit.and_then(|h| self.hit_docs.get(h)).filter(|d| d.0 == id).map(|d| (d.1, d.2)))
            .collect();
        let mut order: Vec<usize> = (0..lines.len()).filter(|&i| out[i].is_none()).collect();
        if order.is_empty() {
            return Ok(out);
        }
        // dictionary order: neighbouring lookups share the cached blocks
        order.sort_unstable_by_key(|&i| lines[i].0);
        for (ord, seg) in self.searcher.segment_readers().iter().enumerate() {
            let inv = seg.inverted_index(self.line_id)?;
            let alive = seg.alive_bitset();
            for &i in &order {
                if out[i].is_some() {
                    continue;
                }
                let term = Term::from_field_u64(self.line_id, lines[i].0);
                if let Some(mut p) = inv.read_postings(&term, IndexRecordOption::Basic)? {
                    let mut d = p.doc();
                    while d != TERMINATED {
                        if alive.is_none_or(|a| a.is_alive(d)) {
                            out[i] = Some((ord as u32, d));
                            break;
                        }
                        d = p.advance();
                    }
                }
            }
        }
        Ok(out)
    }

    /// Each term's info in segment `ord` (looked up once per search).
    fn term_infos(&mut self, ord: usize) -> Result<Arc<[Option<TermInfo>]>> {
        if let Some(infos) = &self.term_infos[ord] {
            return Ok(infos.clone());
        }
        let inv = self.searcher.segment_readers()[ord].inverted_index(self.text)?;
        let mut infos = Vec::with_capacity(self.terms.len());
        for t in self.terms.iter() {
            infos.push(inv.get_term_info(&Term::from_field_text(self.text, t))?);
        }
        let infos: Arc<[Option<TermInfo>]> = infos.into();
        self.term_infos[ord] = Some(infos.clone());
        Ok(infos)
    }

    /// Whether reading the positions should be faster than the text path
    /// for a batch of `lines` texts of `bytes` in all (see [`MIN_LINE_BYTES`]).
    pub(crate) fn pays_off(&self, lines: usize, bytes: usize) -> bool {
        bytes > lines.max(1) * (MIN_LINE_BYTES + BYTES_PER_TERM * self.terms.len())
    }

    /// Whether each of `docs` carries the `marked` line flag
    /// ([`MARKED_LINE`](crate::index_lines::MARKED_LINE): the line holds an
    /// attached mark), read from the flag's postings (false for None).
    pub(crate) fn marked_docs(&self, field: Field, docs: &[Option<DocKey>]) -> Result<Vec<bool>> {
        let mut out = vec![false; docs.len()];
        for (ord, seg) in self.searcher.segment_readers().iter().enumerate() {
            let mut wanted: Vec<(DocId, usize)> = docs
                .iter()
                .enumerate()
                .filter_map(|(i, d)| d.filter(|d| d.0 == ord as u32).map(|d| (d.1, i)))
                .collect();
            if wanted.is_empty() {
                continue;
            }
            wanted.sort_unstable();
            let Some(mut p) = marked_postings(seg, field)? else { continue };
            for &(doc, slot) in &wanted {
                let mut d = p.doc();
                if d < doc {
                    d = p.seek(doc);
                }
                if d == TERMINATED {
                    break;
                }
                out[slot] = d == doc;
            }
        }
        Ok(out)
    }

    /// Every matched term's positions in each of `docs`: per doc, sorted
    /// `(position, term id)` pairs (empty for None). Per segment, each
    /// term's postings are walked once over the batch's sorted docs; many
    /// terms are split across threads by term.
    pub(crate) fn occurrences(&mut self, docs: &[Option<DocKey>]) -> Result<Vec<Occurrences>> {
        let mut out: Vec<Occurrences> = vec![Vec::new(); docs.len()];
        let segments = self.searcher.segment_readers().len();
        for ord in 0..segments {
            // this segment's docs, sorted, with the slots wanting them
            let mut wanted: Vec<(DocId, usize)> = docs
                .iter()
                .enumerate()
                .filter_map(|(i, d)| d.filter(|d| d.0 == ord as u32).map(|d| (d.1, i)))
                .collect();
            if wanted.is_empty() {
                continue;
            }
            wanted.sort_unstable();
            let seg = &self.searcher.segment_readers()[ord];
            let inv = seg.inverted_index(self.text)?;
            let infos = self.term_infos(ord)?;
            let present: Vec<(u32, &TermInfo)> =
                infos.iter().enumerate().filter_map(|(id, i)| i.as_ref().map(|i| (id as u32, i))).collect();
            // Work split across cores in two ways: by term (opening a posting
            // list is the fixed cost: at least 64 terms a part) and by doc
            // range (each part reopens its terms: at least 512 docs a part).
            let threads = crate::search_worker_pools::search_pool().current_num_threads();
            // (a small batch reads on the caller's thread; a big one on the
            // persistent search pool)
            let term_parts = if present.len() < 128 { 1 } else { threads.min(present.len() / 64) };
            let doc_parts = if wanted.len() < 1024 { 1 } else { (threads / term_parts).min(wanted.len() / 512).max(1) };
            let inv = &inv;
            let read = |terms: &[(u32, &TermInfo)], wanted: &[(DocId, usize)]| -> Result<Vec<(usize, u32, u32)>> {
                let mut found: Vec<(usize, u32, u32)> = Vec::new();
                let mut buf: Vec<u32> = Vec::new();
                for &(id, info) in terms {
                    let mut p = inv.read_postings_from_terminfo(info, IndexRecordOption::WithFreqsAndPositions)?;
                    let mut w = 0;
                    while w < wanted.len() {
                        let target = wanted[w].0;
                        let mut d = p.doc();
                        if d < target {
                            d = p.seek(target);
                        }
                        if d == TERMINATED {
                            break;
                        }
                        if d == target {
                            p.positions(&mut buf);
                            // the same doc may be wanted by several slots
                            while w < wanted.len() && wanted[w].0 == target {
                                found.extend(buf.iter().map(|&pos| (wanted[w].1, pos, id)));
                                w += 1;
                            }
                        } else {
                            // skip the wanted docs the postings jumped over
                            w += wanted[w..].partition_point(|x| x.0 < d);
                        }
                    }
                }
                Ok(found)
            };
            let found: Vec<Vec<(usize, u32, u32)>> = if term_parts * doc_parts <= 1 {
                vec![read(&present, &wanted)?]
            } else {
                let term_chunk = present.len().div_ceil(term_parts);
                let doc_chunk = wanted.len().div_ceil(doc_parts);
                let read = &read;
                let wanted = &wanted;
                let parts: Vec<_> = present
                    .chunks(term_chunk)
                    .flat_map(|t| wanted.chunks(doc_chunk).map(move |d| (t, d)))
                    .collect();
                use rayon::prelude::*;
                crate::search_worker_pools::search_pool()
                    .install(|| parts.par_iter().map(|&(t, d)| read(t, d)).collect::<Result<Vec<_>>>())?
            };
            for (slot, pos, id) in found.into_iter().flatten() {
                out[slot].push((pos, id));
            }
        }
        for o in &mut out {
            // a term twice at one position (a paired reading repeating its
            // word) is one occurrence: each word there checks it
            o.sort_unstable();
            o.dedup();
        }
        Ok(out)
    }
}
