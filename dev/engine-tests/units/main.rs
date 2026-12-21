//! The engine's tests over its public API: the folders and files mirror the engine's modules
//! (units/search/regex.rs tests `search::regex`, units/search/regex/line.rs `search::regex::line`);
//! a test that is no module's own sits under the module it checks (search/run.rs: the search
//! scenarios; index/fm_index/equals_walk.rs: FM sidecar == walk; ...).

mod base64;
mod ffi;
mod index {
    mod documents;
    mod fm_index;
    mod lines;
    mod schema;
}
mod indexing {
    mod auto_resources;
    mod merge_after_update;
    mod reorder;
}
mod inline_suggest;
mod results {
    mod order;
    mod snippets;
}
mod search {
    mod cross_line {
        mod edges;
    }
    mod fuzzy;
    mod grammar;
    mod options;
    mod options_automaton;
    mod query_groups;
    mod regex;
    mod run;
    mod term_set_automaton;
    mod term_substring_expansion;
    mod wildcard;
    mod word_matching {
        mod divine_name_placeholders;
        mod ignore_nikud;
        mod ignore_quotes;
        pub(crate) mod spelling_variants;
        mod word_terms;
        mod word_variants;
    }
}
mod tokenizer {
    mod character_classifier;
    mod html_tokenizer;
    mod index_tokenizer;
    mod plain_text_tokenizer;
}
mod worker_pools;
