// Ported verbatim from otzaria_search_engine 7.2.0 (MIT, Copyright (c) 2026 otzaria),
// rust/src/smart_query.rs; see THIRD-PARTY-NOTICES.md. Changes: module paths, the test
// module dropped (golden tests live in otzaria-compat/tests/otzaria_helpers.rs)
// smart_query: the display pattern (Otzaria's on-screen highlight) removed (hosts highlight
// from the engine's marks), quoted_phrases from seforim-vectors
// (the same code as otzaria-semantic-search d2a782a), anyhow::Result made generic.
//! Placeholder spellings shared by smart retrieval and query embedding.

use std::borrow::Cow;
use std::sync::OnceLock;

use crate::text::hebrew_query::{self, VocalizedFlags};
use seforim_vectors::fusion::quoted_phrases;

use tantivy::tokenizer::{LowerCaser, RemoveLongFilter, TextAnalyzer, TokenStream};

/// The app's `holyNameForPlaceholderWord`: a whole word, with up to two prefixes.
pub(crate) fn alternative(word: &str) -> Option<String> {
    static WORD: OnceLock<regex::Regex> = OnceLock::new();
    let pattern = WORD.get_or_init(|| {
        regex::Regex::new(
            r"^((?:[ובכלמשה]\p{Mn}*){0,2})י(\p{Mn}*)([קד])(\p{Mn}*)ו(\p{Mn}*)([קד])(\p{Mn}*)$",
        )
        .expect("placeholder word pattern")
    });
    let found = pattern.captures(word)?;
    if found[3] != found[6] {
        return None;
    }
    Some(format!(
        "{}\u{05d9}{}\u{05d4}{}\u{05d5}{}\u{05d4}{}",
        &found[1], &found[2], &found[4], &found[5], &found[7]
    ))
}

pub fn alternatives(word: &str) -> Vec<String> {
    std::iter::once(word.to_string())
        .chain(alternative(word))
        .collect()
}

pub(crate) fn has_alternatives(query: &str) -> bool {
    hebrew_query::split_query_words(query)
        .iter()
        .any(|word| alternative(word).is_some())
}

/// Literal alternatives keep the marks on their original letters.
pub(crate) fn vocalized_pattern(word: &str, voc: &VocalizedFlags) -> String {
    let original = hebrew_query::vocalized_token_pattern(word, voc);
    match alternative(word) {
        None => original,
        Some(canonical) => format!(
            "(?:{original}|{})",
            hebrew_query::vocalized_token_pattern(&canonical, voc)
        ),
    }
}

/// Semantic scoring uses this copy; session keys and lexical queries retain the input.
pub fn canonical(query: &str) -> Cow<'_, str> {
    let replacements: Vec<_> = hebrew_query::query_word_spans(query)
        .into_iter()
        .filter_map(|(word, start, end)| alternative(&word).map(|word| (word, start, end)))
        .collect();
    if replacements.is_empty() {
        return Cow::Borrowed(query);
    }
    let mut units: Vec<u16> = query.encode_utf16().collect();
    for (word, start, end) in replacements.into_iter().rev() {
        units.splice(start as usize..end as usize, word.encode_utf16());
    }
    Cow::Owned(String::from_utf16(&units).expect("query word spans preserve UTF-16 boundaries"))
}

pub fn display_tokens(query: &str) -> Vec<String> {
    // Match the index's `hebrew_query` analyzer without opening an index. In
    // particular, keep both qere/ketiv terms and remove the same long tokens.
    let mut analyzer =
        TextAnalyzer::builder(crate::text::hebrew_tokenizer::HebrewTokenizer::default())
            .filter(RemoveLongFilter::limit(crate::text::MAX_TOKEN_BYTES))
            .filter(LowerCaser)
            .build();
    let mut stream = analyzer.token_stream(query);
    let mut words = Vec::new();
    while let Some(token) = stream.next() {
        words.push(token.text.clone());
    }
    words
}

pub(crate) fn whole_query_quoted(query: &str) -> bool {
    let phrases = quoted_phrases(query);
    if phrases.len() != 1 {
        return false;
    }
    let words = display_tokens(query);
    !words.is_empty() && words == display_tokens(&phrases[0])
}
