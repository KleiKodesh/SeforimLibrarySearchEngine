//! The tests of `seforim_engine::index::fm_index::expansion`, over the public API.

mod substring_candidates;

use seforim_engine::index::fm_index::expansion::*;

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

/// Issue #55 item 35: a filtered expansion over the cap checks its candidates
/// against the scope in the cut's order and stops when the cut is settled,
/// with the very terms and truncated flag of a check of every candidate
/// (here: the scope as part of the match, before any cap), over one index and
/// two, ranked and not, with quoted twins and pinned terms.
#[test]
fn a_scoped_cap_checks_only_what_the_cut_needs() {
    use seforim_engine::index::lines::{IndexOptions, LineDoc, LineIndex};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let letters: Vec<char> = ('\u{05D0}'..='\u{05EA}').collect();
    let core = "\u{05E9}\u{05DC}";
    // thousands of terms of 4 to 7 letters holding the core, some with a quoted twin, some in both indexes
    let word = |i: usize| -> String {
        let mut w = core.to_string();
        let mut n = i;
        for _ in 0..1 + i % 4 {
            w.push(letters[n % letters.len()]);
            n /= letters.len();
        }
        w.push(letters[(i * 7) % letters.len()]);
        w
    };
    let index = |ids: std::ops::Range<usize>| {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(60_000_000, 1).unwrap();
        for i in ids {
            let mut text = word(i);
            if i % 3 == 0 {
                let mut twin: Vec<char> = text.chars().collect();
                twin.insert(twin.len() - 1, '"');
                text = format!("{text} {}", twin.into_iter().collect::<String>());
            }
            let line = LineDoc { line_id: i as u64, position: i as u64, book_id: 1, text, scope_key: None, no_cross: false, extra: Vec::new() };
            w.add(&line).unwrap();
        }
        w.commit(None).unwrap();
        w.merge_all().unwrap();
        assert!(index.build_fm_sidecar().unwrap());
        (dir, index)
    };
    let indexes = [index(0..6000), index(5000..8000)];
    let fms: Vec<_> = indexes.iter().map(|(_, i)| i.fm_sidecar().unwrap()).collect();
    let inverted: Vec<_> = indexes
        .iter()
        .map(|(_, i)| i.searcher().segment_readers()[0].inverted_index(i.fields().text).unwrap())
        .collect();
    let all: Vec<_> = fms.iter().zip(&inverted).map(|(fm, inv)| (&**fm, &**inv)).collect();
    let cores = [core.to_string()];
    let hash = |term: &[u8]| term.iter().fold(17u32, |h, &b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    let ranks_read = AtomicUsize::new(0);
    let rank = |term: &[u8]| {
        ranks_read.fetch_add(1, Ordering::Relaxed);
        hash(term) % 3
    };
    let mut truncated = 0;
    for parts in [&all[..1], &all[..]] {
        let candidates = AtomicUsize::new(0);
        let every = |_: usize, _: &[u8]| {
            candidates.fetch_add(1, Ordering::Relaxed);
            Ok(true)
        };
        let expand = |accepts: &(dyn Fn(&[u8]) -> bool + Sync), cap, pinned: &[Vec<u8>], rank, in_scope: Option<InScope<'_>>| {
            expand_cores(parts, accepts, &cores, cap, false, pinned, rank, None, in_scope).unwrap().unwrap()
        };
        let (terms, _) = expand(&|_| true, usize::MAX, &[], None, Some(&every));
        let candidates = candidates.into_inner();
        assert!(terms.len() > 3000 && candidates >= terms.len(), "{} {candidates}", terms.len());
        let quoted = terms.iter().rfind(|t| t.contains(&b'"')).unwrap().clone();
        let pins = [terms[terms.len() / 2].clone(), quoted];
        for one_in in [1, 2, 7, 400] {
            let scope = |term: &[u8]| (hash(term) >> 4) % one_in == 0;
            for cap in [0, 1, 5, 40, 700, 5000] {
                for pinned in [&[][..], &pins[..]] {
                    for rank in [None, Some(&rank as &dyn Fn(&[u8]) -> u32)] {
                        let checked = AtomicUsize::new(0);
                        let in_scope = |_: usize, term: &[u8]| {
                            checked.fetch_add(1, Ordering::Relaxed);
                            Ok(scope(term))
                        };
                        ranks_read.store(0, Ordering::Relaxed);
                        let got = expand(&|_| true, cap, pinned, rank, Some(&in_scope));
                        let ranks = ranks_read.load(Ordering::Relaxed);
                        let want = expand(&scope, cap, pinned, rank, None);
                        let what = format!("{} parts, 1 in {one_in}, cap {cap}, {} pins, ranked {}", parts.len(), pinned.len(), rank.is_some());
                        assert!(got == want, "{what}: {} terms, want {}", got.0.len(), want.0.len());
                        truncated += usize::from(got.1);
                        if one_in == 400 && cap >= 700 {
                            assert_eq!(ranks, 0, "{what}: the scope's terms fit the cap");
                        }
                        if one_in <= 2 && cap <= 40 {
                            let checked = checked.into_inner();
                            assert!(checked < candidates * 3 / 4, "{what}: {checked} of {candidates} candidates checked");
                        }
                    }
                }
            }
        }
    }
    assert!(truncated > 50, "{truncated} cuts");

    // cancelled while the ranks are read: stops within 1024 of them
    let token = seforim_engine::CancelToken::new();
    let ranked = AtomicUsize::new(0);
    let cancelling = |_: &[u8]| {
        ranked.fetch_add(1, Ordering::Relaxed);
        token.cancel();
        0
    };
    let r = expand_cores(&all, &|_| true, &cores, 5, false, &[], Some(&cancelling), Some(&token), Some(&|_: usize, _: &[u8]| Ok(true)));
    assert!(matches!(r, Err(seforim_engine::Error::Cancelled)));
    assert!(ranked.load(Ordering::Relaxed) <= 1024);
}
