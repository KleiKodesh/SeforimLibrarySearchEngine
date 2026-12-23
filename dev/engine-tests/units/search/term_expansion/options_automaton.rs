//! The tests of `seforim_engine::search::term_expansion::options_automaton`, over the public API.

mod expansion_cap;

use seforim_engine::search::term_expansion::options_automaton::*;
use seforim_engine::*;
use seforim_engine::search::term_expansion::ignore_quotes::QuoteFree;
use seforim_engine::search::term_expansion::word_variants;
use std::collections::BTreeSet;
use tantivy::schema::Field;

fn matches<A: Automaton>(a: &A, s: &str) -> bool {
    let mut state = a.start();
    for &b in s.as_bytes() {
        if !a.can_match(&state) {
            return false;
        }
        state = a.accept(&state, b);
    }
    a.is_match(&state)
}

fn walk(word: &str, options: WalkOptions) -> HebrewWalkAutomaton {
    HebrewWalkAutomaton::new(word, &options)
}

#[test]
fn core_only_options_walk_the_trie_alone() {
    for o in [
        WalkOptions::default(),
        WalkOptions { ktiv_male_haser: true, aramaic_suffixes: true, ..Default::default() },
        WalkOptions { spelling_errors: true, phrase_word: true, ..Default::default() },
    ] {
        assert!(matches!(walk("תורה", o).start(), WalkState::Trie(_)), "{o:?}");
    }
    for o in [
        WalkOptions { grammar_prefixes: true, ..Default::default() },
        WalkOptions { ignore_quotes: true, ..Default::default() },
        WalkOptions { spelling_errors: true, ..Default::default() }, // lone word: edit states
    ] {
        assert!(matches!(walk("תורה", o).start(), WalkState::Nfa(_)), "{o:?}");
    }
}

#[test]
fn exact_by_default() {
    let a = walk("תורה", WalkOptions::default());
    assert!(matches(&a, "תורה"));
    assert!(!matches(&a, "התורה"));
    assert!(!matches(&a, "תורהה"));
}

#[test]
fn grammar_prefixes_combo() {
    let a = walk(
        "תורה",
        WalkOptions {
            grammar_prefixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "תורה"));
    assert!(matches(&a, "התורה"));
    assert!(matches(&a, "בתורה"));
    assert!(matches(&a, "והתורה")); // combo ו+ה
    assert!(matches(&a, "דתורה")); // ד is in Otzaria's group
    assert!(!matches(&a, "אתורה")); // bare א only with Aramaic
    assert!(!matches(&a, "קתורה")); // not a prefix unit
}

#[test]
fn aramaic_prefixes() {
    let a = walk(
        "מלכתא",
        WalkOptions {
            aramaic_prefixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "דמלכתא"));
    assert!(matches(&a, "ודמלכתא")); // ו+ד
    assert!(matches(&a, "דאמלכתא"));
}

#[test]
fn grammar_suffixes() {
    let a = walk(
        "ספר",
        WalkOptions {
            grammar_suffixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "ספר"));
    assert!(matches(&a, "ספרים"));
    assert!(matches(&a, "ספריו"));
    assert!(matches(&a, "ספרותיהם")); // extra suffix from the spec
    assert!(!matches(&a, "הספרים")); // prefixes off
}

#[test]
fn aramaic_suffix_equivalence() {
    let a = walk(
        "מלכה",
        WalkOptions {
            aramaic_suffixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "מלכה"));
    assert!(matches(&a, "מלכא"));
    let a = walk(
        "חכמים",
        WalkOptions {
            aramaic_suffixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "חכמין"));
}

#[test]
fn ktiv_male_haser() {
    let a = walk(
        "מצות",
        WalkOptions {
            ktiv_male_haser: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "מצות"));
    assert!(matches(&a, "מצוות"));
}

#[test]
fn part_of_word() {
    // ספר has 3 letters → up to 3 any-letters per side
    let a = walk(
        "ספר",
        WalkOptions {
            part_of_word: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "ספר"));
    assert!(matches(&a, "מספרים")); // 1 before, 2 after
    assert!(matches(&a, "הספר"));
    assert!(!matches(&a, "ספ")); // the whole word must appear
    // 4+-letter word → only 2 per side
    let a4 = walk(
        "תורות",
        WalkOptions {
            part_of_word: true,
            ..Default::default()
        },
    );
    assert!(matches(&a4, "בתורות"));
    assert!(!matches(&a4, "אבגתורות")); // 3 before > 2
}

// `window_per_form` (Otzaria's part-of-word window per root, `affix_arms(root)` for every typo
// edit and ktiv form): a typo edit that drops a letter of a 4-letter word leaves a 3-letter
// root, which takes 3 letters on each side; the word itself keeps 2 (parity run 51104145572,
// typo-partial-medium). Off (default): one window, from the typed word's letters.
#[test]
fn part_of_word_window_is_per_root() {
    let off = walk("יצחק", otz(WalkOptions { part_of_word: true, ..Default::default() }));
    assert!(!matches(&off, "ויחקרנו"));
    assert!(!matches(&off, "מלויצק"));
    assert!(matches(&off, "ויחקרנ"));
    let a = walk("יצחק", otz(WalkOptions { part_of_word: true, window_per_form: true, ..Default::default() }));
    // יחק (צ dropped) + 3 letters after, 1 before
    assert!(matches(&a, "ויחקרנו"));
    // לו + יצק (ח dropped) ... 3 letters before
    assert!(matches(&a, "מלויצק"));
    // the whole word takes only 2 per side, and no edit root covers 3 + 3
    assert!(!matches(&a, "אבגיצחקדהו"));
    assert!(matches(&a, "אביצחקדה"));
    // a caller-set window is one window for every root
    let one = walk(
        "יצחק",
        otz(WalkOptions { part_of_word: true, part_of_word_max_letters: Some(2), window_per_form: true, ..Default::default() }),
    );
    assert!(!matches(&one, "ויחקרנו"));
    // the same through the walk query on an index that keeps marks
    let q = marked("יצחק", otz(WalkOptions { part_of_word: true, window_per_form: true, ..Default::default() }));
    assert!(acc(&q, "ויחקרנו"));
    assert!(!acc(&q, "אבגיצחקדהו"));
}

