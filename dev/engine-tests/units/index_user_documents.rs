//! User indexes (index_user_documents.rs).

use seforim_engine::index_user_documents::*;
use seforim_engine::Error;
use seforim_engine::{GroupSpec, IndexOptions, LineDoc, LineIndex, SearchOptions, SearchRequest, Sources, WalkOptionsSpec};
use std::sync::Arc;

/// The test words of FtsLib syntax `q` (`ftslib-query-syntax` links its own copy
/// of the engine: its words cross over as JSON).
fn opts_plain(q: &str) -> SearchOptions {
    let t = ftslib_query_syntax::opts_plain(q).terms;
    SearchOptions { terms: serde_json::from_value(serde_json::to_value(t).unwrap()).unwrap(), ..Default::default() }
}

fn word(w: &str) -> GroupSpec {
    GroupSpec::Word { word: w.into(), options: WalkOptionsSpec::default() }
}

fn lines(texts: &[(&str, u64)]) -> Vec<DocLine> {
    texts.iter().map(|&(t, page)| DocLine { text: t.into(), locator: page, ..Default::default() }).collect()
}

fn library(dir: &std::path::Path) -> LineIndex {
    let index = LineIndex::create_sample(dir, IndexOptions::default()).unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, t) in ["alpha beta", "gamma alpha", "delta"].iter().enumerate() {
        let i = i as u64;
        w.add(&LineDoc { line_id: 10 + i, position: i, book_id: 1, text: (*t).into(), scope_key: None, no_cross: false, extra: Vec::new() }).unwrap();
    }
    w.commit(Some("lib")).unwrap();
    index
}

/// A document's line id (its number is a hash of its path).
fn lid(path: &str, line: u64) -> u64 {
    line_id(doc_number(&normalize_path(path), 0), line)
}

fn book(path: &str) -> u64 {
    USER_ID_BASE + doc_number(&normalize_path(path), 0)
}

fn ids(index: &LineIndex, request: SearchRequest) -> Vec<u64> {
    index.search(&request).unwrap().hits.iter().map(|h| h.line_id).collect()
}

/// A document line's scope is the host's value (the index of the line
/// opening it): stored as that line's id, no heading rule of its own.
#[test]
fn document_scope_keys_are_the_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let ix = create_sample(dir.path(), IndexOptions::default()).unwrap();
    let line = |text: &str, scope_key: Option<u64>| DocLine { text: text.into(), scope_key, ..Default::default() };
    let mut w = ix.writer(50_000_000, 1).unwrap();
    // a later line as the scope is refused, before anything is written
    assert!(w.put_document("c:/bad", "s", &[line("a", Some(1)), line("b", None)]).is_err());
    let docs = [line("<h1>head", None), line("alpha", Some(0)), line("<h2>not a rule", Some(0)), line("beta", Some(3))];
    let book = w.put_document("c:/d.txt", "s", &docs).unwrap();
    w.commit(None).unwrap();
    let id = |i| line_id(book - USER_ID_BASE, i);
    let got: Vec<_> = (0..4).map(|i| ix.scope_of(id(i)).unwrap()).collect();
    assert_eq!(got, vec![Some(id(0)), Some(id(0)), Some(id(0)), Some(id(3))]);
    assert!(ix.documents().unwrap().iter().all(|d| d.key != "c:/bad"));
}

