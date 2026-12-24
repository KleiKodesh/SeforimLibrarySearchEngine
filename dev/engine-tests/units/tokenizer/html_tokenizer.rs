//! The tests of `seforim_engine::tokenizer::html_tokenizer`, over the public API.

mod block_tags;
mod reference;

use seforim_engine::*;
use seforim_engine::tokenizer::character_classifier;

fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    scan(text, |w, _| out.push(w.to_string()));
    out
}

fn spans(text: &str) -> Vec<(String, WordSpan)> {
    let mut out = Vec::new();
    scan(text, |w, s| out.push((w.to_string(), s)));
    out
}

fn positions(text: &str) -> Vec<(String, usize)> {
    spans(text).into_iter().map(|(w, s)| (w, s.position)).collect()
}

const ALEF: &str = "\u{05D0}";
const BET: &str = "\u{05D1}";
const GIMEL: &str = "\u{05D2}";
const DALET: &str = "\u{05D3}";
const HE: &str = "\u{05D4}";
const VAV: &str = "\u{05D5}";

fn heb(parts: &[&str]) -> String {
    parts.concat()
}

#[test]
fn plain_words() {
    let a = heb(&[ALEF, BET]);
    let b = heb(&[GIMEL, DALET]);
    assert_eq!(words(&format!("{a} {b}")), [a, b]);
}

#[test]
fn nikud_stripped_or_kept() {
    let text = "\u{05D1}\u{05B0}\u{05BC}\u{05E8}\u{05B5}\u{05D0}\u{05E9}\u{05B4}\u{05C1}\u{05D9}\u{05EA} \u{05D1}\u{05B8}\u{05BC}\u{05E8}\u{05B8}\u{05D0}";
    assert_eq!(words(text), ["\u{05D1}\u{05E8}\u{05D0}\u{05E9}\u{05D9}\u{05EA}", "\u{05D1}\u{05E8}\u{05D0}"]);
    let mut out = Vec::new();
    scan_with(text, true, |w, _| out.push(w.to_string()));
    assert_eq!(out, ["\u{05D1}\u{05B0}\u{05BC}\u{05E8}\u{05B5}\u{05D0}\u{05E9}\u{05B4}\u{05C1}\u{05D9}\u{05EA}", "\u{05D1}\u{05B8}\u{05BC}\u{05E8}\u{05B8}\u{05D0}"]);
}

#[test]
fn rule1_period_brackets_bidi_join() {
    // letter.letter.letter: one word
    assert_eq!(words(&heb(&[ALEF, ".", BET, ".", GIMEL])), [heb(&[ALEF, BET, GIMEL])]);
    // a period after a word is not part of it
    let s = spans(&heb(&[ALEF, BET, ". ", GIMEL]));
    assert_eq!(s[0].0, heb(&[ALEF, BET]));
    assert_eq!((s[0].1.utf16_end, s[1].0.as_str()), (2, GIMEL));
    // brackets join (letter[letter]letter)
    assert_eq!(words(&heb(&[ALEF, "[", BET, "]", GIMEL])), [heb(&[ALEF, BET, GIMEL])]);
    // bidi and zero-width marks join
    assert_eq!(words(&heb(&[ALEF, "\u{200F}", BET, "\u{200B}", GIMEL, "\u{202B}", DALET])), [heb(&[ALEF, BET, GIMEL, DALET])]);
    // other transparent chars: * ~ ^ $ \ + backtick
    assert_eq!(words(&heb(&[ALEF, "*", BET, "~", GIMEL, "^$\\+`", DALET])), [heb(&[ALEF, BET, GIMEL, DALET])]);
    // FtsLib separators stay separators
    assert_eq!(words(&heb(&[ALEF, ",", BET, "-", GIMEL, "\u{05BE}", DALET, "?", HE])), [ALEF, BET, GIMEL, DALET, HE]);
}

#[test]
fn rule2_no_script_split_other_scripts() {
    assert_eq!(words(&heb(&["abc", DALET, HE])), [heb(&["abc", DALET, HE])]);
    assert_eq!(words(&heb(&[DALET, HE, "ABC"])), [heb(&[DALET, HE, "abc"])]);
    // accented Latin, Greek, Cyrillic: word chars, lowercased
    assert_eq!(words("Caf\u{00C9} \u{0391}\u{03B2} \u{0416}\u{0436}"), ["caf\u{00E9}", "\u{03B1}\u{03B2}", "\u{0436}\u{0436}"]);
    // a combining accent continues a word but never starts one
    assert_eq!(words("e\u{0301}x \u{0301}y"), ["ex", "y"]);
    assert_eq!(words("5ab a5\u{05D1} 3.14"), ["5ab", "a5\u{05D1}", "314"]);
}

