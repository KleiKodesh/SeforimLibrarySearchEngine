//! Expanding leading-`*` wildcards and fuzzy words through the FM-index
//! sidecar instead of an FST walk (FtsLib's `IsFmWildcard` /
//! `ExpandWildcardWithFm` / `ExpandFuzzy`).
//!
//! The sidecar only finds CANDIDATES (its text is the quote-stripped form of
//! each term). Every candidate is verified with the very automaton the walk
//! would have run, and the cap is applied with the walk's ordering, so the
//! result is the same term list the walk returns, found in a fraction of the
//! time: the walk visits every dictionary branch for a leading `*`, the
//! sidecar's backward search touches only the matching rows.

use std::cmp::Reverse;

use crate::hebrew::chars::strip_term_marks;
use crate::hebrew::fuzzy::{Distance, LevenshteinDfa};
use crate::hebrew::wildcard::WildcardAutomaton;
use crate::hebrew::marks::{strip_mark_bytes, zero_width_chars};
use tantivy::termdict::TermDictionary;
use tantivy::InvertedIndexReader;

use crate::fm_index::FmIndex;
use crate::fm_sidecar::text_form;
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
        stripped = pattern.chars().filter(|&c| !crate::hebrew::chars::is_term_quote(c)).collect();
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

/// Keeps the best `cap` slots of `ranked` under the walk's order: lowest
/// rank, then shortest (quotes zero-width, and marks on an index that keeps
/// them), then highest doc count, then the stripped bytes. As in the walk's
/// cap, a term and its quoted or vocalized variants are ONE slot (FtsLib's
/// index stored only the quote-free term), ranked by their summed doc count;
/// a kept slot keeps all of them. `pinned` (the walk's pinned terms: a fuzzy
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
) -> Result<(Vec<Vec<u8>>, bool)> {
    let mut buf = Vec::new();
    let mut kept = Vec::new();
    for &(fm, inverted) in parts {
        let dict = inverted.terms();
        for (i, rowid) in fm.find_row_ids(core, suffix_only).into_iter().enumerate() {
            check_cancel(i, cancel)?;
            if !term_of(dict, rowid, &mut buf)? {
                continue;
            }
            let ok = if marked_terms && !automaton.requires_marks() {
                automaton.accepts(&strip_mark_bytes(&buf))
            } else {
                automaton.accepts(&buf)
            };
            if ok {
                kept.push((0u32, buf.clone()));
            }
        }
    }
    cap_like_the_walk(parts, kept, cap, marked_terms, &[])
}

/// An Otzaria open-letter word walk (advanced prefixes / suffixes, part of
/// word, with any other option but typo) through the sidecar: every term
/// holding one of `cores` (the walk's
/// [`substring_cores`](crate::hebrew::HebrewWalkQuery::substring_cores)) in
/// its quote- and mark-free form is a candidate, verified with the walk's
/// own automaton (`accepts`) and capped like the walk (`pinned`: the walk's
/// pinned exact forms; `rank`: the walk's cap rank, e.g. a ktiv word's
/// fewest ktiv changes, so FM cuts where the walk cuts). None when a core is shorter than
/// [`FM_CORE_MIN_CHARS`] (the walk runs then: a path choice, not a limit).
pub fn expand_cores(
    parts: &[(&FmIndex, &InvertedIndexReader)],
    accepts: &dyn Fn(&[u8]) -> bool,
    cores: &[String],
    cap: usize,
    marked_terms: bool,
    pinned: &[Vec<u8>],
    rank: Option<&dyn Fn(&[u8]) -> u32>,
    cancel: Option<&CancelToken>,
) -> Result<Option<(Vec<Vec<u8>>, bool)>> {
    let mut anchors: Vec<String> = cores.iter().map(|c| text_form(c)).collect();
    if anchors.is_empty() || anchors.iter().any(|a| a.chars().count() < FM_CORE_MIN_CHARS) {
        return Ok(None);
    }
    anchors.sort_unstable();
    anchors.dedup();
    let mut buf = Vec::new();
    let mut kept = Vec::new();
    for &(fm, inverted) in parts {
        let dict = inverted.terms();
        let mut rows: Vec<u32> = anchors.iter().flat_map(|a| fm.find_row_ids(a, false)).collect();
        rows.sort_unstable();
        rows.dedup();
        for (i, rowid) in rows.into_iter().enumerate() {
            check_cancel(i, cancel)?;
            if !term_of(dict, rowid, &mut buf)? {
                continue;
            }
            if accepts(&buf) {
                kept.push((0u32, buf.clone()));
            }
        }
    }
    // the rank only orders a cut: read it only when the candidates overflow the cap
    // (more terms than the cap; the cut itself counts forms, as the walk)
    if let Some(rank) = rank.filter(|_| kept.len() > cap) {
        for (r, term) in &mut kept {
            *r = rank(term);
        }
    }
    Ok(Some(cap_like_the_walk(parts, kept, cap, marked_terms, pinned)?))
}