/// A document streamed in three batches equals the same document put in
/// one call: line ids, scope keys, locator runs, documents info, hits.
#[test]
fn a_streamed_document_equals_a_one_call_put() {
    let line = |text: &str, locator: u64, scope_key: Option<u64>| DocLine { text: text.into(), locator, scope_key, ..Default::default() };
    let docs = [
        line("head alpha", 1, None),
        line("beta", 1, Some(0)),
        line("gamma alpha", 2, Some(0)),
        line("delta", 2, Some(3)),
        line("alpha epsilon", 2, Some(3)),
        line("zeta", 5, None),
        line("eta alpha", 5, Some(5)),
    ];
    let build = |streamed: bool| {
        let dir = tempfile::tempdir().unwrap();
        let ix = create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = ix.writer(50_000_000, 1).unwrap();
        let book = if streamed {
            let book = w.begin_document("c:/f/d.pdf", "s1", false).unwrap();
            assert_eq!(w.add_document_lines(&docs[..2]).unwrap(), 2);
            assert_eq!(w.add_document_lines(&docs[2..5]).unwrap(), 5);
            assert_eq!(w.add_document_lines(&docs[5..]).unwrap(), 7);
            assert_eq!(w.end_document().unwrap(), 7);
            book
        } else {
            w.put_document_opts("c:/f/d.pdf", "s1", &docs, false).unwrap()
        };
        w.commit(None).unwrap();
        let ids: Vec<u64> = (0..7).map(|i| line_id(book - USER_ID_BASE, i)).collect();
        let scopes: Vec<_> = ids.iter().map(|&id| ix.scope_of(id).unwrap()).collect();
        let sources = ix.line_sources(&ids).unwrap();
        let hits = ids_of(&ix);
        (book, scopes, sources, ix.documents().unwrap(), hits, dir)
    };
    fn ids_of(ix: &LineIndex) -> Vec<u64> {
        ix.search(&SearchRequest { groups: vec![word("alpha")], ..Default::default() }).unwrap().hits.iter().map(|h| h.line_id).collect()
    }
    let (a, b) = (build(false), build(true));
    assert_eq!((a.0, &a.1, &a.2, &a.3, &a.4), (b.0, &b.1, &b.2, &b.3, &b.4));
    assert_eq!(a.4.len(), 4);
    assert_eq!(a.3[0].lines, 7);
    assert_eq!(a.2.iter().map(|s| s.as_ref().unwrap().locator).collect::<Vec<_>>(), vec![1, 1, 2, 2, 2, 5, 5]);
}

/// Streaming misuse gives clear errors; a refused batch adds nothing.
#[test]
fn streamed_document_misuse_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let ix = create_sample(dir.path(), IndexOptions::default()).unwrap();
    let mut w = ix.writer(50_000_000, 1).unwrap();
    let line = |text: &str, scope_key: Option<u64>| DocLine { text: text.into(), scope_key, ..Default::default() };
    let msg = |e: Error| e.to_string();
    assert!(msg(w.add_document_lines(&[line("a", None)]).unwrap_err()).contains("no open document"));
    assert!(msg(w.end_document().unwrap_err()).contains("no open document"));
    w.begin_document("c:/a", "s", true).unwrap();
    assert!(msg(w.begin_document("c:/b", "s", true).unwrap_err()).contains("is open"));
    assert!(msg(w.put_document("c:/b", "s", &[line("x", None)]).unwrap_err()).contains("is open"));
    assert!(msg(w.delete_documents(&["c:/a".into()]).unwrap_err()).contains("is open"));
    assert!(msg(w.commit(None).unwrap_err()).contains("is open"));
    w.add_document_lines(&[line("a", None), line("b", Some(0))]).unwrap();
    // the scope key is checked against the running index (the batch starts at line 2)
    assert!(msg(w.add_document_lines(&[line("c", Some(2)), line("d", Some(4))]).unwrap_err()).contains("line 3"));
    assert_eq!(w.add_document_lines(&[line("c", Some(1)), line("d", Some(3))]).unwrap(), 4);
    assert_eq!(w.end_document().unwrap(), 4);
    w.commit(None).unwrap();
    assert_eq!(ix.documents().unwrap().iter().map(|d| (d.key.as_str(), d.lines)).collect::<Vec<_>>(), vec![("c:/a", 4)]);
    // a rollback drops an open document with everything queued
    w.begin_document("c:/z", "s", true).unwrap();
    w.rollback().unwrap();
    assert!(msg(w.end_document().unwrap_err()).contains("no open document"));
    w.commit(None).unwrap();
    assert_eq!(ix.documents().unwrap().len(), 1);
}

/// A user index of the layout before stage 7 is refused (rebuild), never
/// read as empty (a re-put would duplicate its lines).
#[test]
fn an_old_registry_layout_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    {
        let ix = create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = ix.writer(50_000_000, 1).unwrap();
        w.commit(Some("\u{1}se-user-docs:{}")).unwrap();
    }
    let e = open(dir.path()).err().unwrap().to_string();
    assert!(e.starts_with(REBUILD_PREFIX), "{e}");
}

