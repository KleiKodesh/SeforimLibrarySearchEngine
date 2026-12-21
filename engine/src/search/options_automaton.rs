//! The Otzaria walk: one configurable automaton covering every search option,
//! driving a single focused pass over tantivy's term dictionary.
//!
//! Structure: [optional prefix phase] → core word variants → [optional suffix
//! phase], where each phase is either a closed trie (grammatical
//! prefixes/suffixes, incl. Aramaic) or a counted any-letter run (advanced /
//! part-of-word). Core variants come from the enabled generators (ktiv
//! מלא/חסר, Aramaic endings); the typo option adds edit states to the core
//! phase (a lone word, or `TypoMode::FullEdit1`) or, in Otzaria mode, its
//! sampled list and the 7.0.1 single-letter edit roots as core forms (their
//! affixes derived from each edited root). The walk visits only branches a candidate shape allows; the index
//! itself verifies existence.
//!
//! Options (per the Otzaria spec):
//! - חלק ממילה: word inside a larger word, ≤3 any-letters per side (≤2 when
//!   the word has ≥4 letters). ספר ↔ מספרים.
//! - כתיב מלא/חסר: Otzaria's י/ו rules (`word_variants::ktiv_male_haser_variants_limited`):
//!   מצות ↔ מצוות but not מצת, אותו ↛ אות, שבת ↛ שבות (≤32 variants, 16
//!   with grammatical options).
//! - קידומות דקדוקיות: Otzaria's three optional slots (`prefix_group`):
//!   one of ו מ דא כש כ ב ש ל ה ד, then one of כש כ ב ש ל ה ד, then ה
//!   (והתורה, ושבכשה…); with Aramaic the first slot also takes א
//!   (ודמלכתא). A root under 3 letters takes none (ית ↛ בית) unless an
//!   abbreviation (ר' → ור'). Composes with the advanced prefix window
//!   (Otzaria's lead is the union of both).
//! - סיומות דקדוקיות: Otzaria's table (`GRAM_SUFFIXES`), past-tense endings
//!   for 3–4 letter roots; a final letter takes its base form (מלך → מלכים) and
//!   a final ה turns to ת/ות (תורה → תורתו); a root under 3 letters takes
//!   none (אב ↛ אבות) unless an abbreviation (ר' → ר'ים).
//! - סיומות ארמיות: ending equivalence ה↔א, ם↔ן on the root.
//! - Always (unless `exact_quotes`): an index term also matches by its
//!   quote-free form, רמבם ↔ רמב"ם (Otzaria's quote-free twin, at query time).
//! - קידומות/סיומות מתקדם: ANY letters — ≤3 before (≤5 for a short word),
//!   ≤5 after (≤7 for a short word); both together ≡ חלק ממילה.
//! - התעלם מגרשיים: the canonical '"' is transparent anywhere.
//! - שגיאות כתיב (Otzaria's typo option, `generate_typo_variations` /
//!   its Levenshtein-1 scan): a typed word of ≥4 letters (quotes and marks
//!   not counted) takes edit distance 1 — one substitution, deletion,
//!   insertion or adjacent transposition — as edit states of this walk;
//!   a 3-letter word only Otzaria's letter-confusion substitutions
//!   (`typo_substitutions`); ≤2 letters nothing.

use std::collections::BTreeSet;
use std::sync::Arc;
use crate::tokenizer::character_classifier::is_term_quote;

use tantivy::query::{
    EnableScoring, MatchedTermsSink, Query, SpanTermSource, Weight,
};
use tantivy::schema::Field;
use tantivy_fst::Automaton;

use crate::search::word_matching::ignore_quotes::QuoteFree;
use crate::search::term_set_automaton::SetAutomaton;
use crate::search::word_matching::word_variants;

/// A word with ≤ this many letters counts as "short" (raises the advanced
/// prefix/suffix allowances).
pub const SHORT_WORD_MAX_LETTERS: usize = 3;

/// Which rule set the ktiv male / haser option uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KtivRules {
    /// Otzaria's vav / yod rules (`word_variants::ktiv_male_haser_variants_limited`).
    #[default]
    Otzaria,
    /// FtsLib's `KetivExpander` rules (`spelling_variants::ftslib_ketiv_variants`,
    /// cap 40): the word and its variants as core forms.
    FtsLib,
}

/// How the typo option (שגיאות כתיב) expands a word.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TypoMode {
    /// Exactly Otzaria (engine 7.0.1, default): edit distance 1 (its
    /// Levenshtein-1 scan) when the word has 4+ letters, typo is its only
    /// expansion option and it is the query's only word; otherwise Otzaria's
    /// sampled list (`generate_typo_variations`: confusions, transpositions,
    /// deletions, insertions of 13 letters; 3 letters: confusions only; cap
    /// 128, 64 in a phrase), composed with the other options, plus from 4
    /// letters every single-letter edit of the typed form as its own root
    /// (`generate_typo_edits`, see [`typo_edit_roots`]).
    #[default]
    Otzaria,
    /// Edit distance 1 for every word of ≥4 letters in every combination
    /// (confusions only for 3 letters, nothing for ≤2).
    FullEdit1,
}

/// Search options, mirroring Otzaria's checkboxes. All off = exact word.
#[derive(Debug, Clone, Copy, Default)]
pub struct WalkOptions {
    /// קידומות דקדוקיות
    pub grammar_prefixes: bool,
    /// סיומות דקדוקיות
    pub grammar_suffixes: bool,
    /// קידומות ארמיות (implies grammar prefixes, with ד/דא/א forms)
    pub aramaic_prefixes: bool,
    /// סיומות ארמיות (ending equivalence ה↔א, ם↔ן; adds rare יא/תא suffixes)
    pub aramaic_suffixes: bool,
    /// כתיב מלא/חסר
    pub ktiv_male_haser: bool,
    /// Which rules [`Self::ktiv_male_haser`] uses.
    pub ktiv_rules: KtivRules,
    /// חלק ממילה
    pub part_of_word: bool,
    /// קידומות (מתקדם) — up to N Hebrew letters (and quotes) before the word:
    /// 5 for a short word, else 3; `prefix_max_letters` overrides
    pub advanced_prefixes: bool,
    /// סיומות (מתקדם) — up to N Hebrew letters (and quotes) after the word:
    /// 7 for a short word, else 5; `suffix_max_letters` overrides
    pub advanced_suffixes: bool,
    /// התעלם מגרשיים
    pub ignore_quotes: bool,
    /// Off (default, Otzaria): an index term also matches by its quote-free
    /// form, so `רמבם` finds `רמב"ם` (Otzaria's quote-free twin token, done at
    /// query time by [`crate::search::word_matching::ignore_quotes::QuoteFree`]). On: index terms must
    /// match as written.
    pub exact_quotes: bool,
    /// שגיאות כתיב (Otzaria's typo option), expanded per [`TypoMode`].
    pub spelling_errors: bool,
    /// Which typo behaviour [`Self::spelling_errors`] uses.
    pub typo_mode: TypoMode,
    /// The word is one of several in the query (Otzaria's phrase budget,
    /// and no Levenshtein scan in [`TypoMode::Otzaria`]). Set by the engine.
    pub phrase_word: bool,
    /// Otzaria's `match_nikud` (its nikud option): every nikud mark typed in the word
    /// (vowels, dagesh, rafe, shin / sin dots, qamatz qatan) is required on
    /// its letter; marks not typed are free. Off (default): typed nikud is
    /// dropped and every mark is free. Matters on an index that keeps marks.
    pub match_nikud: bool,
    /// Otzaria's `match_taamim` (its te'amim option): the same for te'amim (cantillation,
    /// meteg, upper / lower dots), independently of nikud.
    pub match_teamim: bool,
    /// Set by the engine: the index keeps marks in its terms (its
    /// `keep_marks` layout). The walk then reads every mark as zero width
    /// ([`crate::search::word_matching::ignore_nikud::MarkFree`]) unless the word requires typed marks.
    pub marked_terms: bool,

