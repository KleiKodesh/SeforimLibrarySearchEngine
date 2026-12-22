# Combined search beside Otzaria 7.6.2

Workflow `otzaria-hybrid-reference.yml` (on demand). `main.rs` builds Otzaria's engine 7.6.2
(Otzaria/otzaria_search_engine e5b040a, unmodified, fetched by cargo; `semantic-mock`: the sidecar's
deterministic test embedding, no ONNX Runtime) on `fixture.json` (`[[book, text], ...]`, books 2 and 3;
ten lines a section) and prints, per query of `queries.json`, the first 20 lines of its combined search
lexical-only, exact words and fuzzy words (distance 1), ungrouped and with identical-text grouping. The test
`dev/engine-tests/units/search/_hybrid.rs::the_ranking_beside_otzaria` runs the same queries here (exact: an
exact phrase, as Otzaria's exact lexical mode; fuzzy: each word fuzzy at distance 1; the host's texts;
no vector set), with and without `otzaria_ranking`, and prints both lists
side by side, `*` where a place holds another line.

Only the lexical-only lists are compared: the two sides' embeddings differ (Otzaria's test embedding
vs the semantic test library's model), so their hybrid lists cannot be. This is the part the host's
texts change (phrase / rare-word bonuses, identical-text grouping). `Cargo.lock` = Otzaria's own lock at
that commit, trimmed by cargo to this crate.
