//! The tests of `seforim_engine::index::fm_index`, over the public API.

mod equals_walk;
mod expansion;

use seforim_engine::index::fm_index::*;

/// The sidecar format's header flag bits (offset 32): row id = rank + 1, wide (u32) chars table.
const FLAG_ROWID_IS_RANK_PLUS_ONE: u32 = 1;
const FLAG_WIDE_CHARS: u32 = 2;

fn open(terms: &[&str]) -> FmIndex {
    let bytes = build(terms.iter().copied()).unwrap();
    FmIndex::open(Box::new(bytes)).unwrap()
}

#[test]
fn infix_and_suffix_lookups() {
    // rowid = index + 1
    let fm = open(&["אבגד", "בגד", "גדול", "שלום", "שלומכם", "לום"]);
    assert_eq!(fm.find_row_ids("גד", false), vec![1, 2, 3]); // infix
    assert_eq!(fm.find_row_ids("גד", true), vec![1, 2]); // suffix: ends with גד
    assert_eq!(fm.find_row_ids("לום", true), vec![4, 6]);
    assert_eq!(fm.find_row_ids("לום", false), vec![4, 6]); // שלומכם has a medial מ
    assert_eq!(fm.find_row_ids("לומ", false), vec![5]);
    assert_eq!(fm.find_row_ids("שלומכם", true), vec![5]);
    assert!(fm.find_row_ids("זזז", false).is_empty());
    assert!(fm.find_row_ids("", false).is_empty());
    assert_eq!(fm.term_count(), 6);
}

#[test]
fn fuzzy_distances() {
    let fm = open(&["שלום", "שלם", "שלומות", "אבג", "שלומ"]);
    let hits = fm.find_fuzzy("שלום", 1);
    // שלום (0), שלם (1: delete ו), שלומ (1: substitute ם→מ); שלומות is 2 away
    assert_eq!(hits, vec![(1, 0), (2, 1), (5, 1)]);
    // שלומות: ם→מ, +ו, +ת = 3 edits
    let hits2 = fm.find_fuzzy("שלום", 2);
    assert!(!hits2.iter().any(|&(r, _)| r == 3 || r == 4));
    assert!(fm.find_fuzzy("שלום", 3).contains(&(3, 3)));
}

#[test]
fn fuzzy_swap_is_one_edit() {
    // rowid = index + 1
    let terms = ["abcd", "bacd", "abdc", "badc", "dcba", "acbd", "abcdx", "zabcd"];
    let fm = open(&terms);
    assert_eq!(fm.find_fuzzy("abcd", 1), vec![(1, 0), (2, 1), (3, 1), (6, 1), (7, 1), (8, 1)]);
    // the FM walk equals the plain distance on every term, every limit
    for max in 0..=3 {
        let want: Vec<(u32, u32)> = terms
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let (a, b): (Vec<char>, Vec<char>) = ("abcd".chars().collect(), t.chars().collect());
                seforim_engine::index::fm_index::expansion::levenshtein_within(&a, &b, max).map(|d| (i as u32 + 1, d as u32))
            })
            .collect();
        assert_eq!(fm.find_fuzzy("abcd", max), want, "max {max}");
    }
}

#[test]
fn duplicate_text_forms_return_every_rowid() {
    // רשי and רש"י both strip to רשי: both rowids must come back
    let fm = open(&["אבג", "רשי", "רשי", "רשת"]);
    assert_eq!(fm.find_row_ids("שי", true), vec![2, 3]);
    let fuzzy = fm.find_fuzzy("רשי", 0);
    assert_eq!(fuzzy, vec![(2, 0), (3, 0)]);
}

#[test]
fn long_terms_and_many_terms() {
    // beyond the 10-code sort key, and enough terms for multi-block rank
    let terms: Vec<String> = (0..3000)
        .map(|i| format!("{}{}", "אבגדהוזחטיכלמנסעפצקרשת".chars().cycle().skip(i % 22).take(12).collect::<String>(), i % 7))
        .collect();
    let refs: Vec<&str> = terms.iter().map(|s| s.as_str()).collect();
    let bytes = build(refs.iter().copied()).unwrap();
    let fm = FmIndex::open(Box::new(bytes)).unwrap();
    // every term is found by its own full text as a suffix match of itself
    for (i, t) in refs.iter().enumerate().step_by(97) {
        let ids = fm.find_row_ids(t, true);
        assert!(ids.contains(&(i as u32 + 1)), "term {i} {t}");
    }
    let ids = fm.find_row_ids("אבגדהוזחטיכל", false);
    assert!(!ids.is_empty());
}

