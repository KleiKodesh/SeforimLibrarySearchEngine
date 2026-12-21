//! The tests of `seforim_engine::index_documents`, over the public API.

use seforim_engine::index_documents::*;
use seforim_engine::index_schema::SchemaSpec;
use seforim_engine::*;
use serde_json::json;

const SPEC: &str = r#"{"fields":[
    {"name":"id","type":"u64","indexed":true,"fast":true},
    {"name":"ord","type":"u64","fast":true},
    {"name":"delta","type":"i64","fast":true,"stored":true},
    {"name":"path","type":"text","indexed":true,"fast":true,"stored":true},
    {"name":"tags","type":"text","indexed":true},
    {"name":"seq","type":"text","indexed":true,"positions":true,"tokenizer":"whitespace"},
    {"name":"host","type":"text","indexed":true,"positions":true},
    {"name":"where","type":"facet"}],
    "roles":{"key":"id","sort":"ord"}}"#;

fn index() -> (tempfile::TempDir, DocIndex) {
    let dir = tempfile::tempdir().unwrap();
    let index = DocIndex::create(dir.path(), SchemaSpec::from_json(SPEC).unwrap()).unwrap();
    {
        let mut w = index.writer(20_000_000, 1).unwrap();
        // fed out of sort order on purpose
        w.add(&json!({"id":3,"ord":30,"delta":-5,"path":"c:\\books\\gamma.pdf","tags":["red","blue"],
            "seq":"one two one","where":"/lib/a",
            "host":{"text":"x","tokens":[{"text":"k1"},{"text":"k2","position":5}]}}))
            .unwrap();
        w.add(&json!({"id":1,"ord":10,"path":"c:\\books\\alpha.txt","tags":"red","seq":"two three","where":"/lib/b"}))
            .unwrap();
        w.add(&json!({"id":2,"ord":20,"delta":7,"path":"d:\\x\\beta.txt","tags":"green","seq":"three","where":"/other"}))
            .unwrap();
        w.commit(Some("stamp-1")).unwrap();
    }
    (dir, index)
}

/// A capped / ranked fuzzy query keeps Lucene's best terms over every
/// segment together, and `relative_similarity` drops terms of similarity <= 0.
#[test]
fn ranked_fuzzy_caps_once_over_all_segments() {
    let dir = tempfile::tempdir().unwrap();
    let index = DocIndex::create(dir.path(), SchemaSpec::from_json(SPEC).unwrap()).unwrap();
    let tags = ["abc", "abd", "abcd", "abce", "xbc", "ab", "a", "bac", "zzzz"];
    {
        let mut w = index.writer(20_000_000, 1).unwrap();
        for (i, tag) in tags.iter().enumerate() {
            w.add(&json!({"id": i as u64 + 1, "ord": i as u64, "tags": tag})).unwrap();
            w.commit(None).unwrap(); // one segment per document
        }
    }
    index.reload().unwrap();
    assert!(index.searcher().segment_readers().len() > 1);
    let fuzzy = |extra: serde_json::Value| {
        let mut q = json!({"type":"fuzzy","field":"tags","value":"abc","distance":2,"transposition":true});
        q.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let mut got = ids(&index, q);
        got.sort();
        got
    };
    // plain: every term within 2 edits ("a" too)
    assert_eq!(fuzzy(json!({})), [1, 2, 3, 4, 5, 6, 7, 8]);
    // Lucene's filter alone: "a" (2 edits, 1 char) has similarity < 0
    assert_eq!(fuzzy(json!({"expansion_rank":"relative_similarity"})), [1, 2, 3, 4, 5, 6, 8]);
    // 0 = uncapped
    assert_eq!(fuzzy(json!({"expansion_rank":"relative_similarity","max_expansions":0})), [1, 2, 3, 4, 5, 6, 8]);
    // a delete cannot rank (no searcher view): refused up front
    let ranked: DocQuery = serde_json::from_value(json!({"type":"bool","should":[{"type":"fuzzy","field":"tags",
        "value":"abc","distance":1,"max_expansions":3}]})).unwrap();
    assert!(index.writer(20_000_000, 1).unwrap().delete(&ranked).is_err());
    // a repeated field in a raw document: the last one wins
    let doc: InputDoc = rmp_like_repeated();
    assert_eq!(doc.0.len(), 1);
    assert!(matches!(doc.0[0].1[..], [InputValue::U64(2)]));
    // cap 3: "abc" (1.0), then the 0.667 ties by bytes: "abcd", "abce"
    assert_eq!(fuzzy(json!({"expansion_rank":"relative_similarity","max_expansions":3})), [1, 3, 4]);
    // edits order: "abc", then 1 edit shortest first ("ab"), then by bytes ("abd" < "bac" < "xbc")
    assert_eq!(fuzzy(json!({"max_expansions":3})), [1, 2, 6]);
    assert!(index
        .build_query(&serde_json::from_value(json!({"type":"fuzzy","field":"tags","value":"abc","distance":1,
            "prefix":true,"max_expansions":3})).unwrap())
        .is_err());
}