    // ── Limits, set by the caller (Otzaria). None = the defaults below. ──
    /// קידומות (מתקדם): max letters before the word. Default 3, or 5 for a
    /// word of ≤3 letters.
    pub prefix_max_letters: Option<u32>,
    /// סיומות (מתקדם): max letters after the word. Default 5, or 7 for a
    /// word of ≤3 letters.
    pub suffix_max_letters: Option<u32>,
    /// חלק ממילה: max letters on each side. Default 3, or 2 for a word of
    /// ≥4 letters.
    pub part_of_word_max_letters: Option<u32>,
    /// קידומות דקדוקיות: optional cap on the letters of a stacked prefix.
    /// None (default) = Otzaria's full three-slot set (up to 5 letters).
    pub grammar_prefix_max_letters: Option<u32>,
}

/// First slot of the grammatical prefix (Otzaria `GRAM_PREFIX_ALTS_A`).
const GRAM_PREFIX_A: [&str; 10] = ["ו", "מ", "דא", "כש", "כ", "ב", "ש", "ל", "ה", "ד"];
/// First slot under Aramaic prefixes (Otzaria `ARAMAIC_PREFIX_ALTS_A`).
const ARAMAIC_PREFIX_A: [&str; 11] = ["ו", "מ", "דא", "א", "כש", "כ", "ב", "ש", "ל", "ה", "ד"];
/// Second slot (Otzaria `GRAM_PREFIX_ALTS_B`).
const GRAM_PREFIX_B: [&str; 7] = ["כש", "כ", "ב", "ש", "ל", "ה", "ד"];
/// Last slot, the definite article (Otzaria `HE_ALTS`).
const HE_PREFIX: [&str; 1] = ["ה"];

/// סיומות דקדוקיות: Otzaria's `GRAM_SUFFIX_ALTS` (hebrew_query.rs), possessive,
/// plural and the rare יות/יא/תא endings. Not FtsLib's `%` table
/// ([`forms::SUFFIXES`](crate::search::grammar::forms::SUFFIXES)), which stays FtsLib's.
const GRAM_SUFFIXES: [&str; 32] = [
    "ותי", "ותיך", "ותיו", "ותיה", "ותינו", "ותיכם", "ותיכן", "ותיהם", "ותיהן", "יות", "יי",
    "יך", "יו", "יה", "יא", "תא", "ינו", "יכם", "יכן", "יהם", "יהן", "י", "ך", "ו", "ה", "נו",
    "כם", "כן", "ם", "ן", "ים", "ות",
];
/// Past-tense person endings (Otzaria `VERB_SUFFIX_ALTS`), only for a
/// verb-sized root: see [`takes_verb_suffixes`].
const VERB_SUFFIXES: [&str; 4] = ["תי", "ת", "תם", "תן"];
/// A root ending in ה drops it before a suffix: ת or ות (Otzaria `HE_STEM_ALTS`).
const HE_STEMS: [&str; 2] = ["ות", "ת"];
/// Grammatical prefixes and suffixes need a root of this many letters
/// (Otzaria `MIN_GRAM_PREFIX_ROOT_LETTERS` / `MIN_GRAM_SUFFIX_ROOT_LETTERS`);
/// abbreviations (a quote inside: ר', רמב"ם) are exempt.
const MIN_GRAM_ROOT_LETTERS: usize = 3;

// Tags of a core form (its trie node's flags): what may follow it.
/// The form may end the term.
const CORE_BARE: u8 = SetAutomaton::MATCH;
/// Grammatical suffixes may follow.
const CORE_GRAM: u8 = 2;
/// The past-tense endings may follow too.
const CORE_VERB: u8 = 4;
/// The advanced any-letter suffix window may follow.
const CORE_WINDOW: u8 = 8;
/// The form takes grammatical prefixes (root long enough, or an abbreviation).
const CORE_PREFIXABLE: u8 = 16;

/// The closed prefix set: Otzaria's `prefix_group`, three optional slots
/// `(A)?(B)?(ה)?` with A = [`GRAM_PREFIX_A`] (or [`ARAMAIC_PREFIX_A`]),
/// B = [`GRAM_PREFIX_B`]. The bare (empty) prefix is the walk's direct path
/// to the core. `max_letters`: the caller's optional cap.
fn closed_prefixes(aramaic: bool, max_letters: Option<usize>) -> BTreeSet<String> {
    let first: &[&str] = if aramaic { &ARAMAIC_PREFIX_A } else { &GRAM_PREFIX_A };
    let slot = |alts: &'static [&'static str]| std::iter::once("").chain(alts.iter().copied());
    let mut out = BTreeSet::new();
    for a in std::iter::once("").chain(first.iter().copied()) {
        for b in slot(&GRAM_PREFIX_B) {
            for h in slot(&HE_PREFIX) {
                let p = format!("{a}{b}{h}");
                if !p.is_empty() && max_letters.is_none_or(|m| p.chars().count() <= m) {
                    out.insert(p);
                }
            }
        }
    }
    out
}

/// Otzaria's typo tolerance by the typed word's length
/// (`MIN_TYPO_SUBSTITUTION_LETTERS` / `MIN_TYPO_EDIT_LETTERS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Typo {
    Off,
    /// 3 letters: one [`typo_substitutions`] substitution.
    Confusions,
    /// ≥4 letters: edit distance 1 (substitution, deletion, insertion,
    /// adjacent transposition; Otzaria's `FuzzyTermQuery(.., 1, true)`).
    Full,
}

/// Letters of a form, marks not counted (Otzaria `base_len`).
fn form_letters(form: &str) -> usize {
    form.chars()
        .filter(|&c| !crate::tokenizer::character_classifier::is_nikud(c) && !crate::tokenizer::character_classifier::is_taam(c))
        .count()
}

/// Byte index and char of the form's last letter, marks skipped.
fn last_letter(form: &str) -> Option<(usize, char)> {
    form.char_indices()
        .rev()
        .find(|&(_, c)| !crate::tokenizer::character_classifier::is_nikud(c) && !crate::tokenizer::character_classifier::is_taam(c))
}

/// The base form of a final letter (מלך → מלכ־ before a suffix).
fn base_form_of_final(c: char) -> Option<char> {
    match c {
        'ך' => Some('כ'),
        'ם' => Some('מ'),
        'ן' => Some('נ'),
        'ף' => Some('פ'),
        'ץ' => Some('צ'),
        _ => None,
    }
}

/// Otzaria `takes_verb_suffixes`: a 3–4 letter root, not an abbreviation,
/// not ending in ה or ת (whose past forms change shape).
fn takes_verb_suffixes(form: &str, letters: usize) -> bool {
    (3..=4).contains(&letters)
        && !form.contains(is_term_quote)
        && last_letter(form).is_some_and(|(_, c)| c != 'ה' && c != 'ת')
}

/// The tagged core forms of one root form: a port of Otzaria's
/// `affix_arms` root-length rule and `suffix_sides` (hebrew_query.rs).
/// Before a suffix a final letter takes its base form (מלך → מלכים, never
/// מלךים) and a final ה gives way to ת/ות (תורה → תורתו/תורות, never
/// תורהו); a root of fewer than 3 letters takes no grammatical affix
/// (אב ↛ אבות, מה ↛ מות, ית ↛ בית) unless it is an abbreviation (ר' → ר'ים).
fn tagged_forms(form: &str, options: &WalkOptions, window: bool, out: &mut Vec<(String, u8)>) {
    let letters = form_letters(form);
    let Some((at, last)) = last_letter(form) else {
        return;
    };
    let long_enough = form.contains(is_term_quote) || letters >= MIN_GRAM_ROOT_LETTERS;
    let prefixable = if long_enough { CORE_PREFIXABLE } else { 0 };
    let gram = options.grammar_suffixes && long_enough;
    let gram_tags = if gram {
        CORE_GRAM
            | if takes_verb_suffixes(form, letters) {
                CORE_VERB
            } else {
                0
            }
    } else {
        0
    };
    let window_tag = if window { CORE_WINDOW } else { 0 };
    if !window && !gram {
        out.push((form.to_string(), CORE_BARE | prefixable));
        return;
    }
    let head = &form[..at];
    let tail = &form[at + last.len_utf8()..];
    if let Some(base) = base_form_of_final(last) {
        out.push((form.to_string(), CORE_BARE | prefixable));
        out.push((format!("{head}{base}{tail}"), window_tag | gram_tags | prefixable));
        return;
    }
    if last == 'ה' && gram {
        out.push((form.to_string(), CORE_BARE | window_tag | prefixable));
        for stem in HE_STEMS {
            out.push((format!("{head}{stem}"), CORE_BARE | gram_tags | prefixable));
        }
        return;
    }
    out.push((form.to_string(), CORE_BARE | window_tag | gram_tags | prefixable));
}