#[test]
fn caller_set_limits_override_defaults() {
    // advanced prefixes: default 3 for a 4-letter word; caller sets 1
    let a = walk(
        "תורה",
        WalkOptions {
            advanced_prefixes: true,
            prefix_max_letters: Some(1),
            ..Default::default()
        },
    );
    assert!(matches(&a, "קתורה"));
    assert!(!matches(&a, "קקתורה"));
    // advanced suffixes: caller sets 2
    let a = walk(
        "תורה",
        WalkOptions {
            advanced_suffixes: true,
            suffix_max_letters: Some(2),
            ..Default::default()
        },
    );
    assert!(matches(&a, "תורהקק"));
    assert!(!matches(&a, "תורהקקק"));
    // part of word: caller sets 1 per side
    let a = walk(
        "ספר",
        WalkOptions {
            part_of_word: true,
            part_of_word_max_letters: Some(1),
            ..Default::default()
        },
    );
    assert!(matches(&a, "מספרי"));
    assert!(!matches(&a, "מספרים"));
    // grammatical prefixes: caller sets 1 letter → no stacking
    let a = walk(
        "תורה",
        WalkOptions {
            grammar_prefixes: true,
            grammar_prefix_max_letters: Some(1),
            ..Default::default()
        },
    );
    assert!(matches(&a, "התורה"));
    assert!(!matches(&a, "והתורה"));
}

#[test]
fn advanced_prefixes_any_letter() {
    let a = walk(
        "תורה", // 4 letters, not short → max 3 before
        WalkOptions {
            advanced_prefixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "קקקתורה")); // any letters, not just units
    assert!(!matches(&a, "קקקקתורה")); // 4 > 3
    assert!(!matches(&a, "תורהק")); // suffixes off
}

#[test]
fn advanced_suffixes_any_letter() {
    let a = walk(
        "תורה",
        WalkOptions {
            advanced_suffixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "תורהקקקקק")); // 5 after
    assert!(!matches(&a, "תורהקקקקקק")); // 6 > 5
}

fn check_windows(cases: [(&str, usize, usize); 4]) {
    let prefix = WalkOptions { advanced_prefixes: true, ..Default::default() };
    let suffix = WalkOptions { advanced_suffixes: true, ..Default::default() };
    let k = |n: usize| "\u{05E7}".repeat(n);
    // (root, letters before, letters after)
    for (root, before, after) in cases {
        let p = walk(root, prefix.clone());
        assert!(matches(&p, &format!("{}{root}", k(before))), "{root} {before}");
        assert!(!matches(&p, &format!("{}{root}", k(before + 1))), "{root} {before}+1");
        let s = walk(root, suffix.clone());
        assert!(matches(&s, &format!("{root}{}", k(after))), "{root} {after}");
        assert!(!matches(&s, &format!("{root}{}", k(after + 1))), "{root} {after}+1");
    }
}

// Default: 5 before / 7 after a word of up to 3 letters, else 3 / 5 (a host with windows by
// the root's length, as Otzaria's profile, sends `prefix_max_letters` / `suffix_max_letters`).
#[test]
fn advanced_windows_default_short_word_rule() {
    check_windows(
        [
            ("\u{05D0}\u{05DE}\u{05E8}", 5, 7),
            ("\u{05E8}\u{05D1}", 5, 7),
            ("\u{05E8}", 5, 7),
            ("\u{05EA}\u{05D5}\u{05E8}\u{05D4}", 3, 5),
        ],
    );
}

#[test]
fn affix_windows_add_only_hebrew_letters_and_quotes() {
    // Otzaria hebrew_query.rs affix_windows_add_only_hebrew_letters_and_quotes
    const SHABBAT: &str = "\u{05E9}\u{05D1}\u{05EA}";
    let prefix = WalkOptions { advanced_prefixes: true, ..Default::default() };
    let suffix = WalkOptions { advanced_suffixes: true, ..Default::default() };
    let partial = WalkOptions { part_of_word: true, ..Default::default() };
    for (o, is_suffix) in [(&prefix, false), (&suffix, true), (&partial, false)] {
        let a = walk(SHABBAT, o.clone());
        assert!(
            matches(&a, &format!("\u{05D1}{SHABBAT}")) || matches(&a, &format!("{SHABBAT}\u{05D5}"))
        );
        for foreign in [
            format!("a{SHABBAT}"),
            format!("{SHABBAT}1"),
            format!("{SHABBAT}x"),
            format!("\u{0301}{SHABBAT}"),
            format!("a1{SHABBAT}"),
        ] {
            assert!(!matches(&a, &foreign), "accepted {}", foreign.escape_unicode());
        }
        // a footnote number glued before the word: only the window before the root
        assert_eq!(matches(&a, &format!("28{SHABBAT}")), !is_suffix);
    }
    let p = |w: &str, o: &WalkOptions, t: &str| matches(&walk(w, o.clone()), t);
    assert!(p("\u{05E8}\u{05DE}\u{05D1}", &partial, "\u{05D4}\u{05E8}\u{05DE}\u{05D1}\"\u{05DD}"));
    assert!(p(SHABBAT, &partial, "\u{05DE}\u{05D7}\u{05E9}\u{05D1}\u{05EA}\u{05D5}"));
    assert!(p("\u{05D1}\u{05E8}\u{05DB}", &partial, "448\u{05D1}\u{05E8}\u{05DB}\u{05D5}\u{05EA}"));
    let amar = "\u{05D0}\u{05DE}\u{05E8}";
    assert!(p(amar, &prefix, &format!("70\u{05D5}{amar}")));
    assert!(!p(amar, &prefix, &format!("7a0{amar}")));
    // digits only before the window's letters, never after one
    assert!(!p(amar, &prefix, &format!("\u{05D5}7{amar}")));
    // grammatical prefixes take no digits
    let gram = WalkOptions { grammar_prefixes: true, ..Default::default() };
    assert!(!p(SHABBAT, &gram, &format!("28{SHABBAT}")));
    // the Yiddish ligatures U+05F0..U+05F2 are affix letters
    assert!(p(SHABBAT, &prefix, &format!("\u{05F0}{SHABBAT}")));
    assert!(p(SHABBAT, &suffix, &format!("{SHABBAT}\u{05F2}")));
}

#[test]
fn ignore_quotes() {
    let a = walk(
        "רמבם",
        WalkOptions {
            ignore_quotes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "רמבם"));
    assert!(matches(&a, "רמב\"ם")); // indexed with canonical '"'
    // and a quoted query matches an unquoted indexed term
    let a2 = walk(
        "רמב\"ם",
        WalkOptions {
            ignore_quotes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a2, "רמבם"));
    assert!(matches(&a2, "רמב\"ם"));
    // off → exact
    let a3 = walk("רמבם", WalkOptions::default());
    assert!(!matches(&a3, "רמב\"ם"));
}