/// `{"id": 1, "id": 2}` as raw JSON text (a Value would already dedupe).
fn rmp_like_repeated() -> InputDoc {
    serde_json::from_str(r#"{"id": 1, "id": 2}"#).unwrap()
}

#[test]
fn a_cancelled_search_stops() {
    let (_dir, index) = index();
    let token = CancelToken::new();
    let all = DocQuery::All;
    assert_eq!(index.search_cancellable(&all, &MatchRequest::default(), Some(&token)).unwrap().addresses.len(), 3);
    token.cancel();
    assert!(matches!(index.search_cancellable(&all, &MatchRequest::default(), Some(&token)), Err(Error::Cancelled)));
}

fn numbers(m: &Matches, column: usize) -> Vec<Vec<u64>> {
    match &m.columns[column] {
        ColumnValues::Numbers(values) => values.rows(),
        other => panic!("{other:?}"),
    }
}

fn ids(index: &DocIndex, query: serde_json::Value) -> Vec<u64> {
    let query: DocQuery = serde_json::from_value(query).unwrap();
    let request = MatchRequest { fast: vec!["id".into()], ..Default::default() };
    match &index.search(&query, &request).unwrap().columns[0] {
        ColumnValues::Numbers(values) => values.rows().iter().map(|v| v[0]).collect(),
        other => panic!("{other:?}"),
    }
}

/// The same documents added as a compact batch and as wire documents index alike.
#[test]
fn batch_and_wire_documents_index_alike() {
    use batch_encode::{batch, V};
    let wire_dir = tempfile::tempdir().unwrap();
    let wire = DocIndex::create(wire_dir.path(), SchemaSpec::from_json(SPEC).unwrap()).unwrap();
    {
        let mut w = wire.writer(20_000_000, 1).unwrap();
        w.add(&json!({"id":3,"ord":30,"delta":-5,"path":"c:\\books\\gamma.pdf","tags":["red","blue"],
            "seq":"one two one","where":"/lib/a","host":{"text":"x","tokens":[{"text":"k1"},{"text":"k2"},{"text":"k1"}]}}))
            .unwrap();
        w.add(&json!({"id":1,"ord":10,"path":"c:\\books\\alpha.txt","tags":"red","seq":"two three","where":"/lib/b"}))
            .unwrap();
        w.commit(None).unwrap();
    }
    let batch_dir = tempfile::tempdir().unwrap();
    let batched = DocIndex::create(batch_dir.path(), SchemaSpec::from_json(SPEC).unwrap()).unwrap();
    {
        let mut w = batched.writer(20_000_000, 1).unwrap();
        let bytes = batch(&[
            vec![
                ("id", V::U(3)),
                ("ord", V::U(30)),
                ("delta", V::I(-5)),
                ("path", V::S("c:\\books\\gamma.pdf")),
                ("tags", V::S("red")),
                ("tags", V::S("blue")),
                ("seq", V::S("one two one")),
                ("where", V::S("/lib/a")),
                ("host", V::T("x", &["k1", "k2", "k1"])),
            ],
            vec![
                ("id", V::U(1)),
                ("ord", V::U(10)),
                ("path", V::S("c:\\books\\alpha.txt")),
                ("tags", V::S("red")),
                ("seq", V::S("two three")),
                ("where", V::S("/lib/b")),
            ],
        ]);
        assert_eq!(w.add_batch(&bytes).unwrap(), 2);
        w.commit(None).unwrap();
        // a damaged batch is refused and adds nothing (decoded whole before any add)
        assert!(w.add_batch(&bytes[..bytes.len() - 1]).is_err());
        assert!(w.add_batch(b"XXXX").is_err());
        w.commit(None).unwrap();
    }
    assert_eq!(wire.num_docs(), batched.num_docs());
    for q in [
        json!({"type":"all"}),
        json!({"type":"term","field":"tags","value":"blue"}),
        json!({"type":"term","field":"tags","value":"red"}),
        json!({"type":"term","field":"where","value":"/lib"}),
        json!({"type":"range","field":"delta","max":0}),
        json!({"type":"prefix","field":"path","value":"c:\\books\\g"}),
        json!({"type":"term","field":"seq","value":"one"}),
        json!({"type":"term","field":"host","value":"k2"}),
    ] {
        assert_eq!(ids(&wire, q.clone()), ids(&batched, q.clone()), "{q}");
    }
}

#[test]
fn every_query_kind_matches_in_sort_order() {
    let (_dir, index) = index();
    assert_eq!(index.num_docs(), 3);
    assert_eq!(index.committed_payload().unwrap().as_deref(), Some("stamp-1"));
    assert_eq!(ids(&index, json!({"type":"all"})), [1, 2, 3]);
    assert_eq!(ids(&index, json!({"type":"term","field":"tags","value":"red"})), [1, 3]);
    assert_eq!(ids(&index, json!({"type":"term","field":"id","value":2})), [2]);
    assert_eq!(ids(&index, json!({"type":"terms","field":"tags","values":["green","blue"]})), [2, 3]);
    assert_eq!(ids(&index, json!({"type":"prefix","field":"path","value":"c:\\books\\"})), [1, 3]);
    assert_eq!(ids(&index, json!({"type":"wildcard","field":"path","pattern":"*.txt"})), [1, 2]);
    assert_eq!(ids(&index, json!({"type":"wildcard","field":"path","pattern":"?:\\\\books\\\\*a.*"})), [1, 3]);
    assert_eq!(ids(&index, json!({"type":"regex","field":"path","pattern":".*(alpha|beta).*"})), [1, 2]);
    assert_eq!(ids(&index, json!({"type":"fuzzy","field":"tags","value":"gren","distance":1})), [2]);
    assert_eq!(ids(&index, json!({"type":"range","field":"ord","min":15})), [2, 3]);
    assert_eq!(ids(&index, json!({"type":"range","field":"ord","min":10,"max":20})), [1, 2]);
    assert_eq!(ids(&index, json!({"type":"term","field":"where","value":"/lib"})), [1, 3]);
    assert_eq!(ids(&index, json!({"type":"term","field":"host","value":"k2"})), [3]);
    assert_eq!(
        ids(
            &index,
            json!({"type":"bool","must":[{"type":"term","field":"tags","value":"red"}],
                "must_not":[{"type":"term","field":"seq","value":"three"}]})
        ),
        [3]
    );
    assert_eq!(ids(&index, json!({"type":"bool","must_not":[{"type":"term","field":"id","value":1}]})), [2, 3]);
    assert_eq!(
        ids(
            &index,
            json!({"type":"bool","should":[{"type":"term","field":"id","value":1},{"type":"term","field":"id","value":3}]})
        ),
        [1, 3]
    );
}

#[test]
fn matches_carry_columns_positions_scores_and_stored_fields() {
    let (_dir, index) = index();
    let query: DocQuery = serde_json::from_value(json!({"type":"bool","should":[
        {"type":"const","score":2.0,"query":{"type":"term","field":"seq","value":"one"}},
        {"type":"const","score":0.5,"query":{"type":"all"}}]}))
    .unwrap();
    let request: MatchRequest = serde_json::from_value(json!({
        "fast":["id","delta","path"],
        "positions":[{"field":"seq","value":"one"},{"field":"host","value":"k2"},{"field":"tags","value":"red"}],
        "scores":true}))
    .unwrap();
    let m = index.search(&query, &request).unwrap();
    assert_eq!(m.addresses.len(), 3);
    assert_eq!(numbers(&m, 0), [vec![1], vec![2], vec![3]]);
    assert_eq!(numbers(&m, 1), [vec![], vec![7], vec![(-5i64) as u64]]);
    assert_eq!(
        m.columns[2],
        ColumnValues::Strings(vec![
            vec!["c:\\books\\alpha.txt".into()],
            vec!["d:\\x\\beta.txt".into()],
            vec!["c:\\books\\gamma.pdf".into()]
        ])
    );
    assert_eq!(m.positions[0].rows(), [vec![], vec![], vec![0, 2]]);
    assert_eq!(m.positions[1].rows(), [vec![], vec![], vec![5]]);
    assert_eq!(m.positions[2].rows(), [vec![0], vec![], vec![0]]);
    assert_eq!(m.scores, [0.5, 0.5, 2.5]);
    let doc = index.document(&m, m.addresses[2]).unwrap();
    assert_eq!(doc, json!({"delta":[-5],"path":["c:\\books\\gamma.pdf"]}));
}

#[test]
fn terms_are_listed_by_prefix_with_their_document_counts() {
    let (_dir, index) = index();
    assert_eq!(index.terms("seq", "t", 0).unwrap(), [("three".to_string(), 2), ("two".to_string(), 2)]);
    assert_eq!(index.terms("seq", "", 1).unwrap(), [("one".to_string(), 1)]);
    assert!(index.terms("ord", "", 0).is_err());
}

#[test]
fn delete_by_query_and_reopen() {
    let (dir, index) = index();
    {
        let mut w = index.writer(20_000_000, 1).unwrap();
        w.delete(&serde_json::from_value(json!({"type":"prefix","field":"path","value":"c:"})).unwrap()).unwrap();
        w.add(&json!({"id":9,"ord":5,"path":"e:\\new","tags":"red"})).unwrap();
        w.commit(None).unwrap();
    }
    assert_eq!(ids(&index, json!({"type":"all"})).iter().copied().collect::<std::collections::BTreeSet<_>>(), [2, 9].into());
    drop(index);
    let index = DocIndex::open(dir.path()).unwrap();
    assert_eq!(index.num_docs(), 2);
    {
        let mut w = index.writer(20_000_000, 1).unwrap();
        w.delete_all().unwrap();
        w.commit(None).unwrap();
    }
    assert_eq!(index.num_docs(), 0);
}

#[test]
fn wrong_requests_are_refused() {
    let (_dir, index) = index();
    let q = |v: serde_json::Value| index.build_query(&serde_json::from_value(v).unwrap()).map(|_| ());
    assert!(q(json!({"type":"term","field":"nope","value":1})).is_err());
    assert!(q(json!({"type":"term","field":"ord","value":1})).is_err());
    assert!(q(json!({"type":"term","field":"id","value":"x"})).is_err());
    assert!(q(json!({"type":"prefix","field":"id","value":"1"})).is_err());
    assert!(q(json!({"type":"fuzzy","field":"tags","value":"a","distance":3})).is_err());
    assert!(q(json!({"type":"range","field":"ord"})).is_err());
    let mut w = index.writer(20_000_000, 1).unwrap();
    assert!(w.add(&json!({"id":"x"})).is_err());
    assert!(w.add(&json!({"nope":1})).is_err());
    assert!(w.add(&json!([1])).is_err());
}

/// Flag bits equal running each sub-query as its own search, past 64 queries,
/// on several segments, with deleted documents skipped.
#[test]
fn flag_bits_equal_separate_searches() {
    let dir = tempfile::tempdir().unwrap();
    let spec = r#"{"fields":[{"name":"n","type":"u64","indexed":true,"fast":true},
        {"name":"w","type":"text","indexed":true}]}"#;
    let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
    let mut w = index.writer(20_000_000, 1).unwrap();
    for seg in 0..3u64 {
        for i in 0..120u64 {
            let n = seg * 1000 + i;
            let words: Vec<String> = (0..12u64).filter(|t| (n + t) % (t + 2) == 0).map(|t| format!("t{t}x")).collect();
            w.add(&json!({"n":n,"w":words})).unwrap();
        }
        w.commit(None).unwrap();
    }
    w.delete(&serde_json::from_value(json!({"type":"term","field":"n","value":2005})).unwrap()).unwrap();
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let mut flags: Vec<serde_json::Value> = Vec::new();
    for t in 0..12 {
        flags.push(json!({"type":"term","field":"w","value":format!("t{t}x")}));
        flags.push(json!({"type":"wildcard","field":"w","pattern":format!("*{t}x")}));
        flags.push(json!({"type":"bool","must":[{"type":"term","field":"w","value":format!("t{t}x")}],
            "must_not":[{"type":"term","field":"w","value":"t1x"}]}));
        flags.push(json!({"type":"range","field":"n","min":t * 100,"max":t * 100 + 1500}));
        flags.push(json!({"type":"prefix","field":"w","value":format!("t{}", t % 3)}));
        flags.push(json!({"type":"bool","should":[{"type":"term","field":"w","value":"t2x"},
            {"type":"term","field":"w","value":format!("t{t}x")}]}));
    }
    assert_eq!(flags.len(), 72);
    let main: DocQuery = serde_json::from_value(json!({"type":"range","field":"n","min":50,"max":2100})).unwrap();
    let request: MatchRequest = serde_json::from_value(json!({"flags": flags})).unwrap();
    let m = index.search(&main, &request).unwrap();
    assert_eq!(m.flag_words, 2);
    assert_eq!(m.flags.len(), m.addresses.len() * 2);
    for (f, q) in flags.iter().enumerate() {
        let alone = index.search(&serde_json::from_value(q.clone()).unwrap(), &MatchRequest::default()).unwrap();
        let set: std::collections::HashSet<u64> = alone.addresses.into_iter().collect();
        for (i, a) in m.addresses.iter().enumerate() {
            let bit = m.flags[i * 2 + f / 64] >> (f % 64) & 1 == 1;
            assert_eq!(bit, set.contains(a), "match {i} flag {f}");
        }
    }
    let none = index.search(&main, &MatchRequest::default()).unwrap();
    assert_eq!((none.flag_words, none.flags.len()), (0, 0));
}

