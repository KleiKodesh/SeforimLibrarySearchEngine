//! What a planned semantic search reads of the set: a port of the set side of
//! otzaria_search_engine 7.2.0 `semantic_moves.rs` (`SetView`'s reads:
//! `recorded`, `alias_targets`, `reached`, `live_slots`, `has_windows`,
//! `book_source_hash`; otzaria-semantic-search d2a782a `gates::book_records`).
//! The host side (each book's arrivals, kept with the view) is the engine's.
//!
//! Every key here is read from the set and compared with the set's own, so a
//! set of 8-byte keys is compared at that width throughout.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rayon::prelude::*;

use crate::chunker::{ChunkKey, ChunkerConfig};
use crate::oxv::{Key, ALIAS_WINDOW};
use crate::install::compact::RecordRef;
use crate::scan::SlotRef;
use crate::set::SegmentSet;

/// semantic_moves.rs `SLOTS_PER_CHECK`: slots a pass reads between two looks
/// at the token.
const SLOTS_PER_CHECK: u32 = 65_536;

fn cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
}

/// The set reads of one generation's view, with its reverse alias lookup
/// (built once for this immutable generation).
pub struct SetReads {
    set: Arc<SegmentSet>,
    aliases: Mutex<Option<Arc<[(u64, Key)]>>>,
}

impl SetReads {
    pub fn new(set: Arc<SegmentSet>) -> Self {
        SetReads { set, aliases: Mutex::new(None) }
    }

    pub fn set(&self) -> &SegmentSet {
        &self.set
    }

    /// `SetView::generation`.
    pub fn generation(&self) -> u64 {
        self.set.generation()
    }

    /// `SetView::book_source_hash`: the newest segment holding the book decides.
    pub fn book_source_hash(&self, book: &str) -> Option<u64> {
        crate::install::compact::book_source_hash(self.set.parts().0, book)
    }

    /// `SetView::has_windows`: the set was built under the production chunking.
    pub fn has_windows(&self) -> bool {
        self.set.chunking_identity() == Some(ChunkerConfig::production().identity())
    }