fn typo() -> WalkOptions {
    WalkOptions {
        spelling_errors: true,
        typo_mode: TypoMode::FullEdit1,
        ..Default::default()
    }
}

fn otz(o: WalkOptions) -> WalkOptions {
    WalkOptions { spelling_errors: true, typo_mode: TypoMode::SampledList, ..o }
}

fn edits(o: WalkOptions) -> WalkOptions {
    WalkOptions { spelling_errors: true, ..o }
}

// The default typo mode (TypoMode::EditRoots): a lone 4+-letter word with typo only is the edit
// automaton; with another option or in a phrase every single edit is a core form (no sampled
// list: a list form through ktiv, two changes, is not reached); the last letter's edits take
// the ordinary affix rules of the edited root; 3 letters the confusions.
#[test]
fn default_typo_is_edit_roots() {
    assert_eq!(WalkOptions::default().typo_mode, TypoMode::EditRoots);
    let a = walk("ברכה", edits(WalkOptions::default()));
    for v in ["ברכה", "ברכ", "רבכה", "בברכה", "ברקה", "ברכגה", "ברזה"] {
        assert!(matches(&a, v), "{v}");
    }
    assert!(!matches(&a, "ברזגה"));
    let a = walk("ברכה", edits(WalkOptions { grammar_prefixes: true, ..Default::default() }));
    for v in ["ברכ", "רבכה", "בברכה", "וברכה", "ברכגה", "וברזה", "ברכהת", "רכה"] {
        assert!(matches(&a, v), "{v}");
    }
    assert!(!matches(&a, "ברזגה"));
    // no sampled list: a transposition through a ktiv insertion (two changes) is out; the
    // sampled list mode reaches it
    let ktiv = WalkOptions { ktiv_male_haser: true, ..Default::default() };
    assert!(!matches(&walk("ברכה", edits(ktiv)), "רביכה"));
    assert!(matches(&walk("ברכה", otz(ktiv)), "רביכה"));
    // the last letter's edits are ordinary roots: a final letter takes a suffix on its base
    // form only (the sampled list mode reads them as any letter)
    let a = walk("\u{05E9}\u{05DC}\u{05D5}\u{05DD}", edits(WalkOptions { grammar_suffixes: true, ..Default::default() }));
    assert!(matches(&a, "\u{05E9}\u{05DC}\u{05D5}\u{05E0}\u{05D5}")); // last letter edited + suffix
    assert!(!matches(&a, "\u{05E9}\u{05DC}\u{05D5}\u{05DF}\u{05D5}")); // a final letter takes none
    assert!(matches(&a, "\u{05E9}\u{05DC}\u{05DE}\u{05D9}\u{05DD}")); // deletion root, base form + suffix
    // 3 letters: the confusions, also in a phrase
    let a = walk("שבת", edits(WalkOptions { phrase_word: true, ..Default::default() }));
    assert!(matches(&a, "שבט"));
    assert!(matches(&a, "סבת"));
    assert!(!matches(&a, "שבר"));
    // typos as core forms reach the FM sidecar (cores), the lone word does not (edit states)
    let q = marked("ברכה", edits(WalkOptions { part_of_word: true, ..Default::default() }));
    let cores = q.substring_cores().unwrap();
    assert!(cores.iter().any(|c| c == "ברזה") && cores.iter().any(|c| c == "ברכ"));
    assert!(marked("ברכה", edits(WalkOptions::default())).substring_cores().is_none());
}

// `ktiv_max_variants`: one limit (default 32), the same with grammatical options (no halving);
// the sampled list's length is `typo_list_max` (default 128, also in a phrase).
#[test]
fn ktiv_and_typo_list_limits_are_values() {
    let word = "\u{05D2}\u{05D5}\u{05E8}\u{05D9}\u{05D5}\u{05EA}\u{05D9}\u{05D4}\u{05DD}";
    let all = word_variants::ktiv_male_haser_variants_limited(word, 32);
    assert!(all.len() > 16, "{}", all.len());
    let late = &all[all.len() - 1];
    let gram = WalkOptions { ktiv_male_haser: true, grammar_prefixes: true, ..Default::default() };
    assert!(matches(&walk(word, gram), late), "{late}");
    assert!(!matches(&walk(word, WalkOptions { ktiv_max_variants: Some(16), ..gram }), late), "{late}");
    assert!(matches(&walk(word, WalkOptions { ktiv_max_variants: Some(1), ..gram }), word));
    // the sampled list (its forms through ktiv): `typo_list_max` long, in a phrase too
    let ktiv = otz(WalkOptions { ktiv_male_haser: true, phrase_word: true, ..Default::default() });
    assert!(matches(&walk("ברכה", ktiv), "רביכה"));
    assert!(!matches(&walk("ברכה", WalkOptions { typo_list_max: Some(1), ..ktiv }), "רביכה"));
}

// TypoMode::SampledList (Otzaria), Otzaria's typo_tolerance_scales_with_word_length
// and advanced_typo_only_single_word_covers_full_edit_distance: a lone
// 4+-letter word with typo only gets the Levenshtein-1 scan.
#[test]
fn otzaria_typo_lone_word_is_edit_distance_1() {
    let a = walk("ברכה", otz(WalkOptions::default()));
    for v in ["ברכה", "ברכ", "רבכה", "בברכה", "ברקה", "ברכגה", "ברזה"] {
        assert!(matches(&a, v), "{v}");
    }
    assert!(!matches(&a, "תורה"));
    let a = walk("שבת", otz(WalkOptions::default()));
    for v in ["שבת", "סבת", "שות", "שבט"] {
        assert!(matches(&a, v), "{v}");
    }
    for v in ["שב", "שבתי", "בשת", "ששבת"] {
        assert!(!matches(&a, v), "{v}");
    }
    assert!(!matches(&walk("אב", otz(WalkOptions::default())), "עב"));
}