/// Builds the core word-variant set from the enabled generators, in
/// Otzaria's order (`build_word_regex` → `word_to_pattern`): typo variants,
/// each with its Aramaic final-letter swap, each fanned into its כתיב
/// מלא/חסר variants.
fn core_variants(word: &str, options: &WalkOptions, edits: bool) -> BTreeSet<String> {
    // Strip from the query word whatever the walk will treat as transparent:
    // the self-loops then do the matching against the index.
    let word: String = word
        .chars()
        .filter(|&c| !(options.ignore_quotes && crate::tokenizer::character_classifier::is_term_quote(c)))
        .collect();
    // Vocalized matching (typed marks required): the variants come from the
    // letters; the typed form itself keeps its marks (Otzaria's
    // `vocalized_token_pattern`), every other variant changes letters and
    // matches with free marks (its `vocalized_free_pattern`).
    let stripped = crate::tokenizer::character_classifier::strip_term_marks(&word);
    if stripped.len() != word.len() {
        let stripped = stripped.into_owned();
        let mut set = core_variants(&stripped, options, false);
        set.remove(&stripped);
        set.insert(word);
        // 7.0.1 edits of the mark-free base, matched with free marks; no
        // Aramaic swap (`word_to_pattern_vocalized` has none)
        if edits && matches!(typo_plan(&stripped, options), TypoPlan::ListAndEdits(_)) {
            set.extend(typo_edit_roots(&stripped, false));
        }
        return set;
    }
    let mut set = BTreeSet::new();
    // Otzaria's order: the typo roots first, each through the other options.
    let plan = typo_plan(&word, options);
    match plan {
        TypoPlan::List(cap) | TypoPlan::ListAndEdits(cap) => {
            set.extend(word_variants::otzaria_typo_variations(&word, cap))
        }
        _ => {
            set.insert(word.clone());
        }
    }
    if options.aramaic_suffixes {
        set = word_variants::expand_set(&set, word_variants::aramaic_ending_variants);
    }
    if options.ktiv_male_haser && options.ktiv_rules == KtivRules::FtsLib {
        // FtsLib's ExpandGroup: the word, then KetivExpander.Expand(word).
        set = word_variants::expand_set(&set, |w| {
            let mut forms: BTreeSet<String> = crate::search::word_matching::spelling_variants::ftslib_ketiv_variants(
                w,
                crate::search::word_matching::spelling_variants::FTSLIB_KTIV_MAX_VARIANTS,
            )
            .into_iter()
            .collect();
            forms.insert(w.to_string());
            forms
        });
    } else if options.ktiv_male_haser {
        // Otzaria `spelling_limit`: a tighter cap through the grammatical arms.
        let limit = if options.grammar_prefixes || options.grammar_suffixes || options.aramaic_prefixes
        {
            word_variants::KTIV_GRAMMATICAL_VARIANTS_CAP
        } else {
            word_variants::KTIV_VARIANTS_CAP
        };
        set = word_variants::expand_set(&set, |w| {
            word_variants::ktiv_male_haser_variants_limited(w, limit)
                .into_iter()
                .collect()
        });
    }
    // 7.0.1 `typo_edit_branches`: the edits after the other forms, each its
    // own root through `word_to_pattern` without spelling (so no ktiv
    // variant), its affixes derived from the edited root itself
    if edits && matches!(plan, TypoPlan::ListAndEdits(_)) {
        set.extend(typo_edit_roots(&word, options.aramaic_suffixes));
    }
    set
}

/// The core forms of `word` without the ktiv option: the forms a ktiv
/// variant is counted from ([`ktiv_changes`]).
fn ktiv_bases(word: &str, options: &WalkOptions, edits: bool) -> BTreeSet<String> {
    core_variants(word, &WalkOptions { ktiv_male_haser: false, ..*options }, edits)
}

/// How many ktiv changes (a letter added or dropped; ktiv adds or drops
/// vav / yod / quotes) turn the nearest of `bases` into `form`: the
/// insert / delete distance |a| + |b| - 2 LCS, 0 for a base form itself.
fn ktiv_changes(bases: &BTreeSet<String>, form: &str) -> usize {
    if bases.contains(form) {
        return 0;
    }
    let f: Vec<char> = form.chars().collect();
    bases
        .iter()
        .map(|b| {
            let b: Vec<char> = b.chars().collect();
            let mut row = vec![0usize; f.len() + 1];
            for &cb in &b {
                let mut diag = 0;
                for j in 0..f.len() {
                    let up = row[j + 1];
                    row[j + 1] = if cb == f[j] { diag + 1 } else { up.max(row[j]) };
                    diag = up;
                }
            }
            b.len() + f.len() - 2 * row[f.len()]
        })
        .min()
        .unwrap_or(0)
}

/// The most ktiv changes any core form of `word` carries (0 without ktiv).
fn ktiv_max_changes(word: &str, options: &WalkOptions) -> usize {
    if !options.ktiv_male_haser {
        return 0;
    }
    let bases = ktiv_bases(word, options, true);
    core_variants(word, options, true).iter().map(|f| ktiv_changes(&bases, f)).max().unwrap_or(0)
}

/// Otzaria `typo_letters`: the letters a 7.0.1 typo edit substitutes or
/// inserts (`typo_substitute` / `TYPO_ANY_LETTER`).
fn typo_letters() -> impl Iterator<Item = char> {
    ('\u{05D0}'..='\u{05EA}').chain('\u{05F0}'..='\u{05F2}')
}

/// Otzaria 7.0.1 `generate_typo_edits` of `word` (4+ letters): each letter
/// substituted by any other Hebrew letter (any letter for a non-letter),
/// a Hebrew letter inserted at every position, each adjacent pair of
/// different characters swapped, each character deleted. With `aramaic`,
/// each edited root also takes its Aramaic ending swap (`word_to_pattern`
/// applies `aramaic_root_variants` to the root it gets).
fn typo_edit_roots(word: &str, aramaic: bool) -> BTreeSet<String> {
    let chars: Vec<char> = word.chars().collect();
    let n = chars.len();
    let mut out = BTreeSet::new();
    let edit = |at: usize, len: usize, with: &[char]| -> String {
        chars[..at]
            .iter()
            .chain(with)
            .chain(&chars[at + len..])
            .collect()
    };
    // the last character substituted and a letter inserted at the end are
    // wildcard-ended roots: [`typo_edit_wild_roots`]
    for i in 0..n.saturating_sub(1) {
        for l in typo_letters().filter(|&l| l != chars[i]) {
            out.insert(edit(i, 1, &[l]));
        }
    }
    for i in 0..n {
        for l in typo_letters() {
            out.insert(edit(i, 0, &[l]));
        }
    }
    for i in 0..n.saturating_sub(1) {
        if chars[i] != chars[i + 1] {
            out.insert(edit(i, 2, &[chars[i + 1], chars[i]]));
        }
    }
    for i in 0..n {
        let deleted = edit(i, 1, &[]);
        if !deleted.is_empty() {
            out.insert(deleted);
        }
    }
    if aramaic {
        out = word_variants::expand_set(&out, word_variants::aramaic_ending_variants);
    }
    out
}

