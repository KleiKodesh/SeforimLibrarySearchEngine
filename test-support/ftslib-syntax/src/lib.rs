//! Test support only (appendix H): FtsLib's query syntax parsed into the
//! engine's words + flags ([`WordSpec`]). The library takes words + flags and
//! never parses syntax; each app parses its own. This crate lets the engine's
//! tests (FtsLib parity sets) keep writing queries in FtsLib's syntax. The
//! syntax tokenizer lives here ([`query`]); the library only gives the text
//! normalisation of one word ([`hebrew_fts::word_terms`]).
//!
//! Syntax:
//! - words cut on space / tab / CR / LF and `|`, after the paired readings are
//!   reduced (the host's text helper);
//! - `a | b`: b is an alternative of a (one slot);
//! - `*` / `?` in a word: `wildcard` (FtsLib's wildcard; with
//!   [`StarMode::Flags`] a lone leading / trailing / both `*` maps to
//!   `advanced_prefixes` / `advanced_suffixes` / `part_of_word`);
//! - `word~N` (N 1..9, clamped to 2; `~` alone = 1): `fuzzy_distance`;
//! - `%word` / `word%`: `ftslib_grammar`;
//! - `"a b"`: `phrase` id per quoted phrase (Otzaria's quote rule);
//! - `-word`: `exclude`;
//! - `a >N b`: `gap_to_next` N on a (errors at the start / end, after another
//!   `>N`, on a negative word, or without a number);
//! - `/re/` (the whole query wrapped): one `regex` word per part; a pattern
//!   crossing spaces is a line regex ([`Parsed::line_regex`]); both carry the bare
//!   pattern (the slashes are this syntax's, never the engine's); an invalid one
//!   is plain text.

pub mod query;

use hebrew_fts::{QueryTerm, UserRegexError};
pub use query::{quoted_phrases, tokenize_query, QueryToken, MAX_FUZZY_DISTANCE};
use seforim_engine::{FtsLibGrammar, SearchOptions, WordForm, WordOptions, WordSpec};

/// The word type, named for the engine's unit tests (they link another copy
/// of the engine and take the words over as JSON).
pub type WordSpecOf = WordSpec;

/// How `*` at a word's edges is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StarMode {
    /// FtsLib's wildcard, as FtsLib (parity).
    Wildcard,
    /// The app decision of appendix H: `*word` / `word*` / `*word*` are the
    /// walk flags; `?` and an inner `*` stay a `wildcard`.
    Flags,
}

/// A parsed query: its words, or a line regex.
#[derive(Debug, Clone, Default)]
pub struct Parsed {
    pub terms: Vec<WordSpec>,
    pub line_regex: Option<String>,
}

/// The words of `q` (FtsLib's syntax, stars as FtsLib's wildcard). Panics on
/// a syntax error (`>N` misplaced): test support.
pub fn terms(q: &str) -> Vec<WordSpec> {
    parse(q, StarMode::Wildcard).expect("FtsLib syntax").terms
}

/// [`terms`] with edge stars as walk flags.
pub fn terms_with_flags(q: &str) -> Vec<WordSpec> {
    parse(q, StarMode::Flags).expect("FtsLib syntax").terms
}

/// A search on the words of `q` (FtsLib's syntax, stars as FtsLib's
/// wildcard; a wrapped `/re/` gives regex words or a line regex): set the
/// other options with `SearchOptions { .., ..opts(q) }`.
pub fn opts(q: &str) -> SearchOptions {
    let p = parse(q, StarMode::Wildcard).expect("FtsLib syntax");
    SearchOptions { terms: p.terms, line_regex: p.line_regex, ..Default::default() }
}

/// [`opts`] reading a wrapped `/re/` as plain text.
pub fn opts_plain(q: &str) -> SearchOptions {
    let p = parse_with(q, StarMode::Wildcard, false).expect("FtsLib syntax");
    SearchOptions { terms: p.terms, ..Default::default() }
}

