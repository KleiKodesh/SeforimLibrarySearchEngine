//! The tests of `seforim_engine::search::_cross_line::edges`, over the public API.

use seforim_engine::search::_cross_line::edges::*;

const A: &str = "\u{05D0}";
const B: &str = "\u{05D1}";
const G: &str = "\u{05D2}";
const D: &str = "\u{05D3}";
const P: &str = "\u{05E4}";

fn word(parts: &[&str]) -> String {
    parts.concat()
}

#[test]
fn content_range_drops_enumerators_only() {
    // Otzaria's content_range_drops_enumerators_only, letters substituted
    let w1 = word(&[A, B, G]);
    let w2 = word(&[D, A, B]);
    for (line, content) in [
        (format!("({G}) {w1} {w2}"), format!("{w1} {w2}")),
        (format!("{w1} {w2} {{{P}}}"), format!("{w1} {w2}")),
        (format!("[{A}{B}] {w1} ({A}):"), w1.clone()),
        (format!("({w1} {w2}) {w1}"), format!("({w1} {w2}) {w1}")),
        ("(abc) x".to_string(), "(abc) x".to_string()),
        ("() x".to_string(), "() x".to_string()),
        (format!("({A}{B}{G}{D}{A}{B}) x"), format!("({A}{B}{G}{D}{A}{B}) x")),
        (format!("({A})"), String::new()),
    ] {
        assert_eq!(&line[content_range(&line)], content, "{line:?}");
    }
}

#[test]
fn content_range_keeps_paired_readings() {
    let (x, y) = (word(&[A, B]), word(&[G, D]));
    for (line, content) in [
        (format!("{D}{D} ({x}) [{y}]"), format!("{D}{D} ({x}) [{y}]")),
        (format!("({x}) [{y}] {D}{D}"), format!("({x}) [{y}] {D}{D}")),
        (format!("({A}) ({x}) [{y}] {{{P}}}"), format!("({x}) [{y}]")),
    ] {
        assert_eq!(&line[content_range(&line)], content, "{line:?}");
    }
}

#[test]
fn edges_are_word_positions() {
    let w = word(&[A, B, G]);
    // (a) w w {p}: words 0..4, content 1..=2
    let e = line_edges(&format!("({A}) {w} {w} {{{P}}}"));
    assert_eq!(e, LineEdges { words: 4, first: Some(1), last: Some(2), long_word: false });
    // trailing number (49) and a colon
    let e = line_edges(&format!("{w} {w} (49):"));
    assert_eq!(e, LineEdges { words: 3, first: Some(0), last: Some(1), long_word: false });
    // markup around the enumerator, nikud inside it
    let e = line_edges(&format!("<b>({A}\u{05B8})</b> {w} <small>[{B}]</small>"));
    assert_eq!(e, LineEdges { words: 3, first: Some(1), last: Some(1), long_word: false });
    // only an enumerator: no content
    let e = line_edges(&format!("({A})"));
    assert_eq!(e, LineEdges { words: 1, first: None, last: None, long_word: false });
    // a paired reading is content (both readings share one position)
    let e = line_edges(&format!("{w} ({A}{B}) [{G}{D}]"));
    assert_eq!(e, LineEdges { words: 2, first: Some(0), last: Some(1), long_word: false });
    // no enumerator
    assert_eq!(line_edges(&w), LineEdges { words: 1, first: Some(0), last: Some(0), long_word: false });
    assert_eq!(line_edges(""), LineEdges::default());
    // a word too long to be a term (128 bytes or more) is flagged
    assert!(line_edges(&format!("{w} {}", A.repeat(64))).long_word);
    assert!(!line_edges(&format!("{w} {}", A.repeat(63))).long_word);
}