/// The 7.0.1 edits whose last character is Otzaria's typo wildcard (the
/// last character substituted, `TYPO_OTHER_LETTER`, or a letter inserted at
/// the end, `TYPO_ANY_LETTER`), spelled out letter by letter. Otzaria's affix
/// rules read the root's last character, and a wildcard is no letter: no
/// final-letter base form, no final-he stems, verb suffixes allowed, no
/// Aramaic ending swap. [`tagged_wild_form`] tags them so.
fn typo_edit_wild_roots(word: &str) -> BTreeSet<String> {
    let chars: Vec<char> = word.chars().collect();
    let mut out = BTreeSet::new();
    if let Some((&last, head)) = chars.split_last() {
        for l in typo_letters().filter(|&l| l != last) {
            out.insert(head.iter().chain([&l]).collect());
        }
    }
    for l in typo_letters() {
        out.insert(chars.iter().chain([&l]).collect());
    }
    out
}

/// The word the 7.0.1 edits start from ([`core_variants`]' preparation:
/// quotes stripped under ignore-quotes, the mark-free base), when its
/// typo plan takes them.
fn typo_edit_word(word: &str, options: &WalkOptions) -> Option<String> {
    let word: String = word
        .chars()
        .filter(|&c| !(options.ignore_quotes && crate::tokenizer::character_classifier::is_term_quote(c)))
        .collect();
    let base = crate::tokenizer::character_classifier::strip_term_marks(&word).into_owned();
    matches!(typo_plan(&base, options), TypoPlan::ListAndEdits(_)).then_some(base)
}

/// [`tagged_forms`] for a root ending in Otzaria's typo wildcard: the
/// last character is no letter, so the root takes the plain arm (Otzaria
/// `suffix_sides` without a final-letter or final-he rule; verb suffixes
/// for a 3-4 letter root without quotes, as `takes_verb_suffixes` passes a
/// wildcard).
fn tagged_wild_form(form: &str, options: &WalkOptions, window: bool, out: &mut Vec<(String, u8)>) {
    let letters = form_letters(form);
    let quoted = form.contains(is_term_quote);
    let long_enough = quoted || letters >= MIN_GRAM_ROOT_LETTERS;
    let prefixable = if long_enough { CORE_PREFIXABLE } else { 0 };
    let gram = options.grammar_suffixes && long_enough;
    let gram_tags = if gram {
        CORE_GRAM
            | if (3..=4).contains(&letters) && !quoted {
                CORE_VERB
            } else {
                0
            }
    } else {
        0
    };
    let window_tag = if window { CORE_WINDOW } else { 0 };
    out.push((
        form.to_string(),
        CORE_BARE | window_tag | gram_tags | prefixable,
    ));
}

/// How the typo option expands this word.
enum TypoPlan {
    Off,
    /// Edit states in the walk's core phase.
    Automaton(Typo),
    /// Otzaria's sampled list (cap) as core forms of the walk's trie.
    List(usize),
    /// The sampled list plus the 7.0.1 edit roots ([`typo_edit_roots`]),
    /// all core forms (a 4+-letter word in a phrase or with other options).
    ListAndEdits(usize),
}

/// Otzaria `WordFlags::expands_beyond_typo`.
fn expands_beyond_typo(o: &WalkOptions) -> bool {
    o.advanced_prefixes
        || o.advanced_suffixes
        || o.grammar_prefixes
        || o.grammar_suffixes
        || o.ktiv_male_haser
        || o.part_of_word
        || o.aramaic_prefixes
        || o.aramaic_suffixes
}

fn typo_plan(word: &str, options: &WalkOptions) -> TypoPlan {
    if !options.spelling_errors {
        return TypoPlan::Off;
    }
    let letters = word_variants::typo_letter_count(word);
    match options.typo_mode {
        TypoMode::FullEdit1 => match letters {
            0..=2 => TypoPlan::Off,
            3 => TypoPlan::Automaton(Typo::Confusions),
            _ => TypoPlan::Automaton(Typo::Full),
        },
        TypoMode::Otzaria => {
            if letters < 3 {
                TypoPlan::Off
            } else if letters >= 4 && !options.phrase_word && !expands_beyond_typo(options) {
                TypoPlan::Automaton(Typo::Full)
            } else {
                // SINGLE_WORD_BUDGET / PHRASE_BUDGET `typo_variations`, then
                // (7.0.1 `typo_edit_branches`) the full edits from 4 letters.
                let cap = if options.phrase_word { 64 } else { 128 };
                if letters >= 4 {
                    TypoPlan::ListAndEdits(cap)
                } else {
                    TypoPlan::List(cap)
                }
            }
        }
    }
}

// ── Composite automaton ──────────────────────────────────────────────────

/// NFA configuration, packed: tag(3) | pending-kind(3) | value(32).
/// Tags: 0 = closed-prefix trie node, 1 = any-prefix letter count,
/// 2 = core trie node, 3 = closed-suffix trie node, 4 = any-suffix count.
/// Pending kinds: 0 = none; 1 = saw a Hebrew letter lead byte (0xD7) in an
/// any-letter phase; 2 = saw a possible mark lead 0xD6 (skipping a
/// nikud/ta'am); 3 = saw a possible 0xD7-encoded nikud (shin/sin dots,
/// qamatz qatan).
pub type Config = u64;

const TAG_PRE: u64 = 0;
const TAG_PRE_ANY: u64 = 1;
const TAG_CORE: u64 = 2;
const TAG_POST: u64 = 3;
const TAG_POST_ANY: u64 = 4;
/// Closed-suffix trie node of the grammatical + past-tense suffix set.
const TAG_POST_VERB: u64 = 5;

/// A core config reached through a grammatical prefix (bit 38): its form
/// must be tagged [`CORE_PREFIXABLE`] to end or take a suffix.
const PREFIXED: u64 = 1 << 38;

const PEND_NONE: u64 = 0;
const PEND_LETTER: u64 = 1;
/// Vocalized matching: read the lead byte (data bits) of a possible free
/// mark; its tail decides.
const PEND_MARK: u64 = 2;
/// Typo edit in the core: read the lead byte (kept in the data bits) of a
/// two-byte character.
const PEND_EDIT_LEAD: u64 = 4;
/// Typo transposition: the swapped-out character (data bits, as a
/// [`char_key`]) must come next, then the walk resumes at the value node.
const PEND_OWE: u64 = 5;
/// The same, its lead byte already read: the tail byte (data bits) is owed.
const PEND_OWE_TAIL: u64 = 6;

/// A core config that has used its one typo edit (bit 39).
const EDITED: u64 = 1 << 39;
/// Data bits of the typo pending kinds (bits 40..56).
const DATA_SHIFT: u32 = 40;
/// Vocalized matching with a typo edit (bit 56): a core config that passed
/// one of the typed form's required marks without reading it. Such a path
/// matches only once edited (Otzaria matches its typo variants with free
/// marks); unedited it is the typed form, whose marks are required.
const FREE: u64 = 1 << 56;
/// The bits a core config carries through every step.
const CORE_BITS: u64 = PREFIXED | EDITED | FREE;

#[inline]
fn data(c: Config) -> u16 {
    (c >> DATA_SHIFT) as u16
}
#[inline]
fn with_data(c: Config, d: u16) -> Config {
    c | ((d as u64) << DATA_SHIFT)
}

/// A one- or two-byte UTF-8 character as one number (lead << 8 | tail).
#[inline]
fn char_key(lead: u8, tail: Option<u8>) -> u16 {
    match tail {
        None => lead as u16,
        Some(tail) => ((lead as u16) << 8) | tail as u16,
    }
}
#[inline]
fn is_two_byte_lead(b: u8) -> bool {
    (0xC2..=0xDF).contains(&b)
}
#[inline]
fn is_continuation(b: u8) -> bool {
    (0x80..=0xBF).contains(&b)
}
fn key_char(key: u16) -> Option<char> {
    let bytes = if key < 0x80 {
        vec![key as u8]
    } else {
        vec![(key >> 8) as u8, key as u8]
    };
    std::str::from_utf8(&bytes).ok()?.chars().next()
}

#[inline]
fn pack(tag: u64, pending: u64, value: u32) -> Config {
    (tag << 35) | (pending << 32) | value as u64
}
#[inline]
fn tag(c: Config) -> u64 {
    (c >> 35) & 0b111
}
#[inline]
fn pending(c: Config) -> u64 {
    (c >> 32) & 0b111
}
#[inline]
fn value(c: Config) -> u32 {
    c as u32
}

