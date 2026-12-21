//! One word's terms: the text normalisation of a word given with its kind
//! as a flag (no query syntax: the library takes words + flags, each app
//! parses its own syntax, appendix H).
//!
//! Rules (Otzaria's word rule, FtsLib's scanner):
//! - A word is cut into pieces at every char that is not a word char, a
//!   quote, a transparent char or `?` / `%`; each piece is cut into
//!   sub-words by the text's word rule ([`crate::hebrew::word_rule`]; `*` and `?`
//!   counting as word chars for a wildcard): other transparent chars
//!   (`. [ ] ~ ^ $ \ +`, bidi controls) join and vanish, quotes are kept as
//!   the index keeps them (`'`, `"`, a trailing geresh kept, a trailing
//!   gershayim dropped), typographic quotes and presentation forms fold,
//!   marks are stripped (kept with `keep_marks`), every script is lowercased
//!   and none splits from another.
//! - A literal of any length is a word, one letter or a digit run included.
//!   One whose term has [`MAX_TERM_BYTES`](crate::hebrew::chars::MAX_TERM_BYTES)
//!   bytes or more has no index term: it is [`QueryTerm::Unindexed`], a
//!   word that keeps its one position.

use crate::hebrew::chars::{is_indexable_len, is_quote, is_transparent, is_word_char};
use crate::hebrew::word_rule::{next_token_boundaries, Normalizer};

/// What one word searches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryTerm {
    /// A literal word (letters and digits, any length).
    Word(String),
    /// A literal whose term is too long to be indexed: it matches no term
    /// but keeps its one position (the text keeps such a word's position).
    Unindexed(String),
    /// A `*` / `?` pattern.
    Wildcard(String),
    /// A fuzzy word at an edit distance (the word's `fuzzy_distance` flag).
    Fuzzy { word: String, distance: u8 },
    /// FtsLib's grammar tables (prefixes and / or suffixes).
    Grammar { word: String, prefixes: bool, suffixes: bool },
}

/// A char that stays inside a piece: a word char, a quote, a transparent
/// char, or `?` / `%` (kept inside a typed word's text so its pieces stay
/// whole; `*` and `~` are transparent chars).
fn is_piece_char(c: char) -> bool {
    is_word_char(c) || is_quote(c) || is_transparent(c) || c == '?' || c == '%'
}

/// How one word given as flags ([`word_terms`]) searches: a plain literal, a
/// `*` / `?` pattern, or FtsLib's grammar tables (`%`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordKind {
    Plain,
    Wildcard,
    Grammar { prefixes: bool, suffixes: bool },
}

/// The terms of ONE word given with its kind as a flag (no query syntax: no
/// operator in `text` is read, no `|` or whitespace split). The word rule
/// cuts it into sub-words
/// (maqaf, punctuation; a sub-word with no letter is skipped); a sub-word
/// too long to be indexed is [`QueryTerm::Unindexed`]. `Wildcard`: a
/// sub-word holding `*` / `?` is a wildcard, the others literals (as the
/// FtsLib syntax's `a-b*`). The paired-reading reduction is the host's text helper,
/// not applied here. Empty when nothing can search.
pub fn word_terms(text: &str, kind: WordKind, keep_marks: bool) -> Vec<Option<QueryTerm>> {
    let wildcards = kind == WordKind::Wildcard;
    let (grammar, prefixes, suffixes) = match kind {
        WordKind::Grammar { prefixes, suffixes } => (true, prefixes, suffixes),
        _ => (false, false, false),
    };
    let mut out = Vec::new();
    for piece in text.split(|c: char| !is_piece_char(c)).filter(|t| !t.is_empty()) {
        out.extend(piece_terms(piece, grammar, prefixes, suffixes, wildcards, keep_marks).into_iter().map(Some));
    }
    out
}

/// The words of one piece with its operators already read.
fn piece_terms(
    text: &str,
    grammar: bool,
    prefixes: bool,
    suffixes: bool,
    wildcards: bool,
    keep_marks: bool,
) -> Vec<QueryTerm> {
    let plain = Normalizer { keep_marks: false, wildcards };
    let marked = Normalizer { keep_marks: true, wildcards };
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some((s, e)) = next_token_boundaries(text, pos, wildcards) {
        pos = e;
        let word = &text[s..e];
        let normalised = plain.normalize(word).text;
        if wildcards && normalised.contains(['*', '?']) {
            // A wildcard keeps its typed marks on an index that keeps them
            // (the engine keeps the required ones, or drops them all when
            // nikud / te'amim matching is off).
            out.push(QueryTerm::Wildcard(if keep_marks { marked.normalize(word).text } else { normalised }));
        } else if grammar {
            out.push(QueryTerm::Grammar { word: normalised, prefixes, suffixes });
        } else {
            let searched = if keep_marks { marked.normalize(word) } else { plain.normalize(word) };
            out.push(if is_indexable_len(searched.term_bytes) {
                QueryTerm::Word(searched.text)
            } else {
                QueryTerm::Unindexed(searched.text)
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHALOM: &str = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";

    #[test]
    fn kinds_and_sub_words() {
        let plain = word_terms(&format!("a5\u{05BE}{SHALOM}"), WordKind::Plain, false);
        assert_eq!(plain, vec![Some(QueryTerm::Word("a5".into())), Some(QueryTerm::Word(SHALOM.into()))]);
        let wild = word_terms("\u{05D0}.\u{05D1}* \u{05D2}", WordKind::Wildcard, false);
        assert_eq!(wild, vec![Some(QueryTerm::Wildcard("\u{05D0}\u{05D1}*".into())), Some(QueryTerm::Word("\u{05D2}".into()))]);
        let g = word_terms(SHALOM, WordKind::Grammar { prefixes: true, suffixes: false }, false);
        assert_eq!(g, vec![Some(QueryTerm::Grammar { word: SHALOM.into(), prefixes: true, suffixes: false })]);
        assert!(word_terms(",", WordKind::Plain, false).is_empty());
        let long = "\u{05D0}".repeat(64); // 128 bytes
        assert_eq!(word_terms(&long, WordKind::Plain, false), vec![Some(QueryTerm::Unindexed(long.clone()))]);
        // marks kept on an index that keeps them
        let marked = "\u{05EA}\u{05BC}\u{05D5}\u{05B9}\u{05E8}\u{05B8}\u{05D4}";
        assert_eq!(word_terms(marked, WordKind::Plain, true), vec![Some(QueryTerm::Word(marked.into()))]);
    }
}
