//! The tests of `seforim_engine::search::term_expansion::word_variants`, over the public API.


#[test]
fn query_words_hold_only_term_quotes() {
    use seforim_engine::{word_terms, QueryTerm, WordKind};
    // geresh / gershayim in every typed form: ASCII, Hebrew punctuation,
    // typographic quotes
    let q = "\u{05D0}\u{05F3}\u{05D1} \u{05D2}\u{05F4}\u{05D3} \u{05D4}\u{2019}\u{05D5} \u{05D6}\u{201D}\u{05D7}";
    for keep_marks in [false, true] {
        let words: Vec<String> = q
            .split(' ')
            .flat_map(|w| word_terms(w, WordKind::Plain, keep_marks))
            .filter_map(|t| match t {
                Some(QueryTerm::Word(w)) => Some(w),
                _ => None,
            })
            .collect();
        assert_eq!(words.len(), 4);
        for w in &words {
            assert!(w.chars().any(is_term_quote), "{}", w.escape_unicode());
            assert!(!w.chars().any(|c| seforim_engine::tokenizer::character_classifier::is_quote(c) && !is_term_quote(c)), "{}", w.escape_unicode());
        }
    }
}
use seforim_engine::search::term_expansion::word_variants::*;
use seforim_engine::tokenizer::character_classifier::is_term_quote;

fn has(word: &str, variant: &str) -> bool {
    ktiv_male_haser_variants_limited(word, 1000).contains(&variant.to_string())
}

#[test]
fn ktiv_insert_and_remove() {
    let v = ktiv_male_haser_variants("מצות");
    assert!(v.contains("מצות"));
    assert!(v.contains("מצוות")); // insertion of ו
    let v2 = ktiv_male_haser_variants("מצוות");
    assert!(v2.contains("מצות")); // removal of ו
    assert!(v.len() <= KTIV_VARIANTS_CAP);
}

// Otzaria's spelling_variations_original_first_then_single_edits.
#[test]
fn ktiv_original_first_then_single_edits() {
    let v = ktiv_male_haser_variants_limited("שלום", 100);
    assert_eq!(v[0], "שלום");
    assert_eq!(v[1], "שלם");
    assert!(v.contains(&"שלוום".to_string()));
    assert_eq!(ktiv_male_haser_variants_limited("שלום", 1), vec!["שלום"]);
}

// Otzaria's spelling_variations_follow_the_male_haser_rules.
#[test]
fn ktiv_follows_the_male_haser_rules() {
    assert!(has("מצות", "מצוות"));
    assert!(has("מצוות", "מצות"));
    assert!(!has("מצת", "מצוות"));
    assert!(!has("מצוות", "מצת"));
    // Otzaria's rules DO give מצות → מצת: one internal ו deleted, 3 letters left.
    assert!(has("מצות", "מצת"));
    assert!(!has("בוא", "בייא"));
    assert!(!has("אותו", "אות"));
    assert!(ktiv_male_haser_variants_limited("ויהי", 1000)
        .iter()
        .all(|v| v.starts_with('ו')));
    assert!(has("וורד", "ורד"));
    assert!(!ktiv_male_haser_variants_limited("גמל", 1000)
        .iter()
        .any(|v| v.starts_with('ו') || v.starts_with('י') || v.ends_with('ו') || v.ends_with('י')));
    assert!(has("רמב\"ם", "רמבם"));
    assert!(has("תוס'", "תוס"));
}

// Otzaria's spelling_variations_never_make_another_word.
#[test]
fn ktiv_never_makes_another_word() {
    for v in ["שבות", "שבית"] {
        assert!(!has("שבת", v), "{v}");
    }
    assert!(has("שבת", "שובת"));
    assert!(has("כהן", "כוהן"));
    assert!(has("קדש", "קודש"));
    for v in ["כיהן", "כהון", "כוהון", "כויהן"] {
        assert!(!has("כהן", v), "{v}");
    }
    assert!(!has("שלום", "שולים"));
    assert!(!has("שור", "שר"));
    assert!(!has("מצוה", "מצה"));
    assert!(!has("שתיה", "שתה"));
    assert!(has("מצוה", "מצווה"));
    assert!(!has("קודש", "קדוש"));
    assert!(has("קודש", "קדש"));
    assert!(has("תפלה", "תפילה"));
    assert!(has("תפילה", "תפלה"));
}

// Otzaria's spelling_variations_cap_edits_per_letter.
#[test]
fn ktiv_caps_edits_per_letter() {
    for v in ktiv_male_haser_variants_limited("אבגדהזחט", 10_000) {
        assert!(v.matches('ו').count() <= 3, "{v}");
        assert!(v.matches('י').count() <= 3, "{v}");
    }
}

#[test]
fn ktiv_never_touches_edges() {
    let v = ktiv_male_haser_variants("ושב");
    assert!(!v.contains("שב"));
    for s in &v {
        assert!(s.starts_with('ו'), "{s}");
        assert!(s.ends_with('ב'), "{s}");
    }
}

#[test]
fn aramaic_endings() {
    assert!(aramaic_ending_variants("מלכה").contains("מלכא"));
    assert!(aramaic_ending_variants("מלכא").contains("מלכה"));
    assert!(aramaic_ending_variants("חכמים").contains("חכמין"));
    assert!(aramaic_ending_variants("חכמין").contains("חכמים"));
    assert_eq!(aramaic_ending_variants("ספר").len(), 1);
}

// Otzaria typo_tolerance_scales_with_word_length (the list part).
#[test]
fn otzaria_typo_list_scales_with_word_length() {
    assert_eq!(otzaria_typo_variations("אב", 100), vec!["אב"]);
    let three = otzaria_typo_variations("שבת", 100);
    for v in ["שבת", "סבת", "שות", "שבט"] {
        assert!(three.contains(&v.to_string()), "{v}");
    }
    for v in ["שב", "שבתי", "בשת", "ששבת"] {
        assert!(!three.contains(&v.to_string()), "{v}");
    }
    let four = otzaria_typo_variations("ברכה", 500);
    for v in ["ברכ", "רבכה", "בברכה", "ברקה"] {
        assert!(four.contains(&v.to_string()), "{v}");
    }
    assert!(!four.contains(&"ברכגה".to_string())); // ג is not an insertion letter
    assert!(!four.contains(&"ברזה".to_string())); // כ↔ז is not a confusion
    assert_eq!(typo_letter_count("ר\"ת"), 2);
}

// Otzaria common_typo_covers_substitution_and_transposition: the common
// typos (letter confusions, adjacent transpositions) of a 4-letter word.
#[test]
fn otzaria_common_typos() {
    let v = otzaria_typo_variations("באגד", 10_000);
    assert_eq!(v[0], "באגד");
    for w in ["ואגד", "בעגד", "בהגד", "אבגד"] {
        assert!(v.contains(&w.to_string()), "{w}");
    }
}

// Otzaria typo_variations_respect_cap; original first.
#[test]
fn otzaria_typo_list_respects_cap() {
    let v = otzaria_typo_variations("ברכות", 10);
    assert_eq!(v.len(), 10);
    assert_eq!(v[0], "ברכות");
    assert!(otzaria_typo_variations("ברכות", 128).len() <= 128);
    assert!(otzaria_typo_variations("רמב\"ם", 128).contains(&"רמבם".to_string()));
}