/// Lead byte of a UTF-8 Hebrew letter (U+05D0..U+05EA = 0xD7 0x90..0xAA,
/// U+05F0..U+05F2 = 0xD7 0xB0..0xB2).
const HEBREW_LEAD: u8 = 0xD7;
/// Otzaria `AFFIX_LETTER`, the two-byte part (after [`HEBREW_LEAD`]): the
/// Hebrew letters U+05D0..U+05EA and the Yiddish ligatures U+05F0..U+05F2.
#[inline]
fn is_affix_tail(b: u8) -> bool {
    (0x90..=0xAA).contains(&b) || (0xB0..=0xB2).contains(&b)
}

/// The composite walk automaton. State = sorted set of NFA configs; empty =
/// dead.
#[derive(Debug)]
pub struct HebrewWalkAutomaton {
    core: SetAutomaton,
    prefixes: Option<SetAutomaton>,
    any_prefix_max: u32,
    suffixes: Option<SetAutomaton>,
    /// Grammatical suffixes plus the past-tense endings (verb-sized roots).
    verb_suffixes: Option<SetAutomaton>,
    any_suffix_max: u32,
    /// A grammatical prefix needs a core form tagged [`CORE_PREFIXABLE`].
    /// Off under Aramaic prefixes: Otzaria's Aramaic arm has no root floor.
    gate_prefixes: bool,
    /// שגיאות כתיב: the one edit the core may take.
    typo: Typo,
    /// No phase, edit or transparency besides the core trie: walk the trie
    /// alone ([`WalkState::Trie`]).
    trie_only: bool,
    transparent_quotes: bool,
    /// Vocalized matching: the word carries required marks (its typed form
    /// in the core trie keeps them) and every mark of the term the trie does
    /// not ask for is free (a zero-width self-loop, in every phase).
    free_marks: bool,
}

/// The marks of `word` a vocalized search requires: the typed nikud when
/// `match_nikud`, the typed te'amim when `match_teamim` (Otzaria's
/// `VocalizedFlags::requires`); every other mark is dropped (Otzaria drops a
/// typed mark of a disabled class and never requires a general combining
/// mark U+0300..U+036F). The word keeps its letters and quotes, its marks
/// in canonical order.
pub fn required_marks_form(word: &str, match_nikud: bool, match_teamim: bool) -> String {
    // the index keeps marks in canonical order; typed input may not be
    crate::tokenizer::character_classifier::canonical_marks(word)
        .chars()
        .filter(|&c| {
            !crate::tokenizer::character_classifier::is_term_mark(c)
                || (match_nikud && crate::tokenizer::character_classifier::is_nikud(c))
                || (match_teamim && crate::tokenizer::character_classifier::is_taam(c))
        })
        .collect()
}

impl HebrewWalkAutomaton {
    /// Builds the automaton for `word` under `options`. `word` must already be
    /// normalized the way the index normalizes (lowercase, canonical '"',
    /// marks in canonical order). Marks left in `word` are REQUIRED on their
    /// letters (vocalized matching; see [`required_marks_form`]) and every
    /// other mark of a term is free. A word without marks matches mark-free
    /// terms only: on an index that keeps marks, wrap it in
    /// [`MarkFree`](crate::search::word_matching::ignore_nikud::MarkFree) ([`HebrewWalkQuery`] does).
    pub fn new(word: &str, options: &WalkOptions) -> HebrewWalkAutomaton {
        Self::build(word, options, true)
    }

    /// [`Self::new`]; `edits` false leaves out the 7.0.1 edit roots (the
    /// overflow rank's middle tier).
    fn build(word: &str, options: &WalkOptions, edits: bool) -> HebrewWalkAutomaton {
        Self::build_ktiv_tier(word, options, edits, None)
    }

    /// [`Self::build`] keeping only the core forms at most `ktiv_max` ktiv
    /// changes away from a form without ktiv ([`ktiv_changes`]; None = all):
    /// the ktiv rank's tiers.
    fn build_ktiv_tier(
        word: &str,
        options: &WalkOptions,
        edits: bool,
        ktiv_max: Option<usize>,
    ) -> HebrewWalkAutomaton {
        let free_marks = word.chars().any(crate::tokenizer::character_classifier::is_term_mark);
        let letters = word.chars().filter(|&c| crate::tokenizer::character_classifier::starts_word(c)).count(); // letters and digits, marks not
        let short = letters <= SHORT_WORD_MAX_LETTERS;

        let grammar_prefixes = options.grammar_prefixes || options.aramaic_prefixes;

        // Advanced any-letter sides; both together ≡ part-of-word per spec.
        // Every limit is the caller's when set; the defaults are Otzaria's.
        let part_of_word_max = options
            .part_of_word_max_letters
            .unwrap_or(if letters >= 4 { 2 } else { 3 });
        let (mut any_pre, mut any_post) = (0u32, 0u32);
        if options.part_of_word || (options.advanced_prefixes && options.advanced_suffixes) {
            any_pre = part_of_word_max;
            any_post = part_of_word_max;
        } else {
            if options.advanced_prefixes {
                any_pre = options
                    .prefix_max_letters
                    .unwrap_or(if short { 5 } else { 3 });
            }
            if options.advanced_suffixes {
                any_post = options
                    .suffix_max_letters
                    .unwrap_or(if short { 7 } else { 5 });
            }
        }
        let grammar_prefix_max = options.grammar_prefix_max_letters.map(|m| m as usize);
        let typo = match typo_plan(word, options) {
            TypoPlan::Automaton(t) => t,
            TypoPlan::Off | TypoPlan::List(_) | TypoPlan::ListAndEdits(_) => Typo::Off,
        };

        // Otzaria's lead is the union of the prefix window and the
        // grammatical prefix group (`affix_arms`), so both may run.
        let prefixes = if grammar_prefixes {
            Some(SetAutomaton::from_strings(
                &closed_prefixes(options.aramaic_prefixes, grammar_prefix_max),
            ))
        } else {
            None
        };
        // Otzaria composes the suffix window with the grammatical suffixes
        // (`affix_arms`: the trail is the union of the selected options).
        let (suffixes, verb_suffixes) = if options.grammar_suffixes {
            (
                Some(SetAutomaton::from_strings(GRAM_SUFFIXES)),
                Some(SetAutomaton::from_strings(GRAM_SUFFIXES.iter().chain(&VERB_SUFFIXES))),
            )
        } else {
            (None, None)
        };
        let mut tagged = Vec::new();
        let bases = ktiv_max.map(|_| ktiv_bases(word, options, edits));
        for form in core_variants(word, options, edits) {
            if let (Some(max), Some(bases)) = (ktiv_max, &bases) {
                if ktiv_changes(bases, &form) > max {
                    continue;
                }
            }
            tagged_forms(&form, options, any_post > 0, &mut tagged);
        }
        if let Some(base) = typo_edit_word(word, options).filter(|_| edits) {
            for form in typo_edit_wild_roots(&base) {
                tagged_wild_form(&form, options, any_post > 0, &mut tagged);
            }
        }

        let prefixes_none = prefixes.is_none();
        HebrewWalkAutomaton {
            core: SetAutomaton::from_tagged(tagged),
            prefixes,
            any_prefix_max: any_pre,
            suffixes,
            verb_suffixes,
            any_suffix_max: any_post,
            gate_prefixes: !options.aramaic_prefixes,
            typo,
            trie_only: prefixes_none
                && any_pre == 0
                && !options.grammar_suffixes
                && any_post == 0
                && typo == Typo::Off
                && !free_marks
                && !options.ignore_quotes,
            transparent_quotes: options.ignore_quotes,
            free_marks,
        }
    }

