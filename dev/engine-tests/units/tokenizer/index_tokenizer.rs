//! The tests of `seforim_engine::tokenizer::index_tokenizer`, over the public API.

use seforim_engine::tokenizer::index_tokenizer::*;
use tantivy::tokenizer::{Token, TokenStream, Tokenizer, TokenizerManager};

fn tokens(text: &str) -> Vec<Token> {
    let mut tokenizer = HebrewTokenizer::default();
    let mut stream = tokenizer.token_stream(text);
    let mut out = Vec::new();
    while stream.advance() {
        out.push(stream.token().clone());
    }
    out
}

#[test]
fn tokenizes_like_ftslib() {
    let toks = tokens("וַיֹּאמֶר רש\"י על־פני");
    let texts: Vec<&str> = toks.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(texts, ["ויאמר", "רש\"י", "על", "פני"]);
    assert_eq!(toks[0].position, 0);
    assert_eq!(toks[3].position, 3);
}

#[test]
fn one_letter_and_long_words_take_positions() {
    let long = "\u{05D0}".repeat(63); // 126 bytes: indexed
    let too_long = "\u{05D1}".repeat(64); // 128 bytes: not indexed
    let toks = tokens(&format!("\u{05DE} \u{05D5} \u{05D4}' {long} {too_long} 12 \u{05D1}5 (\u{05D0}) [\u{05D1}] \u{05EA}"));
    let got: Vec<(&str, usize)> = toks.iter().map(|t| (t.text.as_str(), t.position)).collect();
    assert_eq!(
        got,
        [
            ("\u{05DE}", 0),
            ("\u{05D5}", 1),
            ("\u{05D4}'", 2),
            (long.as_str(), 3),
            ("12", 5),
            ("\u{05D1}5", 6),
            ("\u{05D0}", 7),
            ("\u{05D1}", 7),
            ("\u{05EA}", 8)
        ]
    );
}

#[test]
fn offsets_are_bytes_into_source() {
    let text = "אב גד";
    let toks = tokens(text);
    assert_eq!(&text[toks[0].offset_from..toks[0].offset_to], "אב");
    assert_eq!(&text[toks[1].offset_from..toks[1].offset_to], "גד");
}

#[test]
fn works_through_analyzer_and_manager() {
    let manager = TokenizerManager::default();
    register_hebrew_tokenizer(&manager);
    let mut analyzer = manager.get(HEBREW_TOKENIZER_NAME).unwrap();
    let mut stream = analyzer.token_stream("בְּרֵאשִׁית בָּרָא");
    let mut texts = Vec::new();
    while stream.advance() {
        texts.push(stream.token().text.clone());
    }
    assert_eq!(texts, ["בראשית", "ברא"]);
}
