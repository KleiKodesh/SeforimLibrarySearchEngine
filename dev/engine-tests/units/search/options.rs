//! The tests of `seforim_engine::search::options`, over the public API.

use seforim_engine::search::options::*;
use seforim_engine::*;

/// The per-word `fuzzy_distance` is any distance (a host clamps to its own
/// limit, Otzaria's to 2; the fuzzy walk searches at 3 at most), on a
/// negative word too; distance 0 on a word with a quote ORs the quote-free form's walk
/// (Otzaria's distance-0 token clause), not with ignored quotes or
/// without a quote.
#[test]
fn word_fuzzy_distance_range_and_quote_free_twin() {
    let fuzzy = |q: &str, d: u8, ignore_quotes: bool| {
        let mut o = SearchOptions { ignore_quotes, ..ftslib_query_syntax::opts_plain(q) };
        o.terms[0].options.fuzzy_distance = Some(d);
        o
    };
    let r = fuzzy("abcd", 3, false).to_request(false).unwrap();
    assert!(matches!(&r.groups[0], GroupSpec::Fuzzy { distance: 3, .. }));
    let r = fuzzy("abcd", 2, false).to_request(false).unwrap();
    assert!(matches!(&r.groups[0], GroupSpec::Fuzzy { distance: 2, .. }));
    let mut negative = ftslib_query_syntax::opts_plain("abcd");
    negative.terms.extend(ftslib_query_syntax::negative("efgh"));
    negative.terms[1].options.fuzzy_distance = Some(3);
    assert!(negative.to_request(false).is_ok());
    // distance 0: no quote, one group; a quote, the twin
    let r = fuzzy("abcd", 0, false).to_request(false).unwrap();
    assert!(matches!(&r.groups[0], GroupSpec::Fuzzy { distance: 0, .. }));
    let r = fuzzy("ab\"cd", 0, false).to_request(false).unwrap();
    let GroupSpec::Any { alternatives } = &r.groups[0] else { panic!("{:?}", r.groups[0]) };
    assert!(matches!(&alternatives[0], GroupSpec::Fuzzy { word, distance: 0, .. } if word == "ab\"cd"));
    assert!(matches!(&alternatives[1], GroupSpec::Word { word, options } if word == "abcd" && !options.exact_quotes));
    let r = fuzzy("ab\"cd", 0, true).to_request(false).unwrap();
    assert!(matches!(&r.groups[0], GroupSpec::Fuzzy { distance: 0, ignore_quotes: true, .. }));
    // a distance above 0 reaches the quote-free form with one edit
    let r = fuzzy("ab\"cd", 1, false).to_request(false).unwrap();
    assert!(matches!(&r.groups[0], GroupSpec::Fuzzy { distance: 1, .. }));
}

/// `ktiv_rules: "ftslib"` (here per word) makes a wildcard core's
/// variants FtsLib's `KetivExpander` output, in its order.
#[test]
fn ktiv_rules_ftslib_uses_ftslib_variants() {
    let word = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    let json = format!(
        r#"{{"terms":[{{"text":"*{word}*","wildcard":"*{word}*","ktiv_rules":"ftslib"}}],"ktiv_male_haser":true}}"#
    );
    let o: SearchOptions = serde_json::from_str(&json).unwrap();
    assert_eq!(o.ktiv_rules, KtivRulesSpec::VavYod);
    let want: Vec<String> = seforim_engine::search::term_expansion::spelling_variants::ftslib_ketiv_variants(word, 40)
        .into_iter()
        .map(|v| format!("*{v}*"))
        .collect();
    match &o.to_request(false).unwrap().groups[0] {
        GroupSpec::Any { alternatives } => {
            let got: Vec<String> = alternatives[1..]
                .iter()
                .map(|a| match a {
                    GroupSpec::Wildcard { pattern, .. } => pattern.clone(),
                    other => panic!("{other:?}"),
                })
                .collect();
            assert_eq!(got, want);
        }
        other => panic!("{other:?}"),
    }
}