/// FtsLib `ExpandFuzzy`, verified: the terms within `max_distance` edits of
/// `word` by the walk's DFA, closest first, capped like the walk.
///
/// The sidecar is searched with the quote-stripped word: dropping quotes from
/// both strings never increases their edit distance, so the sidecar's hits
/// are a superset of the walk's; the DFA then gives each its real distance
/// (on the mark-free form when the DFA was built for a marks-keeping index).
pub fn expand_fuzzy(
    parts: &[(&FmIndex, &InvertedIndexReader)],
    dfa: &LevenshteinDfa,
    word: &str,
    max_distance: u8,
    cap: usize,
    marked_terms: bool,
    cancel: Option<&CancelToken>,
) -> Result<(Vec<Vec<u8>>, bool)> {
    let mut buf = Vec::new();
    let mut kept = Vec::new();
    for &(fm, inverted) in parts {
        let dict = inverted.terms();
        for (i, (rowid, _)) in fm.find_fuzzy(&text_form(word), max_distance as usize).into_iter().enumerate() {
            check_cancel(i, cancel)?;
            if !term_of(dict, rowid, &mut buf)? {
                continue;
            }
            if let Distance::Exact(d) = dfa.distance(&buf) {
                // a vocalized word: typo variants only (as the walk's DFA)
                if d <= max_distance && d >= dfa.min_distance() {
                    kept.push((d as u32, buf.clone()));
                }
            }
        }
    }
    let pinned = crate::hebrew::marks::exact_forms(&strip_term_marks(word));
    cap_like_the_walk(parts, kept, cap, marked_terms, &pinned)
}

/// Edit distance over chars (insert, delete, substitute, and a swap of two
/// adjacent chars as one edit: optimal string alignment, FtsLib's
/// `Levenshtein.Distance`), or None when it exceeds `max`.
pub fn levenshtein_within(a: &[char], b: &[char], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut prev2 = vec![0usize; b.len() + 1]; // row i - 1 (swaps)
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        let mut row_min = cur[0];
        for (j, &cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != cb);
            cur[j + 1] = sub.min(prev[j + 1] + 1).min(cur[j] + 1);
            if i > 0 && j > 0 && ca == b[j - 1] && a[i - 1] == cb {
                cur[j + 1] = cur[j + 1].min(prev2[j - 1] + 1);
            }
            row_min = row_min.min(cur[j + 1]);
        }
        // still sound with swaps: a swap cell of the next row, prev[j - 1] + 1,
        // is never below cur[j] (<= prev[j - 1] + 1)
        if row_min > max {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
    }
    (prev[b.len()] <= max).then_some(prev[b.len()])
}