// TypoMode::SampledList (Otzaria engine 7.0.1): with another option, or inside a
// phrase, the sampled list (generate_typo_variations) plus every
// single-letter edit of the typed form (generate_typo_edits) replace
// the scan.
#[test]
fn otzaria_typo_with_options_uses_the_sampled_list_and_letter_edits() {
    let a = walk(
        "ברכה",
        otz(WalkOptions {
            grammar_prefixes: true,
            ..Default::default()
        }),
    );
    for v in ["והברקה", "ברכ", "רבכה", "בברכה", "וברכה"] {
        assert!(matches(&a, v), "{v}");
    }
    // 7.0.1 letter edits: any Hebrew letter inserted or substituted,
    // also behind a prefix
    for v in ["ברכגה", "ברזה", "וברזה", "ברכהת", "רכה"] {
        assert!(matches(&a, v), "{v}");
    }
    // never a digit, never two edits
    assert!(!matches(&a, "ברכ1ה"));
    assert!(!matches(&a, "בר1ה"));
    assert!(!matches(&a, "ברזגה"));
    let a = walk(
        "ברכה",
        otz(WalkOptions {
            phrase_word: true,
            ..Default::default()
        }),
    );
    for v in ["ברקה", "ברכגה", "ברזה"] {
        assert!(matches(&a, v), "{v}");
    }
    // the edits start from the typed form, never from a ktiv variant
    let a = walk(
        "ברכה",
        otz(WalkOptions {
            ktiv_male_haser: true,
            ..Default::default()
        }),
    );
    assert!(matches(&a, "ברזה"));
    assert!(!matches(&a, "בריזה"));
    // plain, an edited root takes its own Aramaic ending swap
    let a = walk(
        "ברכה",
        otz(WalkOptions {
            aramaic_suffixes: true,
            ..Default::default()
        }),
    );
    assert!(matches(&a, "זרכא"));
    // suffixes are derived from the edited root (Otzaria affix_arms):
    // a concrete edited root ending in a final letter takes a suffix on
    // its base form only; an edit of the last character is Otzaria's
    // wildcard, no letter, so any letter (a final one too) takes it
    let a = walk(
        "\u{05E9}\u{05DC}\u{05D5}\u{05DD}",
        otz(WalkOptions {
            grammar_suffixes: true,
            ..Default::default()
        }),
    );
    assert!(matches(&a, "\u{05E9}\u{05DC}\u{05D5}\u{05DE}\u{05D5}")); // the typed root, base form + suffix
    assert!(matches(&a, "\u{05E9}\u{05DC}\u{05DE}\u{05D9}\u{05DD}")); // deletion root, base form + suffix
    assert!(!matches(&a, "\u{05E9}\u{05DC}\u{05DD}\u{05D9}\u{05DD}")); // its final form takes none
    assert!(matches(&a, "\u{05E9}\u{05DC}\u{05D5}\u{05E0}\u{05D5}")); // last letter edited + suffix
    assert!(matches(&a, "\u{05E9}\u{05DC}\u{05D5}\u{05DF}\u{05D5}")); // the wildcard is any letter

    // 3 letters: the sampled confusions only
    let a = walk(
        "שבת",
        otz(WalkOptions {
            phrase_word: true,
            ..Default::default()
        }),
    );
    assert!(matches(&a, "שבט"));
    assert!(!matches(&a, "שבר"));
    // Otzaria advanced_typo_partial_single_word_finds_document.
    let a = walk(
        "משה",
        otz(WalkOptions {
            part_of_word: true,
            ..Default::default()
        }),
    );
    assert!(matches(&a, "משה"));
    assert!(matches(&a, "ממשה"));
}

// Otzaria typo_tolerance_scales_with_word_length.
#[test]
fn typo_tolerance_scales_with_word_length() {
    // ≤2 letters: no typo at all.
    let a = walk("אב", typo());
    assert!(matches(&a, "אב"));
    for v in ["עב", "אבג", "א", "בא", "אה"] {
        assert!(!matches(&a, v), "{v}");
    }
    // 3 letters: only the confusion-table substitutions.
    let a = walk("שבת", typo());
    for v in ["שבת", "סבת", "שות", "שבט"] {
        assert!(matches(&a, v), "{v}");
    }
    for v in ["שב", "שבתי", "בשת", "ששבת", "שבר"] {
        assert!(!matches(&a, v), "{v}");
    }
    // ≥4 letters: full edit distance 1.
    let a = walk("ברכה", typo());
    for v in ["ברכה", "ברכ", "רבכה", "בברכה", "ברקה", "ברכגה", "ברזה"] {
        assert!(matches(&a, v), "{v}");
    }
    for v in ["רבקה", "בר", "ברכהות", "הברכות"] {
        assert!(!matches(&a, v), "{v}");
    }
    // Quotes are not counted as letters (ר"ת: 2 letters, no typo).
    let a = walk("ר\"ת", typo());
    assert!(!matches(&a, "ר\"ט"));
}

// Otzaria common_typo_covers_substitution_and_transposition (on a
// 4-letter word; Otzaria's length rule gives a 2-letter word none).
#[test]
fn typo_edit_kinds() {
    let a = walk("משפט", typo());
    assert!(matches(&a, "מספט")); // substitution
    assert!(matches(&a, "שמפט")); // transposition
    assert!(matches(&a, "משפטt")); // insertion of a one-byte char
    assert!(matches(&a, "מפט")); // deletion
    assert!(matches(&a, "משפ\"ט")); // the quote counts as a char
    assert!(!matches(&a, "שמפת")); // two edits
    assert!(!matches(&a, "ממשפטי")); // two insertions
}

// Otzaria advanced_typo_only_single_word_covers_full_edit_distance.
#[test]
fn typo_covers_any_insertion_letter() {
    let a = walk("ברכה", typo());
    assert!(matches(&a, "ברכגה")); // ג is not in INSERTION_LETTERS
    assert!(!matches(&a, "תורה"));
}

#[test]
fn typo_composes_with_affixes() {
    let a = walk(
        "ברכה",
        WalkOptions {
            spelling_errors: true,
            typo_mode: TypoMode::FullEdit1,
            grammar_prefixes: true,
            grammar_suffixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "והברקה")); // prefix + substituted core
    assert!(matches(&a, "וברכות")); // exact core + suffix
    assert!(matches(&a, "ברקתו")); // edited core + suffix
    assert!(!matches(&a, "רבקתו")); // two edits
    // An edit never spends inside a mark: on an index that keeps marks
    // they are zero width, one edit stays one edit.
    let q = marked(
        "\u{05D1}\u{05E8}\u{05DB}\u{05D4}",
        WalkOptions { spelling_errors: true, typo_mode: TypoMode::FullEdit1, ..Default::default() },
    );
    assert!(q.accepts("\u{05D1}\u{05B0}\u{05BC}\u{05E8}\u{05B8}\u{05E7}\u{05B8}\u{05D4}".as_bytes()));
    assert!(!q.accepts("\u{05D1}\u{05B0}\u{05BC}\u{05E8}\u{05B8}\u{05E7}\u{05B8}\u{05D7}".as_bytes()));
}