/// FtsLib 71162c83: with ktiv on, a star-only wildcard core and a `%`
/// word take their spelling variants (ORed); off, the slot is unchanged.
#[test]
fn ktiv_varies_wildcard_cores_and_grammar_words() {
    // shin lamed vav final-mem: a haser variant exists (vav dropped)
    let word = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    let lower = |q: String, ktiv: bool| {
        let o = SearchOptions { ktiv_male_haser: ktiv, ..ftslib_query_syntax::opts_plain(&q) };
        o.to_request(false).unwrap().groups
    };
    let g = lower(format!("*{word}*"), true);
    match &g[0] {
        GroupSpec::Any { alternatives } => {
            assert!(alternatives.len() > 1);
            assert!(matches!(&alternatives[0], GroupSpec::Wildcard { pattern, .. } if *pattern == format!("*{word}*")));
            assert!(alternatives[1..].iter().all(|a| matches!(a, GroupSpec::Wildcard { pattern, .. } if pattern.starts_with('*') && pattern.ends_with('*'))));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(&lower(format!("*{word}*"), false)[0], GroupSpec::Wildcard { .. }));
    // a `?` pattern is not a star-only core: unchanged
    assert!(matches!(&lower(format!("{word}?"), true)[0], GroupSpec::Wildcard { .. }));
    assert!(matches!(&lower(format!("%{word}"), true)[0], GroupSpec::Any { .. }));
    assert!(matches!(&lower(format!("%{word}"), false)[0], GroupSpec::Grammar { .. }));
    // the star runs around a star-only core stay on every variant (FtsLib's
    // TrySplitStarCore); an inner star is no star-only core: unchanged
    match &lower(format!("**{word}*"), true)[0] {
        GroupSpec::Any { alternatives } => {
            assert!(alternatives.len() > 1);
            assert!(alternatives.iter().all(|a| matches!(a, GroupSpec::Wildcard { pattern, .. }
                if pattern.starts_with("**") && !pattern.starts_with("***") && pattern.ends_with('*') && !pattern.ends_with("**"))));
        }
        other => panic!("{other:?}"),
    }
    let (head, tail) = word.split_at(word.char_indices().nth(2).unwrap().0);
    assert!(matches!(&lower(format!("{head}*{tail}"), true)[0], GroupSpec::Wildcard { .. }));
}

/// The negative query's rule is only its own (ABI 90): with none, its words
/// count anywhere in the line, whatever the positive query's proximity or
/// FtsLib distance / order (a host sends its rule, as Otzaria's profile its
/// `negativeDistance ?? distance`).
#[test]
fn exclude_has_only_its_own_rule() {
    let (a, b, c) = ("\u{05D0}\u{05D1}", "\u{05D2}\u{05D3}", "\u{05D4}\u{05D5}");
    let neg3 = || ftslib_query_syntax::negative(&format!("{a} {b} {c}"));
    let three = ExcludeOptions::default;
    let ex = |e: ExcludeOptions, p: Option<ProximitySpec>| {
        let mut o = SearchOptions { proximity: p, exclude: Some(e), ..ftslib_query_syntax::opts_plain(&format!("{a} {b}")) };
        o.terms.extend(neg3());
        o.to_request(false).unwrap().exclude.unwrap()
    };
    let ordered = |g: Vec<u32>| Some(ProximitySpec::Ordered { gaps: g });
    // no rule of its own: none, whatever the positive query's
    for p in [ordered(vec![2]), Some(ProximitySpec::AnyOrder { distance: 3 }), None] {
        let e = ex(three(), p);
        assert_eq!((e.proximity, e.max_word_distance, e.require_ordered), (None, None, false));
    }
    // its own rule
    let own = ExcludeOptions { proximity: ordered(vec![0, 1]), ..three() };
    assert_eq!(ex(own, ordered(vec![2])).proximity, ordered(vec![0, 1]));
    let any = ExcludeOptions { proximity: Some(ProximitySpec::AnyOrder { distance: 3 }), ..three() };
    assert_eq!(ex(any, None).proximity, Some(ProximitySpec::AnyOrder { distance: 3 }));
    let dist = ExcludeOptions { max_word_distance: Some(4), require_ordered: true, ..three() };
    let e = ex(dist, ordered(vec![2]));
    assert_eq!((e.max_word_distance, e.require_ordered, e.proximity), (Some(4), true, None));
    // FtsLib's distance / order fields of the positive query are not taken either
    let mut o = SearchOptions {
        max_word_distance: Some(5),
        require_ordered: true,
        exclude: Some(three()),
        ..ftslib_query_syntax::opts_plain(&format!("{a} {b}"))
    };
    o.terms.extend(neg3());
    let e = o.to_request(false).unwrap().exclude.unwrap();
    assert_eq!((e.max_word_distance, e.require_ordered, e.proximity), (None, false, None));
    // the removed `proximity_base` is ignored if an old host still sends it
    let json = format!(
        r#"{{"terms":[{{"text":"{a}"}},{{"text":"{b}","exclude":true}},{{"text":"{c}","exclude":true}}],"exclude":{{}},"proximity_base":{{"distance":3,"any_order":false}}}}"#
    );
    let o: SearchOptions = serde_json::from_str(&json).unwrap();
    assert_eq!(o.to_request(false).unwrap().exclude.unwrap().proximity, None);
}

/// The neutral names (ABI 90) read the old wire names too; the new options
/// reach the walk.
#[test]
fn old_wire_names_and_new_values() {
    let o: SearchOptions = serde_json::from_str(
        r#"{"terms":[{"text":"x","typo_mode":"otzaria","ktiv_rules":"otzaria","ktiv_max_variants":5}],"typo_mode":"sampled_list","otzaria_relevance":true,"window_per_form":true,"typo_list_max":7,"max_hits":9}"#,
    )
    .unwrap();
    assert!(o.bm25_relevance && o.window_per_form);
    assert_eq!((o.typo_mode, o.typo_list_max, o.max_hits), (TypoModeSpec::SampledList, Some(7), Some(9)));
    assert_eq!(o.terms[0].options.typo_mode, Some(TypoModeSpec::SampledList));
    assert_eq!(o.terms[0].options.ktiv_rules, Some(KtivRulesSpec::VavYod));
    let r = o.to_request(false).unwrap();
    assert!(r.bm25_relevance);
    assert_eq!(r.max_hits, Some(9));
    let (_, w) = word_of(&r.groups[0]);
    assert_eq!((w.ktiv_max_variants, w.typo_list_max, w.window_per_form), (Some(5), Some(7), true));
    assert_eq!(SearchOptions::default().typo_mode, TypoModeSpec::EditRoots);
    assert_eq!(serde_json::to_value(TypoModeSpec::EditRoots).unwrap(), "edit_roots");
    assert_eq!(serde_json::to_value(KtivRulesSpec::VavYod).unwrap(), "vav_yod");
    let r: SearchRequest = serde_json::from_str(r#"{"groups":[],"otzaria_relevance":true}"#).unwrap();
    assert!(r.bm25_relevance);
}

fn word_of(g: &GroupSpec) -> (&str, WalkOptionsSpec) {
    match g {
        GroupSpec::Word { word, options } => (word, *options),
        other => panic!("{other:?}"),
    }
}

#[test]
fn globals_overrides_and_alternatives() {
    let word1 = WordOptions {
        grammar_prefixes: Some(false),
        part_of_word: Some(true),
        alternatives: vec!["ספר".into()],
        ..Default::default()
    };
    let mut o = SearchOptions {
        grammar_prefixes: true,
        ignore_quotes: true,
        ..ftslib_query_syntax::opts_plain("משה תורה שלו* | אבג~")
    };
    o.terms[1].options = word1;
    let r = o.to_request(false).unwrap();
    assert_eq!(r.groups.len(), 3);
    let (w, opts) = word_of(&r.groups[0]);
    assert_eq!(w, "משה");
    assert!(opts.grammar_prefixes && opts.ignore_quotes && !opts.part_of_word);
    let GroupSpec::Any { alternatives } = &r.groups[1] else { panic!() };
    let (w, opts) = word_of(&alternatives[0]);
    assert_eq!(w, "תורה");
    assert!(!opts.grammar_prefixes && opts.part_of_word && opts.ignore_quotes);
    let (w, alt_opts) = word_of(&alternatives[1]);
    assert_eq!(w, "ספר");
    assert!(alt_opts.part_of_word);
    let GroupSpec::Any { alternatives } = &r.groups[2] else { panic!() };
    assert!(matches!(&alternatives[0], GroupSpec::Wildcard { pattern, ignore_quotes: true } if pattern == "שלו*"));
    assert!(matches!(&alternatives[1], GroupSpec::Fuzzy { distance: 1, ignore_quotes: true, .. }));
}

/// The JSON shape: words with their flags.
#[test]
fn json_shape() {
    let o: SearchOptions = serde_json::from_str(
        r#"{"terms":[{"text":"\u05de\u05e9\u05d4","ktiv_male_haser":false,"alternatives":["\u05de\u05e9\u05b6\u05d4"]},{"text":"\u05ea\u05d5\u05e8\u05d4"},{"text":"\u05e1\u05d9\u05e0\u05d9","exclude":true}],"ktiv_male_haser":true,
           "proximity":{"mode":"any_order","distance":2},
           "phrase_alternatives":[{"terms":[{"text":"\u05e8\u05d1\u05d9"},{"text":"\u05de\u05e9\u05d4"}]}]}"#,
    )
    .unwrap();
    let r = o.to_request(false).unwrap();
    let GroupSpec::Any { alternatives } = &r.groups[0] else { panic!() };
    assert!(!word_of(&alternatives[0]).1.ktiv_male_haser);
    assert!(word_of(&r.groups[1]).1.ktiv_male_haser);
    assert_eq!(r.exclude.unwrap().groups.len(), 1);
    assert_eq!(r.phrase_alternatives[0].len(), 2);
    assert_eq!(r.context_words, DEFAULT_CONTEXT_WORDS);
}

/// A word's flags reach every sub-word the word rule cuts from it.
#[test]
fn typed_word_index_reaches_every_sub_word() {
    // word 1 is typed as one word and split in two (maqaf); word 2 is
    // split at a comma; the override of word 3 must
    // not shift onto a sub-word
    let mut o = ftslib_query_syntax::opts_plain("משה אשר־שמע abc,שלום תורה");
    o.terms[1].options.part_of_word = Some(true);
    o.terms[3].options.ktiv_male_haser = Some(true);
    let r = o.to_request(false).unwrap();
    let got: Vec<_> = r.groups.iter().map(|g| { let (w, o) = word_of(g); (w.to_string(), o.part_of_word, o.ktiv_male_haser) }).collect();
    assert_eq!(
        got,
        [
            ("משה".into(), false, false),
            ("אשר".into(), true, false),
            ("שמע".into(), true, false),
            ("abc".into(), false, false),
            ("שלום".into(), false, false),
            ("תורה".into(), false, true),
        ]
    );
}

/// Per-word gaps: words that cannot search are cut out and their gaps merged.
#[test]
fn dropped_words_merge_their_gaps() {
    let prox = |q: &str, p: ProximitySpec| {
        SearchOptions { proximity: Some(p), ..ftslib_query_syntax::opts_plain(q) }.to_request(false).map(|r| r.proximity.unwrap())
    };
    // a no-letter word in the middle: g0 + g1
    assert_eq!(
        prox("משה , תורה", ProximitySpec::Ordered { gaps: vec![2, 3] }).unwrap(),
        ProximitySpec::Ordered { gaps: vec![5] }
    );
    // one-letter words and digit runs are slots of their own
    assert_eq!(
        prox("משה ו 12 תורה", ProximitySpec::Ordered { gaps: vec![2, 3, 4] }).unwrap(),
        ProximitySpec::Ordered { gaps: vec![2, 3, 4] }
    );
    // leading / trailing dropped words take their gap with them; a maqaf-split
    // word is adjacent (gap 0)
    assert_eq!(
        prox(". \u{05DE}\u{05E9}\u{05D4} \u{05D0}\u{05E9}\u{05E8}\u{05BE}\u{05E9}\u{05DE}\u{05E2} , \u{05E1}\u{05E4}\u{05E8} ;", ProximitySpec::Ordered { gaps: vec![9, 1, 4, 2, 9] }).unwrap(),
        ProximitySpec::Ordered { gaps: vec![1, 0, 6] }
    );
    // wrong gap count (per typed word) is an error
    assert!(prox("משה , תורה", ProximitySpec::Ordered { gaps: vec![2] }).is_err());
    // any order: Otzaria's window for 3 words minus the dropped word
    assert_eq!(
        prox("משה , תורה", ProximitySpec::AnyOrder { distance: 2 }).unwrap(),
        ProximitySpec::Window { max_span: 2 * 3 - 1 }
    );
    assert_eq!(
        prox("משה תורה", ProximitySpec::AnyOrder { distance: 2 }).unwrap(),
        ProximitySpec::AnyOrder { distance: 2 }
    );
    // a word too long to be indexed keeps its one position: g0 + 1 + g1
    let long = "\u{05D0}".repeat(64);
    assert_eq!(
        prox(&format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"), ProximitySpec::Ordered { gaps: vec![2, 3] }).unwrap(),
        ProximitySpec::Ordered { gaps: vec![6] }
    );
    // leading / trailing: its gap leaves with it
    assert_eq!(
        prox(&format!("{long} \u{05DE}\u{05E9}\u{05D4} \u{05EA}\u{05D5}\u{05E8}\u{05D4} {long}"), ProximitySpec::Ordered { gaps: vec![5, 2, 7] }).unwrap(),
        ProximitySpec::Ordered { gaps: vec![2] }
    );
    assert_eq!(
        prox(&format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"), ProximitySpec::AnyOrder { distance: 2 }).unwrap(),
        ProximitySpec::Window { max_span: 2 * 3 - 1 }
    );
    // without a proximity it stays a skipped slot (counted in word distance)
    let r = ftslib_query_syntax::opts_plain(&format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"))
        .to_request(false)
        .unwrap();
    assert_eq!(r.groups.len(), 3);
    assert!(matches!(r.groups[1], GroupSpec::Unindexed { .. }));
    let r = SearchOptions {
        proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 0] }),
        ..ftslib_query_syntax::opts_plain(&format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"))
    }
    .to_request(false)
    .unwrap();
    assert_eq!(r.groups.len(), 2);
    // the negative query lowers its own proximity the same way
    let o = SearchOptions {
        exclude: Some(ExcludeOptions {
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 1] }),
            ..Default::default()
        }),
        ..ftslib_query_syntax::opts_neg("משה", "סיני - הר")
    };
    assert_eq!(o.to_request(false).unwrap().exclude.unwrap().proximity, Some(ProximitySpec::Ordered { gaps: vec![1] }));
}