#[test]
fn alphabet_over_255_chars() {
    // every script is a word char: the alphabet passes 255 symbols (16-bit
    // codes, 9-bit sort keys)
    let terms: Vec<String> = (0..400u32)
        .map(|i| {
            let a = char::from_u32(0x0400 + i).unwrap();
            let b = char::from_u32(0x0400 + (i * 7) % 400).unwrap();
            format!("{a}{b}{a}x{i}")
        })
        .collect();
    let refs: Vec<&str> = terms.iter().map(|s| s.as_str()).collect();
    let fm = FmIndex::open(Box::new(build(refs.iter().copied()).unwrap())).unwrap();
    for (i, t) in refs.iter().enumerate() {
        let ids = fm.find_row_ids(t, true);
        assert_eq!(ids, vec![i as u32 + 1], "term {i}");
        let infix: String = t.chars().skip(1).take(2).collect();
        let want: Vec<u32> = refs.iter().enumerate().filter(|(_, r)| r.contains(infix.as_str())).map(|(k, _)| k as u32 + 1).collect();
        let mut got = fm.find_row_ids(&infix, false);
        got.sort();
        assert_eq!(got, want, "infix of {i}");
    }
}

#[test]
fn astral_chars_get_dense_codes() {
    let a = '\u{1D400}';
    let b = '\u{1F600}';
    let terms: Vec<String> = vec![
        format!("x{a}y"),
        format!("{b}{a}"),
        "xyz".into(),
        format!("z{b}"),
        format!("{a}{a}x"),
    ];
    let refs: Vec<&str> = terms.iter().map(|s| s.as_str()).collect();
    let bytes = build(refs.iter().copied()).unwrap();
    // the wide chars table is flagged; sigma = END, SEP, x y z, two astral
    assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), FLAG_ROWID_IS_RANK_PLUS_ONE | FLAG_WIDE_CHARS);
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 7);
    let fm = FmIndex::open(Box::new(bytes)).unwrap();
    for (i, t) in refs.iter().enumerate() {
        assert_eq!(fm.find_row_ids(t, true), vec![i as u32 + 1], "term {i}");
    }
    assert_eq!(fm.find_row_ids(&a.to_string(), false), vec![1, 2, 5]);
    assert_eq!(fm.find_row_ids(&format!("{a}y"), false), vec![1]);
    assert_eq!(fm.find_row_ids(&b.to_string(), true), vec![4]);
    assert_eq!(fm.find_fuzzy(&format!("{b}{b}"), 1), vec![(2, 1), (4, 1)]);
    assert_eq!(fm.find_fuzzy(&format!("x{b}y"), 1), vec![(1, 1)]);
    assert_eq!(fm.find_fuzzy(&format!("x{b}y"), 2), vec![(1, 1), (2, 2), (3, 2), (4, 2)]);
    assert_eq!(fm.find_fuzzy(&format!("{a}x{a}"), 1), vec![(5, 1)]); // a swap
    // an astral char not in the alphabet matches nothing
    assert!(fm.find_row_ids("\u{1F601}", false).is_empty());
}

#[test]
fn bmp_only_bytes_stay_ftslibs() {
    let bytes = build(["ab", "ba", "c"]).unwrap();
    assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), FLAG_ROWID_IS_RANK_PLUS_ONE);
    // u16 chars table: END, SEP, a, b, c
    let chars: Vec<u16> = (0..5).map(|i| u16::from_le_bytes(bytes[40 + 2 * i..42 + 2 * i].try_into().unwrap())).collect();
    assert_eq!(chars, [0, 0, 'a' as u16, 'b' as u16, 'c' as u16]);
    // an unknown flag is rejected
    let mut bad = bytes.clone();
    bad[32] |= 4;
    assert!(FmIndex::open(Box::new(bad)).is_err());
}

#[test]
fn fuzzy_query_char_outside_the_alphabet_matches_no_symbol() {
    // over 255 symbols: every u16 code can be a real symbol, so a query
    // char missing from the alphabet must not alias one (it used to be 255)
    let terms: Vec<String> = (0..300u32).map(|i| char::from_u32(0x0400 + i).unwrap().to_string() + "q").collect();
    let refs: Vec<&str> = terms.iter().map(|s| s.as_str()).collect();
    let fm = FmIndex::open(Box::new(build(refs.iter().copied()).unwrap())).unwrap();
    for i in 0..300u32 {
        assert!(fm.find_fuzzy(&format!("{}q", char::from_u32(0x4E00 + i).unwrap()), 0).is_empty(), "{i}");
        assert_eq!(fm.find_fuzzy(&format!("{}q", char::from_u32(0x0400 + i).unwrap()), 0), vec![(i + 1, 0)]);
    }
}