    /// ε-closure: phase-boundary spawns.
    fn close_into(&self, config: Config, set: &mut Vec<Config>) {
        if set.contains(&config) {
            return;
        }
        set.push(config);
        if pending(config) != PEND_NONE {
            return;
        }
        match tag(config) {
            TAG_PRE => {
                if let Some(prefixes) = &self.prefixes {
                    if prefixes.node_is_match(value(config)) {
                        let gate = if self.gate_prefixes { PREFIXED } else { 0 };
                        self.close_into(
                            pack(TAG_CORE, PEND_NONE, SetAutomaton::ROOT) | gate,
                            set,
                        );
                    }
                }
            }
            TAG_PRE_ANY => {
                self.close_into(pack(TAG_CORE, PEND_NONE, SetAutomaton::ROOT), set);
            }
            TAG_CORE => {
                // Typo deletion: skip one character of the core form.
                if self.typo == Typo::Full && config & EDITED == 0 {
                    let gate = config & PREFIXED;
                    self.for_each_child_char(value(config), |_, target| {
                        self.close_into(pack(TAG_CORE, PEND_NONE, target) | gate | EDITED, set);
                    });
                }
                // Vocalized matching with typos: a required mark of the
                // typed form may be passed unread (FREE), for an edited path
                // (letters changed: its marks are free).
                if self.free_marks && self.typo != Typo::Off {
                    let bits = config & CORE_BITS;
                    self.for_each_child_mark(value(config), |target| {
                        self.close_into(pack(TAG_CORE, PEND_NONE, target) | bits | FREE, set);
                    });
                }
                if config & FREE != 0 && config & EDITED == 0 {
                    // unedited and missing a required mark: no suffix may follow
                    return;
                }
                let flags = self.core_flags(config);
                if flags & CORE_GRAM != 0 {
                    if flags & CORE_VERB != 0 && self.verb_suffixes.is_some() {
                        self.close_into(pack(TAG_POST_VERB, PEND_NONE, SetAutomaton::ROOT), set);
                    } else if self.suffixes.is_some() {
                        self.close_into(pack(TAG_POST, PEND_NONE, SetAutomaton::ROOT), set);
                    }
                }
                if flags & CORE_WINDOW != 0 && self.any_suffix_max > 0 {
                    self.close_into(pack(TAG_POST_ANY, PEND_NONE, 0), set);
                }
            }
            _ => {}
        }
    }

    fn start_configs(&self) -> Vec<Config> {
        let mut set = Vec::new();
        if self.prefixes.is_some() {
            self.close_into(pack(TAG_PRE, PEND_NONE, SetAutomaton::ROOT), &mut set);
        }
        if self.any_prefix_max > 0 {
            self.close_into(pack(TAG_PRE_ANY, PEND_NONE, 0), &mut set);
        }
        self.close_into(pack(TAG_CORE, PEND_NONE, SetAutomaton::ROOT), &mut set);
        set.sort_unstable();
        set
    }

    /// Successors of one config on `byte`, with closure, into `out`.
    /// The tags of the core form ending at a core config (0: none ends
    /// here, or it was reached through a grammatical prefix it cannot take).
    fn core_flags(&self, config: Config) -> u8 {
        let flags = self.core.node_flags(value(config));
        if config & PREFIXED != 0 && flags & CORE_PREFIXABLE == 0 {
            0
        } else {
            flags
        }
    }

    /// Calls `f(char_key, node)` for every one- or two-byte character the
    /// core trie spells from `node`.
    fn for_each_child_char(&self, node: u32, mut f: impl FnMut(u16, u32)) {
        for &(b, t) in self.core.edges(node) {
            if b < 0x80 {
                f(char_key(b, None), t);
            } else if is_two_byte_lead(b) {
                for &(b2, t2) in self.core.edges(t) {
                    // a typed (required) mark is not a character to edit
                    if !crate::search::word_matching::ignore_nikud::is_mark_char(b, b2) {
                        f(char_key(b, Some(b2)), t2);
                    }
                }
            }
        }
    }

    /// Calls `f(node)` for every mark the core trie spells from `node`.
    fn for_each_child_mark(&self, node: u32, mut f: impl FnMut(u32)) {
        for &(b, t) in self.core.edges(node) {
            if crate::search::word_matching::ignore_nikud::is_mark_lead(b) {
                for &(b2, t2) in self.core.edges(t) {
                    if crate::search::word_matching::ignore_nikud::is_mark_char(b, b2) {
                        f(t2);
                    }
                }
            }
        }
    }

    /// The typo edits once the term has shown a whole character `read` at
    /// the unedited core config `config`: insertion (the character is extra),
    /// substitution (it replaces one of the form's), transposition (it is
    /// the form's next-but-one, swapped with the next).
    fn typo_after_char(&self, config: Config, read: u16, out: &mut Vec<Config>) {
        let node = value(config);
        let gate = config & PREFIXED;
        match self.typo {
            Typo::Off => {}
            Typo::Confusions => {
                let Some(r) = key_char(read) else { return };
                self.for_each_child_char(node, |k, target| {
                    if key_char(k).is_some_and(|k| word_variants::typo_substitutions(k).contains(&r)) {
                        self.close_into(pack(TAG_CORE, PEND_NONE, target) | gate | EDITED, out);
                    }
                });
            }
            Typo::Full => {
                self.close_into(pack(TAG_CORE, PEND_NONE, node) | gate | EDITED, out);
                self.for_each_child_char(node, |k, target| {
                    if k == read {
                        return;
                    }
                    self.close_into(pack(TAG_CORE, PEND_NONE, target) | gate | EDITED, out);
                    let mut after = None;
                    self.for_each_child_char(target, |k2, t2| {
                        if k2 == read {
                            after = Some(t2);
                        }
                    });
                    if let Some(t2) = after {
                        let owe = with_data(pack(TAG_CORE, PEND_OWE, t2) | gate | EDITED, k);
                        if !out.contains(&owe) {
                            out.push(owe);
                        }
                    }
                });
            }
        }
    }