/// Negative words are words with their own flags (JSON).
#[test]
fn exclude_words_are_words_with_their_own_options() {
    // negative word 1 is split by a maqaf: its flags and alternative
    // reach both parts; word 2 inherits
    let o: SearchOptions = serde_json::from_str(
        "{\"terms\":[{\"text\":\"\u{05D0}\u{05D1}\"},{\"text\":\"\u{05D2}\u{05D3}\",\"exclude\":true},\
         {\"text\":\"\u{05D4}\u{05D5}\u{05D6}\u{05BE}\u{05D7}\u{05D8}\",\"exclude\":true,\"grammar_prefixes\":false,\"part_of_word\":true,\"alternatives\":[\"\u{05DC}\u{05DE}\"]},\
         {\"text\":\"\u{05D9}\u{05DB}\",\"exclude\":true}],\"grammar_prefixes\":true,\"exclude\":{\
         \"phrase_alternatives\":[{\"terms\":[{\"text\":\"\u{05E0}\u{05E1}\"},{\"text\":\"\u{05E2}\u{05E4}\"}],\"ignore_quotes\":true},{\"terms\":[]}]}}",
    )
    .unwrap();
    let ex = o.to_request(false).unwrap().exclude.unwrap();
    assert_eq!(ex.groups.len(), 4);
    let (w, opts) = word_of(&ex.groups[0]);
    assert_eq!(w, "\u{05D2}\u{05D3}");
    assert!(opts.grammar_prefixes && !opts.part_of_word);
    let GroupSpec::Any { alternatives } = &ex.groups[1] else { panic!("{:?}", ex.groups[1]) };
    assert_eq!(word_of(&alternatives[0]).0, "\u{05D4}\u{05D5}\u{05D6}");
    assert_eq!(word_of(&alternatives[1]).0, "\u{05DC}\u{05DE}");
    let GroupSpec::Any { alternatives } = &ex.groups[2] else { panic!("{:?}", ex.groups[2]) };
    assert_eq!(word_of(&alternatives[0]).0, "\u{05D7}\u{05D8}");
    for a in alternatives {
        let o = word_of(a).1;
        assert!(!o.grammar_prefixes && o.part_of_word);
    }
    let (w, opts) = word_of(&ex.groups[3]);
    assert_eq!(w, "\u{05D9}\u{05DB}");
    assert!(opts.grammar_prefixes && !opts.part_of_word);
    // phrase alternatives: literal words with their quote option; an
    // empty phrase is dropped
    assert_eq!(ex.phrase_alternatives.len(), 1);
    let (w, opts) = word_of(&ex.phrase_alternatives[0][1]);
    assert_eq!(w, "\u{05E2}\u{05E4}");
    assert!(opts.ignore_quotes && !opts.grammar_prefixes);
}