/// FtsLib `ExpandFuzzy` with the quote transparent: the sidecar's candidates
/// (quote-free forms) are confirmed with the plain Levenshtein distance on
/// the quote-free forms, exactly FtsLib's `Levenshtein.Distance` on its
/// quote-free terms; distance up to 3 as FtsLib. Capped like the walk.
pub fn expand_fuzzy_quote_free(
    parts: &[(&FmIndex, &InvertedIndexReader)],
    word: &str,
    max_distance: u8,
    cap: usize,
    marked_terms: bool,
    cancel: Option<&CancelToken>,
) -> Result<(Vec<Vec<u8>>, bool)> {
    let query: Vec<char> = text_form(word).chars().collect();
    // a vocalized word (it carries required marks): typo variants only
    let min_distance = usize::from(word.chars().any(crate::hebrew::chars::is_term_mark));
    let mut buf = Vec::new();
    let mut kept = Vec::new();
    for &(fm, inverted) in parts {
        let dict = inverted.terms();
        for (i, (rowid, _)) in fm.find_fuzzy(&text_form(word), max_distance as usize).into_iter().enumerate() {
            check_cancel(i, cancel)?;
            if !term_of(dict, rowid, &mut buf)? {
                continue;
            }
            let Ok(term) = std::str::from_utf8(&buf) else { continue };
            let form: Vec<char> = text_form(term).chars().collect();
            let d = levenshtein_within(&form, &query, max_distance as usize);
            if let Some(d) = d.filter(|&d| d >= min_distance) {
                kept.push((d as u32, buf.clone()));
            }
        }
    }
    let pinned = crate::hebrew::marks::exact_forms(&strip_term_marks(word));
    cap_like_the_walk(parts, kept, cap, marked_terms, &pinned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_is_one_edit() {
        let c = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(levenshtein_within(&c("abcd"), &c("bacd"), 2), Some(1));
        assert_eq!(levenshtein_within(&c("abcd"), &c("abdc"), 2), Some(1));
        assert_eq!(levenshtein_within(&c("abcd"), &c("badc"), 1), None);
        assert_eq!(levenshtein_within(&c("abcd"), &c("badc"), 2), Some(2));
        // optimal string alignment: no edit inside a swapped pair
        assert_eq!(levenshtein_within(&c("ca"), &c("abc"), 3), Some(3));
    }

    #[test]
    fn levenshtein_is_ftslibs() {
        let c = |s: &str| s.chars().collect::<Vec<_>>();
        assert_eq!(levenshtein_within(&c("יצחק"), &c("יציק"), 1), Some(1));
        assert_eq!(levenshtein_within(&c("יצחק"), &c("קחצי"), 2), None); // reversed: two ends substituted, the middle swapped = 3
        assert_eq!(levenshtein_within(&c("שלום"), &c("שלומות"), 3), Some(3));
        assert_eq!(levenshtein_within(&c("אב"), &c("אבגדה"), 2), None);
    }

    #[test]
    fn wildcard_shape_follows_ftslib() {
        assert_eq!(fm_wildcard_shape("*לום", false), Some(("לום".into(), true)));
        assert_eq!(fm_wildcard_shape("*יצח*", false), Some(("יצח".into(), false)));
        assert_eq!(fm_wildcard_shape("שלו*", false), None); // trailing only: the walk
        assert_eq!(fm_wildcard_shape("*ש", false), None); // one letter: the walk (faster)
        assert_eq!(fm_wildcard_shape("*", false), None); // no letter
        assert_eq!(fm_wildcard_shape("*ש?ום", false), None); // optionals: the walk
        assert_eq!(fm_wildcard_shape("*אב*גד*", false), None); // inner star
        assert_eq!(fm_wildcard_shape("*רש\"י", false), None); // quoted core, quotes significant
        assert_eq!(fm_wildcard_shape("*רש\"י", true), Some(("רשי".into(), true)));
    }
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
    let mut buf = Vec::new();
    let mut kept: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut counted: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
    let mut over = false;
    for &(fm, inverted) in parts {
        let dict = inverted.terms();
        for (i, rowid) in fm.find_row_ids(&core, false).into_iter().enumerate() {
            check_cancel(i, cancel)?;
            if !term_of(dict, rowid, &mut buf)? {
                continue;
            }
            let key = zero_width.strip(&buf).into_owned();
            counted.insert(key);
            kept.push((0, buf.clone()));
            if counted.len() > cap {
                over = true;
                if decline {
                    return Ok((Vec::new(), true)); // declined: no term needed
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