#[test]
fn rule3_quotes_and_trailing_geresh() {
    // inner quotes: one geresh ', two gereshes or one gershayim "
    assert_eq!(words(&heb(&[ALEF, "'", BET])), [heb(&[ALEF, "'", BET])]);
    assert_eq!(words(&heb(&[ALEF, "''", BET])), [heb(&[ALEF, "\"", BET])]);
    assert_eq!(words(&heb(&[ALEF, "\u{05F4}", BET])), [heb(&[ALEF, "\"", BET])]);
    // a run of other quotes splits
    assert_eq!(words(&heb(&[ALEF, "'\"", BET])), [ALEF.to_string(), BET.to_string()]);
    // trailing geresh kept (with its span), trailing gershayim not
    let s = spans(&heb(&[ALEF, BET, "' ", GIMEL, DALET, "\" ", HE]));
    assert_eq!(s[0].0, heb(&[ALEF, BET, "'"]));
    assert_eq!(s[0].1.utf16_end, 3);
    assert_eq!(s[1].0, heb(&[GIMEL, DALET]));
    assert_eq!(s[1].1.utf16_end, 6);
    // only the first geresh of a trailing run, period between allowed
    assert_eq!(words(&heb(&[ALEF, BET, ".''"])), [heb(&[ALEF, BET, "'"])]);
    // a leading quote is not part of a word
    assert_eq!(words(&heb(&["\"", ALEF, BET, "\""])), [heb(&[ALEF, BET])]);
}

#[test]
fn rule4_typographic_quotes_and_presentation_forms() {
    assert_eq!(words(&heb(&[ALEF, "\u{201D}", BET])), [heb(&[ALEF, "\"", BET])]);
    assert_eq!(words(&heb(&[ALEF, "\u{201C}", BET])), [heb(&[ALEF, "\"", BET])]);
    assert_eq!(words(&heb(&[ALEF, "\u{2019}", BET, " ", GIMEL, "\u{2018}"])), [heb(&[ALEF, "'", BET]), heb(&[GIMEL, "'"])]);
    assert_eq!(words(&heb(&[ALEF, "\u{2019}\u{2019}", BET])), [heb(&[ALEF, "\"", BET])]);
    // presentation forms fold (marks dropped unless kept)
    assert_eq!(words("\u{FB2B}\u{05DC}\u{05D5}\u{05DD} \u{FB4F} \u{FB31}"), ["\u{05E9}\u{05DC}\u{05D5}\u{05DD}", "\u{05D0}\u{05DC}", "\u{05D1}"]);
    let mut out = Vec::new();
    scan_with("\u{FB31}\u{05D9}", true, |w, _| out.push(w.to_string()));
    assert_eq!(out, ["\u{05D1}\u{05BC}\u{05D9}"]);
}