// Otzaria grammatical_prefix_uses_full_rich_group:
// (?:ו|מ|דא|כש|כ|ב|ש|ל|ה|ד)?(?:כש|כ|ב|ש|ל|ה|ד)?(?:ה)?ספר
#[test]
fn grammar_prefix_group_is_otzarias() {
    // the closed prefix set, read through the walk that uses it
    let gp = WalkOptions { grammar_prefixes: true, ..Default::default() };
    let aramaic = WalkOptions { grammar_prefixes: true, aramaic_prefixes: true, ..Default::default() };
    let (a, ar) = (walk("ספר", gp), walk("ספר", aramaic));
    assert!(matches(&a, "דאכשהספר")); // 5 letters: A + B + ה
    assert!(matches(&a, "הההספר"));
    assert!(matches(&a, "ששספר"));
    assert!(!matches(&a, "אספר"));
    assert!(!matches(&a, "כשוספר")); // ו only in the first slot
    assert!(matches(&ar, "אספר"));
    assert!(matches(&ar, "אכשהספר"));
    let a = walk("ספר", gp);
    for v in ["ספר", "הספר", "ושהספר", "דאכשהספר", "לספר", "דספר"] {
        assert!(matches(&a, v), "{v}");
    }
    for v in ["אספר", "שוספר", "וווספר", "ושבהספר"] {
        assert!(!matches(&a, v), "{v}");
    }
}

// Otzaria grammatical_morphology_covers_verbs_and_stacked_prefixes
// (prefix part) and grammatical_prefixes_need_a_root_and_skip_bare_alef.
#[test]
fn grammar_prefix_stacking_and_alef() {
    let gp = WalkOptions { grammar_prefixes: true, ..Default::default() };
    let a = walk("אמר", gp);
    for v in ["כשאמר", "וכשאמר", "דאמר", "שאמר", "ואמר"] {
        assert!(matches(&a, v), "{v}");
    }
    assert!(!matches(&a, "ושכשאמר"));
    assert!(!matches(&a, "אאמר"));
    assert!(!matches(&walk("שבת", gp), "אשבת"));
    let ar = WalkOptions { aramaic_prefixes: true, ..Default::default() };
    assert!(matches(&walk("שבת", ar), "אשבת"));
}

// Otzaria affix_arms: the lead is the union of the prefix window and the
// grammatical group, so a 5-letter grammatical prefix still matches with
// a 3-letter window.
#[test]
fn grammar_prefixes_compose_with_the_window() {
    let a = walk(
        "תורה",
        WalkOptions {
            grammar_prefixes: true,
            advanced_prefixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "קקקתורה")); // window
    assert!(matches(&a, "וכשהתורה")); // grammatical, 4 letters
    assert!(!matches(&a, "קקקקתורה"));
}

/// The walk as the engine runs it on an index that keeps marks.
fn marked(word: &str, options: WalkOptions) -> HebrewWalkQuery {
    HebrewWalkQuery::new(Field::from_field_id(0), word, WalkOptions { marked_terms: true, ..options })
}

fn acc(q: &HebrewWalkQuery, term: &str) -> bool {
    q.accepts(term.as_bytes())
}

// bet resh alef shin yod tav, plain and fully vocalized (canonical order)
const BERESHIT: &str = "\u{05D1}\u{05E8}\u{05D0}\u{05E9}\u{05D9}\u{05EA}";
const BERESHIT_VOC: &str = "\u{05D1}\u{05B0}\u{05BC}\u{05E8}\u{05B5}\u{05D0}\u{05E9}\u{05B4}\u{05C1}\u{05D9}\u{05EA}";

#[test]
fn marks_are_free_unless_matched() {
    // default: every mark is zero width, typed marks are dropped
    let q = marked(BERESHIT, WalkOptions::default());
    assert!(acc(&q, BERESHIT) && acc(&q, BERESHIT_VOC));
    assert!(acc(&q, "\u{05D1}\u{05E8}\u{05D0}\u{0591}\u{05E9}\u{05D9}\u{05EA}\u{0301}"));
    let q = marked(BERESHIT_VOC, WalkOptions::default());
    assert!(acc(&q, BERESHIT) && acc(&q, BERESHIT_VOC));
    // the plain fast path stays the trie (wrapped)
    assert!(matches!(walk(BERESHIT, WalkOptions::default()).start(), WalkState::Trie(_)));
    // a mark-free index: no wrapper, a plain word matches plain terms
    let plain = HebrewWalkQuery::new(Field::from_field_id(0), BERESHIT, WalkOptions::default());
    assert!(acc(&plain, BERESHIT) && !acc(&plain, BERESHIT_VOC));
}

#[test]
fn vocalized_affix_windows() {
    // Otzaria hebrew_query.rs affix_windows_add_only_hebrew_letters_and_quotes,
    // the vocalized part (no required marks: a plain word on a marks index)
    const SHABBAT: &str = "\u{05E9}\u{05D1}\u{05EA}";
    const SHABBAT_VOC: &str = "\u{05E9}\u{05B7}\u{05C1}\u{05D1}\u{05B8}\u{05BC}\u{05EA}";
    let partial = WalkOptions { part_of_word: true, ..Default::default() };
    let q = marked(SHABBAT, partial.clone());
    assert!(acc(&q, &format!("\u{05D1}\u{05B0}\u{05BC}{SHABBAT_VOC}")));
    assert!(acc(&q, &format!("1{SHABBAT_VOC}")));
    assert!(!acc(&q, &format!("a{SHABBAT_VOC}")));
    // free marks on (a typed, required patah on the shin): marks follow an
    // affix letter, never before or between the leading digits
    let typed = "\u{05E9}\u{05B7}\u{05D1}\u{05EA}";
    for o in [partial, WalkOptions { advanced_prefixes: true, ..Default::default() }] {
        let q = marked(typed, WalkOptions { match_nikud: true, ..o });
        assert!(acc(&q, SHABBAT_VOC));
        assert!(acc(&q, &format!("\u{05D1}\u{05B0}\u{05BC}{SHABBAT_VOC}")));
        assert!(acc(&q, &format!("12{SHABBAT_VOC}")));
        assert!(acc(&q, &format!("12\u{05D1}\u{05B0}{SHABBAT_VOC}")));
        assert!(!acc(&q, &format!("a{SHABBAT_VOC}")));
        assert!(!acc(&q, &format!("\u{05B0}12{SHABBAT_VOC}")), "mark before the digits");
        assert!(!acc(&q, &format!("1\u{05B0}2{SHABBAT_VOC}")), "mark between the digits");
        assert!(!acc(&q, &format!("12\u{05B0}{SHABBAT_VOC}")), "mark after the digits, no letter");
        assert!(!acc(&q, &format!("\u{05B0}{SHABBAT_VOC}")), "leading mark");
    }
    // a grammatical prefix letter keeps its marks
    let q = marked(typed, WalkOptions { match_nikud: true, grammar_prefixes: true, ..Default::default() });
    assert!(acc(&q, &format!("\u{05D5}\u{05B0}{SHABBAT_VOC}")));
    assert!(acc(&q, &format!("\u{05D5}\u{05B0}\u{05D1}\u{05B7}\u{05BC}{SHABBAT_VOC}")));
    assert!(!acc(&q, &format!("\u{05B0}\u{05D5}{SHABBAT_VOC}")), "leading mark");
}