#[test]
fn user_documents_are_searched_with_the_library_or_alone() {
    let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let lib = library(d1.path());
    let user = Arc::new(create_sample(d2.path(), IndexOptions::default()).unwrap());
    {
        let mut w = user.writer(50_000_000, 1).unwrap();
        let a = w.put_document("c:/a.pdf", "s1", &lines(&[("alpha one", 1), ("two", 1), ("alpha three", 2)])).unwrap();
        let b = w.put_document("c:/b.txt", "s2", &lines(&[("beta alpha", 0)])).unwrap();
        assert_eq!((a, b), (book("c:/a.pdf"), book("c:/b.txt")));
        w.commit(Some("host")).unwrap();
    }
    assert_eq!(user.committed_payload().unwrap().as_deref(), Some("host"));
    // the library never takes documents
    assert!(lib.writer(50_000_000, 1).unwrap().put_document("k", "s", &[]).is_err());

    let q = |sources| SearchRequest { groups: vec![word("alpha")], sources, ..Default::default() };
    assert_eq!(ids(&lib, q(Sources::All)), vec![10, 11]); // nothing attached
    lib.attach_user_index(Some(user.clone())).unwrap();
    let all = ids(&lib, q(Sources::All));
    assert_eq!(all, vec![10, 11, lid("c:/a.pdf", 0), lid("c:/a.pdf", 2), lid("c:/b.txt", 0)]);
    assert_eq!(ids(&lib, q(Sources::Own)), vec![10, 11]);
    assert_eq!(ids(&lib, q(Sources::Peers)), vec![lid("c:/a.pdf", 0), lid("c:/a.pdf", 2), lid("c:/b.txt", 0)]);
    // per-book counts and a book filter work across both
    let r = lib.search(&SearchRequest { books: Some(vec![book("c:/b.txt"), 1]), ..q(Sources::All) }).unwrap();
    assert_eq!(r.counts().books, vec![(1, 2), (book("c:/b.txt"), 1)]);
    // options go through SearchOptions too
    let o = SearchOptions { sources: Sources::Peers, ..opts_plain("alpha") };
    assert_eq!(lib.search_options(&o).unwrap().hits.len(), 3);

    let src = lib.line_sources(&[lid("c:/a.pdf", 2), lid("c:/a.pdf", 1), 10, lid("c:/b.txt", 0)]).unwrap();
    assert_eq!(src[0], Some(LineSource { key: "c:/a.pdf".into(), locator: 2, line: 2, stored: true }));
    assert_eq!(src[1].as_ref().unwrap().locator, 1);
    assert_eq!(src[2], None);
    assert_eq!(src[3].as_ref().unwrap().key, "c:/b.txt");
    assert_eq!(lib.line_texts(&[lid("c:/a.pdf", 2), 10]).unwrap(), vec![Some("alpha three".into()), None]);

    // replace keeps the book id, delete drops it, the list follows
    {
        let mut w = user.writer(50_000_000, 1).unwrap();
        assert_eq!(w.put_document("c:/a.pdf", "s3", &lines(&[("gamma", 5)])).unwrap(), book("c:/a.pdf"));
        assert_eq!(w.delete_documents(&["c:/b.txt".into(), "nope".into()]).unwrap(), 1);
        w.commit(None).unwrap();
    }
    let docs = lib.documents().unwrap();
    assert_eq!(docs, vec![DocInfo { key: "c:/a.pdf".into(), stamp: "s3".into(), book_id: book("c:/a.pdf"), lines: 1, stored: true }]);
    assert_eq!(ids(&lib, q(Sources::All)), vec![10, 11]);
    let g = SearchRequest { groups: vec![word("gamma")], ..Default::default() };
    assert_eq!(ids(&lib, g), vec![11, lid("c:/a.pdf", 0)]);
    // a merge keeps the registry (and the host payload)
    user.writer(50_000_000, 1).unwrap().merge_all().unwrap();
    assert_eq!(user.documents().unwrap().len(), 1);
    assert_eq!(user.committed_payload().unwrap(), None);
    // a rollback drops queued document changes
    {
        let mut w = user.writer(50_000_000, 1).unwrap();
        w.put_document("c:/z", "s", &lines(&[("zeta", 0)])).unwrap();
        w.rollback().unwrap();
        w.commit(None).unwrap();
    }
    assert_eq!(user.documents().unwrap().len(), 1);
    lib.attach_user_index(None).unwrap();
    assert!(lib.search(&q(Sources::Peers)).is_err());
}