#[test]
fn sup_with_a_vocalized_letter_mid_word_is_transparent() {
    // issue #2 H58: a vocalized letter in <sup> inside a word joins it
    let t = "\u{05D0}\u{05B8}<sup>\u{05D1}\u{05BC}\u{05B0}</sup>\u{05D2}\u{05B5} \u{05D3}";
    assert_eq!(words(t), vec!["\u{05D0}\u{05D1}\u{05D2}".to_string(), "\u{05D3}".into()]);
    let s = spans(t);
    let first = &t[..t.find(' ').unwrap()];
    assert_eq!((s[0].1.byte_start, s[0].1.byte_end), (0, first.len())); // the whole word, both tags inside
    assert_eq!(s[0].1.utf16_end, first.encode_utf16().count());
    assert_same(t);
    assert_same("\u{05D0}<SUP class=\"x\">\u{05D1}\u{05B0}</SUP>\u{05D2}");
    // a digit marker breaks
    assert_eq!(words("\u{05D0}\u{05B8}<sup>1</sup>\u{05D2}").len(), 3);
    // issue #37: a bare hanging letter mid-word joins (no mark needed), in <sup> or <sub>
    assert_eq!(words("\u{05D0}\u{05B8}<sup>\u{05D1}</sup>\u{05D2}"), vec!["\u{05D0}\u{05D1}\u{05D2}".to_string()]);
    assert_eq!(words("\u{05D0}<sub>\u{05D1}</sub>\u{05D2}"), vec!["\u{05D0}\u{05D1}\u{05D2}".to_string()]);
    // line 3274701's pattern: bare one-letter sups glued between letters, repeated
    let t37 = "\u{05DE}\u{05E9}<sup>\u{05D4}</sup>\u{05D5} \u{05D0}\u{05D1}<sup>\u{05E8}</sup>\u{05D4}\u{05DD} \u{05D9}<sup>\u{05E6}</sup>\u{05D7}\u{05E7}";
    assert_eq!(
        words(t37),
        vec![
            "\u{05DE}\u{05E9}\u{05D4}\u{05D5}".to_string(),
            "\u{05D0}\u{05D1}\u{05E8}\u{05D4}\u{05DD}".into(),
            "\u{05D9}\u{05E6}\u{05D7}\u{05E7}".into()
        ]
    );
    assert_same(t37);
    // a footnote-marker always splits, even a bare or marked letter
    assert_eq!(words("\u{05D0}<sup class=\"footnote-marker\">\u{05D1}</sup>\u{05D2}").len(), 3);
    assert_eq!(words("\u{05D0}<sup class=\"x footnote-marker\">\u{05D1}\u{05B0}</sup>\u{05D2}").len(), 3);
    // a presentation form counts as a letter; bidi / CGJ chars around the letter are skipped
    assert_eq!(words("\u{05D0}<sup>\u{FB31}</sup>\u{05D2}").len(), 1);
    assert_eq!(words("\u{05D0}\u{200F}<sup>\u{034F}\u{05D1}\u{200E}</sup>\u{202C}\u{05D2}").len(), 1);
    // two bare letters are a marker
    assert_eq!(words("\u{05D0}<sup>\u{05D1}\u{05D1}</sup>\u{05D2}").len(), 3);
    // a mismatched close tag breaks
    assert_eq!(words("\u{05D0}<sup>\u{05D1}</sub>\u{05D2}").len(), 3);
    // a marker at the word end breaks (nothing Hebrew after </sup>)
    assert_eq!(words("\u{05D0}<sup>\u{05D1}\u{05B0}</sup> \u{05D2}").len(), 3);
    // nothing Hebrew before <sup>
    assert_eq!(words("a<sup>\u{05D1}\u{05B0}</sup>\u{05D2}").len(), 3);
    // an inline tag inside the sup is skipped (issue #37, as Otzaria)
    assert_eq!(words("\u{05D0}<sup><b>\u{05D1}\u{05B0}</b></sup>\u{05D2}").len(), 1);
    for c in [
        "\u{05D0}\u{05B8}<sup>1</sup>\u{05D2}",
        "\u{05D0}\u{05B8}<sup>\u{05D1}</sup>\u{05D2}",
        "\u{05D0}<sup>\u{05D1}\u{05B0}</sup> \u{05D2}",
        "\u{05D0}<sup>\u{05D1}\u{05B0}</sub>\u{05D2}",
        "\u{05D0}<sup>\u{05D1}\u{05B0}",
        "\u{05D0}</sup>\u{05D1}",
        "\u{05D0}<sub>\u{05D1}</sub>\u{05D2}",
        "\u{05D0}<sup class=\"footnote-marker\">\u{05D1}</sup>\u{05D2}",
        "\u{05D0}<sup><b>\u{05D1}</b></sup>\u{05D2}",
        "\u{05D0}\u{200F}<sup>\u{034F}\u{05D1}</sup>\u{05D2}",
    ] {
        assert_same(c);
    }
}

#[test]
fn unterminated_lt_is_a_plain_separator() {
    // Otzaria keeps an unterminated '<' verbatim; the rest of the line is indexed
    assert_eq!(words(&format!("{ALEF} <{BET} {GIMEL}")), vec![ALEF, BET, GIMEL]);
    assert_eq!(words(&format!("{ALEF}<{BET}")), vec![ALEF, BET]);
    // a '<' closed later is still a tag (transparent inline tag)
    assert_eq!(words(&format!("{ALEF}<b {BET}>{GIMEL}")), vec![format!("{ALEF}{GIMEL}")]);
    // only a '<' after the text's last '>' is plain
    assert_eq!(words(&format!("{ALEF}<i>{BET}</i> <{GIMEL}")), vec![format!("{ALEF}{BET}"), GIMEL.to_string()]);
}