#[test]
fn word_match_counts_searched_slots() {
    let min = |q: &str, m: WordMatchSpec| {
        SearchOptions { word_match: Some(m), ..ftslib_query_syntax::opts_plain(&q) }.to_request(false).unwrap().min_groups
    };
    // a no-letter word is not a slot: most of 3 slots = 2
    assert_eq!(min("משה , תורה ספר", WordMatchSpec::MostWords), Some(2));
    assert_eq!(min("משה , תורה ספר", WordMatchSpec::AnyWord), Some(1));
    assert_eq!(min("משה , תורה ספר", WordMatchSpec::All), None);
    assert_eq!(min("משה , תורה ספר", WordMatchSpec::AtLeast { count: 3 }), None);
    assert_eq!(min("משה , תורה ספר", WordMatchSpec::AtLeast { count: 0 }), Some(1));
    // a one-letter word is a slot: most of 4 slots = 3
    assert_eq!(min("משה ו תורה ספר", WordMatchSpec::MostWords), Some(3));
    let j: SearchOptions = serde_json::from_str(r#"{"terms":[{"text":"א"},{"text":"ב"}],"word_match":{"mode":"at_least","count":2}}"#).unwrap();
    assert_eq!(j.word_match, Some(WordMatchSpec::AtLeast { count: 2 }));
}