/// Cross-line over the library and a user index: the user positions sit
/// at 2^62 + (document << 22) + line, so the cross-line bits over a range
/// reaching them must not be dense (it aborted on a 2^48-byte allocation).
#[test]
fn cross_line_reaches_user_documents() {
    let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let lib = library(d1.path());
    let user = Arc::new(create_sample(d2.path(), IndexOptions::default()).unwrap());
    {
        let mut w = user.writer(50_000_000, 1).unwrap();
        w.put_document("c:/a.txt", "s", &lines(&[("x delta", 0), ("alpha y", 0)])).unwrap();
        w.put_document("c:/b.txt", "s", &lines(&[("delta", 0), ("z", 0), ("alpha", 0)])).unwrap();
        w.commit(None).unwrap();
    }
    lib.attach_user_index(Some(user)).unwrap();
    let q = |sources| SearchOptions { cross_line: true, sources, ..opts_plain("delta alpha") };
    let hits = |sources| -> Vec<(u64, Option<u64>)> {
        lib.search_options(&q(sources)).unwrap().hits.iter().map(|h| (h.line_id, h.next_line_id)).collect()
    };
    // library lines 11 + 12 pair; its last line "delta" never continues
    // into a user document, nor one document into the next
    let user = (lid("c:/a.txt", 0), Some(lid("c:/a.txt", 1)));
    assert_eq!(hits(Sources::All), vec![(11, Some(12)), user]);
    assert_eq!(hits(Sources::Peers), vec![user]);
    assert_eq!(hits(Sources::Own), vec![(11, Some(12))]);
}

/// A quoted phrase over two adjacent user-document lines: the same rule
/// as the library (and Otzaria's text and PDF books).
#[test]
fn phrase_across_user_lines_follows_the_library_rule() {
    let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let lib = library(d1.path());
    let user = Arc::new(create_sample(d2.path(), IndexOptions::default()).unwrap());
    {
        let mut w = user.writer(50_000_000, 1).unwrap();
        w.put_document("c:/a.txt", "s", &lines(&[("x delta", 0), ("alpha y", 0)])).unwrap();
        w.commit(None).unwrap();
    }
    lib.attach_user_index(Some(user)).unwrap();
    let n = |query: &str, sources, cross_line| {
        let o = SearchOptions { cross_line, sources, ..opts_plain(&query) };
        lib.search_options(&o).unwrap().hits.len()
    };
    for cross in [false, true] {
        // the whole query one phrase: Otzaria's literal phrase search,
        // which always crosses a line (cross_line forced on), in the
        // library ("gamma alpha" + "delta") and in a user document
        assert_eq!(n("\"alpha delta\"", Sources::Own, cross), 1);
        assert_eq!(n("\"delta alpha\"", Sources::Peers, cross), 1);
        assert_eq!(n("\"delta alpha\"", Sources::All, cross), 1);
        // a phrase among other words is required within one line
        assert_eq!(n("\"delta alpha\" x", Sources::Peers, cross), 0);
        assert_eq!(n("\"x delta\" y", Sources::Peers, cross), 0);
    }
    // unquoted, the words pair across the break only with cross_line
    assert_eq!(n("delta alpha", Sources::Peers, false), 0);
    assert_eq!(n("delta alpha", Sources::Peers, true), 1);
}

/// The engine's FM-vs-walk switch is test-only inside the engine, so the
/// walk side is a twin set built without sidecars (auto repair off).
#[test]
fn fm_expansions_merge_both_indexes() {
    let build = |fm: bool| {
        let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let lib = library(d1.path());
        lib.set_fm_auto_repair(false);
        if fm {
            assert!(lib.build_fm_sidecar().unwrap());
        }
        let user = Arc::new(create_sample(d2.path(), IndexOptions::default()).unwrap());
        user.set_fm_auto_repair(false);
        let mut w = user.writer(50_000_000, 1).unwrap();
        w.put_document("k", "s", &lines(&[("malpha", 3)])).unwrap();
        w.merge_all().unwrap();
        if fm {
            assert!(user.build_fm_sidecar().unwrap());
        }
        lib.attach_user_index(Some(user)).unwrap();
        (d1, d2, lib)
    };
    let (_a1, _a2, fm) = build(true);
    let (_b1, _b2, walk) = build(false);
    let req = SearchRequest { groups: vec![GroupSpec::Wildcard { pattern: "*lpha".into(), ignore_quotes: false }], ..Default::default() };
    let with_fm = ids(&fm, req.clone());
    assert_eq!(with_fm, vec![10, 11, lid("k", 0)]);
    assert_eq!(ids(&walk, req.clone()), with_fm);
    // one cap over both indexes: the sidecars agree with the walk
    let capped = SearchRequest { max_expanded_terms: 1, ..req };
    let walked = ids(&walk, capped.clone());
    assert_eq!(ids(&fm, capped), walked);
    assert!(walked.len() < with_fm.len());
}