#[test]
fn typed_marks_required_untyped_free() {
    // bet + qamats, resh: the qamats is required on the bet
    let typed = "\u{05D1}\u{05B8}\u{05E8}";
    let q = marked(typed, WalkOptions { match_nikud: true, ..Default::default() });
    assert!(acc(&q, typed));
    assert!(acc(&q, "\u{05D1}\u{05B8}\u{05BC}\u{05E8}\u{05B0}")); // untyped dagesh and sheva free
    assert!(acc(&q, "\u{05D1}\u{05B8}\u{0591}\u{05E8}\u{0301}")); // te'amim, combining accent free
    assert!(!acc(&q, "\u{05D1}\u{05E8}")); // typed mark missing
    assert!(!acc(&q, "\u{05D1}\u{05B7}\u{05E8}")); // another vowel
    assert!(!acc(&q, "\u{05D1}\u{05E8}\u{05B8}")); // on another letter
    assert!(!matches!(walk(typed, WalkOptions::default()).start(), WalkState::Trie(_)));
    // two typed marks of one letter, canonical order in term and query
    let q = marked("\u{05D1}\u{05B8}\u{05BC}\u{05E8}", WalkOptions { match_nikud: true, ..Default::default() });
    assert!(acc(&q, "\u{05D1}\u{05B8}\u{05BC}\u{05E8}"));
    assert!(acc(&q, "\u{05D1}\u{05B8}\u{05BC}\u{0591}\u{05E8}"));
    assert!(!acc(&q, "\u{05D1}\u{05B8}\u{05E8}"));
    assert!(!acc(&q, "\u{05D1}\u{05BC}\u{05E8}"));
}

#[test]
fn nikud_and_teamim_are_independent_classes() {
    // a typed ta'am (etnahta) and a typed vowel (qamats)
    let typed = "\u{05D1}\u{05B8}\u{05E8}\u{0591}";
    let nikud = marked(typed, WalkOptions { match_nikud: true, ..Default::default() });
    let teamim = marked(typed, WalkOptions { match_teamim: true, ..Default::default() });
    let both = marked(typed, WalkOptions { match_nikud: true, match_teamim: true, ..Default::default() });
    let vowel_only = "\u{05D1}\u{05B8}\u{05E8}";
    let taam_only = "\u{05D1}\u{05E8}\u{0591}";
    assert!(acc(&nikud, vowel_only) && !acc(&nikud, taam_only));
    assert!(!acc(&teamim, vowel_only) && acc(&teamim, taam_only));
    assert!(acc(&both, typed) && !acc(&both, vowel_only) && !acc(&both, taam_only));
    // Otzaria's classes: meteg (U+05BD) and the upper dot (U+05C4) are te'amim
    let meteg = "\u{05D1}\u{05BD}\u{05E8}";
    assert!(acc(&marked(meteg, WalkOptions { match_nikud: true, ..Default::default() }), "\u{05D1}\u{05E8}"));
    assert!(!acc(&marked(meteg, WalkOptions { match_teamim: true, ..Default::default() }), "\u{05D1}\u{05E8}"));
    assert!(seforim_engine::tokenizer::character_classifier::is_taam('\u{05BD}') && seforim_engine::tokenizer::character_classifier::is_taam('\u{05C4}') && seforim_engine::tokenizer::character_classifier::is_taam('\u{05C5}'));
    assert!(seforim_engine::tokenizer::character_classifier::is_nikud('\u{05BC}') && seforim_engine::tokenizer::character_classifier::is_nikud('\u{05C7}') && !seforim_engine::tokenizer::character_classifier::is_nikud('\u{05BD}'));
}

#[test]
fn required_marks_compose_with_affixes_and_variants() {
    // grammatical prefixes: the prefix letters take any marks
    let typed = "\u{05EA}\u{05BC}\u{05D5}\u{05E8}\u{05D4}"; // dagesh typed on the tav
    let o = WalkOptions { match_nikud: true, grammar_prefixes: true, grammar_suffixes: true, ..Default::default() };
    let q = marked(typed, o);
    assert!(acc(&q, "\u{05D4}\u{05B7}\u{05EA}\u{05BC}\u{05D5}\u{05B9}\u{05E8}\u{05B8}\u{05D4}"));
    assert!(acc(&q, "\u{05D5}\u{05B0}\u{05D4}\u{05B7}\u{05EA}\u{05BC}\u{05D5}\u{05E8}\u{05EA}\u{05D5}\u{05B9}"));
    assert!(!acc(&q, "\u{05D4}\u{05B7}\u{05EA}\u{05D5}\u{05B9}\u{05E8}\u{05B8}\u{05D4}")); // dagesh missing
    // ktiv male/haser: a variant whose letters differ matches with free marks
    let q = marked(typed, WalkOptions { match_nikud: true, ktiv_male_haser: true, ..Default::default() });
    assert!(acc(&q, "\u{05EA}\u{05BC}\u{05D5}\u{05E8}\u{05D4}"));
    assert!(!acc(&q, "\u{05EA}\u{05D5}\u{05E8}\u{05D4}"));
    assert!(acc(&q, "\u{05EA}\u{05D5}\u{05D5}\u{05E8}\u{05D4}")); // letters changed: marks free
}

