//! The tests of `seforim_engine::tokenizer::character_classifier`, over the public API.

use seforim_engine::tokenizer::character_classifier::*;

#[test]
fn word_chars() {
    assert!(is_word_char('\u{05D0}') && starts_word('\u{05D0}'));
    assert!(is_word_char('a') && is_word_char('Z') && is_word_char('7'));
    // other scripts are word chars (Otzaria: no Hebrew/Latin split)
    assert!(starts_word('\u{00E9}') && starts_word('\u{03B1}') && starts_word('\u{0436}'));
    assert!(starts_word('\u{0663}')); // Arabic-Indic digit
    // marks continue a word but never start one
    assert!(is_word_char('\u{05B0}') && !starts_word('\u{05B0}'));
    assert!(is_word_char('\u{0301}') && !starts_word('\u{0301}'));
    assert!(is_word_char('\u{FB1E}') && !starts_word('\u{FB1E}'));
    // separators
    for c in ['\u{05BE}', '\u{05C0}', '\u{05C3}', '\u{05C6}', ' ', ',', '(', '-', '_'] {
        assert!(!is_word_char(c), "{c:?}");
    }
}

#[test]
fn transparent_and_quotes() {
    for c in ['.', '[', ']', '*', '~', '\u{200E}', '\u{200F}', '\u{202B}', '\u{2067}', '\u{FEFF}', '\u{200B}'] {
        assert!(is_transparent(c), "{c:?}");
    }
    assert!(!is_transparent('(') && !is_transparent('?'));
    for c in ['\'', '\u{05F3}', '\u{2018}', '\u{2019}'] {
        assert!(is_geresh(c));
    }
    for c in ['"', '\u{05F4}', '\u{201C}', '\u{201D}'] {
        assert!(is_gershayim(c));
    }
}

#[test]
fn presentation_forms_and_limits() {
    assert_eq!(fold_presentation_form('\u{FB2B}'), Some("\u{05E9}\u{05C2}"));
    assert_eq!(fold_presentation_form('\u{FB4F}'), Some("\u{05D0}\u{05DC}"));
    assert_eq!(fold_presentation_form('\u{05D0}'), None);
    assert!(is_indexable_len(127) && !is_indexable_len(128));
}

#[test]
fn mark_classes_and_canonical_order() {
    // Otzaria's classes: nikud U+05B0..U+05BC, U+05BF, U+05C1, U+05C2, U+05C7; te'amim the rest
    for c in ['\u{05B0}', '\u{05BB}', '\u{05BC}', '\u{05BF}', '\u{05C1}', '\u{05C2}', '\u{05C7}'] {
        assert!(is_nikud(c) && !is_taam(c) && is_term_mark(c), "{c:?}");
    }
    for c in ['\u{0591}', '\u{05AF}', '\u{05BD}', '\u{05C4}', '\u{05C5}'] {
        assert!(is_taam(c) && !is_nikud(c) && is_term_mark(c), "{c:?}");
    }
    assert!(is_term_mark('\u{0301}') && !is_nikud('\u{0301}') && !is_taam('\u{0301}'));
    assert!(!is_term_mark('\u{05BE}') && !is_term_mark('\u{05D0}') && !is_term_mark('\u{FB1E}'));
    // canonical order is stable by class: dagesh (21) after a vowel, a
    // ta'am (220) after both, two marks of one class keep their order
    assert_eq!(canonical_marks("\u{05D1}\u{05BC}\u{0591}\u{05B8}"), "\u{05D1}\u{05B8}\u{05BC}\u{0591}");
    assert_eq!(canonical_marks("\u{05D1}\u{0596}\u{0591}"), "\u{05D1}\u{0596}\u{0591}");
    // never across a letter
    assert_eq!(canonical_marks("\u{05D1}\u{05BC}\u{05D2}\u{05B8}"), "\u{05D1}\u{05BC}\u{05D2}\u{05B8}");
    assert!(contains_attached_marks("a\u{05B8}") && !contains_attached_marks("a\u{0301}\u{05BE}"));
    // the grapheme joiner is dropped: both mark orders around it give one term
    assert_eq!(canonical_marks("\u{05D1}\u{05BC}\u{034F}\u{05B4}"), "\u{05D1}\u{05B4}\u{05BC}");
    assert_eq!(canonical_marks("\u{05D1}\u{05B4}\u{034F}\u{05BC}"), "\u{05D1}\u{05B4}\u{05BC}");
    assert_eq!(strip_term_marks("\u{05D1}\u{05B8}\u{0301}\""), "\u{05D1}\"");
}

#[test]
fn maqaf_is_not_a_mark() {
    assert!(!is_attached_mark('\u{05BE}'));
}
