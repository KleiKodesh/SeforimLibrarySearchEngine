//! The tests of `seforim_engine::tokenizer::plain_text_tokenizer`, over the public API.

use seforim_engine::tokenizer::plain_text_tokenizer::*;

fn words(text: &str) -> Vec<String> {
    let n = Normalizer::default();
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some((s, e)) = next_token_boundaries(text, pos, false) {
        out.push(n.normalize(&text[s..e]).text);
        pos = e;
    }
    out
}

#[test]
fn otzaria_boundaries() {
    // letter . letter . letter: one word
    assert_eq!(words("\u{05E4}.\u{05D1}.\u{05D9}"), ["\u{05E4}\u{05D1}\u{05D9}"]);
    // brackets and bidi marks join
    assert_eq!(words("\u{05D0}[\u{05D1}]\u{05D2} \u{05D3}\u{200F}\u{05D4}"), ["\u{05D0}\u{05D1}\u{05D2}", "\u{05D3}\u{05D4}"]);
    // trailing geresh kept, trailing gershayim not
    assert_eq!(words("\u{05EA}\u{05D5}\u{05E1}' \u{05D9}\u{05E6}\u{05D7}\u{05E7}\""), ["\u{05EA}\u{05D5}\u{05E1}'", "\u{05D9}\u{05E6}\u{05D7}\u{05E7}"]);
    // two gereshes = gershayim; three quotes split
    assert_eq!(words("\u{05D0}''\u{05D1} \u{05D2}'\"\u{05D3}"), ["\u{05D0}\"\u{05D1}", "\u{05D2}", "\u{05D3}"]);
    // typographic quotes fold
    assert_eq!(words("\u{05E8}\u{05E9}\u{201D}\u{05D9} \u{05D2}\u{2019}"), ["\u{05E8}\u{05E9}\"\u{05D9}", "\u{05D2}'"]);
    // other scripts, no Hebrew/Latin split, lowercased
    assert_eq!(words("abc\u{05D3}\u{05D4} CAF\u{00C9}"), ["abc\u{05D3}\u{05D4}", "caf\u{00E9}"]);
    // presentation forms
    assert_eq!(words("\u{FB2B}\u{05DC}\u{05D5}\u{05DD}"), ["\u{05E9}\u{05DC}\u{05D5}\u{05DD}"]);
}

#[test]
fn paired_readings() {
    let q = "\u{05D0} (\u{05D1}\u{05D2}) [\u{05D3}\u{05D4}] \u{05D5}";
    assert_eq!(keep_second_of_paired_readings(q), "\u{05D0}  \u{05D3}\u{05D4}  \u{05D5}");
    assert_eq!(keep_second_of_paired_readings("(\u{05D0}) \u{05D1}"), "(\u{05D0}) \u{05D1}");
}

#[test]
fn term_bytes_and_letters() {
    let n = Normalizer::default();
    let w = n.normalize("\u{05E8}\u{05E9}\u{05F4}\u{05D9}");
    assert_eq!((w.term_bytes, w.letters), (7, 3));
    let w = n.normalize("A\u{05B0}B");
    assert_eq!((w.text.as_str(), w.term_bytes, w.letters), ("ab", 2, 2));
    let m = Normalizer { keep_marks: true, wildcards: false };
    let w = m.normalize("\u{05D0}\u{05B0}");
    assert_eq!((w.text.as_str(), w.term_bytes, w.letters), ("\u{05D0}\u{05B0}", 2, 1));
    // marks in canonical order: dagesh (class 21) after qamats (18),
    // whatever the typed order
    let a = m.normalize("\u{05D1}\u{05BC}\u{05B8}\u{05D2}");
    let b = m.normalize("\u{05D1}\u{05B8}\u{05BC}\u{05D2}");
    assert_eq!(a.text, "\u{05D1}\u{05B8}\u{05BC}\u{05D2}");
    assert_eq!(a, b);
    // a presentation form's mark joins the canonical order too
    let c = m.normalize("\u{FB31}\u{05B8}");
    assert_eq!(c.text, "\u{05D1}\u{05B8}\u{05BC}");
}