fn user_index(docs: &[(&str, &[(&str, u64)])], options: IndexOptions) -> (tempfile::TempDir, Arc<LineIndex>) {
    let dir = tempfile::tempdir().unwrap();
    let ix = Arc::new(create_sample(dir.path(), options).unwrap());
    let mut w = ix.writer(50_000_000, 1).unwrap();
    for (path, texts) in docs {
        w.put_document(path, "s", &lines(texts)).unwrap();
    }
    w.commit(None).unwrap();
    (dir, ix)
}

const POS: IndexOptions = IndexOptions { positions: true, keep_marks: false };

/// Documents spread over folders and indexes: unequal lengths and
/// frequencies, so a BM25 score depends on the global statistics.
#[allow(clippy::type_complexity)]
fn corpus() -> (Vec<(&'static str, Vec<(&'static str, u64)>)>, Vec<(&'static str, Vec<(&'static str, u64)>)>) {
    let a = vec![
        ("D:\\Torah\\a.docx", vec![("alpha beta gamma delta", 1), ("alpha alpha beta", 2), ("gamma only", 3)]),
        ("D:\\Torah\\sub\\b.pdf", vec![("beta alpha", 1), ("delta epsilon zeta eta theta alpha", 2)]),
    ];
    let b = vec![
        ("E:\\Books\\c.txt", vec![("alpha", 1), ("beta beta beta alpha", 2), ("x y z", 3), ("alpha beta", 4)]),
        ("E:\\Books\\d.txt", vec![("gamma alpha beta delta delta", 1)]),
    ];
    (a, b)
}