#[test]
fn rule5_paired_reading_shares_a_position() {
    let x = heb(&[ALEF, BET]);
    let y = heb(&[GIMEL, DALET]);
    let got = positions(&format!("{HE} ({x}) [{y}] {VAV}"));
    assert_eq!(got, [(HE.into(), 0), (x.clone(), 1), (y.clone(), 1), (VAV.into(), 2)]);
    // punctuation inside the brackets, tags around them
    let got = positions(&format!("({x}.) <b>[{y}:]</b> {VAV}"));
    assert_eq!(got, [(x.clone(), 0), (y.clone(), 0), (VAV.into(), 1)]);
    // not a pair: no closing bracket, a word between, no opening paren
    assert_eq!(positions(&format!("({x}) [{y} {VAV}")), [(x.clone(), 0), (y.clone(), 1), (VAV.into(), 2)]);
    assert_eq!(positions(&format!("({x}) {VAV} [{y}]")), [(x.clone(), 0), (VAV.into(), 1), (y.clone(), 2)]);
    assert_eq!(positions(&format!("{x}) [{y}]")), [(x.clone(), 0), (y.clone(), 1)]);
    // at the end of the text
    assert_eq!(positions(&format!("({x}) [{y}]")), [(x.clone(), 0), (y.clone(), 0)]);
}

#[test]
fn rule6_term_bytes() {
    let s = spans(&heb(&[ALEF, "\u{05F4}", BET, " ", &"\u{05D0}".repeat(64)]));
    assert_eq!((s[0].1.term_bytes, s[0].1.letters), (5, 2));
    assert_eq!(s[1].1.term_bytes, 128);
    assert!(!character_classifier::is_indexable_len(s[1].1.term_bytes));
}

#[test]
fn kept_marks_in_canonical_order() {
    let terms = |text: &str| {
        let mut out = Vec::new();
        scan_with(text, true, |w, s| out.push((w.to_string(), s.term_bytes)));
        out
    };
    // dagesh + qamats typed in either order, a ta'am before a vowel, a
    // combining accent: one canonical term, marks not counted in bytes
    let a = terms("\u{05D1}\u{05BC}\u{05B8}\u{05E8}\u{0591}\u{05B5}\u{05D0}\u{0301}");
    let b = terms("\u{05D1}\u{05B8}\u{05BC}\u{05E8}\u{05B5}\u{0591}\u{05D0}\u{0301}");
    assert_eq!(a, [("\u{05D1}\u{05B8}\u{05BC}\u{05E8}\u{05B5}\u{0591}\u{05D0}\u{0301}".to_string(), 6)]);
    assert_eq!(a, b);
    assert_same("\u{05D1}\u{05BC}\u{05B8}\u{05E8}\u{0591}\u{05B5}\u{05D0}\u{0301} \u{FB31}\u{05B8}");
}

#[test]
fn maqaf_and_html() {
    assert_eq!(words("\u{05E2}\u{05DC}\u{05BE}\u{05E4}\u{05E0}\u{05D9}"), ["\u{05E2}\u{05DC}", "\u{05E4}\u{05E0}\u{05D9}"]);
    assert_eq!(words(&heb(&[ALEF, BET, "<b>", GIMEL, "</b> ", DALET])), [heb(&[ALEF, BET, GIMEL]), DALET.to_string()]);
    assert_eq!(words(&heb(&[ALEF, BET, "<br>", GIMEL, DALET])), [heb(&[ALEF, BET]), heb(&[GIMEL, DALET])]);
    assert_eq!(words(&heb(&[ALEF, BET, "<sup>1</sup>", GIMEL])), [heb(&[ALEF, BET]), "1".into(), GIMEL.into()]);
    assert_eq!(words(&heb(&[ALEF, BET, "&nbsp;", GIMEL, "&", DALET])), [heb(&[ALEF, BET]), GIMEL.into(), DALET.into()]);
    let text = heb(&[ALEF, BET, "<b>", GIMEL, "</b> ", DALET]);
    let s = spans(&text);
    assert_eq!(&text[s[0].1.byte_start..s[0].1.byte_end], heb(&[ALEF, BET, "<b>", GIMEL, "</b>"]));
}