    fn step_config(&self, config: Config, byte: u8, out: &mut Vec<Config>) {
        let t = tag(config);
        // The prefix gate, the used typo edit and a passed required mark
        // travel with the core configs.
        let gate = config & CORE_BITS;
        match pending(config) {
            PEND_EDIT_LEAD => {
                // a free mark is never a typo edit (Otzaria counts letters)
                if is_continuation(byte) && !(self.free_marks && crate::search::word_matching::ignore_nikud::is_mark_char(data(config) as u8, byte)) {
                    let base = pack(TAG_CORE, PEND_NONE, value(config)) | gate;
                    self.typo_after_char(base, char_key(data(config) as u8, Some(byte)), out);
                }
                return;
            }
            PEND_OWE => {
                let owed = data(config);
                let resume = pack(TAG_CORE, PEND_NONE, value(config)) | gate | EDITED;
                if owed < 0x80 {
                    if byte as u16 == owed {
                        self.close_into(resume, out);
                    }
                } else if byte as u16 == owed >> 8 {
                    let next = with_data(
                        pack(TAG_CORE, PEND_OWE_TAIL, value(config)) | gate | EDITED,
                        owed & 0xFF,
                    );
                    if !out.contains(&next) {
                        out.push(next);
                    }
                }
                return;
            }
            PEND_OWE_TAIL => {
                if byte as u16 == data(config) {
                    self.close_into(pack(TAG_CORE, PEND_NONE, value(config)) | gate | EDITED, out);
                }
                return;
            }
            // Resolving a possible free mark: <lead> <tail>.
            PEND_MARK => {
                if crate::search::word_matching::ignore_nikud::is_mark_char(data(config) as u8, byte) {
                    // Mark skipped; back to where we were.
                    self.close_into(pack(t, PEND_NONE, value(config)) | gate, out);
                }
                return;
            }
            // Second byte of a Hebrew letter in an any-letter phase.
            PEND_LETTER => {
                if is_affix_tail(byte) {
                    self.close_into(pack(t, PEND_NONE, value(config) + 1), out);
                }
                return;
            }
            _ => {}
        }

        // Free marks apply in every phase once a letter was read: a mark may begin here (the core
        // trie may also read it: a typed, required mark). A free mark
        // follows a letter: never where no letter has been read yet (the
        // start of a phase that begins the term, the window before the root
        // before its first letter, the core root). Otzaria's vocalized
        // window is `[0-9]*(?:letter marks*)*`, so a mark never sits before,
        // between or right after the glued footnote digits. A letter that
        // was read (a prefix, a window letter) keeps its marks through its
        // own phase, which then closes into the core again.
        let no_letter_yet = match t {
            TAG_PRE_ANY => value(config) == 0,
            TAG_PRE => value(config) == SetAutomaton::ROOT,
            TAG_CORE => value(config) == SetAutomaton::ROOT && config & EDITED == 0,
            _ => false,
        };
        if self.free_marks && !no_letter_yet && crate::search::word_matching::ignore_nikud::is_mark_lead(byte) {
            let pend = with_data(pack(t, PEND_MARK, value(config)) | gate, byte as u16);
            if !out.contains(&pend) {
                out.push(pend);
            }
        }

        match t {
            TAG_PRE => {
                if let Some(prefixes) = &self.prefixes {
                    if let Some(next) = prefixes.step(value(config), byte) {
                        self.close_into(pack(TAG_PRE, PEND_NONE, next), out);
                    }
                }
            }
            TAG_PRE_ANY | TAG_POST_ANY => {
                let (count, max) = (
                    value(config),
                    if t == TAG_PRE_ANY {
                        self.any_prefix_max
                    } else {
                        self.any_suffix_max
                    },
                );
                if count < max {
                    // Otzaria `AFFIX_LETTER`, single-byte part: a geresh / gershayim in
                    // the index form; an any-letter window adds only these and Hebrew letters
                    if crate::tokenizer::character_classifier::is_term_quote_byte(byte) {
                        self.close_into(pack(t, PEND_NONE, count + 1), out);
                    } else if byte == HEBREW_LEAD {
                        self.close_into(pack(t, PEND_LETTER, count), out);
                    }
                }
                // Otzaria `NOTE_DIGITS` (`[0-9]*` before the window's
                // letters): a footnote number glued to the word, only in the
                // window before the root, free of the letter budget.
                if t == TAG_PRE_ANY && count == 0 && byte.is_ascii_digit() {
                    self.close_into(pack(t, PEND_NONE, 0), out);
                }
            }
            TAG_CORE => {
                let edited = config & EDITED;
                if let Some(next) = self.core.step(value(config), byte) {
                    self.close_into(pack(TAG_CORE, PEND_NONE, next) | gate | edited, out);
                }
                // The typo edits, as walk states: one per core path.
                if self.typo != Typo::Off && edited == 0 {
                    if byte < 0x80 {
                        self.typo_after_char(config, char_key(byte, None), out);
                    } else if is_two_byte_lead(byte) {
                        let lead = with_data(
                            pack(TAG_CORE, PEND_EDIT_LEAD, value(config)) | gate,
                            byte as u16,
                        );
                        if !out.contains(&lead) {
                            out.push(lead);
                        }
                    }
                }
                if self.transparent_quotes && crate::tokenizer::character_classifier::is_term_quote_byte(byte) {
                    self.close_into(config, out);
                }
            }
            TAG_POST | TAG_POST_VERB => {
                let suffixes = if t == TAG_POST {
                    &self.suffixes
                } else {
                    &self.verb_suffixes
                };
                if let Some(suffixes) = suffixes {
                    if let Some(next) = suffixes.step(value(config), byte) {
                        self.close_into(pack(t, PEND_NONE, next), out);
                    }
                }
            }
            _ => {}
        }
    }

    fn config_is_match(&self, config: Config) -> bool {
        if pending(config) != PEND_NONE {
            return false;
        }
        match tag(config) {
            // Zero suffix: the word may simply end here (unless it passed a
            // required mark unread without an edit).
            TAG_CORE => {
                self.core_flags(config) & CORE_BARE != 0 && (config & FREE == 0 || config & EDITED != 0)
            }
            TAG_POST => self
                .suffixes
                .as_ref()
                .is_some_and(|s| s.node_is_match(value(config))),
            TAG_POST_VERB => self
                .verb_suffixes
                .as_ref()
                .is_some_and(|s| s.node_is_match(value(config))),
            TAG_POST_ANY => value(config) >= 1,
            _ => false,
        }
    }

}

/// A walk state. A query whose options only add core forms (none, ktiv,
/// Aramaic endings, Otzaria's typo list) walks the core trie alone, as a
/// plain term set: no option checks and no config sets per byte. Every
/// other query walks the composite NFA.
#[derive(Clone, Debug)]
pub enum WalkState {
    /// Core trie node; None = dead.
    Trie(Option<u32>),
    /// Sorted NFA config set; empty = dead.
    Nfa(Vec<Config>),
}

impl Automaton for HebrewWalkAutomaton {
    type State = WalkState;

    fn start(&self) -> WalkState {
        if self.trie_only {
            WalkState::Trie(Some(SetAutomaton::ROOT))
        } else {
            WalkState::Nfa(self.start_configs())
        }
    }

    fn is_match(&self, state: &WalkState) -> bool {
        match state {
            WalkState::Trie(node) => node.is_some_and(|n| self.core.node_flags(n) & CORE_BARE != 0),
            WalkState::Nfa(configs) => configs.iter().any(|&c| self.config_is_match(c)),
        }
    }

    fn accept(&self, state: &WalkState, byte: u8) -> WalkState {
        match state {
            WalkState::Trie(node) => WalkState::Trie(node.and_then(|n| self.core.step(n, byte))),
            WalkState::Nfa(configs) => {
                let mut out = Vec::with_capacity(configs.len());
                for &config in configs {
                    self.step_config(config, byte, &mut out);
                }
                out.sort_unstable();
                out.dedup();
                WalkState::Nfa(out)
            }
        }
    }

    fn can_match(&self, state: &WalkState) -> bool {
        match state {
            WalkState::Trie(node) => node.is_some(),
            WalkState::Nfa(configs) => !configs.is_empty(),
        }
    }

    fn will_always_match(&self, _state: &WalkState) -> bool {
        false
    }
}

/// FtsLib's cap on how many index terms one query word may expand to
/// (`HebrewWildcardExpander.DefaultMaxExpandedTerms`,
/// `FuzzyExpander.DefaultMaxExpandedTerms`).
pub const DEFAULT_MAX_EXPANDED_TERMS: usize = 2000;

/// Tantivy query running the Otzaria walk for one word.
#[derive(Debug, Clone)]
pub struct HebrewWalkQuery {
    field: Field,
    word: String,
    options: WalkOptions,
    matched_terms_sink: Option<MatchedTermsSink>,
    max_expansions: usize,
}

impl HebrewWalkQuery {
    /// `word`: normalized base word. `options`: the enabled walk options.
    /// The expansion is capped at [`DEFAULT_MAX_EXPANDED_TERMS`] (shortest
    /// forms first, then most frequent), as in FtsLib.
    pub fn new(field: Field, word: impl Into<String>, options: WalkOptions) -> HebrewWalkQuery {
        HebrewWalkQuery {
            field,
            word: word.into(),
            options,
            matched_terms_sink: None,
            max_expansions: DEFAULT_MAX_EXPANDED_TERMS,
        }
    }

    /// Collects the indexed forms this walk matches into `sink` during the
    /// search.
    pub fn set_matched_terms_sink(&mut self, sink: MatchedTermsSink) {
        self.matched_terms_sink = Some(sink);
    }

    /// Overrides the expansion cap (one cap across all segments; 0 = uncapped).
    pub fn set_max_expansions(&mut self, cap: usize) {
        self.max_expansions = cap;
    }

    /// The word's automaton, and whether it must read marks as zero width
    /// ([`MarkFree`](crate::search::word_matching::ignore_nikud::MarkFree)): on an index that keeps marks,
    /// a word with no required mark (see [`required_marks_form`]) matches
    /// every vocalization, exactly what the mark-stripped index matches; a
    /// word with required marks walks them itself (vocalized matching).
    fn automaton(&self) -> (QuoteFree<HebrewWalkAutomaton>, bool) {
        let o = &self.options;
        let typed = required_marks_form(&self.word, o.match_nikud, o.match_teamim);
        let required = typed.chars().any(crate::tokenizer::character_classifier::is_term_mark);
        let automaton = QuoteFree::new(HebrewWalkAutomaton::new(&typed, o), !o.exact_quotes);
        (automaton, o.marked_terms && !required)
    }