fn refs<'a>(v: &'a [(&'static str, Vec<(&'static str, u64)>)]) -> Vec<(&'static str, &'a [(&'static str, u64)])> {
    v.iter().map(|(p, l)| (*p, l.as_slice())).collect()
}

/// Any number of user indexes, no library: one search over the union
/// equals one combined index (hits, order, BM25 scores, counts).
#[test]
fn several_user_indexes_search_as_one_combined_index() {
    let (a, b) = corpus();
    let all: Vec<_> = a.iter().chain(&b).cloned().collect();
    let (_d1, ia) = user_index(&refs(&a), POS);
    let (_d2, ib) = user_index(&refs(&b), POS);
    let (_d3, combined) = user_index(&refs(&all), POS);
    ia.attach_user_indexes(vec![ib.clone()]).unwrap();
    for query in ["alpha", "alpha beta", "beta alpha delta", "*lpha", "gam*", "\"alpha beta\" delta"] {
        let o = SearchOptions { order: seforim_engine::ResultsOrder::Relevance, ..opts_plain(&query) };
        let (r1, r2) = (ia.search_options(&o).unwrap(), combined.search_options(&o).unwrap());
        let h1: Vec<u64> = r1.hits.iter().map(|h| h.line_id).collect();
        let h2: Vec<u64> = r2.hits.iter().map(|h| h.line_id).collect();
        assert!(!h1.is_empty(), "{query}");
        assert_eq!(h1, h2, "{query}");
        assert_eq!(r1.scores(), r2.scores(), "{query}: global BM25 scores");
        assert_eq!(r1.counts().books, r2.counts().books, "{query}");
    }
    // the set's documents, sources and library-only / user-only reads
    assert_eq!(ia.documents().unwrap().len(), 4);
    let q = |sources| SearchOptions { sources, ..opts_plain("alpha") };
    assert_eq!(ia.search_options(&q(Sources::Own)).unwrap().hits.len(), 4);
    assert_eq!(ia.search_options(&q(Sources::Peers)).unwrap().hits.len(), 8);
    assert_eq!(ia.search_options(&q(Sources::All)).unwrap().hits.len(), 8);
    // the same set behind a library: the library's hits first, user alone skips it
    let d4 = tempfile::tempdir().unwrap();
    let lib = library(d4.path());
    let (_d5, ic) = user_index(&refs(&a), POS);
    lib.attach_user_indexes(vec![ic, ib.clone()]).unwrap();
    assert_eq!(lib.search_options(&q(Sources::All)).unwrap().hits.len(), 10);
    assert_eq!(lib.search_options(&q(Sources::Peers)).unwrap().hits.len(), 8);
    assert_eq!(lib.search_options(&q(Sources::Own)).unwrap().hits.len(), 2);
    assert_eq!(lib.documents().unwrap().len(), 4);
    // detaching
    lib.attach_user_indexes(vec![]).unwrap();
    assert!(lib.search_options(&q(Sources::Peers)).is_err());
}

#[test]
fn path_prefix_filters_inside_one_index_and_across_indexes() {
    let (a, b) = corpus();
    let (_d1, ia) = user_index(&refs(&a), POS);
    let (_d2, ib) = user_index(&refs(&b), POS);
    ia.attach_user_indexes(vec![ib]).unwrap();
    let n = |prefixes: &[&str]| -> usize {
        let o = SearchOptions {
            group_prefixes: Some(prefixes.iter().map(|s| s.to_string()).collect()),
            ..opts_plain("alpha")
        };
        ia.search_options(&o).unwrap().hits.len()
    };
    assert_eq!(n(&["D:\\Torah"]), 4); // both separators, a folder
    assert_eq!(n(&["D:/Torah/sub"]), 2); // a nested folder inside one index
    assert_eq!(n(&["D:/Torah/sub/b.pdf"]), 2); // one file
    assert_eq!(n(&["D:/Tor"]), 0); // whole segments only
    assert_eq!(n(&["E:/Books", "D:/Torah/sub"]), 6); // several folders, two indexes
    assert_eq!(n(&["F:/none"]), 0);
    // the filter composes with a book filter and with the library
    let o = SearchOptions { group_prefixes: Some(vec!["D:/".into()]), ..opts_plain("alpha") };
    let docs = ia.documents().unwrap();
    let b_pdf = docs.iter().find(|d| d.key == "D:/Torah/sub/b.pdf").unwrap().book_id;
    let mut req = o.to_request(false).unwrap();
    req.books = Some(vec![b_pdf]);
    assert_eq!(ia.search(&req).unwrap().hits.len(), 2);
    // hits come back with their path and locator
    let o = SearchOptions { group_prefixes: Some(vec!["E:/Books/d.txt".into()]), ..opts_plain("alpha") };
    let r = ia.search_options(&o).unwrap();
    let src = ia.line_sources(&r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>()).unwrap();
    assert_eq!(src, vec![Some(LineSource { key: "E:/Books/d.txt".into(), locator: 1, line: 0, stored: true })]);
}

#[test]
fn the_path_is_an_indexed_facet_of_every_line() {
    use tantivy::query::TermQuery;
    use tantivy::schema::{Facet, IndexRecordOption};
    use tantivy::collector::Count;
    let (a, _) = corpus();
    let (_d1, ia) = user_index(&refs(&a), POS);
    let field = ia.field(PATH_FIELD).unwrap();
    let count = |facet: &str| {
        let q = TermQuery::new(tantivy::Term::from_facet(field, &Facet::from_text(facet).unwrap()), IndexRecordOption::Basic);
        ia.searcher().search(&q, &Count).unwrap()
    };
    assert_eq!(count("/D:/Torah"), 5);
    assert_eq!(count("/D:/Torah/sub"), 2);
    assert_eq!(count("/D:/Torah/a.docx"), 3);
}

#[test]
fn fm_expansions_merge_several_user_indexes() {
    let build = |docs: &[(&str, &[(&str, u64)])], fm: bool| {
        let (d, ix) = user_index(docs, POS);
        ix.set_fm_auto_repair(false);
        ix.writer(50_000_000, 1).unwrap().merge_all().unwrap();
        if fm {
            assert!(ix.build_fm_sidecar().unwrap());
        }
        (d, ix)
    };
    let set = |fm: bool| {
        let (d1, a) = build(&[("a/1", &[("malpha", 1), ("alpha", 1)])], fm);
        let (d2, b) = build(&[("b/1", &[("xalpha ralpha", 1)])], fm);
        a.attach_user_indexes(vec![b]).unwrap();
        (d1, d2, a)
    };
    let (_d1, _d2, a) = set(true);
    let (_w1, _w2, walk) = set(false);
    let (_d3, all) = build(&[("a/1", &[("malpha", 1), ("alpha", 1)]), ("b/1", &[("xalpha ralpha", 1)])], true);
    let req = SearchRequest { groups: vec![GroupSpec::Wildcard { pattern: "*lpha".into(), ignore_quotes: false }], ..Default::default() };
    let n = |ix: &LineIndex, r: &SearchRequest| ix.search(r).unwrap().hits.len();
    assert_eq!(n(&a, &req), 3);
    assert_eq!(n(&a, &req), n(&all, &req));
    // ONE cap over the set, as over one index; the walk agrees with the sidecars
    for cap in [1, 2, 3] {
        let capped = SearchRequest { max_expanded_terms: cap, ..req.clone() };
        let fm = (n(&a, &capped), n(&all, &capped));
        assert_eq!(fm.0, fm.1, "cap {cap}");
        assert_eq!(n(&walk, &capped), fm.0, "cap {cap}: walk");
    }
}

#[test]
fn a_document_without_stored_text_takes_its_text_from_the_host() {
    for positions in [true, false] {
        let options = IndexOptions { positions, keep_marks: false };
        let dir = tempfile::tempdir().unwrap();
        let ix = create_sample(dir.path(), options).unwrap();
        let mut w = ix.writer(50_000_000, 1).unwrap();
        w.put_document("w/word.docx", "s", &lines(&[("one alpha", 7), ("beta gamma alpha", 8)])).unwrap();
        w.put_document_opts("w/word2.docx", "s", &lines(&[("two alpha beta", 7)]), false).unwrap();
        w.commit(None).unwrap();
        let docs = ix.documents().unwrap();
        assert_eq!(docs.iter().filter(|d| d.stored).count(), 1);
        let mut r = ix.search_options(&opts_plain("alpha beta")).unwrap();
        let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
        assert_eq!(ids.len(), 2, "positions={positions}");
        let src = ix.line_sources(&ids).unwrap();
        let texts = ix.line_texts(&ids).unwrap();
        for ((s, t), id) in src.iter().zip(&texts).zip(&ids) {
            let s = s.as_ref().unwrap();
            // stored: the engine has the text; not stored: None, the host reads it by locator
            assert_eq!(t.is_some(), s.stored, "{id}");
        }
        // the host feeds the missing text exactly as for a library line: the snippet is located from it
        let host_text = "two alpha beta";
        let i = src.iter().position(|s| !s.as_ref().unwrap().stored).unwrap();
        assert_eq!(src[i].as_ref().unwrap().locator, 7);
        assert_eq!(texts[i], None);
        let snippet = r.session.locate(host_text).unwrap();
        assert!(!snippet.marks.is_empty(), "positions={positions}");
    }
}

#[test]
fn a_document_cannot_be_in_two_attached_indexes() {
    let (_d1, a) = user_index(&[("same/x.txt", &[("alpha", 1)])], POS);
    let (_d2, b) = user_index(&[("same\\x.txt", &[("alpha", 1)])], POS);
    let e = a.attach_user_indexes(vec![b]).unwrap_err().to_string();
    assert!(e.contains("two of the attached"), "{e}");
}

/// Two paths, `{left}<i>` and `{right}<j>`, with the same 40-bit document number (a birthday
/// search over about 2^20 paths each side).
fn colliding_paths(left: &str, right: &str) -> (String, String) {
    let mut seen = std::collections::HashMap::with_capacity(1 << 20);
    for i in 0..(1u32 << 20) {
        let p = format!("{left}{i}");
        seen.insert(doc_number(&p, 0), p);
    }
    for j in 0u64.. {
        let q = format!("{right}{j}");
        if let Some(p) = seen.get(&doc_number(&q, 0)) {
            return (p.clone(), q);
        }
    }
    unreachable!()
}

/// Paths whose numbers collide (found by search): puts into two open indexes never share
/// one, so attach and search work; a collision written while the other index was closed is
/// refused at attach and healed by a re-put.
#[test]
fn colliding_document_numbers_never_reach_the_host() {
    let (a1, a2) = colliding_paths("a/x", "a/y"); // inside one index
    let (a3, b1) = colliding_paths("a/z", "b/"); // across two open indexes
    let docs_a: [(&str, &[(&str, u64)]); 3] = [(&a1, &[("alpha one", 1)]), (&a2, &[("alpha two", 1)]), (&a3, &[("alpha seven", 1)])];
    let docs_b: [(&str, &[(&str, u64)]); 1] = [(&b1, &[("alpha three", 1)])];
    let (_d1, a) = user_index(&docs_a, POS);
    let (_d2, b) = user_index(&docs_b, POS);
    a.attach_user_indexes(vec![b.clone()]).unwrap();
    assert_eq!(a.documents().unwrap().len(), 4);
    let books: std::collections::BTreeSet<u64> = a.documents().unwrap().iter().map(|d| d.book_id).collect();
    assert_eq!(books.len(), 4, "four documents, four numbers");
    let o = opts_plain("alpha");
    let ids: std::collections::BTreeSet<u64> = a.search_options(&o).unwrap().hits.iter().map(|h| h.line_id).collect();
    assert_eq!(ids.len(), 4);
    // replacing a document keeps its number
    let before = a.documents().unwrap();
    {
        let mut w = a.writer(50_000_000, 1).unwrap();
        w.put_document(&a2, "s2", &lines(&[("alpha uno", 1)])).unwrap();
        w.commit(None).unwrap();
    }
    let after = a.documents().unwrap();
    assert_eq!(before.iter().find(|d| d.key == a2).unwrap().book_id, after.iter().find(|d| d.key == a2).unwrap().book_id);

    // written while the other index was closed: the collision is found at attach
    let (c1, d1) = colliding_paths("c/", "d/");
    let (dc, c) = user_index(&[(&c1, &[("alpha five", 1)])], POS);
    let c_no = c.documents().unwrap()[0].book_id;
    assert_eq!(c_no, USER_ID_BASE + doc_number(&c1, 0));
    drop(c);
    // d1 takes the number c1 has, in a fresh index d while c is closed (the pool no longer holds it)
    let dir_d = tempfile::tempdir().unwrap();
    let d = Arc::new(create_sample(dir_d.path(), IndexOptions { positions: true, keep_marks: false }).unwrap());
    {
        let mut w = d.writer(50_000_000, 1).unwrap();
        w.put_document(&d1, "s", &lines(&[("alpha six", 1)])).unwrap();
        w.commit(None).unwrap();
    }
    let c = Arc::new(open(dc.path()).unwrap());
    let e = d.attach_user_indexes(vec![c.clone()]).unwrap_err().to_string();
    assert!(e.contains("share one document number"), "{e}");
    // the re-put the message asks for picks a free number (c is open now, so the pool knows it)
    {
        let mut w = d.writer(50_000_000, 1).unwrap();
        w.put_document(&d1, "s", &lines(&[("alpha six", 1)])).unwrap();
        w.commit(None).unwrap();
    }
    d.attach_user_indexes(vec![c]).unwrap();
    assert_eq!(d.search_options(&o).unwrap().hits.len(), 2);
}

/// The opt-in per-hit score: BM25 over the union's global statistics, so a
/// set of user indexes scores every hit as one combined index does; off,
/// the search is what it was (same hits, same order, no scores).
#[test]
fn per_hit_scores_over_a_set_equal_one_combined_index() {
    let (a, b) = corpus();
    let all: Vec<_> = a.iter().chain(&b).cloned().collect();
    let (_d1, ia) = user_index(&refs(&a), POS);
    let (_d2, ib) = user_index(&refs(&b), POS);
    let (_d3, combined) = user_index(&refs(&all), POS);
    ia.attach_user_indexes(vec![ib]).unwrap();
    for query in ["alpha", "alpha beta", "beta alpha delta", "*lpha", "gam*", "\"alpha beta\""] {
        let o = opts_plain(&query);
        let scored = SearchOptions { with_scores: true, ..o.clone() };
        let (set, one) = (ia.search_options(&scored).unwrap(), combined.search_options(&scored).unwrap());
        let plain = ia.search_options(&o).unwrap();
        // the order is unchanged by the flag, and off there are no scores
        let ids = |r: &seforim_engine::SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
        assert_eq!(ids(&set), ids(&plain), "{query}: order unchanged");
        assert!(plain.scores().is_none(), "{query}: no scores when off");
        assert_eq!(ids(&set), ids(&one), "{query}");
        let (s1, s2) = (set.scores().unwrap(), one.scores().unwrap());
        assert_eq!(s1.len(), set.hits.len(), "{query}");
        assert_eq!(s1, s2, "{query}: scores equal one combined index");
        assert!(s1.iter().all(|&x| x > 0.0), "{query}: {s1:?}");
    }
    // the scores really depend on the length and frequency of the line
    let r = ia.search_options(&SearchOptions { with_scores: true, ..opts_plain("alpha") }).unwrap();
    let s = r.scores().unwrap();
    assert!(s.iter().any(|&x| x != s[0]), "{s:?}");
    // scoring one index alone (its own statistics) differs from the union's
    let alone = ia.search_options(&SearchOptions { with_scores: true, sources: Sources::Own, ..opts_plain("alpha") }).unwrap();
    assert_ne!(alone.scores().unwrap()[0], s[0]);
    // not combined with Otzaria's relevance order
    let both = SearchOptions { with_scores: true, order: seforim_engine::ResultsOrder::Relevance, ..opts_plain("alpha") };
    assert!(ia.search_options(&both).is_err());
    // streaming: the batches carry their scores
    let mut st = ia.search_streaming(&SearchOptions { with_scores: true, ..opts_plain("alpha") }.to_request(false).unwrap(), None).unwrap();
    st.pull(usize::MAX, None).unwrap();
    assert_eq!(st.scores().unwrap(), s);
}