/// Presence bits equal the positions' "holds the term" answer, past 64 terms,
/// on several segments, with deleted documents skipped.
#[test]
fn presence_bits_equal_positions() {
    let dir = tempfile::tempdir().unwrap();
    let spec = r#"{"fields":[{"name":"n","type":"u64","indexed":true,"fast":true},
        {"name":"w","type":"text","indexed":true},
        {"name":"p","type":"text","indexed":true,"positions":true,"tokenizer":"whitespace"}]}"#;
    let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
    let mut w = index.writer(20_000_000, 1).unwrap();
    for seg in 0..3u64 {
        for i in 0..150u64 {
            let n = seg * 1000 + i;
            let words: Vec<String> = (0..70u64).filter(|t| (n + t) % (t % 5 + 2) == 0).map(|t| format!("t{t}")).collect();
            w.add(&json!({"n":n,"w":words,"p":words.join(" ")})).unwrap();
        }
        w.commit(None).unwrap();
    }
    w.delete(&serde_json::from_value(json!({"type":"term","field":"n","value":1003})).unwrap()).unwrap();
    w.commit(None).unwrap();
    drop(w);
    index.reload().unwrap();
    let terms: Vec<serde_json::Value> = (0..70)
        .map(|t| json!({"field": if t % 2 == 0 { "w" } else { "p" }, "value": format!("t{t}")}))
        .chain([json!({"field":"w","value":"absent"})])
        .collect();
    let request: MatchRequest = serde_json::from_value(json!({"positions": terms, "presence": terms})).unwrap();
    let m = index.search(&DocQuery::All, &request).unwrap();
    assert_eq!(m.addresses.len(), 449);
    assert_eq!(m.presence_words, 2);
    assert_eq!(m.presence.len(), 449 * 2);
    for i in 0..m.addresses.len() {
        for (t, per_match) in m.positions.iter().enumerate() {
            let bit = m.presence[i * 2 + t / 64] >> (t % 64) & 1 == 1;
            assert_eq!(bit, per_match.counts[i] > 0, "match {i} term {t}");
        }
    }
    // none asked: nothing returned
    let none = index.search(&DocQuery::All, &MatchRequest::default()).unwrap();
    assert_eq!((none.presence_words, none.presence.len()), (0, 0));
}