/// The words of `q` as negative words (`exclude`), for a search's `terms`
/// (`exclude` set on each).
pub fn negative(q: &str) -> Vec<WordSpec> {
    let mut t = parse_with(q, StarMode::Wildcard, false).expect("FtsLib syntax").terms;
    for w in &mut t {
        w.options.exclude = Some(true);
        w.options.phrase = None;
    }
    t
}

/// [`opts_plain`] on `q` plus the words of `neg` as negative words.
pub fn opts_neg(q: &str, neg: &str) -> SearchOptions {
    let mut o = opts_plain(q);
    o.terms.extend(negative(neg));
    o
}

/// Sets on `word` the fields `over` sets (a Some, a non-empty list): the
/// flag form of a per-word override by index, kept on top of the flags the
/// syntax gave (`word~1` stays fuzzy under an override of its alternatives).
pub fn set_word(word: &mut WordSpec, over: &WordOptions) {
    let mut base = serde_json::to_value(&word.options).unwrap();
    let serde_json::Value::Object(over) = serde_json::to_value(over).unwrap() else { unreachable!() };
    for (k, v) in over {
        let unset = v.is_null() || v.as_array().is_some_and(|a| a.is_empty());
        if !unset {
            base[k] = v;
        }
    }
    word.options = serde_json::from_value(base).unwrap();
}

/// The pattern of a wrapped user regex query `/.../` (Otzaria's
/// `UserRegexQuery._isWrapped`: trimmed, longer than 2 UTF-16 chars, starts
/// and ends with `/`, no slash next to a space inside, so `/a/ /b/` is two
/// words), None otherwise. The slashes are this syntax's: the engine takes
/// the bare pattern.
pub fn user_regex_pattern(query: &str) -> Option<&str> {
    let q = query.trim();
    if q.encode_utf16().count() <= 2 || !q.starts_with('/') || !q.ends_with('/') {
        return None;
    }
    let inner = &q[1..q.len() - 1];
    let chars: Vec<char> = inner.chars().collect();
    let slash_by_space =
        chars.windows(2).any(|w| (w[0].is_whitespace() && w[1] == '/') || (w[0] == '/' && w[1].is_whitespace()));
    (!slash_by_space).then_some(inner)
}

#[cfg(test)]
mod user_regex_pattern_tests {
    use super::user_regex_pattern;

    #[test]
    fn detection() {
        assert_eq!(user_regex_pattern("/ab+/"), Some("ab+"));
        assert_eq!(user_regex_pattern("  /a b/ "), Some("a b"));
        // only slashes INSIDE the outer pair count (Otzaria): edge spaces are fine
        assert_eq!(user_regex_pattern("/ ab/"), Some(" ab"));
        assert_eq!(user_regex_pattern("/ab /"), Some("ab "));
        assert_eq!(user_regex_pattern("/a/ /b/"), None);
        assert_eq!(user_regex_pattern("//"), None);
        assert_eq!(user_regex_pattern(""), None);
        assert_eq!(user_regex_pattern("ab"), None);
    }
}

/// Parses `q`.
pub fn parse(q: &str, stars: StarMode) -> Result<Parsed, String> {
    parse_with(q, stars, true)
}