#[test]
fn required_marks_with_typo_edits() {
    // 4 letters, typo as the only option: edit distance 1 in the walk;
    // the unedited word needs its typed mark, an edited one does not
    let typed = "\u{05D1}\u{05B0}\u{05E8}\u{05DB}\u{05D4}";
    let q = marked(typed, WalkOptions { match_nikud: true, spelling_errors: true, ..Default::default() });
    assert!(acc(&q, typed));
    assert!(acc(&q, "\u{05D1}\u{05B0}\u{05BC}\u{05E8}\u{05B8}\u{05DB}\u{05B8}\u{05D4}"));
    assert!(!acc(&q, "\u{05D1}\u{05E8}\u{05DB}\u{05D4}")); // unedited, mark missing
    assert!(acc(&q, "\u{05D1}\u{05E8}\u{05E7}\u{05D4}")); // substitution: marks free
    assert!(acc(&q, "\u{05D1}\u{05B8}\u{05E8}\u{05DB}\u{05D4}\u{05D4}")); // insertion: marks free
    assert!(!acc(&q, "\u{05D1}\u{05E8}\u{05E7}\u{05D7}")); // two edits
    // a mark is never an edit: an extra mark on the unedited word is free
    assert!(acc(&q, "\u{05D1}\u{05B0}\u{05E8}\u{05B8}\u{05DB}\u{05D4}"));
}

#[test]
fn required_marks_with_phrase_typo_edits() {
    // Otzaria 7.0.1, a phrase word (and with a prefix option): the typed
    // form needs its typed mark, a single-letter edit of the mark-free
    // base matches under any marks
    let typed = "\u{05D1}\u{05B0}\u{05E8}\u{05DB}\u{05D4}";
    for extra in [false, true] {
        let o = WalkOptions {
            match_nikud: true,
            spelling_errors: true,
            phrase_word: true,
            grammar_prefixes: extra,
            ..Default::default()
        };
        let q = marked(typed, o);
        assert!(acc(&q, typed));
        // unedited, mark missing; with prefixes it is a prefix plus the
        // edit that deletes the first letter (as in Otzaria)
        assert_eq!(acc(&q, "\u{05D1}\u{05E8}\u{05DB}\u{05D4}"), extra);
        assert!(acc(&q, "\u{05D1}\u{05E8}\u{05D6}\u{05D4}")); // substitution, no marks
        assert!(acc(&q, "\u{05D1}\u{05B8}\u{05E8}\u{05D6}\u{05B8}\u{05D4}")); // substitution, other marks
        assert!(acc(&q, "\u{05D1}\u{05E8}\u{05DB}\u{05D2}\u{05D4}")); // insertion
        assert!(!acc(&q, "\u{05D1}\u{05E8}\u{05D6}\u{05D2}\u{05D4}")); // two edits
    }
    let q = marked(
        typed,
        WalkOptions {
            match_nikud: true,
            spelling_errors: true,
            phrase_word: true,
            grammar_prefixes: true,
            ..Default::default()
        },
    );
    assert!(acc(&q, "\u{05D5}\u{05B0}\u{05D1}\u{05E8}\u{05D6}\u{05D4}")); // prefix + edit
}

#[test]
fn walks_as_span_slots() -> tantivy::Result<()> {
    use tantivy::collector::DocSetCollector;
    use tantivy::query::SpanQuery;
    use tantivy::schema::{IndexRecordOption, Schema, TextFieldIndexing, TextOptions};
    use tantivy::{doc, Index, IndexWriter};

    let mut schema_builder = Schema::builder();
    let indexing = TextFieldIndexing::default()
        .set_tokenizer(seforim_engine::HEBREW_TOKENIZER_NAME)
        .set_index_option(IndexRecordOption::WithFreqsAndPositions);
    let text =
        schema_builder.add_text_field("text", TextOptions::default().set_indexing_options(indexing));
    let index = Index::create_in_ram(schema_builder.build());
    seforim_engine::register_hebrew_tokenizer(index.tokenizers());
    let mut writer: IndexWriter = index.writer(15_000_000)?;
    writer.add_document(doc!(text => "וְהַתּוֹרָה נִתְּנָה מִסִּינַי"))?; // 0: התורה, 0 between
    writer.add_document(doc!(text => "בתורה כתוב שלא ניתנה"))?; // 1: 2 between
    writer.add_document(doc!(text => "תורה אחת ואחת ושתיים ושלוש נתנה"))?; // 2: 4 between
    writer.commit()?;
    let searcher = index.reader()?.searcher();

    let prefixes = WalkOptions {
        grammar_prefixes: true,
        ..Default::default()
    };
    let torah = HebrewWalkQuery::new(text, "תורה", prefixes);
    let natna = HebrewWalkQuery::new(
        text,
        "נתנה",
        WalkOptions {
            ktiv_male_haser: true, // נתנה ↔ ניתנה
            ..Default::default()
        },
    );
    let q = SpanQuery::new(text, torah.span_slot(&searcher)?)
        .then_within(2, natna.span_slot(&searcher)?);
    let mut docs: Vec<u32> = searcher
        .search(&q, &DocSetCollector)?
        .into_iter()
        .map(|a| a.doc_id)
        .collect();
    docs.sort_unstable();
    assert_eq!(docs, vec![0, 1]); // doc 2 has 4 words between
    Ok(())
}

#[test]
fn full_morphology_combo() {
    // grammatical prefixes + suffixes together, with Aramaic
    let a = walk(
        "ספר",
        WalkOptions {
            grammar_prefixes: true,
            grammar_suffixes: true,
            aramaic_prefixes: true,
            aramaic_suffixes: true,
            ..Default::default()
        },
    );
    assert!(matches(&a, "הספרים")); // prefix + suffix
    assert!(matches(&a, "וספריו"));
    assert!(matches(&a, "דספרים")); // Aramaic prefix + suffix
    assert!(matches(&a, "ספריא")); // rare suffix in Otzaria's table
    assert!(!matches(&a, "דספרין")); // Otzaria swaps the root's ending only
    assert!(!matches(&a, "ספרקים")); // junk between word and suffix
}

fn quote_free(word: &str, options: WalkOptions) -> QuoteFree<HebrewWalkAutomaton> {
    QuoteFree::new(HebrewWalkAutomaton::new(word, &options), !options.exact_quotes)
}