/// The batched dictionary decode of text and bytes columns gives what a lookup
/// per ordinal gives, on several segments, with many values per document and
/// values shared between documents and segments.
#[test]
fn text_and_bytes_columns_equal_lookups_per_ordinal() {
    let dir = tempfile::tempdir().unwrap();
    let spec = r#"{"fields":[{"name":"n","type":"u64","indexed":true,"fast":true},
        {"name":"k","type":"text","indexed":true,"fast":true},
        {"name":"b","type":"bytes","fast":true}]}"#;
    let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
    let mut w = index.writer(20_000_000, 1).unwrap();
    let b64 = |s: &str| seforim_engine::util_base64::encode(s.as_bytes());
    for seg in 0..3u64 {
        for i in 0..400u64 {
            let n = seg * 1000 + i;
            let mut k = vec![format!("c:\\shared\\{}", i % 7), format!("own {n}")];
            if i % 3 == 0 {
                k.push(format!("c:\\shared\\{}", (i + 1) % 7));
            }
            let doc = if i % 11 == 0 {
                json!({"n":n}) // no column values at all
            } else {
                json!({"n":n,"k":k,"b":[b64(&format!("x{}", i % 5)), b64(&format!("y{n}"))]})
            };
            w.add(&doc).unwrap();
        }
        w.commit(None).unwrap(); // one segment per round
    }
    drop(w);
    index.reload().unwrap();
    let searcher = index.searcher();
    assert_eq!(searcher.segment_readers().len(), 3);
    let request: MatchRequest = serde_json::from_value(json!({"fast":["k","b"]})).unwrap();
    let matches = index.search(&DocQuery::All, &request).unwrap();
    let (ColumnValues::Strings(strings), ColumnValues::Bytes(bytes)) =
        (&matches.columns[0], &matches.columns[1])
    else {
        panic!("column kinds");
    };
    assert_eq!(strings.len(), 1200);
    for (i, &address) in matches.addresses.iter().enumerate() {
        let segment = &searcher.segment_readers()[(address >> 32) as usize];
        let doc = address as u32;
        let str_col = segment.fast_fields().str("k").unwrap().unwrap();
        let want: Vec<String> = str_col
            .term_ords(doc)
            .map(|o| {
                let mut s = String::new();
                str_col.ord_to_str(o, &mut s).unwrap();
                s
            })
            .collect();
        assert_eq!(strings[i], want, "text column, match {i}");
        let bytes_col = segment.fast_fields().bytes("b").unwrap().unwrap();
        let want: Vec<Vec<u8>> = bytes_col
            .term_ords(doc)
            .map(|o| {
                let mut b = Vec::new();
                bytes_col.ord_to_bytes(o, &mut b).unwrap();
                b
            })
            .collect();
        assert_eq!(bytes[i], want, "bytes column, match {i}");
    }
    assert!(strings.iter().any(|v| v.len() == 3) && strings.iter().any(|v| v.is_empty()));
}