#[test]
fn breaking_tag_ends_the_word_at_its_lt() {
    // the last word of a heading ends where `</h1>` starts: its span (the
    // highlight) takes none of the tag; terms and positions are unchanged
    let text = heb(&["<h1>", ALEF, BET, " ", GIMEL, DALET, "</h1>", HE]);
    let s = spans(&text);
    assert_eq!(&text[s[1].1.byte_start..s[1].1.byte_end], heb(&[GIMEL, DALET]));
    assert_eq!(s[1].1.utf16_end, 4 + 5);
    assert_eq!(positions(&text), [(heb(&[ALEF, BET]), 0), (heb(&[GIMEL, DALET]), 1), (HE.to_string(), 2)]);
    // an inline tag inside the word stays in it; the breaking tag after it does not
    let text = heb(&[ALEF, "<b>", BET, "</b></p>", GIMEL]);
    let s = spans(&text);
    assert_eq!(&text[s[0].1.byte_start..s[0].1.byte_end], heb(&[ALEF, "<b>", BET, "</b>"]));
    let text = heb(&[ALEF, BET, "<sup>1</sup>"]);
    let s = spans(&text);
    assert_eq!(&text[s[0].1.byte_start..s[0].1.byte_end], heb(&[ALEF, BET]));
    assert_same(&heb(&["<h1>", ALEF, BET, "</h1>"]));
}

#[test]
fn raw_spans_and_visible_counts() {
    let text = "\u{05E9}\u{05B8}\u{05C1}\u{05DC}\u{05D5}\u{05B9}\u{05DD} \u{05E2}\u{05D5}\u{05DC}\u{05DD}";
    let s = spans(text);
    assert_eq!(&text[s[0].1.byte_start..s[0].1.byte_end], "\u{05E9}\u{05B8}\u{05C1}\u{05DC}\u{05D5}\u{05B9}\u{05DD}");
    assert_eq!((s[0].1.utf16_end, s[1].1.utf16_end), (7, 12));
    // marks have no width; an entity is one
    assert_eq!(s[1].1.visible_start, 5);
    let s = spans(&heb(&[ALEF, BET, "&nbsp;", GIMEL]));
    assert_eq!(s[1].1.visible_start, 3);
}

#[test]
fn text_tokens_reuse() {
    let mut tt = TextTokens::default();
    let toks: Vec<_> = tt.tokenize(&heb(&[ALEF, "\"", BET, " ", GIMEL, "\u{05BE}", DALET])).to_vec();
    assert_eq!(toks.len(), 3);
    assert_eq!(tt.norm_of(&toks[0]), heb(&[ALEF, "\"", BET]));
    assert_eq!(toks[2].position, 2);
    let toks2: Vec<_> = tt.tokenize(HE).to_vec();
    assert_eq!(tt.norm_of(&toks2[0]), HE);
}

// ---- equality with the reference (Otzaria's own functions) ----

fn scan_all(f: fn(&str, bool, &mut dyn FnMut(&str, WordSpan)) -> usize, text: &str, keep: bool) -> (Vec<(String, WordSpan)>, usize) {
    let mut out = Vec::new();
    let n = f(text, keep, &mut |w, s| out.push((w.to_string(), s)));
    (out, n)
}
fn new_impl(t: &str, k: bool, cb: &mut dyn FnMut(&str, WordSpan)) -> usize {
    seforim_engine::tokenizer::html_tokenizer::scan_with(t, k, cb)
}
fn old_impl(t: &str, k: bool, cb: &mut dyn FnMut(&str, WordSpan)) -> usize {
    reference::scan_with(t, k, cb)
}

fn assert_same(text: &str) {
    for keep in [false, true] {
        assert_eq!(
            scan_all(new_impl, text, keep),
            scan_all(old_impl, text, keep),
            "keep_marks={keep} text={}",
            text.escape_unicode()
        );
    }
}