// Otzaria quote_free_indexing_and_ignore_quotes_option.
#[test]
fn plain_word_matches_quoted_terms() {
    let a = quote_free("רמבם", WalkOptions::default());
    assert!(matches(&a, "רמבם"));
    assert!(matches(&a, "רמב\"ם"));
    let q = quote_free("רמב\"ם", WalkOptions::default());
    assert!(matches(&q, "רמב\"ם"));
    assert!(!matches(&q, "רמבם"));
    let q = quote_free("רמב\"ם", WalkOptions { ignore_quotes: true, ..Default::default() });
    assert!(matches(&q, "רמבם") && matches(&q, "רמב\"ם"));
    // composes with prefixes: the quote-free form goes through the walk
    let a = quote_free("רמבם", WalkOptions { grammar_prefixes: true, ..Default::default() });
    assert!(matches(&a, "להרמב\"ם"));
    // exact_quotes: as written only
    let a = quote_free("רמבם", WalkOptions { exact_quotes: true, ..Default::default() });
    assert!(!matches(&a, "רמב\"ם"));
}

// Otzaria advanced_typo_and_prefix_flags_work_on_gershayim_tokens.
#[test]
fn typos_and_prefixes_on_gershayim_words() {
    let a = quote_free("רמב\"ם", WalkOptions { spelling_errors: true, ..Default::default() });
    assert!(matches(&a, "רמבם"));
    let a = quote_free("רמב\"ם", WalkOptions { grammar_prefixes: true, ..Default::default() });
    assert!(matches(&a, "הרמב\"ם"));
}

#[test]
fn ktiv_follows_otzaria_rules() {
    let k = WalkOptions { ktiv_male_haser: true, ..Default::default() };
    let a = walk("מצות", k);
    assert!(matches(&a, "מצוות") && matches(&a, "מצות"));
    assert!(matches(&a, "מצת")); // Otzaria: one internal ו may go
    assert!(!matches(&walk("מצוות", k), "מצת")); // but one per run
    assert!(!matches(&walk("מצת", k), "מצוות")); // no adjacent insertions
    let a = walk("אותו", k);
    assert!(matches(&a, "אותו"));
    assert!(!matches(&a, "אות"));
    let a = walk("שבת", k);
    assert!(!matches(&a, "שבות"));
    assert!(matches(&a, "שובת"));
    assert!(!matches(&walk("מצוה", k), "מצה"));
}

/// With `KtivRules::FtsLib` the walk accepts exactly the word and FtsLib's
/// `KetivExpander` output (checked over a candidate universe: FtsLib's
/// forms, Otzaria's forms, every single vav / yod insertion / deletion).
#[test]
fn ktiv_ftslib_rules_accept_exactly_ftslib_forms() {
    let k = WalkOptions {
        ktiv_male_haser: true,
        ktiv_rules: KtivRules::FtsLib,
        ..Default::default()
    };
    for &(word, expected) in crate::search::term_expansion::spelling_variants::FTSLIB_CASES {
        let a = walk(word, k);
        let want: BTreeSet<String> =
            expected.iter().map(|s| s.to_string()).chain([word.to_string()]).collect();
        let mut universe = want.clone();
        universe.extend(word_variants::ktiv_male_haser_variants_limited(word, 1000));
        let chars: Vec<char> = word.chars().collect();
        for i in 0..=chars.len() {
            for ins in ['\u{05D5}', '\u{05D9}'] {
                let mut c = chars.clone();
                c.insert(i, ins);
                universe.insert(c.into_iter().collect());
            }
            if i < chars.len() {
                let mut c = chars.clone();
                c.remove(i);
                universe.insert(c.into_iter().collect());
            }
        }
        for cand in &universe {
            assert_eq!(
                matches(&a, cand),
                want.contains(cand),
                "word {} cand {}",
                word.escape_unicode(),
                cand.escape_unicode()
            );
        }
    }
}

// Otzaria suffixes_follow_final_letters_and_final_he.
#[test]
fn grammar_suffixes_follow_final_letters_and_final_he() {
    let gs = WalkOptions { grammar_suffixes: true, ..Default::default() };
    for (root, forms) in [
        ("מלך", &["מלך", "מלכים", "מלכו", "מלכיהם", "מלכם"][..]),
        ("ארץ", &["ארץ", "ארצות", "ארצו"]),
        ("תורה", &["תורה", "תורות", "תורתו", "תורתי", "תורותיו", "תורתם"]),
        ("מצוה", &["מצות", "מצוות", "מצותיו"]),
    ] {
        let a = walk(root, gs);
        for form in forms {
            assert!(matches(&a, form), "{root} → {form}");
        }
    }
    for (root, form) in [("מלך", "מלךים"), ("ארץ", "ארץות"), ("תורה", "תורהו"), ("תורה", "תורהה")] {
        assert!(!matches(&walk(root, gs), form), "{root} ↛ {form}");
    }
    // the suffix window too follows the final letter
    let w = WalkOptions { advanced_suffixes: true, ..Default::default() };
    assert!(matches(&walk("מלך", w), "מלכים"));
    assert!(!matches(&walk("מלך", w), "מלךים"));
}

// Otzaria grammatical_suffixes_need_a_root.
#[test]
fn grammar_suffixes_need_a_root() {
    let gs = WalkOptions { grammar_suffixes: true, ..Default::default() };
    for (word, term) in [("מה", "מות"), ("מה", "מתי"), ("זה", "זות"), ("אב", "אבות")] {
        assert!(!matches(&walk(word, gs), term), "{word} {term}");
        assert!(matches(&walk(word, gs), word), "{word}");
    }
    assert!(matches(&walk("תורה", gs), "תורתו"));
    assert!(matches(&walk("ר\"", gs), "ר\"ים")); // abbreviation exempt
}

// Otzaria grammatical_prefixes_need_a_root_and_skip_bare_alef (root part).
#[test]
fn grammar_prefixes_need_a_root() {
    let gp = WalkOptions { grammar_prefixes: true, ..Default::default() };
    assert!(!matches(&walk("ית", gp), "בית"));
    assert!(matches(&walk("ית", gp), "ית"));
    assert!(matches(&walk("ר\"", gp), "ור\""));
    assert!(matches(&walk("רמב\"ם", gp), "להרמב\"ם"));
}

// Otzaria grammatical_morphology_covers_verbs_and_stacked_prefixes (suffix part).
#[test]
fn verb_suffixes_for_verb_sized_roots() {
    let both = WalkOptions { grammar_prefixes: true, grammar_suffixes: true, ..Default::default() };
    for form in ["אמרתי", "אמרת", "ואמרתם", "אמרתן", "אמרנו", "ואמרו"] {
        assert!(matches(&walk("אמר", both), form), "{form}");
    }
    assert!(!matches(&walk("ירושלים", both), "ירושלימתי"));
    assert!(!matches(&walk("שבת", both), "שבתתי"));
}