#[test]
fn odd_characters_newlines_many_values_and_unordered_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let spec = r#"{"fields":[{"name":"n","type":"u64","fast":true},
        {"name":"k","type":"text","indexed":true,"fast":true},
        {"name":"t","type":"text","indexed":true,"positions":true}]}"#;
    let index = DocIndex::create(dir.path(), SchemaSpec::from_json(spec).unwrap()).unwrap();
    let mut w = index.writer(20_000_000, 1).unwrap();
    w.add(&json!({"n":[4,9],"k":["a<b\u{5be}c","x\ny"],
        "t":{"tokens":[{"text":"zz","position":7},{"text":"aa","position":2},{"text":"zz","position":2}]}}))
        .unwrap();
    assert!(w.add(&json!({"k":{"tokens":[{"text":"a"}]}})).is_err());
    w.commit(None).unwrap();
    w.merge_all().unwrap();
    drop(w);
    let run = |q: serde_json::Value| {
        let request: MatchRequest =
            serde_json::from_value(json!({"fast":["n","k"],"positions":[{"field":"t","value":"zz"}]})).unwrap();
        index.search(&serde_json::from_value(q).unwrap(), &request).unwrap()
    };
    for q in [
        json!({"type":"prefix","field":"k","value":"a<b\u{5be}"}),
        json!({"type":"wildcard","field":"k","pattern":"*<b\u{5be}?"}),
        json!({"type":"wildcard","field":"k","pattern":"x*y"}),
        json!({"type":"prefix","field":"k","value":"x"}),
    ] {
        assert_eq!(run(q.clone()).addresses.len(), 1, "{q}");
    }
    let m = run(json!({"type":"all"}));
    assert_eq!(numbers(&m, 0), [vec![4, 9]]);
    assert_eq!(m.columns[1], ColumnValues::Strings(vec![vec!["a<b\u{5be}c".into(), "x\ny".into()]]));
    assert_eq!(m.positions[0].rows(), [vec![2, 7]]);
    assert!(DocIndex::create(
        dir.path(),
        SchemaSpec::from_json(r#"{"fields":[{"name":"k","type":"text","indexed":true,"tokenizer":"nope"}]}"#).unwrap()
    )
    .is_err());
    assert_eq!(DocIndex::open(dir.path()).unwrap().num_docs(), 1);
}