/// Parses `q`; `regex` off reads a wrapped `/re/` as plain text.
pub fn parse_with(q: &str, stars: StarMode, regex: bool) -> Result<Parsed, String> {
    let q = hebrew_fts::word_rule::keep_second_of_paired_readings(q).into_owned();
    if let Some(inner) = regex.then(|| user_regex_pattern(&q)).flatten() {
        // the slashes are this syntax's: the engine gets the bare pattern
        match hebrew_fts::user_regex::parse(inner) {
            Ok(_) => {
                // one regex word per whitespace part of the pattern
                let terms = inner
                    .split_whitespace()
                    .map(|pattern| {
                        let mut w = WordSpec::new(pattern);
                        w.options.regex = Some(pattern.to_string());
                        w
                    })
                    .collect();
                return Ok(Parsed { terms, line_regex: None });
            }
            Err(UserRegexError::LineKind) if hebrew_fts::user_regex::parse_line(inner).is_ok() => {
                return Ok(Parsed { terms: Vec::new(), line_regex: Some(inner.to_string()) });
            }
            Err(_) => {}
        }
    }
    // typed words as the engine's tokenizer cuts them, with the `|` before each
    let mut typed: Vec<(&str, bool)> = Vec::new();
    let mut start = 0;
    let mut pipe = false;
    for (i, c) in q.char_indices() {
        if matches!(c, '|' | ' ' | '\t' | '\r' | '\n') {
            if i > start {
                typed.push((&q[start..i], std::mem::take(&mut pipe)));
            }
            if c == '|' {
                pipe = true;
            }
            start = i + c.len_utf8();
        }
    }
    if q.len() > start {
        typed.push((&q[start..], pipe));
    }
    let phrases = quoted_phrases(&q);
    let phrase_of = |k: usize| phrases.iter().position(|p| p.contains(&k)).map(|p| p as u32);

    let mut out: Vec<WordSpec> = Vec::new();
    // a `|` still waiting for a word that searches
    let mut pending_pipe = false;
    let mut gap_pending = false;
    for (k, &(raw, piped)) in typed.iter().enumerate() {
        if let Some(n) = raw.strip_prefix('>') {
            let n: u32 = n.parse().map_err(|_| format!("`>` needs a number: {raw:?}"))?;
            if gap_pending {
                return Err("two `>N` in a row".into());
            }
            let last = out.last_mut().ok_or("`>N` at the start")?;
            if last.options.exclude == Some(true) {
                return Err("a negative word takes no `>N`".into());
            }
            last.options.gap_to_next = Some(n);
            gap_pending = true;
            continue;
        }
        let (raw, exclude) = match raw.strip_prefix('-') {
            Some(rest) if !rest.is_empty() => (rest, true),
            _ => (raw, false),
        };
        if exclude && gap_pending {
            return Err("a negative word takes no `>N`".into());
        }
        gap_pending = false;
        let mut word = word_spec(raw, stars);
        let searches = tokenize_query(raw, false).iter().any(|t| matches!(t, QueryToken::Word { term: Some(_), .. }));
        pending_pipe |= piped;
        if pending_pipe && !exclude {
            if let Some(host) = out.last_mut().filter(|w| w.options.exclude != Some(true)) {
                if !searches {
                    continue; // skipped: the `|` keeps waiting
                }
                host.options.alternatives.push(WordForm::Word(Box::new(word)));
                pending_pipe = false;
                continue;
            }
        }
        if searches {
            pending_pipe = false;
        }
        if exclude {
            word.options.exclude = Some(true);
        } else {
            word.options.phrase = phrase_of(k);
        }
        out.push(word);
    }
    if gap_pending {
        return Err("`>N` at the end".into());
    }
    Ok(Parsed { terms: out, line_regex: None })
}