    /// `SetView::recorded`: every key the set's live records place in `book`,
    /// with its hint, and an alias's own key besides; sorted, deduplicated.
    pub fn recorded(&self, book: &str, out: &mut Vec<(Key, u32)>) {
        let mut records: Vec<(Key, RecordRef)> = Vec::new();
        crate::install::compact::book_occurrences(&self.set, book, &mut records);
        out.clear();
        for (key, record) in records {
            out.push((key, record.hint));
            if let Some(anchor) = record.anchor.filter(|_| record.window == ALIAS_WINDOW) {
                out.push((anchor, record.hint));
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    /// `SetView::alias_targets`: for each value of `values` a short line's own key
    /// has, the vector(s) it shares (latest snapshot only); None when cancelled.
    pub fn alias_targets(&self, values: &HashSet<u64>, cancel: Option<&AtomicBool>) -> Option<Vec<(u64, Key)>> {
        if cancelled(cancel) {
            return None;
        }
        let mut cached = self.aliases.lock().unwrap_or_else(PoisonError::into_inner);
        if cached.is_none() {
            *cached = Some(collect_aliases(&self.set, cancel)?.into());
        }
        let aliases = Arc::clone(cached.as_ref().expect("initialized above"));
        drop(cached);
        let mut targets = Vec::new();
        for (at, &value) in values.iter().enumerate() {
            if at % 4096 == 0 && cancelled(cancel) {
                return None;
            }
            let start = aliases.partition_point(|&(anchor, _)| anchor < value);
            targets.extend(aliases[start..].iter().take_while(|&&(anchor, _)| anchor == value).copied());
        }
        targets.sort_unstable();
        Some(targets)
    }

    /// `SetView::reached`: the keys of `slots` a scan of the books `admitted`
    /// admits reaches already (a live record of an admitted book: a snapshot
    /// row, its own book, an extra, or a foreign record resolving to it).
    pub fn reached(&self, slots: &[SlotRef], admitted: &dyn Fn(&str) -> bool) -> HashSet<Key> {
        let (segments, _, _) = self.set.parts();
        let mut reached = HashSet::new();
        let mut unsure = HashSet::new();
        for slot in slots {
            let Some(segment) = segments.get(slot.seg as usize) else { continue };
            let snapshot = segments
                .iter()
                .rev()
                .find_map(|s| s.key_occurrences(&slot.key).map(|records| records.iter().any(|r| admitted(&s.books()[r.book as usize].name))));
            if let Some(admitted) = snapshot {
                if admitted {
                    reached.insert(slot.key);
                }
                continue;
            }
            let books = segment.books();
            let through_extra =
                || segment.has_extras(slot.slot) && segment.extras_of_slot(slot.slot).any(|extra| admitted(&books[segment.book_of_extra(extra)].name));
            if admitted(&books[segment.book_of_slot(slot.slot)].name) || through_extra() {
                reached.insert(slot.key);
            } else {
                unsure.insert(slot.key);
            }
        }
        unsure.retain(|key| !reached.contains(key));
        if unsure.is_empty() {
            return reached;
        }
        let mut holders: Vec<String> = Vec::new();
        for segment in segments {
            for entry in segment.books() {
                if entry.foreign.is_empty() || !admitted(&entry.name) {
                    continue;
                }
                if entry.foreign.clone().any(|index| unsure.contains(&segment.foreign_record(index).0)) {
                    holders.push(entry.name.clone());
                }
            }
        }
        holders.sort();
        holders.dedup();
        let mut records = Vec::new();
        for book in holders {
            book_records(&self.set, &book, &mut records);
            reached.extend(records.iter().map(|(key, _)| *key).filter(|key| unsure.contains(key)));
        }
        reached
    }

    /// `SetView::live_slots`: every live slot whose key's column value is in
    /// `values`; None when cancelled.
    pub fn live_slots(&self, values: &HashSet<u64>, cancel: Option<&AtomicBool>) -> Option<Vec<SlotRef>> {
        let (segments, _, _) = self.set.parts();
        let stretches: Vec<(u16, u32)> = segments
            .iter()
            .enumerate()
            .flat_map(|(seg, segment)| (0..segment.slot_count()).step_by(SLOTS_PER_CHECK as usize).map(move |start| (seg as u16, start)))
            .collect();
        let held: Vec<Vec<SlotRef>> = stretches
            .into_par_iter()
            .map(|(seg, start)| {
                if cancelled(cancel) {
                    return None;
                }
                let segment = &segments[seg as usize];
                let end = start.saturating_add(SLOTS_PER_CHECK).min(segment.slot_count());
                Some(
                    (start..end)
                        .filter_map(|slot| {
                            let key = segment.key(slot);
                            (values.contains(&ChunkKey(key).column_value()) && self.set.is_live(seg, slot)).then_some(SlotRef { seg, slot, key })
                        })
                        .collect(),
                )
            })
            .collect::<Option<_>>()?;
        Some(held.into_iter().flatten().collect())
    }
}

/// gates.rs `book_records`: every record of `book` a scan reaches, `(key, hint)`,
/// sorted and deduplicated.
pub fn book_records(set: &SegmentSet, book: &str, out: &mut Vec<(Key, u32)>) {
    let mut records = Vec::new();
    crate::install::compact::book_occurrences(set, book, &mut records);
    out.clear();
    out.extend(records.into_iter().map(|(key, record)| (key, record.hint)));
    out.sort_unstable();
    out.dedup();
}

/// semantic_moves.rs `collect_aliases`: (an alias row's own key's column value,
/// the key of the vector it shares), from each key's newest snapshot only.
fn collect_aliases(set: &SegmentSet, cancel: Option<&AtomicBool>) -> Option<Vec<(u64, Key)>> {
    let (segments, _, _) = set.parts();
    let mut pending = HashSet::new();
    for segment in segments {
        for (at, (key, alias, _)) in segment.occurrence_rows_iter().enumerate() {
            if at % 4096 == 0 && cancelled(cancel) {
                return None;
            }
            if alias {
                pending.insert(key);
            }
        }
    }
    let mut aliases = Vec::new();
    for segment in segments.iter().rev() {
        if pending.is_empty() {
            break;
        }
        let mut previous = None;
        let mut keep = false;
        for (at, (key, alias, anchor)) in segment.occurrence_rows_iter().enumerate() {
            if at % 4096 == 0 && cancelled(cancel) {
                return None;
            }
            if previous != Some(key) {
                if pending.is_empty() {
                    break;
                }
                previous = Some(key);
                keep = pending.remove(&key);
            }
            if keep && alias {
                aliases.push((ChunkKey(anchor).column_value(), key));
            }
        }
    }
    aliases.sort_unstable();
    aliases.dedup();
    (!cancelled(cancel)).then_some(aliases)
}