/// A writer of the compact batch layout `DocWriter::add_batch` reads (the hosts
/// have their own).
mod batch_encode {
    use std::collections::HashMap;

    pub enum V<'a> {
        U(u64),
        I(i64),
        S(&'a str),
        T(&'a str, &'a [&'a str]),
    }

    pub fn batch(docs: &[Vec<(&str, V)>]) -> Vec<u8> {
        let mut strings: Vec<String> = Vec::new();
        let mut ids: HashMap<String, u64> = HashMap::new();
        let mut sid = |s: &str, strings: &mut Vec<String>| -> u64 {
            *ids.entry(s.to_owned()).or_insert_with(|| {
                strings.push(s.to_owned());
                strings.len() as u64 - 1
            })
        };
        let mut fields: Vec<u64> = Vec::new();
        let mut field_ids: HashMap<String, u64> = HashMap::new();
        let mut body = Vec::new();
        for doc in docs {
            varint(&mut body, doc.len() as u64);
            for (name, value) in doc {
                let f = match field_ids.get(*name) {
                    Some(&f) => f,
                    None => {
                        let s = sid(name, &mut strings);
                        fields.push(s);
                        field_ids.insert(name.to_string(), fields.len() as u64 - 1);
                        fields.len() as u64 - 1
                    }
                };
                varint(&mut body, f);
                match value {
                    V::U(v) => {
                        body.push(0);
                        varint(&mut body, *v);
                    }
                    V::I(v) => {
                        body.push(1);
                        varint(&mut body, ((*v << 1) ^ (*v >> 63)) as u64);
                    }
                    V::S(s) => {
                        body.push(3);
                        let id = sid(s, &mut strings);
                        varint(&mut body, id);
                    }
                    V::T(text, tokens) => {
                        body.push(4);
                        let id = sid(text, &mut strings);
                        varint(&mut body, id);
                        varint(&mut body, tokens.len() as u64);
                        for t in tokens.iter() {
                            let id = sid(t, &mut strings);
                            varint(&mut body, id);
                        }
                    }
                }
            }
        }
        let mut out = b"SDB1".to_vec();
        varint(&mut out, strings.len() as u64);
        for s in &strings {
            varint(&mut out, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        varint(&mut out, fields.len() as u64);
        for f in &fields {
            varint(&mut out, *f);
        }
        varint(&mut out, docs.len() as u64);
        out.extend_from_slice(&body);
        out
    }

    fn varint(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }
}

/// Multi-byte varints and negative (zigzag) values in a batch decode to the
/// values a wire document gives; a batch cut inside a varint is refused.
#[test]
fn batch_varints_and_zigzag_values_decode() {
    use batch_encode::{batch, V};
    let dir = tempfile::tempdir().unwrap();
    let index = DocIndex::create(dir.path(), SchemaSpec::from_json(SPEC).unwrap()).unwrap();
    {
        let mut w = index.writer(20_000_000, 1).unwrap();
        let bytes = batch(&[vec![("id", V::U(300)), ("ord", V::U(70_000)), ("delta", V::I(-2))]]);
        assert_eq!(w.add_batch(&bytes).unwrap(), 1);
        w.add(&json!({"id":5,"ord":1,"delta":2})).unwrap();
        w.commit(None).unwrap();
        assert!(w.add_batch(&[0x80]).is_err());
    }
    index.reload().unwrap();
    assert_eq!(ids(&index, json!({"type":"term","field":"id","value":300})), [300]);
    assert_eq!(ids(&index, json!({"type":"range","field":"ord","min":70_000,"max":70_000})), [300]);
    assert_eq!(ids(&index, json!({"type":"range","field":"delta","min":-2,"max":-2})), [300]);
    assert_eq!(ids(&index, json!({"type":"range","field":"delta","min":0})), [5]);
}