/// One typed word: its operators (FtsLib's piece rule over the whole word)
/// as flags.
fn word_spec(raw: &str, stars: StarMode) -> WordSpec {
    let prefixes = raw.starts_with('%');
    let suffixes = raw.ends_with('%');
    let mut text = if prefixes || suffixes { raw.trim_matches('%') } else { raw };
    let mut fuzzy = None;
    if let Some(tilde) = text.rfind('~') {
        let suffix = text[tilde + 1..].trim_end_matches(|c: char| hebrew_fts::chars::is_quote(c));
        let b = suffix.as_bytes();
        if b.is_empty() || (b.len() == 1 && (b'1'..=b'9').contains(&b[0])) {
            let d = if b.is_empty() { 1 } else { b[0] - b'0' };
            fuzzy = Some(d.min(MAX_FUZZY_DISTANCE));
            text = &text[..tilde];
        }
    }
    let wildcard = tokenize_query(raw, false)
        .iter()
        .any(|t| matches!(t, QueryToken::Word { term: Some(QueryTerm::Wildcard(_)), .. }));
    let mut w = WordSpec::new(text);
    if wildcard {
        if stars == StarMode::Flags && !text.contains('?') {
            let core = text.trim_matches('*');
            if !core.is_empty() && !core.contains('*') {
                let (lead, trail) = (text.starts_with('*'), text.ends_with('*'));
                w.text = core.to_string();
                match (lead, trail) {
                    (true, true) => w.options.part_of_word = Some(true),
                    (true, false) => w.options.advanced_prefixes = Some(true),
                    _ => w.options.advanced_suffixes = Some(true),
                }
                return w;
            }
        }
        w.options.wildcard = Some(text.to_string());
    } else if let Some(d) = fuzzy {
        w.options.fuzzy_distance = Some(d);
    } else if prefixes || suffixes {
        w.options.ftslib_grammar = Some(FtsLibGrammar { prefixes, suffixes });
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_from_syntax() {
        let t = terms("ab* cd~2 %ef gh");
        assert_eq!(t[0].options.wildcard.as_deref(), Some("ab*"));
        assert_eq!(t[1].options.fuzzy_distance, Some(2));
        assert_eq!(t[1].text, "cd");
        assert_eq!(t[2].options.ftslib_grammar, Some(FtsLibGrammar { prefixes: true, suffixes: false }));
        assert_eq!(t[3].text, "gh");
        let t = terms_with_flags("*ab cd* *ef* g?h");
        assert_eq!(t[0].options.advanced_prefixes, Some(true));
        assert_eq!(t[1].options.advanced_suffixes, Some(true));
        assert_eq!(t[2].options.part_of_word, Some(true));
        assert_eq!(t[3].options.wildcard.as_deref(), Some("g?h"));
    }

    #[test]
    fn pipes_gaps_excludes_phrases() {
        let t = terms("a | b c");
        assert_eq!(t.len(), 2);
        assert!(matches!(&t[0].options.alternatives[0], WordForm::Word(w) if w.text == "b"));
        let t = terms("a >1 b >5 c");
        assert_eq!(t.iter().map(|w| w.options.gap_to_next).collect::<Vec<_>>(), [Some(1), Some(5), None]);
        let t = terms("a b >2 c");
        assert_eq!(t.iter().map(|w| w.options.gap_to_next).collect::<Vec<_>>(), [None, Some(2), None]);
        for bad in [">3 a", "a >x b", "a >1", "a >1 >2 b", "a -b >1 c", "a >1 -b"] {
            assert!(parse(bad, StarMode::Wildcard).is_err(), "{bad}");
        }
        let t = terms("a -b* c");
        assert_eq!(t[1].options.exclude, Some(true));
        assert_eq!(t[1].options.wildcard.as_deref(), Some("b*"));
        let t = terms("\"a b\" c \"d e\"");
        assert_eq!(t.iter().map(|w| w.options.phrase).collect::<Vec<_>>(), [Some(0), Some(0), None, Some(1), Some(1)]);
        let p = parse("/ab.c/", StarMode::Wildcard).unwrap();
        assert_eq!(p.terms[0].options.regex.as_deref(), Some("ab.c"));
    }

    #[test]
    fn helpers() {
        let o = opts("a* b");
        assert_eq!(o.terms.len(), 2);
        assert!(o.line_regex.is_none());
        assert_eq!(opts("/ab.c/").terms[0].options.regex.as_deref(), Some("ab.c"));
        assert!(opts("/a b$/").line_regex.is_some());
        let p = opts_plain("/ab/");
        assert!(p.terms.iter().all(|w| w.options.regex.is_none()));
        let n = negative("a \"b c\"");
        assert_eq!(n.len(), 3);
        assert!(n.iter().all(|w| w.options.exclude == Some(true) && w.options.phrase.is_none()));
        let mut w = terms("ab~1").remove(0);
        set_word(&mut w, &WordOptions { alternatives: vec!["cd".into()], grammar_prefixes: Some(false), ..Default::default() });
        assert_eq!(w.options.fuzzy_distance, Some(1));
        assert_eq!(w.options.grammar_prefixes, Some(false));
        assert_eq!(w.options.alternatives.len(), 1);
    }
}