    fn plan<'s>(&'s self, mark_free: bool, segments: Option<&'s [tantivy::SegmentReader]>) -> crate::search::word_matching::ignore_nikud::WeightPlan<'s> {
        crate::search::word_matching::ignore_nikud::WeightPlan {
            field: self.field,
            sink: self.matched_terms_sink.as_ref(),
            cap: Some(self.max_expansions),
            segments,
            pinned: crate::search::word_matching::ignore_nikud::exact_forms(&self.word),
            marked_terms: self.options.marked_terms,
            mark_free,
            rank: self.overflow_rank(mark_free),
        }
    }

    /// Otzaria 7.0.1 (`collect_in_branch_order`): when a typo word's
    /// expansion overflows the cap, the forms the other options match
    /// without a typo come first (rank 0), then the sampled typo list (1),
    /// then the single-letter edits (2); within a rank the cap's own order.
    /// None for any other word (shortest first only).
    ///
    /// A ktiv word (appendix G): the forms with the typed spelling first
    /// (rank 0), then by the fewest ktiv changes (rank k = the form needs k
    /// added or dropped letters, [`ktiv_changes`]); within a rank the cap's
    /// own order (shortest, then doc count). The tiers' automata are built
    /// on the first ranked term only (the rank runs only when the cap
    /// overflows).
    fn overflow_rank(&self, mark_free: bool) -> Option<tantivy::query::ExpansionRank> {
        let o = &self.options;
        let typed = required_marks_form(&self.word, o.match_nikud, o.match_teamim);
        let plain = crate::tokenizer::character_classifier::strip_term_marks(&typed);
        if !matches!(typo_plan(&plain, o), TypoPlan::ListAndEdits(_)) {
            return self.ktiv_rank(mark_free);
        }
        let quote_free = !o.exact_quotes;
        let exact = QuoteFree::new(
            HebrewWalkAutomaton::new(
                &typed,
                &WalkOptions {
                    spelling_errors: false,
                    ..*o
                },
            ),
            quote_free,
        );
        let list = QuoteFree::new(HebrewWalkAutomaton::build(&typed, o, false), quote_free);
        type Accepts = Box<dyn Fn(&[u8]) -> bool + Send + Sync>;
        let (exact, list): (Accepts, Accepts) = if mark_free {
            let (e, l) = (
                crate::search::word_matching::ignore_nikud::MarkFree::new(exact),
                crate::search::word_matching::ignore_nikud::MarkFree::new(list),
            );
            (Box::new(move |t| run(&e, t)), Box::new(move |t| run(&l, t)))
        } else {
            (
                Box::new(move |t| run(&exact, t)),
                Box::new(move |t| run(&list, t)),
            )
        };
        Some(Arc::new(move |key: &[u8]| {
            if exact(key) {
                0
            } else if list(key) {
                1
            } else {
                2
            }
        }))
    }

    /// The ktiv rank of [`Self::overflow_rank`]; None without ktiv changes.
    fn ktiv_rank(&self, mark_free: bool) -> Option<tantivy::query::ExpansionRank> {
        let o = self.options;
        let typed = required_marks_form(&self.word, o.match_nikud, o.match_teamim);
        let max = ktiv_max_changes(&typed, &o);
        if max == 0 {
            return None;
        }
        type Accepts = Box<dyn Fn(&[u8]) -> bool + Send + Sync>;
        let tiers: std::sync::OnceLock<Vec<Accepts>> = std::sync::OnceLock::new();
        let quote_free = !o.exact_quotes;
        Some(Arc::new(move |key: &[u8]| {
            let tiers = tiers.get_or_init(|| {
                (0..max)
                    .map(|k| {
                        let a = QuoteFree::new(
                            HebrewWalkAutomaton::build_ktiv_tier(&typed, &o, true, Some(k)),
                            quote_free,
                        );
                        if mark_free {
                            let a = crate::search::word_matching::ignore_nikud::MarkFree::new(a);
                            Box::new(move |t: &[u8]| run(&a, t)) as Accepts
                        } else {
                            Box::new(move |t: &[u8]| run(&a, t)) as Accepts
                        }
                    })
                    .collect()
            });
            tiers.iter().position(|accepts| accepts(key)).unwrap_or(max) as u32
        }))
    }

    /// The cap's rank of this walk ([`Self::overflow_rank`], None = shortest
    /// first), for the FM sidecar's expansion, which must cut in the walk's
    /// order.
    pub fn expansion_rank(&self) -> Option<tantivy::query::ExpansionRank> {
        self.overflow_rank(self.automaton().1)
    }

    /// The core forms every term this walk matches is built around, for an
    /// index that finds candidate terms by substring (the FM sidecar):
    /// every accepted term holds one of these forms, its last letter
    /// (the trie's tagged forms: a final letter's base form, a final ה's
    /// stems, the Aramaic ending swap, the ktiv variants), contiguous once
    /// quotes and marks are dropped. Some only
    /// for the open-letter options (advanced prefixes / suffixes, part of
    /// word), whose walk visits wide dictionary branches; None for a typo
    /// word (its edit states are no core form) and for every other option
    /// set (the walk is cheap there).
    pub fn substring_cores(&self) -> Option<Vec<String>> {
        let o = &self.options;
        if o.spelling_errors || !(o.part_of_word || o.advanced_prefixes || o.advanced_suffixes) {
            return None;
        }
        let typed = required_marks_form(&self.word, o.match_nikud, o.match_teamim);
        // window = true: a superset of the trie's forms whatever the sides
        let mut tagged = Vec::new();
        for form in core_variants(&typed, o, false) {
            tagged_forms(&form, o, true, &mut tagged);
        }
        let mut forms: Vec<String> = tagged.into_iter().map(|(f, _)| f).collect();
        forms.sort_unstable();
        forms.dedup();
        Some(forms)
    }

    /// [`Self::accepts`] with the automaton built once, for checking many
    /// terms (candidates found by substring).
    pub fn acceptor(&self) -> Box<dyn Fn(&[u8]) -> bool> {
        let (automaton, mark_free) = self.automaton();
        if mark_free {
            let automaton = crate::search::word_matching::ignore_nikud::MarkFree::new(automaton);
            Box::new(move |term| run(&automaton, term))
        } else {
            Box::new(move |term| run(&automaton, term))
        }
    }

    /// Whether the walk matches the dictionary term `term` (tests, checks).
    pub fn accepts(&self, term: &[u8]) -> bool {
        let (automaton, mark_free) = self.automaton();
        if mark_free {
            run(&crate::search::word_matching::ignore_nikud::MarkFree::new(automaton), term)
        } else {
            run(&automaton, term)
        }
    }

    /// This walk as a slot of a [`SpanQuery`](tantivy::query::SpanQuery):
    /// "any word this walk matches", with positions. The sink, if set, still
    /// collects the matched forms. The expansion cap is one cap across all
    /// segments.
    pub fn span_slot(&self, searcher: &tantivy::Searcher) -> tantivy::Result<Arc<dyn SpanTermSource>> {
        let (automaton, mark_free) = self.automaton();
        Ok(self.plan(mark_free, Some(searcher.segment_readers())).span(automaton))
    }
}

/// Runs `automaton` over `term`.
pub(crate) fn run<A: Automaton>(automaton: &A, term: &[u8]) -> bool {
    let mut state = automaton.start();
    for &b in term {
        if !automaton.can_match(&state) {
            return false;
        }
        state = automaton.accept(&state, b);
    }
    automaton.is_match(&state)
}

impl Query for HebrewWalkQuery {
    fn weight(&self, enable_scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let (automaton, mark_free) = self.automaton();
        Ok(self.plan(mark_free, enable_scoring.searcher().map(|s| s.segment_readers())).boxed(automaton))
    }
}
