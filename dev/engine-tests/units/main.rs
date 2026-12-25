//! The engine's tests over its public API: the folders and files mirror the engine's modules
//! (units/search/_regex.rs tests `search::_regex`, units/search/_regex/line.rs `search::_regex::line`);
//! a test that is no module's own sits under the module it checks (search/searcher.rs: the search
//! scenarios; index/fm_index/equals_walk.rs: FM sidecar == walk; ...).

mod base64;
mod ffi;
mod index {
    mod cancelled_merge;
    mod documents;
    mod fm_index;
    mod lines;
    mod merge_updates;
    mod schema;
    mod sort;
}
mod inline_suggest;
mod issue55;
mod search {
    mod order;
    mod snippets;
    mod _doc_union;
    mod _cross_line {
        mod edges;
        pub(crate) mod oracle;
    }
    mod _fuzzy;
    mod _grammar;
    mod _hybrid;
    mod options;
    mod _regex;
    mod _same_section;
    mod _saved_matcher;
    mod searcher;
    mod _wildcard;
    mod term_expansion {
        mod divine_name_placeholders;
        mod ignore_nikud;
        mod ignore_quotes;
        mod options_automaton;
        pub(crate) mod spelling_variants;
        mod term_set_automaton;
        mod word_terms;
        mod word_variants;
    }
}
mod semantic_lines;
mod throttle;
mod unindexed_search;
mod tokenizer {
    mod character_classifier;
    mod html_tokenizer;
    mod index_tokenizer;
    mod plain_text_tokenizer;
}