#[test]
fn matches_reference_on_edge_cases() {
    let long_heb = "\u{05D0}".repeat(70);
    let cases = [
        "", "\u{05D0}", "&", "&;", "&a;", "<", ">", "<b", "\u{05D0}<b", "\u{05D0}&;\u{05D1}", "\u{05D0}<br />\u{05D1}",
        "\u{05D0}<span\tstyle='a>b'>\u{05D1}", "\u{05D0}<!-- c -->\u{05D1}", "\u{05D0}&abcdefghij;\u{05D1}",
        "\u{05D0}''\u{05D1}", "\u{05D0}'''\u{05D1}", "\u{05D0}'\"\u{05D1}", "\u{05D0}\"\"\u{05D1}", "\u{05D0}.'.\u{05D1}",
        "\u{05D0}'", "\u{05D0}''", "\u{05D0}.'", "\u{05D0}\"'", "\u{05D0}'<b>'</b>", "\u{05D0}'&amp;", "\u{05D0}'<br>",
        "(\u{05D0}) [\u{05D1}]", "(\u{05D0}) [\u{05D1}", "(\u{05D0})[\u{05D1}]", "(\u{05D0}'.) \t[\u{05D1}'']", "((\u{05D0})) [[\u{05D1}]]",
        "(\u{05D0}) [\u{05D1}]\u{05D2}", "(\u{05D0}) [\u{05D1}] (\u{05D2}) [\u{05D3}]", "(\u{05D0}<b>) [</b>\u{05D1}]",
        "(\u{05D0})&nbsp;[\u{05D1}]", "(\u{05D0})<br>[\u{05D1}]", "(\u{05D0}) [\u{05B0}\u{05D1}]", "(\u{05D0}\u{05B0}) [\u{05D1}\u{05B0}]",
        "\u{05D0}\u{05B0}'\u{05B0}\u{05D1}", "\u{05B0}\u{05D0}", "a\u{0301}b", "\u{0301}", "\u{FB1E}\u{05D0}\u{FB1E}",
        "\u{FB2E}\u{FB4F}\u{FB1D}", "\u{0130}stanbul", "\u{212A}elvin", "\u{1D400}\u{1D401}", "x\u{1F600}y", "\u{00B2}\u{00BD}",
        "\u{200F}\u{05D0}\u{200E}", "\u{05D0}\u{200F}\u{05D1}", "\u{05E2}\u{05DC}\u{05BE}\u{05E4}", "\u{05D0}\u{05C0}\u{05D1}\u{05C3}",
        "\u{05D0}\r\n\u{05D1}\t\u{05D2}", "\u{05D0}\u{00A0}\u{05D1}\u{3000}\u{05D2}", &long_heb,
    ];
    for c in cases {
        assert_same(c);
    }
}

#[test]
fn matches_reference_on_generated_strings() {
    let pieces = [
        "\u{05D0}", "\u{05D1}", "\u{05EA}", "\u{05DA}", "a", "Z", "q", "1", "\u{00C9}", "\u{0436}", "\u{0663}", "\u{1D400}", "\u{0130}",
        "\u{05B0}", "\u{05B4}", "\u{0591}", "\u{05BC}", "\u{05C1}", "\u{05C7}", "\u{05C0}", "\u{05C3}", "\u{05C6}", "\u{05BE}",
        "\u{0301}", "\u{FB1E}", "\u{FB2B}", "\u{FB4F}", "\u{FB31}", "\"", "'", "\u{05F3}", "\u{05F4}", "\u{2018}", "\u{2019}",
        "\u{201C}", "\u{201D}", ".", "[", "]", "(", ")", "*", "~", "^", "\\", "`", "\u{200F}", "\u{200B}", "\u{FEFF}", "\u{202B}",
        " ", "  ", "\t", "\n", ",", ":", "?", "-", "<b>", "</b>", "<i>", "<br>", "<p>", "</p>", "<sup>", "</sup>", "<SUP>", "\u{05D1}\u{05B0}", "<span class=\"x\">",
        "</span>", "<", ">", "&nbsp;", "&amp;", "&#160;", "&", ";", "\u{1F600}", "\u{00A0}",
        "(\u{05D0}\u{05D1}) [\u{05D2}\u{05D3}]", ") [", "\u{05D0}\u{05D1}\u{05D2}\u{05D3}\u{05D4}\u{05D5}\u{05D6}",
    ];
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..40_000 {
        let len = (next() % 40) as usize;
        let mut s = String::new();
        for _ in 0..len {
            s.push_str(pieces[(next() % pieces.len() as u64) as usize]);
        }
        assert_same(&s);
    }
}
