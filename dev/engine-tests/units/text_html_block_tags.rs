//! The tests of `seforim_engine::text_html_word_scanner`, over the public API.

use seforim_engine::text_html_word_scanner::*;

fn cv(s: &str) -> Vec<char> {
    s.chars().collect()
}

#[test]
fn block_tags() {
    for t in ["p", "br", "div", "h3", "table", "blockquote", "figcaption"] {
        assert!(is_block_tag(&cv(t)), "{t}");
        assert!(is_block_tag(&cv(&format!("/{t}"))), "/{t}");
    }
    for t in ["b", "i", "span", "small", "a", "h7", "h0", ""] {
        assert!(!is_block_tag(&cv(t)), "{t}");
    }
    assert!(is_block_tag(&cv("DIV")));
    assert!(is_block_tag(&cv("!DOCTYPE")) == false);
}

#[test]
fn word_break_tags() {
    assert!(is_word_break_tag(&cv("sup")));
    assert!(is_word_break_tag(&cv("/sub")));
    assert!(is_word_break_tag(&cv("SUP")));
    assert!(is_word_break_tag(&cv("p")));
    assert!(!is_word_break_tag(&cv("b")));
    assert!(!is_word_break_tag(&cv("span")));
}

fn table(s: &str) -> Vec<(usize, usize, char)> {
    let mut u = 0;
    s.char_indices()
        .map(|(b, c)| {
            let e = (b, u, c);
            u += c.len_utf16();
            e
        })
        .collect()
}

#[test]
fn entity_skip() {
    // well-formed: lands on ';'
    let t = table("&nbsp;x");
    let mut i = 0;
    crate::text_html_word_scanner_reference::skip_entity(&t, t.len(), &mut i);
    assert_eq!(i, 5);
    // bare '&': unchanged
    let t = table("& x");
    let mut i = 0;
    crate::text_html_word_scanner_reference::skip_entity(&t, t.len(), &mut i);
    assert_eq!(i, 0);
    // '&;' (empty name): unchanged
    let t = table("&;x");
    let mut i = 0;
    crate::text_html_word_scanner_reference::skip_entity(&t, t.len(), &mut i);
    assert_eq!(i, 0);
    // too long before ';': unchanged
    let t = table("&abcdefghijk;");
    let mut i = 0;
    crate::text_html_word_scanner_reference::skip_entity(&t, t.len(), &mut i);
    assert_eq!(i, 0);
}
