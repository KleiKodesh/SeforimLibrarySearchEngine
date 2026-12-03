//! The search engine proper, with no database code: the host owns the
//! corpus and feeds it.
//!
//! - [`LineIndex`] / [`LineWriter`]: create or open an index, add / delete
//!   lines, commit with a host payload (resume watermark, provenance)
//!   stored atomically with the documents. Positions are optional
//!   ([`IndexOptions`]).
//! - [`LineIndex::search_options`]: THE search API, one [`SearchOptions`]
//!   (query string + word options, per-word overrides). [`LineIndex::search`]
//!   takes the low-level [`SearchRequest`] it lowers to. Either returns
//!   every matching line in catalog order, plus a [`SnippetSession`] that locates FtsLib snippets in the texts the host
//!   fetches, applying the word-distance / order filters.

pub mod background_merge;
pub mod base64;
pub mod build_memory;
pub(crate) mod cross_line;
pub mod experiments;
#[cfg(test)]
mod fm_equivalence_tests;
pub mod fm_expand;
pub mod fm_index;
pub mod fm_sidecar;
pub mod index;
pub mod line_search;
pub mod options;
pub mod pools;
pub(crate) mod positioned;
pub mod relevance;
pub mod resort;
pub mod resources;
pub mod search;
pub(crate) mod section_scope;
pub mod semantic;
pub(crate) mod semantic_moves;
pub mod semantic_resolver;
pub(crate) mod stream;
#[cfg(test)]
mod substring_tests;
pub mod user_docs;

pub use fm_index::FmIndex;
pub use fm_sidecar::NOTICE_FM_SIDECAR_UNUSABLE;
/// Otzaria's user-regex kind of a query (see `hebrew_fts::user_regex::classify`).
pub use hebrew_fts::user_regex::classify as user_regex_kind;
/// Otzaria's `keep_second_of_paired_readings` (its query sanitizer): every
/// paired reading `(X) [Y]` becomes ` Y `. The query parser runs it; hosts
/// that number the query's words themselves run it first.
pub use hebrew_fts::word_rule::keep_second_of_paired_readings as reduce_paired_readings;
pub use index::{IndexOptions, LineDoc, LineIndex, LineWriter, LINE_FLAG_NO_CROSS};
pub use line_search::LineRegexStatus;
pub use options::{
    ExcludeOptions, PhraseOptions, ProximityBase, SearchOptions, WordMatchSpec, WordOptions,
};
pub use relevance::{ResultsOrder, NOTICE_RELEVANCE_NEEDS_POSITIONS};
pub use resort::{ResortProgressFn, ResortStage};
pub use search::{
    CancelToken, ExcludeSpec, GroupSpec, HitCounts, HitLines, KtivRulesSpec, PlacedHit,
    ProximitySpec, SearchInfo, SearchRequest, SearchResult, Snippet, SnippetSession, TypoModeSpec,
    WalkOptionsSpec, WordWindow, SNIPPET_FLAG_LEADING_ELLIPSIS, SNIPPET_FLAG_TRAILING_ELLIPSIS,
};
pub use user_docs::{DocInfo, DocLine, LineSource, Sources, USER_ID_BASE};

/// Engine errors.
#[derive(Debug)]
pub enum Error {
    Tantivy(tantivy::TantivyError),
    Io(std::io::Error),
    /// A request the index cannot serve (e.g. spacing without positions, an
    /// FM-index over a dictionary with more than 65534 distinct characters).
    Unsupported(String),
    /// The search was cancelled through its [`CancelToken`].
    Cancelled,
    /// A resume (`after_position`) carried a `resume_stamp` that is not the
    /// index's current order identity: the index changed between the
    /// pages, so the host must restart the search (issue #12).
    StaleResume,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Tantivy(e) => write!(f, "{e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Unsupported(m) => write!(f, "{m}"),
            Error::Cancelled => write!(f, "search cancelled"),
            Error::StaleResume => write!(f, "{STALE_RESUME_MESSAGE}"),
        }
    }
}

/// [`Error::StaleResume`]'s message; hosts recognize it by this prefix
/// (`stale resume:`).
pub const STALE_RESUME_MESSAGE: &str =
    "stale resume: the index changed since the first page (order stamp differs); restart the search";

impl std::error::Error for Error {}

impl From<tantivy::TantivyError> for Error {
    fn from(e: tantivy::TantivyError) -> Self {
        Error::Tantivy(e)
    }
}
impl From<tantivy::directory::error::OpenDirectoryError> for Error {
    fn from(e: tantivy::directory::error::OpenDirectoryError) -> Self {
        Error::Tantivy(e.into())
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// Engine result.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: u64, position: u64, book: u64, text: &str) -> LineDoc {
        LineDoc {
            line_id: id,
            position,
            book_id: book,
            text: text.into(),
            section_of: None,
            no_cross: false,
        }
    }

    fn word(w: &str, prefixes: bool) -> GroupSpec {
        GroupSpec::Word {
            word: w.into(),
            options: WalkOptionsSpec {
                grammar_prefixes: prefixes,
                ..Default::default()
            },
        }
    }

    fn build(dir: &std::path::Path, options: IndexOptions, lines: &[LineDoc]) -> LineIndex {
        let index = LineIndex::create(dir, options).unwrap();
        let mut w = index.writer(50_000_000, 2).unwrap();
        for l in lines {
            w.add(l).unwrap();
        }
        w.commit(Some("watermark=3")).unwrap();
        index
    }

    #[test]
    fn catalog_order_matched_words_snippets_and_payload() {
        let dir = tempfile::tempdir().unwrap();
        // ids out of catalog order: positions decide the order
        let index = build(
            dir.path(),
            IndexOptions::default(),
            &[
                line(1, 2, 2, "פירוש על התורה"),
                line(4, 0, 1, "והתורה ניתנה למשה"),
                line(6, 1, 1, "תורה צוה לנו משה"),
            ],
        );
        assert_eq!(
            index.committed_payload().unwrap().as_deref(),
            Some("watermark=3")
        );

        let mut result = index
            .search(&SearchRequest {
                groups: vec![word("תורה", true)],
                ..Default::default()
            })
            .unwrap();
        let ids: Vec<u64> = result.hits.iter().map(|h| h.line_id).collect();
        assert_eq!(ids, vec![4, 6, 1]);
        assert_eq!(result.hits[0].book_id, 1);

        let text = "והתורה ניתנה למשה";
        let s = result.session.locate(text).unwrap();
        assert_eq!(s.marks.len(), 3);
        let u16s: Vec<u16> = text.encode_utf16().collect();
        let (st, len, term) = (
            s.marks[0] as usize,
            s.marks[1] as usize,
            s.marks[2] as usize,
        );
        assert_eq!(String::from_utf16(&u16s[st..st + len]).unwrap(), "והתורה");
        assert_eq!(result.session.all_terms()[term], "והתורה");
        assert!(s.is_short(result.session.context_words()));

        // a host that widens a short snippet simply locates a longer text
        let w = result
            .session
            .locate("בראשית ברא והתורה ניתנה למשה תורה צוה")
            .unwrap();
        assert!(w.window_word_count > s.window_word_count);
        assert!(!result.session.take_new_terms().is_empty());
    }

    #[test]
    fn per_pair_gaps_run_as_span_query() {
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            IndexOptions::default(),
            &[
                line(1, 0, 1, "משה קק תורה קק קק קק סיני"), // משה–1–תורה–3–סיני
                line(2, 1, 1, "משה קק קק קק תורה סיני"),    // משה–3–תורה–0–סיני
            ],
        );
        let req = |gaps: Vec<u32>| SearchRequest {
            groups: vec![word("משה", false), word("תורה", true), word("סיני", false)],
            gaps: Some(gaps),
            ..Default::default()
        };
        // a –2– b –5– c: only line 1 (line 2 fails the first gap)
        let mut r = index.search(&req(vec![2, 5])).unwrap();
        assert_eq!(
            r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![1]
        );
        // sinks still feed snippets
        assert!(r.session.locate("משה קק תורה קק קק קק סיני").is_some());
        // a –3– b –0– c: only line 2
        let r = index.search(&req(vec![3, 0])).unwrap();
        assert_eq!(
            r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![2]
        );
        // wrong gap count is an error
        assert!(index.search(&req(vec![1])).is_err());

        // an index without positions refuses per-pair spacing clearly
        let dir2 = tempfile::tempdir().unwrap();
        let flat = build(
            dir2.path(),
            IndexOptions {
                positions: false,
                keep_marks: false,
            },
            &[line(1, 0, 1, "משה תורה")],
        );
        let err = flat
            .search(&SearchRequest {
                groups: vec![word("משה", false), word("תורה", false)],
                gaps: Some(vec![0]),
                ..Default::default()
            })
            .err()
            .unwrap();
        assert!(err.to_string().contains("positions"), "{err}");
    }

    /// Otzaria's word rule end to end, on both index flavours: the line ids a
    /// query finds (hits the locator confirms).
    #[test]
    fn otzaria_word_rules_on_both_flavours() {
        let long = "\u{05D0}".repeat(64); // 128 bytes: not indexed, one position
        let texts: Vec<String> = vec![
            "\u{05E4}.\u{05D1}.\u{05D9} \u{05D0}\u{05DE}\u{05E8}".into(),                       // 1: period joins
            "\u{05D0}[\u{05D1}]\u{05D2} \u{05D4}\u{05D5}".into(),                                // 2: brackets join
            "\u{05D3}\u{05D4}\u{200F}\u{05D5} \u{05D6}".into(),                                  // 3: bidi mark joins
            "abc\u{05D3}\u{05D4} Caf\u{00C9}".into(),                                             // 4: no script split
            "\u{05EA}\u{05D5}\u{05E1}' \u{05DB}\u{05EA}\u{05D1}".into(),                         // 5: trailing geresh
            "\u{05E8}\u{05E9}\u{201D}\u{05D9} \u{05D0}\u{05DE}\u{05E8}".into(),                  // 6: typographic quote
            "\u{FB2B}\u{05DC}\u{05D5}\u{05DD} \u{05E2}\u{05DC}\u{05D9}\u{05DB}\u{05DD}".into(),  // 7: presentation form
            "\u{05D5}\u{05D9}\u{05D0}\u{05DE}\u{05E8} (\u{05D4}\u{05D5}\u{05E6}\u{05D0}) [\u{05D4}\u{05D9}\u{05E6}\u{05D0}] \u{05D0}\u{05D5}\u{05EA}\u{05DD}".into(), // 8: paired reading
            format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"),        // 9: too long word
        ];
        let lines: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| line(i as u64 + 1, i as u64, 1, t))
            .collect();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &lines,
            );
            let found = |o: SearchOptions| -> Vec<u64> {
                let mut r = index.search_options(&o).unwrap();
                let hits: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
                hits.into_iter()
                    .filter(|&id| r.session.locate(&texts[id as usize - 1]).is_some())
                    .collect()
            };
            let q = |s: &str| {
                found(SearchOptions {
                    query: s.into(),
                    ..Default::default()
                })
            };
            let ordered = |s: &str, gaps: Vec<u32>| {
                found(SearchOptions {
                    query: s.into(),
                    proximity: Some(ProximitySpec::Ordered { gaps }),
                    ..Default::default()
                })
            };
            assert_eq!(q("\u{05E4}\u{05D1}\u{05D9}"), [1], "positions={positions}");
            assert_eq!(q("\u{05E4}.\u{05D1}.\u{05D9}"), [1]);
            assert_eq!(q("\u{05D0}\u{05D1}\u{05D2}"), [2]);
            assert_eq!(q("\u{05D3}\u{05D4}\u{05D5}"), [3]);
            assert_eq!(q("abc\u{05D3}\u{05D4}"), [4]);
            assert_eq!(q("abc"), Vec::<u64>::new());
            assert_eq!(q("caf\u{00E9}"), [4]);
            assert_eq!(q("\u{05EA}\u{05D5}\u{05E1}'"), [5]);
            assert_eq!(q("\u{05EA}\u{05D5}\u{05E1}"), [5]); // quote-free form
            assert_eq!(q("\u{05E8}\u{05E9}\"\u{05D9}"), [6]);
            assert_eq!(q("\u{05E8}\u{05E9}\u{05D9}"), [6]);
            assert_eq!(q("\u{05E9}\u{05DC}\u{05D5}\u{05DD}"), [7]);
            // the second reading at the first reading's position
            assert_eq!(
                ordered(
                    "\u{05D4}\u{05D9}\u{05E6}\u{05D0} \u{05D0}\u{05D5}\u{05EA}\u{05DD}",
                    vec![0]
                ),
                [8]
            );
            assert_eq!(
                ordered(
                    "\u{05D5}\u{05D9}\u{05D0}\u{05DE}\u{05E8} \u{05D4}\u{05D9}\u{05E6}\u{05D0}",
                    vec![0]
                ),
                [8]
            );
            assert_eq!(
                ordered(
                    "\u{05D5}\u{05D9}\u{05D0}\u{05DE}\u{05E8} \u{05D0}\u{05D5}\u{05EA}\u{05DD}",
                    vec![0]
                ),
                Vec::<u64>::new()
            );
            // a query paired reading keeps its second reading
            assert_eq!(ordered("\u{05D5}\u{05D9}\u{05D0}\u{05DE}\u{05E8} (\u{05D4}\u{05D5}\u{05E6}\u{05D0}) [\u{05D4}\u{05D9}\u{05E6}\u{05D0}] \u{05D0}\u{05D5}\u{05EA}\u{05DD}", vec![0, 0]), [8]);
            // a too long word keeps its one position
            let three = format!("\u{05DE}\u{05E9}\u{05D4} {long} \u{05EA}\u{05D5}\u{05E8}\u{05D4}");
            assert_eq!(ordered(&three, vec![0, 0]), [9]);
            assert_eq!(
                ordered(
                    "\u{05DE}\u{05E9}\u{05D4} \u{05EA}\u{05D5}\u{05E8}\u{05D4}",
                    vec![0]
                ),
                Vec::<u64>::new()
            );
            let fts = |s: &str| {
                found(SearchOptions {
                    query: s.into(),
                    max_word_distance: Some(0),
                    ..Default::default()
                })
            };
            assert_eq!(fts(&three), [9]);
            assert_eq!(
                fts("\u{05DE}\u{05E9}\u{05D4} \u{05EA}\u{05D5}\u{05E8}\u{05D4}"),
                Vec::<u64>::new()
            );
        }
    }

    #[test]
    fn distance_filter_without_positions() {
        // No positions stored: distance is validated from the text.
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            IndexOptions {
                positions: false,
                keep_marks: false,
            },
            &[
                line(1, 0, 1, "משה קבל תורה מסיני"),
                line(2, 1, 1, "משה אמר דבר אחד ואחר כך תורה"),
            ],
        );
        let reopened = LineIndex::open(dir.path()).unwrap();
        assert!(!reopened.options().positions);
        let mut result = reopened
            .search(&SearchRequest {
                groups: vec![word("משה", false), word("תורה", false)],
                max_word_distance: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.hits.len(), 2); // both contain both words
        assert!(result.session.locate("משה קבל תורה מסיני").is_some());
        assert!(result
            .session
            .locate("משה אמר דבר אחד ואחר כך תורה")
            .is_none());
        drop(index);
    }

    #[test]
    fn open_rejects_missing_malformed_or_mismatched_options() {
        let dir = tempfile::tempdir().unwrap();
        let options = IndexOptions {
            positions: false,
            keep_marks: false,
        };
        drop(build(dir.path(), options, &[line(1, 0, 1, "abc")]));
        let file = dir.path().join("engine_options.json");
        let good = std::fs::read_to_string(&file).unwrap();
        assert_eq!(LineIndex::open(dir.path()).unwrap().options(), options);
        let open_err = |content: Option<&str>| {
            match content {
                Some(c) => std::fs::write(&file, c).unwrap(),
                None => std::fs::remove_file(&file).unwrap(),
            }
            let e = LineIndex::open(dir.path())
                .err()
                .expect("must fail")
                .to_string();
            std::fs::write(&file, &good).unwrap();
            e
        };
        assert!(open_err(None).contains("cannot read the index options"));
        for bad in [
            "",
            "{",
            "null",
            r#"{"positions":false}"#,
            r#"{"positions":"no","keep_marks":false}"#,
            r#"{"positions":false,"keep_marks":false,"extra":1}"#,
        ] {
            assert!(
                open_err(Some(bad)).contains("malformed index options"),
                "{bad}"
            );
        }
        // options that disagree with the schema: positions on an index built without
        assert!(
            open_err(Some(r#"{"positions":true,"keep_marks":false}"#)).contains("does not match")
        );
        assert!(
            open_err(Some(r#"{"positions":false,"keep_marks":true}"#)).contains("does not match")
        );
        assert!(LineIndex::open(dir.path()).is_ok());
    }

    #[test]
    fn update_and_wildcard_slots() {
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            IndexOptions::default(),
            &[line(1, 0, 1, "שלום עליכם"), line(2, 1, 1, "שלומכם רב")],
        );
        let wildcard = |p: &str| GroupSpec::Wildcard {
            pattern: p.into(),
            ignore_quotes: false,
        };
        let result = index
            .search(&SearchRequest {
                groups: vec![wildcard("שלו*")],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.hits.len(), 2);

        // update line 2: delete + add new version
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.delete(2);
        w.add(&line(2, 1, 1, "ברכה רבה")).unwrap();
        w.commit(None).unwrap();
        let result = index
            .search(&SearchRequest {
                groups: vec![wildcard("שלו*")],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.hits.len(), 1);

        // OR group: either word satisfies the slot; marks name the one present
        let mut result = index
            .search(&SearchRequest {
                groups: vec![GroupSpec::Any {
                    alternatives: vec![word("ברכה", false), word("שלום", false)],
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.hits.len(), 2);
        let s = result.session.locate("ברכה רבה").unwrap();
        assert_eq!(result.session.all_terms()[s.marks[2] as usize], "ברכה");

        // fuzzy slot: שלם~1 reaches שלום (one insertion)
        let result = index
            .search(&SearchRequest {
                groups: vec![GroupSpec::Fuzzy {
                    word: "שלם".into(),
                    distance: 1,
                    ignore_quotes: false,
                    exact_quotes: false,
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.hits.len(), 1);

        // locate_many = locate one by one, term ids included
        let texts: Vec<String> = (0..100)
            .map(|i| {
                if i % 2 == 0 {
                    "ברכה רבה".to_string()
                } else {
                    "רבה ברכה".to_string()
                }
            })
            .collect();
        let refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
        let mut a = index
            .search(&SearchRequest {
                groups: vec![word("ברכה", false)],
                ..Default::default()
            })
            .unwrap();
        let mut b = index
            .search(&SearchRequest {
                groups: vec![word("ברכה", false)],
                ..Default::default()
            })
            .unwrap();
        let many = a.session.locate_many(&refs);
        let one: Vec<_> = refs.iter().map(|t| b.session.locate(t)).collect();
        assert_eq!(many, one);
        assert_eq!(a.session.all_terms(), b.session.all_terms());
        // byte-balanced chunks over very uneven lengths, non-matching lines,
        // and a second batch reusing the pooled locators: still identical
        let texts: Vec<String> = (0..997)
            .map(|i| match i % 5 {
                0 => format!("{}ברכה", "קק ".repeat(i * 7)),
                1 => "אין כאן".to_string(),
                2 => String::new(),
                3 => format!("רבה ברכה {}", "<b>א</b>ב&nbsp;".repeat(i % 50)),
                _ => "ברכה".repeat(i % 3 + 1),
            })
            .collect();
        let refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
        for _ in 0..2 {
            let many = a.session.locate_many(&refs);
            let one: Vec<_> = refs.iter().map(|t| b.session.locate(t)).collect();
            assert_eq!(many, one);
        }
        assert_eq!(a.session.all_terms(), b.session.all_terms());

        // a rejected wildcard skips its slot rather than failing the search
        let result = index
            .search(&SearchRequest {
                groups: vec![wildcard("ש*"), word("שלום", false)],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(result.hits.len(), 1);
    }

    /// The truncated flag: a walk that hits its 2000-term cap reports it, on
    /// the walk and on the FM-sidecar path alike; a walk under it does not.
    #[test]
    fn truncated_when_a_walk_hits_its_cap() {
        let letters: Vec<char> = ('a'..='z').collect();
        let mut words = Vec::new();
        'outer: for a in &letters {
            for b in &letters {
                for c in &letters {
                    words.push(format!("ab{a}{b}{c}"));
                    if words.len() == 2100 {
                        break 'outer;
                    }
                }
            }
        }
        let lines: Vec<LineDoc> = words
            .chunks(10)
            .enumerate()
            .map(|(i, w)| line(i as u64, i as u64, 1, &w.join(" ")))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions::default(), &lines);
        // the cap is per segment: merge to one (build indexes on two threads)
        let w = index.writer(50_000_000, 1).unwrap();
        w.merge_all().unwrap();
        let q = |s: &str| {
            index
                .search_options(&SearchOptions {
                    query: s.into(),
                    ..Default::default()
                })
                .unwrap()
        };
        let r = q("ab*");
        assert!(r.truncated());
        assert!(r.info().truncated);
        assert!(!q("abaa*").truncated());
        assert!(!q("abaaa").truncated());
        // the FM sidecar path (leading star) reports it too
        index.build_fm_sidecar().unwrap();
        assert!(q("*ab*").truncated());
        assert!(!q("*abaa").truncated());
    }

    /// The cap is a request option (issue #5): 3000 prefix forms of a word,
    /// cap 2000 truncates and still keeps the exact word; 0 = uncapped; a cap
    /// above the expansion does not truncate.
    #[test]
    fn expansion_cap_is_a_request_option() {
        let letters: Vec<char> = ('a'..='z').collect();
        let mut words = vec!["ab".to_string()];
        'outer: for a in &letters {
            for b in &letters {
                for c in &letters {
                    words.push(format!("{a}{b}{c}ab"));
                    if words.len() == 3001 {
                        break 'outer;
                    }
                }
            }
        }
        // one word per line: the hits are the kept terms
        let lines: Vec<LineDoc> = words
            .iter()
            .enumerate()
            .map(|(i, w)| line(i as u64, i as u64, 1, w))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions::default(), &lines);
        let q = |s: &str, cap: Option<usize>| {
            let mut o = SearchOptions {
                query: s.into(),
                ..Default::default()
            };
            if let Some(cap) = cap {
                o.max_expanded_terms = cap;
            }
            index.search_options(&o).unwrap()
        };
        // "*ab" (leading star: the FM path on a merged index, else the walk)
        for merged in [false, true] {
            if merged {
                index.writer(50_000_000, 1).unwrap().merge_all().unwrap();
                index.build_fm_sidecar().unwrap();
            }
            let r = q("*ab", None);
            assert!(r.truncated(), "merged {merged}");
            assert_eq!(r.hits.len(), 2000, "merged {merged}");
            assert!(
                r.hits.iter().any(|h| h.line_id == 0),
                "exact word kept, merged {merged}"
            );
            let r = q("*ab", Some(0));
            assert!(!r.truncated());
            assert_eq!(r.hits.len(), 3001);
            assert!(!q("*ab", Some(3500)).truncated());
            let r = q("*ab", Some(10));
            assert!(r.truncated());
            assert_eq!(r.hits.len(), 10);
        }
    }

    /// One cap across all segments (issue #5): the same query keeps the same
    /// terms and hits on an index split into segments and on the merged one,
    /// though a per-segment cap would keep a different term in segment 2.
    #[test]
    fn expansion_cap_ignores_segment_layout() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        let batches: [&[&str]; 3] = [&["abc", "abd", "abef"], &["abg", "abh"], &["abg", "abg"]];
        let mut id = 0;
        for batch in batches {
            for text in batch {
                w.add(&line(id, id, 1, text)).unwrap();
                id += 1;
            }
            w.commit(None).unwrap();
        }
        let run = || {
            let o = SearchOptions {
                query: "ab*".into(),
                max_expanded_terms: 3,
                ..Default::default()
            };
            let r = index.search_options(&o).unwrap();
            let mut ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
            ids.sort_unstable();
            (ids, r.truncated())
        };
        let split = run();
        // abc, abd, abg (three lines): abh is left out
        assert_eq!(split, (vec![0, 1, 3, 5, 6], true));
        w.merge_all().unwrap();
        assert_eq!(run(), split);
    }

    #[test]
    fn min_groups_partial_matching() {
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            IndexOptions::default(),
            &[
                line(1, 0, 1, "משה קבל תורה בהר סיני"), // משה, תורה, סיני
                line(2, 1, 1, "תורה צוה לנו"),          // תורה
                line(3, 2, 1, "סיני ואז משה"),          // סיני, משה (reverse order)
                line(4, 3, 1, "דבר אחר"),
            ],
        );
        let groups = || vec![word("משה", false), word("תורה", false), word("סיני", false)];
        // all (None): only line 1
        let r = index
            .search(&SearchRequest {
                groups: groups(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![1]
        );
        // mostWords = 3/2 + 1 = 2: lines 1 and 3; order/distance ignored
        let mut r = index
            .search(&SearchRequest {
                groups: groups(),
                min_groups: Some(2),
                require_ordered: true,
                max_word_distance: Some(0),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![1, 3]
        );
        let s = r.session.locate("סיני ואז משה").unwrap();
        assert_eq!(s.marks.len(), 6);
        assert_eq!(s.word_distance, 1);
        // tightest 2-group window in line 1: "משה קבל תורה" (strict-< tie: earliest)
        let s1 = r.session.locate("משה קבל תורה בהר סיני").unwrap();
        assert_eq!(s1.word_distance, 1);
        // marks cover every query term inside the context-expanded window
        assert_eq!(s1.marks.len(), 9);
        // anyWord = 1: lines 1, 2, 3
        let r = index
            .search(&SearchRequest {
                groups: groups(),
                min_groups: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.hits.len(), 3);
        // a group with no indexed term does not sink the others
        let mut g = groups();
        g.push(word("זזזזז", false));
        let r = index
            .search(&SearchRequest {
                groups: g,
                min_groups: Some(3),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(),
            vec![1]
        );
        // min >= n means all
        let r = index
            .search(&SearchRequest {
                groups: groups(),
                min_groups: Some(7),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.hits.len(), 1);
    }

    #[test]
    fn exclude_negative_query() {
        let dir = tempfile::tempdir().unwrap();
        let docs = vec![
            line(1, 0, 1, "משה קבל תורה מסיני"),
            line(2, 1, 1, "תורה ברכה גדולה"),
            line(3, 2, 1, "ברכה תורה"),
            line(4, 3, 1, "תורה בלי כלום"),
            line(5, 4, 1, "ברכה ואז הרבה מילים ואז תורה"),
            line(6, 5, 1, "ברכה תורה בלי כותרת"),
            line(7, 6, 1, "תורה סתם"),
        ];
        let index = build(dir.path(), IndexOptions::default(), &docs);
        let ids = |r: &SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
        let req = |ex: ExcludeSpec| SearchRequest {
            groups: vec![word("תורה", false)],
            exclude: Some(ex),
            ..Default::default()
        };
        // one excluded word: query-level
        let r = index
            .search(&req(ExcludeSpec {
                groups: vec![word("ברכה", false)],
                ..Default::default()
            }))
            .unwrap();
        assert_eq!(ids(&r), vec![1, 4, 7]);
        // two words, no limit: query-level AND
        let r = index
            .search(&req(ExcludeSpec {
                groups: vec![word("ברכה", false), word("ואז", false)],
                ..Default::default()
            }))
            .unwrap();
        assert_eq!(ids(&r), vec![1, 2, 3, 4, 6, 7]);
        // two words bound by distance 0: checked on the text at locate time
        let mut r = index
            .search(&req(ExcludeSpec {
                groups: vec![word("ברכה", false), word("תורה", false)],
                max_word_distance: Some(0),
                ..Default::default()
            }))
            .unwrap();
        // decided from the positions during the search (issue #21): the
        // hits are the lines the locator passes
        let want: Vec<u64> = docs
            .iter()
            .filter(|d| r.session.locate(&d.text).is_some())
            .map(|d| d.line_id)
            .collect();
        assert!(want.len() < 7);
        assert_eq!(ids(&r), want);
        assert!(r.session.locate("ברכה תורה").is_none()); // adjacent: excluded
        assert!(r.session.locate("תורה ברכה גדולה").is_none()); // adjacent, any order
        assert!(r.session.locate("ברכה ואז הרבה מילים ואז תורה").is_some()); // too far apart
        let many = r.session.locate_many(&["ברכה תורה", "משה קבל תורה מסיני"]);
        assert!(many[0].is_none() && many[1].is_some());
        // ordered: ברכה then תורה only
        let mut r = index
            .search(&req(ExcludeSpec {
                groups: vec![word("ברכה", false), word("תורה", false)],
                max_word_distance: Some(0),
                require_ordered: true,
                ..Default::default()
            }))
            .unwrap();
        assert!(r.session.locate("ברכה תורה").is_none());
        assert!(r.session.locate("תורה ברכה גדולה").is_some());
        // per-pair spacing: span query, query-level
        let r = index
            .search(&req(ExcludeSpec {
                groups: vec![word("ברכה", false), word("תורה", false)],
                gaps: Some(vec![0]),
                require_ordered: true,
                ..Default::default()
            }))
            .unwrap();
        assert_eq!(ids(&r), vec![1, 2, 4, 5, 7]);
        // an excluded word with no indexed form excludes nothing
        let r = index
            .search(&req(ExcludeSpec {
                groups: vec![word("זזזזז", false)],
                ..Default::default()
            }))
            .unwrap();
        assert_eq!(r.hits.len(), 7);
    }

    /// Issue #39: a word in one spelling of the divine name (full, or the
    /// U+05E7 / U+05D3 placeholders, up to two prefixes) also finds and
    /// marks the other spellings, always (no option), plain words and quoted
    /// phrases, on both index flavours.
    #[test]
    fn divine_name_spellings_match_each_other() {
        let full = "\u{05D9}\u{05D4}\u{05D5}\u{05D4}";
        let qof = "\u{05D9}\u{05E7}\u{05D5}\u{05E7}";
        let dalet = "\u{05D9}\u{05D3}\u{05D5}\u{05D3}";
        let ab = "\u{05D0}\u{05D1}";
        let texts = [
            format!("{ab} {full}"),                                   // 1
            format!("{ab} {qof}"),                                    // 2
            format!("{ab} \u{05D5}{dalet}"),                          // 3: with a prefix
            format!("{qof} {ab}"),                                    // 4: out of phrase order
            format!("{ab} \u{05D9}\u{05E7}\u{05D5}\u{05D3}"),         // 5: mixed, no name
            format!("{ab} \u{05D9}\u{05D9}"),                         // 6: double yod
            format!("{ab} \u{05D0}\u{05DC}\u{05E7}\u{05D9}\u{05DD}"), // 7: Elohim placeholder
            format!("{ab} \u{05D4}\u{05D9}\u{05D9}"), // 8: he + double yod, another word
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| line(i as u64 + 1, i as u64, 1, t))
            .collect();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            let run = |q: String| -> Vec<(u64, Vec<String>)> {
                let mut r = index
                    .search_options(&SearchOptions {
                        query: q,
                        ..Default::default()
                    })
                    .unwrap();
                let hits = r.hits.clone();
                hits.into_iter()
                    .filter_map(|h| {
                        let s = r.session.locate(&texts[h.line_id as usize - 1])?;
                        let terms = r.session.all_terms().to_vec();
                        Some((
                            h.line_id,
                            s.marks
                                .chunks(3)
                                .map(|m| terms[m[2] as usize].clone())
                                .collect(),
                        ))
                    })
                    .collect()
            };
            let ids = |v: &[(u64, Vec<String>)]| v.iter().map(|x| x.0).collect::<Vec<_>>();
            for q in [full, qof, dalet] {
                let r = run(q.to_string());
                assert_eq!(ids(&r), [1, 2, 4, 6], "positions={positions}");
                assert_eq!(r[0].1, vec![full.to_string()]);
                assert_eq!(r[1].1, vec![qof.to_string()]);
            }
            // Elohim with he finds the qof placeholder
            assert_eq!(
                ids(&run("\u{05D0}\u{05DC}\u{05D4}\u{05D9}\u{05DD}".to_string())),
                [7],
                "positions={positions}"
            );
            // a prefixed query word maps with its prefix
            assert_eq!(
                ids(&run(format!("\u{05D5}{full}"))),
                [3],
                "positions={positions}"
            );
            // a quoted phrase follows too, in order
            assert_eq!(
                ids(&run(format!("\"{ab} {dalet}\""))),
                [1, 2, 6],
                "positions={positions}"
            );
        }
    }

    /// Options are per word: a negative word takes the global word options
    /// as its default and has its own overrides, alternatives and phrase
    /// alternatives, on both index flavours.
    /// Issue #10: unmarked alternatives (Otzaria's blacklisted dictionary
    /// forms) add hits, also next to a fuzzy word, but are not marked
    /// unless a marked word of the search matched the same term.
    #[test]
    fn unmarked_alternatives_match_without_marks() {
        let torah = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";
        let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
        let moshe = "\u{05DE}\u{05E9}\u{05D4}";
        let texts = [
            format!("{torah} \u{05D0}\u{05D1}"),  // 1: the word
            format!("{shalom} \u{05D0}\u{05D1}"), // 2: the unmarked form
            format!("{moshe} \u{05D0}\u{05D1}"),  // 3: a plain alternative
            format!("{torah} {shalom}"),          // 4: both
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| line(i as u64 + 1, i as u64, 1, t))
            .collect();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            // (line id, marked terms) of every passing hit
            let run = |o: &SearchOptions| -> Vec<(u64, Vec<String>)> {
                let mut r = index.search_options(o).unwrap();
                let hits = r.hits.clone();
                hits.into_iter()
                    .filter_map(|h| {
                        let s = r.session.locate(&texts[h.line_id as usize - 1])?;
                        let terms = r.session.all_terms().to_vec();
                        Some((
                            h.line_id,
                            s.marks
                                .chunks(3)
                                .map(|m| terms[m[2] as usize].clone())
                                .collect(),
                        ))
                    })
                    .collect()
            };
            for query in [torah.to_string(), format!("{torah}~1")] {
                let w = WordOptions {
                    alternatives: vec![moshe.into()],
                    unmarked_alternatives: vec![shalom.into()],
                    ..Default::default()
                };
                let o = SearchOptions {
                    query: query.clone(),
                    words: [(0, w)].into_iter().collect(),
                    ..Default::default()
                };
                assert_eq!(
                    run(&o),
                    [
                        (1, vec![torah.to_string()]),
                        (2, vec![]),
                        (3, vec![moshe.to_string()]),
                        (4, vec![torah.to_string()]),
                    ],
                    "positions={positions} {query}"
                );
                // the same form also a marked alternative: marked
                let w = WordOptions {
                    alternatives: vec![shalom.into()],
                    unmarked_alternatives: vec![shalom.into()],
                    ..Default::default()
                };
                let o = SearchOptions {
                    query: query.clone(),
                    words: [(0, w)].into_iter().collect(),
                    ..Default::default()
                };
                assert_eq!(
                    run(&o)[1],
                    (2, vec![shalom.to_string()]),
                    "positions={positions} {query}"
                );
            }
        }
    }

    /// Issue #10: dictionary forms (lexical_forms) join a fuzzy word's slot
    /// and, in Otzaria's lexical fuzzy query, rank in its lexical tier:
    /// exact word (1000 + BM25) > form (30) > edit-distance neighbour (1).
    /// A word's own cap limits its own expansion.
    #[test]
    fn lexical_forms_rank_in_the_lexical_tier() {
        let torah = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";
        let torat = "\u{05EA}\u{05D5}\u{05E8}\u{05EA}";
        let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
        let other = "\u{05D0}\u{05D1}";
        let texts = [
            format!("{torat} {other}"),  // 1: fuzzy neighbour
            format!("{shalom} {other}"), // 2: dictionary form
            format!("{torah} {other}"),  // 3: the word
            format!("{other} {other}"),  // 4: nothing
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| line(i as u64 + 1, i as u64, 1, t))
            .collect();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            let ids = |o: &SearchOptions| -> Vec<u64> {
                index
                    .search_options(o)
                    .unwrap()
                    .hits
                    .iter()
                    .map(|h| h.line_id)
                    .collect()
            };
            let forms = WordOptions {
                lexical_forms: vec![shalom.into()],
                ..Default::default()
            };
            let o = SearchOptions {
                query: format!("{torah}~1"),
                words: [(0, forms.clone())].into_iter().collect(),
                order: crate::ResultsOrder::Relevance,
                lexical_fuzzy: true,
                ..Default::default()
            };
            assert_eq!(ids(&o), [3, 2, 1], "positions={positions}");
            // catalog order: the same hits
            assert_eq!(
                ids(&SearchOptions {
                    order: crate::ResultsOrder::Catalog,
                    ..o.clone()
                }),
                [1, 2, 3]
            );
            // the form is marked (an unmarked form is not: see unmarked_alternatives)
            let mut r = index.search_options(&o).unwrap();
            let s = r.session.locate(&texts[1]).unwrap();
            assert_eq!(r.session.all_terms()[s.marks[2] as usize], shalom);
            // the word's own cap: one term for the fuzzy word (the exact word
            // keeps its slot), the form still searched
            let capped = WordOptions {
                max_expanded_terms: Some(1),
                ..forms
            };
            let o = SearchOptions {
                words: [(0, capped)].into_iter().collect(),
                ..o
            };
            let r = index.search_options(&o).unwrap();
            assert!(r.truncated(), "positions={positions}");
            assert_eq!(r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>(), [3, 2]);
        }
    }

    #[test]
    fn exclude_words_have_their_own_options() {
        let torah = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";
        let beracha = "\u{05D1}\u{05E8}\u{05DB}\u{05D4}";
        let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
        let moshe = "\u{05DE}\u{05E9}\u{05D4}";
        let rabbenu = "\u{05E8}\u{05D1}\u{05E0}\u{05D5}";
        let texts = [
            format!("{torah} \u{05D5}{beracha}"), // 1: ve-beracha
            format!("{torah} {beracha}"),         // 2
            format!("{torah} \u{05D2}\u{05D3}\u{05D5}\u{05DC}\u{05D4}"), // 3: gedola
            format!("{torah} {moshe} {rabbenu}"), // 4: the phrase
            format!("{torah} {shalom}"),          // 5
            format!("{rabbenu} {torah} {moshe}"), // 6: phrase words, wrong order
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| line(i as u64 + 1, i as u64, 1, t))
            .collect();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            // the lines that pass: hits whose snippet locates
            let passing = |o: &SearchOptions| -> Vec<u64> {
                let mut r = index.search_options(o).unwrap();
                let hits = r.hits.clone();
                hits.into_iter()
                    .filter(|h| r.session.locate(&texts[h.line_id as usize - 1]).is_some())
                    .map(|h| h.line_id)
                    .collect()
            };
            let search = |prefixes: bool, ex: ExcludeOptions| SearchOptions {
                query: torah.into(),
                grammar_prefixes: prefixes,
                exclude: Some(ex),
                ..Default::default()
            };
            let ex = |words: &[(usize, WordOptions)]| ExcludeOptions {
                query: beracha.into(),
                words: words.iter().cloned().collect(),
                ..Default::default()
            };
            let prefixes = |on: bool| WordOptions {
                grammar_prefixes: Some(on),
                ..Default::default()
            };
            // no override: the global options (off) are the default
            assert_eq!(
                passing(&search(false, ex(&[]))),
                [1, 3, 4, 5, 6],
                "positions={positions}"
            );
            // inherited when on
            assert_eq!(
                passing(&search(true, ex(&[]))),
                [3, 4, 5, 6],
                "positions={positions}"
            );
            // the negative word's own option, either way
            assert_eq!(
                passing(&search(false, ex(&[(0, prefixes(true))]))),
                [3, 4, 5, 6],
                "positions={positions}"
            );
            assert_eq!(
                passing(&search(true, ex(&[(0, prefixes(false))]))),
                [1, 3, 4, 5, 6],
                "positions={positions}"
            );
            // alternatives join the negative word's slot
            let alt = WordOptions {
                alternatives: vec![shalom.into()],
                ..Default::default()
            };
            assert_eq!(
                passing(&search(false, ex(&[(0, alt)]))),
                [1, 3, 4, 6],
                "positions={positions}"
            );
            // phrase alternatives of the negative query: adjacent, in order
            let with_phrase = ExcludeOptions {
                query: "\u{05D2}\u{05D3}\u{05D5}\u{05DC}\u{05D4}".into(),
                phrase_alternatives: vec![PhraseOptions {
                    query: format!("{moshe} {rabbenu}"),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let o = search(false, with_phrase);
            assert_eq!(passing(&o), [1, 2, 5, 6], "positions={positions}");
            // the text-level phrase makes counts need the texts
            assert_eq!(
                index.search_options(&o).unwrap().count_needs_text(),
                !positions,
                "positions={positions}"
            );
            // a one-word phrase is excluded in the query
            let one = ExcludeOptions {
                phrase_alternatives: vec![PhraseOptions {
                    query: shalom.into(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            assert_eq!(
                passing(&search(false, one)),
                [1, 2, 3, 4, 6],
                "positions={positions}"
            );
        }
    }

    #[test]
    fn phrase_alternatives_or_with_main_query() {
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &[
                    line(1, 0, 1, "כתב רמב\"ם בהלכות"),
                    line(2, 1, 1, "אמר רבי משה בן מיימון כך"),
                    line(3, 2, 1, "רבי יוסי בן משה מיימון"), // words, not the phrase
                    line(4, 3, 1, "דבר אחר"),
                ],
            );
            let phrase = |ws: &[&str]| ws.iter().map(|w| word(w, false)).collect::<Vec<_>>();
            let mut r = index
                .search(&SearchRequest {
                    groups: vec![GroupSpec::Word {
                        word: "רמב\"ם".into(),
                        options: WalkOptionsSpec::default(),
                    }],
                    phrase_alternatives: vec![phrase(&["רבי", "משה", "בן", "מיימון"])],
                    ..Default::default()
                })
                .unwrap();
            let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
            if positions {
                assert_eq!(ids, vec![1, 2], "span phrase");
            } else {
                // without positions line 3 is a candidate; the text check drops it
                assert_eq!(ids, vec![1, 2, 3]);
            }
            assert!(r.session.locate("כתב רמב\"ם בהלכות").is_some());
            let s = r.session.locate("אמר רבי משה בן מיימון כך").unwrap();
            assert_eq!(s.marks.len(), 12);
            let terms: Vec<String> = s
                .marks
                .chunks(3)
                .map(|m| r.session.all_terms()[m[2] as usize].clone())
                .collect();
            assert_eq!(terms, vec!["רבי", "משה", "בן", "מיימון"]);
            assert!(r.session.locate("רבי יוסי בן משה מיימון").is_none());
            let many = r
                .session
                .locate_many(&["כתב רמב\"ם בהלכות", "רבי יוסי בן משה מיימון"]);
            assert!(many[0].is_some() && many[1].is_none());
        }
        // main query that cannot match: the phrase alone still answers
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            IndexOptions::default(),
            &[line(1, 0, 1, "רבי משה בן מיימון")],
        );
        let mut r = index
            .search(&SearchRequest {
                groups: vec![word("זזזזז", false)],
                phrase_alternatives: vec![vec![word("משה", false), word("בן", false)]],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.hits.len(), 1);
        assert!(r.session.locate("רבי משה בן מיימון").is_some());
    }

    #[test]
    fn books_filter() {
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &[
                    line(1, 0, 1, "תורה ברכה"),
                    line(2, 1, 2, "תורה סתם"),
                    line(3, 2, 3, "רבי משה בן מיימון"),
                    line(4, 3, 2, "רבי משה בן מיימון"),
                    line(5, 4, 3, "תורה ברכה"),
                ],
            );
            let ids = |r: &SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
            let req = |books: Option<Vec<u64>>| SearchRequest {
                groups: vec![word("תורה", false)],
                books,
                ..Default::default()
            };
            assert_eq!(ids(&index.search(&req(None)).unwrap()), vec![1, 2, 5]);
            assert_eq!(
                ids(&index.search(&req(Some(vec![2, 3]))).unwrap()),
                vec![2, 5]
            );
            assert!(index.search(&req(Some(vec![]))).unwrap().hits.is_empty());
            // with exclusion
            let r = index
                .search(&SearchRequest {
                    exclude: Some(ExcludeSpec {
                        groups: vec![word("ברכה", false)],
                        ..Default::default()
                    }),
                    ..req(Some(vec![1, 2]))
                })
                .unwrap();
            assert_eq!(ids(&r), vec![2]);
            // with phrase alternatives
            let r = index
                .search(&SearchRequest {
                    phrase_alternatives: vec![vec![word("משה", false), word("בן", false)]],
                    ..req(Some(vec![2]))
                })
                .unwrap();
            assert_eq!(ids(&r), vec![2, 4]);
            assert!(r.hits.iter().all(|h| h.book_id == 2));
        }
    }

    /// A book filter / position ranges on the catalog-ordered segment jump
    /// between the scope's doc ranges (`scope_doc_ranges`); the hits must be
    /// those of the plain per-hit check (the scan off).
    #[test]
    fn scoped_scan_equals_the_per_hit_check() {
        let docs: Vec<LineDoc> = (0..400u64)
            .map(|i| {
                line(
                    i + 1,
                    i,
                    1 + i / 7,
                    if i % 3 == 0 {
                        "alpha beta"
                    } else {
                        "alpha gamma"
                    },
                )
            })
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            IndexOptions {
                positions: true,
                keep_marks: false,
            },
            &docs,
        );
        index.writer(50_000_000, 1).unwrap().merge_all().unwrap();
        index.reload().unwrap();
        assert!(index.catalog_ordered(&index.reader.searcher()));
        let ids = |r: &SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
        let cases: Vec<(Option<Vec<u64>>, Option<Vec<(u64, u64)>>, Option<u64>)> = vec![
            (Some(vec![1]), None, None),
            (Some(vec![57, 3, 30, 31, 999]), None, None),
            (Some(vec![10, 40]), None, Some(100)),
            (None, Some(vec![(5, 9), (200, 260), (250, 300)]), None),
            (
                Some(vec![2, 20, 40]),
                Some(vec![(0, 150), (270, 280)]),
                None,
            ),
            (Some(vec![]), None, None),
            (Some(vec![58]), None, None),
        ];
        for (books, ranges, after) in cases {
            for word_ in ["alpha", "beta"] {
                let req = SearchRequest {
                    groups: vec![word(word_, false)],
                    books: books.clone(),
                    position_ranges: ranges.clone(),
                    after_position: after,
                    ..Default::default()
                };
                index
                    .test_only_no_scan
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                let plain = ids(&index.search(&req).unwrap());
                index
                    .test_only_no_scan
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                let scanned = ids(&index.search(&req).unwrap());
                assert_eq!(scanned, plain, "{books:?} {ranges:?} {after:?} {word_}");
            }
        }
    }

    /// `skip_positions` (FtsLib's `skipPositions`): a line at a set position
    /// is no hit, on the scan, the collected path and both index flavours,
    /// with a book filter too; the bitmap comes as base64 in the options.
    #[test]
    fn skip_positions_drop_held_lines() {
        let docs: Vec<LineDoc> = (0..120u64)
            .map(|i| line(i + 1, i, 1 + i / 10, "alpha beta"))
            .collect();
        let mut bits = vec![0u8; 16];
        for p in (0..120u64).filter(|p| p % 3 == 0) {
            bits[(p >> 3) as usize] |= 1 << (p & 7);
        }
        let skip = crate::search::PositionSet(std::sync::Arc::new(bits));
        let parsed: crate::options::SearchOptions = serde_json::from_value(serde_json::json!({
            "query": "alpha",
            "skip_positions": crate::base64::encode(&skip.0),
        }))
        .unwrap();
        assert_eq!(parsed.skip_positions.as_ref(), Some(&skip));
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            index.writer(50_000_000, 1).unwrap().merge_all().unwrap();
            index.reload().unwrap();
            let ids = |r: &SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
            for books in [None, Some(vec![2u64, 5])] {
                let want: Vec<u64> = docs
                    .iter()
                    .filter(|d| {
                        d.position % 3 != 0 && books.as_ref().is_none_or(|b| b.contains(&d.book_id))
                    })
                    .map(|d| d.line_id)
                    .collect();
                for no_scan in [false, true] {
                    index
                        .test_only_no_scan
                        .store(no_scan, std::sync::atomic::Ordering::Relaxed);
                    let r = index
                        .search(&SearchRequest {
                            groups: vec![word("alpha", false)],
                            books: books.clone(),
                            skip_positions: Some(skip.clone()),
                            ..Default::default()
                        })
                        .unwrap();
                    assert_eq!(
                        ids(&r),
                        want,
                        "positions={positions} books={books:?} no_scan={no_scan}"
                    );
                }
            }
        }
    }

    /// An updated line (delete + add) must come back only in its new
    /// version, also when its segment keeps other live docs. Search used to
    /// collect through `for_each_no_score`, which does not skip deleted
    /// docs: with both lines in one segment (one indexing thread) the old
    /// version was found. It looked like a 1-in-9 flake because with two
    /// threads the old line usually sat alone in a segment, which tantivy
    /// drops whole once fully deleted.
    #[test]
    fn deleted_docs_are_not_hits() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&line(1, 0, 1, "שלום עליכם")).unwrap();
        w.add(&line(2, 1, 1, "שלומכם רב")).unwrap();
        w.commit(None).unwrap();
        w.delete(2);
        w.add(&line(2, 1, 1, "ברכה רבה")).unwrap();
        w.commit(None).unwrap();
        let req = |p: &str| SearchRequest {
            groups: vec![GroupSpec::Wildcard {
                pattern: p.into(),
                ignore_quotes: false,
            }],
            ..Default::default()
        };
        let ids = |r: SearchResult| r.hits.iter().map(|h| h.line_id).collect::<Vec<_>>();
        assert_eq!(ids(index.search(&req("שלו*")).unwrap()), vec![1]);
        assert_eq!(ids(index.search(&req("ברכ*")).unwrap()), vec![2]);
        // a plain delete, no re-add
        w.delete(1);
        w.commit(None).unwrap();
        assert!(index.search(&req("שלו*")).unwrap().hits.is_empty());
    }

    /// `group_terms`: each request group's matched index terms, aligned with the
    /// groups (a group that matched nothing has an empty list).
    #[test]
    fn group_terms_follow_the_request_groups() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.add(&line(1, 0, 1, "alpha alphas beta")).unwrap();
        w.add(&line(2, 1, 1, "gamma")).unwrap();
        w.commit(None).unwrap();
        let word = |w: &str| GroupSpec::Word {
            word: w.into(),
            options: Default::default(),
        };
        let wild = |p: &str| GroupSpec::Wildcard {
            pattern: p.into(),
            ignore_quotes: false,
        };
        let r = index
            .search(&SearchRequest {
                groups: vec![wild("alpha*"), word("beta")],
                ..Default::default()
            })
            .unwrap();
        let mut terms = r.session.group_terms().to_vec();
        terms[0].sort();
        assert_eq!(
            terms,
            vec![
                vec!["alpha".to_string(), "alphas".to_string()],
                vec!["beta".to_string()]
            ]
        );
        let r = index
            .search(&SearchRequest {
                groups: vec![word("beta"), word("delta")],
                ..Default::default()
            })
            .unwrap();
        assert!(r.hits.is_empty());
        assert_eq!(
            r.session.group_terms(),
            &[vec!["beta".to_string()], Vec::<String>::new()]
        );
    }

    /// Doc order = catalog order: lines fed out of order to several
    /// indexing threads come out of the merge sorted by position, so the
    /// search skips its sort; an update (extra segment) turns that off until
    /// the next merge, and the hits stay identical either way.
    #[test]
    fn merged_index_is_catalog_ordered() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create(dir.path(), IndexOptions::default()).unwrap();
        let n = 3000u64;
        // a scrambled feed order (7919 is prime to n)
        let pos = |i: u64| (i * 7919) % n;
        let text = |p: u64| {
            if p % 3 == 0 {
                "alpha beta"
            } else {
                "gamma alpha"
            }
        };
        let mut w = index.writer(120_000_000, 4).unwrap();
        w.no_merges(); // keep several segments (a background merge raced the assert)
        for i in 0..n {
            let p = pos(i);
            w.add(&line(p + 1, p, p / 100, text(p))).unwrap();
            if i % 500 == 499 {
                w.commit(None).unwrap();
            }
        }
        w.commit(None).unwrap();
        let req = |p: &str| SearchRequest {
            groups: vec![GroupSpec::Wildcard {
                pattern: p.into(),
                ignore_quotes: false,
            }],
            ..Default::default()
        };
        let positions = |r: SearchResult| r.hits.iter().map(|h| h.position).collect::<Vec<_>>();
        let searcher = || index.index.reader().unwrap().searcher();
        assert!(!index.catalog_ordered(&searcher()), "several segments");
        let before = positions(index.search(&req("alph*")).unwrap());
        assert_eq!(before, (0..n).collect::<Vec<_>>());
        let w = {
            w.merge_all().unwrap();
            index.writer(50_000_000, 1).unwrap()
        };
        assert!(index.catalog_ordered(&searcher()));
        // the raw doc order of the merged segment is ascending position
        let s = searcher();
        let col = s.segment_reader(0).fast_fields().u64("position").unwrap();
        let raw: Vec<u64> = (0..n as u32).map(|d| col.first(d).unwrap()).collect();
        assert_eq!(raw, (0..n).collect::<Vec<_>>());
        assert_eq!(positions(index.search(&req("alph*")).unwrap()), before);
        assert_eq!(
            positions(index.search(&req("bet*")).unwrap()),
            (0..n).step_by(3).collect::<Vec<_>>()
        );
        // an update adds a segment: no longer ordered, hits still sorted
        let mut w = w;
        w.delete(1);
        w.add(&line(1, 0, 0, "gamma alpha")).unwrap();
        w.delete(n);
        w.add(&line(n, n - 1, (n - 1) / 100, "beta")).unwrap();
        w.commit(None).unwrap();
        assert!(!index.catalog_ordered(&searcher()));
        let mut want: Vec<u64> = (0..n - 1).collect();
        assert_eq!(positions(index.search(&req("alph*")).unwrap()), want);
        want = (0..n).step_by(3).skip(1).chain([n - 1]).collect();
        let bet = positions(index.search(&req("bet*")).unwrap());
        assert_eq!(bet, want);
        w.merge_all().unwrap();
        assert!(index.catalog_ordered(&searcher()));
        assert_eq!(positions(index.search(&req("bet*")).unwrap()), bet);
    }

    /// Resume after a position (FtsLib's `afterPosition`): the hits are the
    /// full run's hits past the bound, on several segments (each sorted:
    /// seek), after an update (deleted docs keep their position), on one
    /// merged segment, cancellable or not; totals are the rest's.
    #[test]
    fn resume_after_position() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create(dir.path(), IndexOptions::default()).unwrap();
        let n = 2000u64;
        let pos = |i: u64| (i * 7919) % n;
        let text = |p: u64| {
            if p % 3 == 0 {
                "alpha beta"
            } else {
                "gamma alpha"
            }
        };
        let mut w = index.writer(120_000_000, 4).unwrap();
        // the segments must stay several: a background merge of 8+ segments
        // (4 threads x 4 commits) made this a flake
        w.no_merges();
        for i in 0..n {
            let p = pos(i);
            w.add(&line(p + 1, p, p / 100, text(p))).unwrap();
            if i % 500 == 499 {
                w.commit(None).unwrap();
            }
        }
        w.commit(None).unwrap();
        let req = |p: &str, after: Option<u64>| SearchRequest {
            groups: vec![GroupSpec::Wildcard {
                pattern: p.into(),
                ignore_quotes: false,
            }],
            after_position: after,
            ..Default::default()
        };
        let check = |label: &str| {
            for p in ["alph*", "bet*"] {
                let full = index.search(&req(p, None)).unwrap().hits;
                for after in [0, 1, 2, 3, 499, 500, 1000, 1499, n - 2, n - 1, n + 7] {
                    let want: Vec<PlacedHit> = full
                        .iter()
                        .copied()
                        .filter(|h| h.position > after)
                        .collect();
                    let r = index.search(&req(p, Some(after))).unwrap();
                    assert_eq!(r.hits, want, "{label} {p} after {after}");
                    assert_eq!(r.counts().total, want.len() as u64);
                    let c = index
                        .search_cancellable(&req(p, Some(after)), Some(CancelToken::new()))
                        .unwrap();
                    assert_eq!(c.hits, want, "{label} {p} after {after}, cancellable");
                }
            }
        };
        let searcher = || index.index.reader().unwrap().searcher();
        assert!(searcher().segment_readers().len() > 1);
        check("segments");
        // an update: the line at position 3 loses alpha, the one at 5 is rewritten
        w.delete(4);
        w.add(&line(4, 3, 0, "beta")).unwrap();
        w.delete(6);
        w.add(&line(6, 5, 0, "alpha beta")).unwrap();
        w.commit(None).unwrap();
        check("updated");
        let rest = index.search(&req("alph*", Some(2))).unwrap().hits;
        assert!(rest.iter().all(|h| h.position != 3));
        assert_eq!(rest.iter().filter(|h| h.position == 5).count(), 1);
        w.merge_all().unwrap();
        assert!(index.catalog_ordered(&searcher()));
        check("merged");
    }

    /// Issue #12: a resume carrying the first page's order stamp works while
    /// the index is unchanged, and fails with `StaleResume` (instead of
    /// skipping or repeating hits) once a commit changed it; no stamp = no
    /// check; the line-regex path and the options path carry it too.
    #[test]
    fn resume_with_stale_order_stamp_fails() {
        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(60_000_000, 1).unwrap();
        for p in 0..10u64 {
            w.add(&line(p + 1, p, 0, "alpha beta")).unwrap();
        }
        w.commit(None).unwrap();
        let req = |after: Option<u64>, stamp: Option<String>| SearchRequest {
            groups: vec![GroupSpec::Wildcard {
                pattern: "alph*".into(),
                ignore_quotes: false,
            }],
            after_position: after,
            resume_stamp: stamp,
            ..Default::default()
        };
        let first = index.search(&req(None, None)).unwrap();
        let stamp = first.info().order_stamp;
        assert_eq!(stamp.len(), 16);
        assert_eq!(stamp, index.order_stamp().unwrap());
        let page2 = index.search(&req(Some(4), Some(stamp.clone()))).unwrap();
        assert_eq!(page2.hits.len(), 5);
        assert_eq!(page2.info().order_stamp, stamp);
        // a stamp without after_position is ignored
        assert!(index.search(&req(None, Some("x".into()))).is_ok());
        // the order changes: line 1 moves to the end
        w.delete(1);
        w.add(&line(1, 20, 0, "alpha beta")).unwrap();
        w.commit(None).unwrap();
        assert_ne!(index.order_stamp().unwrap(), stamp);
        assert!(matches!(
            index.search(&req(Some(4), Some(stamp.clone()))),
            Err(Error::StaleResume)
        ));
        let o = SearchOptions {
            query: "alpha".into(),
            after_position: Some(4),
            resume_stamp: Some(stamp.clone()),
            ..Default::default()
        };
        assert!(matches!(index.search_options(&o), Err(Error::StaleResume)));
        let o = SearchOptions {
            query: "/al.*ta/".into(),
            after_position: Some(4),
            resume_stamp: Some(stamp.clone()),
            ..Default::default()
        };
        assert!(matches!(index.search_options(&o), Err(Error::StaleResume)));
        assert!(Error::StaleResume.to_string().starts_with("stale resume:"));
        // no stamp: FtsLib's unchecked resume
        assert!(index.search(&req(Some(4), None)).is_ok());
    }

    /// The parity diff that found the bug: FtsLib's quote-free index has
    /// יציק, one edit from יצחק; ours keeps יצי"ק, which the DFA counted as two
    /// edits. With the quote transparent it is one edit on both paths, and
    /// so it is by default (Otzaria's rule: a term also by its quote-free
    /// form); only `exact_quotes` counts the quote.
    #[test]
    fn fuzzy_quote_is_not_an_edit_when_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let index = build(
            dir.path(),
            IndexOptions::default(),
            &[line(1, 0, 1, "ויציק יצי\"ק שמן"), line(2, 1, 1, "אבגד")],
        );
        let fuzzy = |ignore_quotes: bool, exact_quotes: bool| SearchRequest {
            groups: vec![GroupSpec::Fuzzy {
                word: "יצחק".into(),
                distance: 1,
                ignore_quotes,
                exact_quotes,
            }],
            ..Default::default()
        };
        for fm in [false, true] {
            if fm {
                let mut w = index.writer(50_000_000, 1).unwrap();
                w.commit(None).unwrap();
                w.merge_all().unwrap();
                assert!(index.build_fm_sidecar().unwrap());
            }
            assert!(
                index.search(&fuzzy(false, true)).unwrap().hits.is_empty(),
                "fm={fm}: quote counts as an edit"
            );
            for (ignore, exact) in [(true, false), (true, true), (false, false)] {
                let mut r = index.search(&fuzzy(ignore, exact)).unwrap();
                assert_eq!(r.hits.len(), 1, "fm={fm} ignore={ignore} exact={exact}");
                let s = r.session.locate("ויציק יצי\"ק שמן").unwrap();
                let terms: Vec<String> = s
                    .marks
                    .chunks(3)
                    .map(|m| r.session.all_terms()[m[2] as usize].clone())
                    .collect();
                assert_eq!(
                    terms,
                    vec!["יצי\"ק"],
                    "fm={fm} ignore={ignore} exact={exact}"
                );
            }
        }
    }

    /// The FM-index sidecar must give EXACTLY the walk's terms (and hits) for
    /// every shape it serves, cap included. `test_only_disable_fm` exists for
    /// this comparison alone.
    #[test]
    fn fm_sidecar_equals_the_walk() {
        use std::sync::atomic::Ordering;
        let letters: Vec<char> = "אבגדהוזחטיכלמנסעפצקרשת".chars().collect();
        // > 2000 terms containing אב (cap exercised), some repeated (doc-count
        // ties), quoted forms, short and long words.
        let mut lines: Vec<LineDoc> = Vec::new();
        let mut n = 0u64;
        let mut push = |text: String, lines: &mut Vec<LineDoc>| {
            lines.push(line(n, n, 1, &text));
            n += 1;
        };
        for i in 0..letters.len() {
            for j in 0..letters.len() {
                for k in (0..letters.len()).step_by(3) {
                    let w = format!("{}{}אב{}", letters[i], letters[j], letters[k]);
                    let repeat = 1 + (i + j) % 3;
                    for _ in 0..repeat {
                        push(w.clone(), &mut lines);
                    }
                }
            }
        }
        for w in [
            "שלום",
            "שלומכם",
            "לום",
            "של\"ום",
            "רשי",
            "רש\"י",
            "רשיי",
            "רמב\"ם",
            "רמב\"ן",
            "רמבם",
            "ישראלאב",
            "אבג",
            "אב",
            "יצחק",
            "ויצחק",
            "ליצחק",
            "יצח\"ק",
            "יצחקים",
            "אבאבאב",
        ] {
            push(w.into(), &mut lines);
        }

        let dir = tempfile::tempdir().unwrap();
        let index = LineIndex::create(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(60_000_000, 4).unwrap();
        for l in &lines {
            w.add(l).unwrap();
        }
        w.commit(None).unwrap();
        w.merge_all().unwrap();
        assert!(!index.has_fm_sidecar());
        assert!(index.build_fm_sidecar().unwrap());
        assert!(index.has_fm_sidecar());

        let wildcard = |p: &str, ignore_quotes: bool| GroupSpec::Wildcard {
            pattern: p.into(),
            ignore_quotes,
        };
        let fuzzy = |w: &str, d: u8| GroupSpec::Fuzzy {
            word: w.into(),
            distance: d,
            ignore_quotes: false,
            exact_quotes: false,
        };
        let fuzzy_q = |w: &str, d: u8| GroupSpec::Fuzzy {
            word: w.into(),
            distance: d,
            ignore_quotes: true,
            exact_quotes: false,
        };
        let groups: Vec<GroupSpec> = vec![
            wildcard("*אב", false),
            wildcard("*אב*", false),
            wildcard("*אב*", true),
            wildcard("*לום", false),
            wildcard("*לום", true),
            wildcard("*יצח*", false),
            wildcard("*יצח*", true),
            wildcard("*רש\"י", false),
            wildcard("*רש\"י", true),
            wildcard("*שי", false),
            wildcard("*שי", true),
            wildcard("*זזז*", false),
            fuzzy("שלום", 1),
            fuzzy("שלום", 2),
            fuzzy("רשי", 1),
            fuzzy("רמב\"ם", 1),
            fuzzy("רמבם", 1),
            fuzzy("יצחק", 2),
            fuzzy("אב", 2),
            fuzzy("זזזז", 1),
            // quote transparent: FM path (plain Levenshtein on quote-free
            // forms) must equal the walk (DFA skipping the quote byte)
            fuzzy_q("רשי", 1),
            fuzzy_q("רמב\"ם", 1),
            fuzzy_q("שלום", 2),
            fuzzy_q("יצחק", 2),
            // FtsLib's distance 3
            fuzzy("שלום", 3),
            fuzzy_q("יצחק", 3),
        ];
        for g in &groups {
            let run = |disable_fm: bool| {
                index
                    .test_only_disable_fm
                    .store(disable_fm, Ordering::Relaxed);
                let mut r = index
                    .search(&SearchRequest {
                        groups: vec![g.clone()],
                        ..Default::default()
                    })
                    .unwrap();
                let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
                let mut terms: Vec<String> = Vec::new();
                // every matched term, via the snippets of every hit
                for h in &r.hits {
                    if let Some(s) = r.session.locate(&lines[h.line_id as usize].text) {
                        for m in s.marks.chunks_exact(3) {
                            terms.push(r.session.all_terms()[m[2] as usize].clone());
                        }
                    }
                }
                terms.sort();
                terms.dedup();
                (ids, terms)
            };
            let fm = run(false);
            let walk = run(true);
            assert_eq!(fm, walk, "group {g:?}");
        }
        index.test_only_disable_fm.store(false, Ordering::Relaxed);
        // the cap really bit: more than 2000 terms contain אב
        let mut r = index
            .search(&SearchRequest {
                groups: vec![wildcard("*אב*", false)],
                ..Default::default()
            })
            .unwrap();
        let mut seen = std::collections::HashSet::new();
        for h in &r.hits {
            if let Some(s) = r.session.locate(&lines[h.line_id as usize].text) {
                seen.insert(s.marks[2]);
            }
        }
        assert_eq!(seen.len(), 2000);

        // a second commit makes two segments: the sidecar steps aside, the
        // walk still answers; rebuilding after a merge brings it back
        let mut w = index.writer(60_000_000, 1).unwrap();
        w.add(&line(n, n, 1, "אבאב")).unwrap();
        w.commit(None).unwrap();
        assert!(!index.has_fm_sidecar());
        let r = index
            .search(&SearchRequest {
                groups: vec![wildcard("*לום", false)],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.hits.len(), 2);
        w.merge_all().unwrap();
        assert!(index.build_fm_sidecar().unwrap());
        assert!(index.has_fm_sidecar());
    }

    #[test]
    fn exact_counts_total_and_by_book() {
        // moshe, torah, and filler words (escapes keep the source ASCII)
        const A: &str = "\u{05de}\u{05e9}\u{05d4}";
        const B: &str = "\u{05ea}\u{05d5}\u{05e8}\u{05d4}";
        const X: &str = "\u{05d0}\u{05de}\u{05e8}";
        let texts = [
            format!("{A} {B}"),
            format!("{A} {X} {X} {X} {B}"),
            format!("{B} {A}"),
            format!("{A} {X} {B}"),
            format!("{B} {X}"),
        ];
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let lines: Vec<LineDoc> = texts
                .iter()
                .enumerate()
                .map(|(i, t)| line(i as u64, i as u64, 10 + (i as u64 % 2), t))
                .collect();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &lines,
            );
            let two = || vec![word(A, false), word(B, false)];
            let cases: Vec<(SearchRequest, u64)> = vec![
                (
                    SearchRequest {
                        groups: two(),
                        ..Default::default()
                    },
                    4,
                ),
                (
                    SearchRequest {
                        groups: two(),
                        max_word_distance: Some(1),
                        ..Default::default()
                    },
                    3,
                ),
                (
                    SearchRequest {
                        groups: two(),
                        require_ordered: true,
                        ..Default::default()
                    },
                    3,
                ),
                (
                    SearchRequest {
                        groups: two(),
                        proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                        ..Default::default()
                    },
                    1,
                ),
                (
                    SearchRequest {
                        groups: two(),
                        exclude: Some(ExcludeSpec {
                            groups: vec![word(B, false), word(A, false)],
                            require_ordered: true,
                            max_word_distance: Some(0),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    3,
                ),
                (
                    SearchRequest {
                        groups: two(),
                        proximity: Some(ProximitySpec::Ordered { gaps: vec![1] }),
                        ..Default::default()
                    },
                    2,
                ),
                (
                    SearchRequest {
                        groups: two(),
                        proximity: Some(ProximitySpec::AnyOrder { distance: 0 }),
                        ..Default::default()
                    },
                    2,
                ),
                (
                    SearchRequest {
                        groups: vec![word(B, false)],
                        ..Default::default()
                    },
                    5,
                ),
                // one group: a distance has nothing to check, no text needed
                (
                    SearchRequest {
                        groups: vec![word(B, false)],
                        max_word_distance: Some(0),
                        ..Default::default()
                    },
                    5,
                ),
                (
                    SearchRequest {
                        groups: vec![word(B, false)],
                        require_ordered: true,
                        ..Default::default()
                    },
                    5,
                ),
            ];
            for (req, want) in cases {
                let mut r = index.search(&req).unwrap();
                // the reference: every hit located one by one
                let mut by_book = std::collections::BTreeMap::<u64, u64>::new();
                for h in &r.hits {
                    if r.session.locate(&texts[h.line_id as usize]).is_some() {
                        *by_book.entry(h.book_id).or_default() += 1;
                    }
                }
                let reference: u64 = by_book.values().sum();
                assert_eq!(reference, want, "positions={positions} {req:?}");
                // no text-level check left: plain AND, one group, spans on positions
                let no_text = req.max_word_distance.is_none()
                    && !req.require_ordered
                    && req.exclude.is_none()
                    && (req.proximity.is_none() || positions)
                    || req.groups.len() == 1;
                // an index with positions decides every hit from its
                // positions during the search (issue #21)
                assert_eq!(
                    r.count_needs_text(),
                    !(no_text || positions),
                    "positions={positions} {req:?}"
                );
                let hit_texts: Vec<&str> = r
                    .hits
                    .iter()
                    .map(|h| texts[h.line_id as usize].as_str())
                    .collect();
                if r.count_needs_text() {
                    assert!(!r.counts().exact);
                    // two batches, continuing in catalog order
                    let (a, b) = hit_texts.split_at(hit_texts.len() / 2);
                    r.count_batch(a).unwrap();
                    r.count_batch(b).unwrap();
                    assert!(r.count_batch(&[""]).is_err(), "past the last hit");
                } else {
                    // no text-level check: the hit list itself is exact
                    assert_eq!(r.hits.len() as u64, want, "positions={positions} {req:?}");
                }
                let c = r.counts();
                assert!(c.exact);
                assert_eq!(c.total, want, "positions={positions} {req:?}");
                assert_eq!(c.books, by_book.into_iter().collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn cancel_token_stops_search_locate_and_count() {
        const B: &str = "\u{05ea}\u{05d5}\u{05e8}\u{05d4}";
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<LineDoc> = (0..5000)
            .map(|i| line(i, i, 1, &format!("{B} {i}")))
            .collect();
        let index = build(dir.path(), IndexOptions::default(), &lines);
        let req = SearchRequest {
            groups: vec![word(B, false), word("1", false)],
            max_word_distance: Some(0),
            ..Default::default()
        };
        let plain = SearchRequest {
            groups: vec![word(B, false)],
            ..Default::default()
        };
        // not cancelled: same hits as the plain search, through the scorer loop
        let token = CancelToken::new();
        let r = index
            .search_cancellable(&plain, Some(token.clone()))
            .unwrap();
        assert_eq!(r.hits, index.search(&plain).unwrap().hits);
        assert_eq!(r.hits.len(), 5000);
        let mut r = index.search_cancellable(&req, Some(token.clone())).unwrap();
        assert_eq!(r.hits.len(), 1);
        let texts: Vec<String> = lines.iter().map(|l| l.text.clone()).collect();
        let refs: Vec<&str> = texts.iter().map(|t| t.as_str()).collect();
        assert!(r.session.try_locate_many(&refs[1..2]).unwrap()[0].is_some());
        token.cancel();
        assert!(matches!(
            r.session.try_locate_many(&refs),
            Err(Error::Cancelled)
        ));
        assert!(matches!(r.count_batch(&refs[..1]), Err(Error::Cancelled)));
        assert!(matches!(
            index.search_cancellable(&plain, Some(token)),
            Err(Error::Cancelled)
        ));
    }

    // ---- Vocalized matching on an index that keeps marks (Design 1) ----

    const SHALOM: &str = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
    /// shin + qamats + shin dot, lamed, vav + holam, final mem
    const SHALOM_V: &str = "\u{05E9}\u{05B8}\u{05C1}\u{05DC}\u{05D5}\u{05B9}\u{05DD}";
    /// the same marks, shin dot BEFORE qamats (the other order a text may hold)
    const SHALOM_V_REORDERED: &str = "\u{05E9}\u{05C1}\u{05B8}\u{05DC}\u{05D5}\u{05B9}\u{05DD}";
    /// patah instead of qamats
    const SHALOM_PATAH: &str = "\u{05E9}\u{05B7}\u{05DC}\u{05D5}\u{05B9}\u{05DD}";
    const OLAM: &str = "\u{05E2}\u{05D5}\u{05DC}\u{05DD}";
    const OLAM_V: &str = "\u{05E2}\u{05D5}\u{05B9}\u{05DC}\u{05B8}\u{05DD}";

    fn vocalized_lines() -> Vec<LineDoc> {
        [
            format!("{SHALOM} {OLAM}"),         // 1: no mark at all
            format!("{SHALOM_V} {OLAM}"),       // 2
            format!("{SHALOM_V_REORDERED} x"),  // 3: marks in the other order
            format!("{SHALOM_PATAH} {OLAM_V}"), // 4
            format!("{SHALOM} {OLAM_V}"),       // 5: the mark is on another word
            format!(
                "{}{SHALOM_V} {}",
                "\u{05D5}\u{05B0}", "\u{05E9}\u{05DC}\"\u{05DD}"
            ), // 6: vocalized prefix; a quoted word
            "\u{05D1}\u{05E8}\u{05DB}\u{05D4} \u{0591}".to_string(), // 7: only a lone ta'am
        ]
        .iter()
        .enumerate()
        .map(|(i, t)| line(i as u64 + 1, i as u64, 1, t))
        .collect()
    }

    /// One writer thread: one segment, so the FM sidecar can be built.
    fn build_one_segment(
        dir: &std::path::Path,
        options: IndexOptions,
        lines: &[LineDoc],
    ) -> LineIndex {
        let index = LineIndex::create(dir, options).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        for l in lines {
            w.add(l).unwrap();
        }
        w.commit(None).unwrap();
        index
    }

    /// The located hits of a search: line ids whose text the locator confirms.
    fn located_ids(index: &LineIndex, lines: &[LineDoc], o: &SearchOptions) -> Vec<u64> {
        let mut r = index.search_options(o).unwrap();
        let hits = r.hits.clone();
        let mut ids: Vec<u64> = hits
            .iter()
            .filter(|h| {
                let text = &lines.iter().find(|l| l.line_id == h.line_id).unwrap().text;
                r.session.locate(text).is_some()
            })
            .map(|h| h.line_id)
            .collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn marks_index_default_search_equals_the_stripped_index() {
        let lines = vocalized_lines();
        for positions in [false, true] {
            let (d1, d2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let stripped = build_one_segment(
                d1.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &lines,
            );
            let marked = build_one_segment(
                d2.path(),
                IndexOptions {
                    positions,
                    keep_marks: true,
                },
                &lines,
            );
            // the FM sidecar serves a marks index too (its text is mark-free)
            assert!(stripped.build_fm_sidecar().unwrap() && marked.build_fm_sidecar().unwrap());
            let queries: Vec<SearchOptions> = vec![
                SearchOptions {
                    query: SHALOM.into(),
                    ..Default::default()
                },
                SearchOptions {
                    query: SHALOM_V.into(),
                    ..Default::default()
                }, // typed marks ignored
                SearchOptions {
                    query: SHALOM.into(),
                    grammar_prefixes: true,
                    ..Default::default()
                },
                SearchOptions {
                    query: SHALOM.into(),
                    ignore_quotes: true,
                    ktiv_male_haser: true,
                    ..Default::default()
                },
                SearchOptions {
                    query: "*\u{05DC}\u{05D5}\u{05DD}".into(),
                    ..Default::default()
                }, // leading *: FM
                SearchOptions {
                    query: "\u{05E9}\u{05DC}*".into(),
                    ignore_quotes: true,
                    ..Default::default()
                },
                SearchOptions {
                    query: format!("{SHALOM}~1"),
                    ignore_quotes: true,
                    ..Default::default()
                }, // FM fuzzy
                SearchOptions {
                    query: format!("%{SHALOM}"),
                    ..Default::default()
                },
                SearchOptions {
                    query: "/\u{05E9}\u{05DC}.\u{05DD}/".into(),
                    user_regex: true,
                    ..Default::default()
                },
                SearchOptions {
                    query: format!("{SHALOM} {OLAM}"),
                    max_word_distance: Some(0),
                    ..Default::default()
                },
                SearchOptions {
                    query: format!("{SHALOM} {OLAM}"),
                    proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                    ..Default::default()
                },
                SearchOptions {
                    query: SHALOM.into(),
                    spelling_errors: true,
                    ..Default::default()
                },
            ];
            for o in &queries {
                let a = located_ids(&stripped, &lines, o);
                let b = located_ids(&marked, &lines, o);
                assert!(!a.is_empty(), "{:?}", o.query.escape_unicode().to_string());
                assert_eq!(a, b, "positions={positions} {}", o.query.escape_unicode());
            }
        }
    }

    #[test]
    fn vocalized_matching_follows_otzaria() {
        let lines = vocalized_lines();
        let dir = tempfile::tempdir().unwrap();
        let index = build_one_segment(
            dir.path(),
            IndexOptions {
                positions: true,
                keep_marks: true,
            },
            &lines,
        );
        let nikud = |q: &str| SearchOptions {
            query: q.into(),
            match_nikud: true,
            ..Default::default()
        };
        // typed marks required, untyped free; the typed order does not matter
        assert_eq!(located_ids(&index, &lines, &nikud(SHALOM_V)), [2, 3]);
        assert_eq!(
            located_ids(&index, &lines, &nikud(SHALOM_V_REORDERED)),
            [2, 3]
        );
        // only the qamats typed: the holam and shin dot are free
        assert_eq!(
            located_ids(
                &index,
                &lines,
                &nikud("\u{05E9}\u{05B8}\u{05DC}\u{05D5}\u{05DD}")
            ),
            [2, 3]
        );
        // decision 5 (Otzaria's vocalized field): no mark typed = every line
        // that carries an attached mark, wherever it is (5: on the other
        // word); the unmarked line 1 never
        assert_eq!(located_ids(&index, &lines, &nikud(SHALOM)), [2, 3, 4, 5]);
        // te'amim only: the typed nikud is dropped, the vocalized mode stays
        let teamim = SearchOptions {
            query: SHALOM_V.into(),
            match_teamim: true,
            ..Default::default()
        };
        assert_eq!(located_ids(&index, &lines, &teamim), [2, 3, 4, 5]);
        // per word: word 0 vocalized, word 1 free; the whole query vocalized
        let mut words = std::collections::BTreeMap::new();
        words.insert(
            0,
            WordOptions {
                match_nikud: Some(true),
                ..Default::default()
            },
        );
        let per_word = SearchOptions {
            query: format!("{SHALOM_V} {OLAM}"),
            words,
            ..Default::default()
        };
        assert_eq!(located_ids(&index, &lines, &per_word), [2]);
        let per_word_plain = SearchOptions {
            query: format!("{SHALOM} {OLAM}"),
            ..per_word.clone()
        };
        assert_eq!(located_ids(&index, &lines, &per_word_plain), [2, 4, 5]);
        // the negative query is vocalized too (global flags): only lines
        // that carry a mark are excluded
        let ex = SearchOptions {
            query: SHALOM.into(),
            match_nikud: true,
            exclude: Some(ExcludeOptions {
                query: OLAM.into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(located_ids(&index, &lines, &ex), [3]);
        // prefixes take free marks; the typed word keeps its requirement
        let prefixed = SearchOptions {
            query: SHALOM_V.into(),
            match_nikud: true,
            grammar_prefixes: true,
            ..Default::default()
        };
        assert_eq!(located_ids(&index, &lines, &prefixed), [2, 3, 6]);
        // counts follow the line filter
        let r = index.search_options(&nikud(SHALOM)).unwrap();
        assert_eq!(r.counts().total, 4);
        // a mark-stripped index cannot match marks: a clear error
        let d2 = tempfile::tempdir().unwrap();
        let stripped = build_one_segment(
            d2.path(),
            IndexOptions {
                positions: true,
                keep_marks: false,
            },
            &lines,
        );
        assert!(matches!(
            stripped.search_options(&nikud(SHALOM_V)),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn grapheme_joiner_is_dropped_from_terms() {
        // issue #2 H02: bet + dagesh + CGJ + hiriq + tav (the joiner keeps
        // the non-canonical order in the text); the typed word may hold the
        // joiner or not, in either mark order: one term, same hits
        const BIT_CGJ: &str = "\u{05D1}\u{05BC}\u{034F}\u{05B4}\u{05EA}";
        let lines = vec![
            line(1, 1, 1, &format!("{BIT_CGJ} \u{05D0}")),
            line(2, 2, 1, "\u{05D1}\u{05EA} \u{05D0}"),
            line(3, 3, 1, "\u{05D1}\u{05B4}\u{05BC}\u{05EA}"),
        ];
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build_one_segment(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: true,
                },
                &lines,
            );
            let nikud = |q: &str| SearchOptions {
                query: q.into(),
                match_nikud: true,
                ..Default::default()
            };
            for q in [
                BIT_CGJ,
                "\u{05D1}\u{05B4}\u{034F}\u{05BC}\u{05EA}",
                "\u{05D1}\u{05BC}\u{05B4}\u{05EA}",
                "\u{05D1}\u{05B4}\u{05BC}\u{05EA}",
            ] {
                // the unvocalized line 2 is excluded by the vocalized mode
                assert_eq!(
                    located_ids(&index, &lines, &nikud(q)),
                    [1, 3],
                    "positions={positions} {}",
                    q.escape_unicode()
                );
            }
            // the highlight covers the whole word, joiner included (UTF-16)
            let mut r = index
                .search_options(&nikud("\u{05D1}\u{05B4}\u{05BC}\u{05EA}"))
                .unwrap();
            let s = r.session.locate(&lines[0].text).unwrap();
            assert_eq!(&s.marks[..2], &[0, BIT_CGJ.encode_utf16().count() as u32]);
        }
    }

    #[test]
    fn cap_counts_mark_free_forms() {
        // four spellings of one word and two other words of its length:
        // under a cap of 2 slots the spellings are ONE slot (summed doc
        // count), so both of them and the more frequent other word are kept
        let texts = [
            SHALOM.to_string(),
            SHALOM_V.to_string(),
            SHALOM_PATAH.to_string(),
            "\u{05E9}\u{05DC}\u{05D5}\u{05DF}".to_string(),
            "\u{05E9}\u{05DC}\u{05D5}\u{05DF}".to_string(),
            "\u{05E9}\u{05DC}\u{05D5}\u{05E9}".to_string(),
        ];
        let lines: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| line(i as u64 + 1, i as u64, 1, t))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let index = build_one_segment(
            dir.path(),
            IndexOptions {
                positions: false,
                keep_marks: true,
            },
            &lines,
        );
        let searcher = index.reader().unwrap().searcher();
        let mut q =
            hebrew_fts::HebrewWildcardQuery::new(index.text_field(), "\u{05E9}\u{05DC}*").unwrap();
        q.set_marked_terms(true);
        q.set_max_expansions(2);
        let sink = tantivy::query::MatchedTermsSink::new();
        q.set_matched_terms_sink(sink.clone());
        let hits = searcher.search(&q, &tantivy::collector::Count).unwrap();
        let mut kept = sink.take_strings();
        kept.sort();
        let mut expected = vec![
            "\u{05E9}\u{05DC}\u{05D5}\u{05DD}".to_string(),
            hebrew_fts::chars::canonical_marks(SHALOM_V),
            hebrew_fts::chars::canonical_marks(SHALOM_PATAH),
            "\u{05E9}\u{05DC}\u{05D5}\u{05DF}".to_string(),
        ];
        expected.sort();
        assert_eq!(kept, expected);
        assert_eq!(hits, 5);
    }

    #[test]
    fn user_regex_queries_walk_the_dictionary() {
        // shalom, shalem, sh-l-m with quote, olam, and filler
        const SHALOM: &str = "\u{05e9}\u{05dc}\u{05d5}\u{05dd}";
        const SHALEM: &str = "\u{05e9}\u{05dc}\u{05dd}";
        const QUOTED: &str = "\u{05e9}\u{05dc}\"\u{05dd}";
        const OLAM: &str = "\u{05e2}\u{05d5}\u{05dc}\u{05dd}";
        let texts = [
            format!("{SHALOM} {OLAM}"),
            format!("{SHALEM} x {OLAM}"),
            format!("{QUOTED}"),
            format!("{OLAM} {SHALOM}"),
            "Abc abd".to_string(),
        ];
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let lines: Vec<LineDoc> = texts
                .iter()
                .enumerate()
                .map(|(i, t)| line(i as u64, i as u64, 1, t))
                .collect();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &lines,
            );
            let found = |q: &str| -> Vec<u64> {
                let mut r = index
                    .search_options(&SearchOptions {
                        query: q.into(),
                        user_regex: true,
                        ..Default::default()
                    })
                    .unwrap();
                let hits = r.hits.clone();
                hits.iter()
                    .filter(|h| r.session.locate(&texts[h.line_id as usize]).is_some())
                    .map(|h| h.line_id)
                    .collect()
            };
            // one word: whole-term, quote transparent
            assert_eq!(
                found("/\u{05e9}\u{05dc}\u{05d5}?\u{05dd}/"),
                vec![0, 1, 2, 3],
                "positions={positions}"
            );
            assert_eq!(found("/\u{05e9}\u{05dc}/"), Vec::<u64>::new());
            // case-insensitive, classes
            assert_eq!(found("/AB[CD]/"), vec![4]);
            // a sequence: adjacent, in order
            assert_eq!(
                found("/\u{05e9}\u{05dc}\u{05d5}?\u{05dd} \u{05e2}\u{05d5}\u{05dc}\u{05dd}/"),
                vec![0],
                "positions={positions}"
            );
            // an invalid pattern is plain text (no hit here); a pattern spanning
            // a space is the Line kind (line_search), no longer an error
            assert_eq!(found("/a(b/"), Vec::<u64>::new());
            assert!(index
                .search_options(&SearchOptions {
                    query: "/a[ ,]b/".into(),
                    user_regex: true,
                    ..Default::default()
                })
                .unwrap()
                .line_regex()
                .is_some());
            // off (FtsLib's default): the slashes are plain text, no regex
            let plain = SearchOptions {
                query: "/AB[CD]/".into(),
                ..Default::default()
            };
            assert!(index.search_options(&plain).unwrap().hits.is_empty());
            // a bounded Unicode-class repeat walks narrowed, the verifier keeps the bound
            assert_eq!(found("/\\w{3}/"), vec![1, 2, 4]);
            // the regex sequence is exact on both flavours, counts included
            let mut r = index
                .search_options(&SearchOptions {
                    query: "/\u{05e9}\u{05dc}\u{05d5}?\u{05dd} \u{05e2}\u{05d5}\u{05dc}\u{05dd}/"
                        .into(),
                    user_regex: true,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(r.count_needs_text(), !positions);
            let hit_texts: Vec<&str> = r
                .hits
                .iter()
                .map(|h| texts[h.line_id as usize].as_str())
                .collect();
            r.count_batch(&hit_texts).unwrap();
            assert_eq!(r.counts().total, 1);
        }
    }

    // ── Cross-line matching and the same-section scope ──────────────────

    const XA: &str = "\u{05d0}\u{05d1}\u{05d2}";
    const XB: &str = "\u{05d3}\u{05d4}\u{05d5}";
    const XC: &str = "\u{05d6}\u{05d7}\u{05d8}";
    const XF: &str = "\u{05d9}\u{05db}\u{05dc}";

    fn xline(id: u64, book: u64, text: &str, section_of: Option<u64>, no_cross: bool) -> LineDoc {
        LineDoc {
            line_id: id,
            position: id,
            book_id: book,
            text: text.into(),
            section_of,
            no_cross,
        }
    }

    /// The hits that pass (texts located, with the next line's text for a
    /// hit carrying `next_line_id`): (line id, crossed).
    fn passing(index: &LineIndex, o: &SearchOptions, texts: &[String]) -> Vec<(u64, bool)> {
        let mut r = index.search_options(o).unwrap();
        let hits = r.hits.clone();
        hits.iter()
            .filter_map(|h| {
                let next = h.next_line_id.map(|n| texts[n as usize].as_str());
                r.session
                    .locate_pair(&texts[h.line_id as usize], next)
                    .map(|s| (h.line_id, s.break_at.is_some()))
            })
            .collect()
    }

    #[test]
    fn cross_line_vocalized_skips_unmarked_lines() {
        // vocalized mode (match_nikud) over a keep-marks index: only lines
        // carrying a mark take part. The slot union reaches unmarked lines
        // (0, 4) before and after the marked postings (2, 3), so the marked
        // filter is asked docs behind its postings: it must not seek back.
        const A: &str = "\u{05D0}\u{05D1}";
        const A_V: &str = "\u{05D0}\u{05B8}\u{05D1}";
        const B: &str = "\u{05D2}\u{05D3}";
        const B_V: &str = "\u{05D2}\u{05B4}\u{05D3}";
        const C: &str = "\u{05D4}\u{05D5}";
        let texts: Vec<String> = vec![
            A.into(),
            B.into(),
            A_V.into(),
            B_V.into(),
            A.into(),
            C.into(),
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, 1, t, None, false))
            .collect();
        // Every two-segment layout, deterministic (one indexing thread, one
        // commit per segment). It was flaky with a 2-thread build: when lines
        // 2 and 3 sat in different segments and line 3's segment held no
        // first word, the AND never built the second slot's scorer there, so
        // its marked term never reached the cross-line pass (fixed in
        // `search_unstamped`: every slot walks every segment for cross-line).
        for positions in [true, false] {
            // each doc in the first or the second segment (2 threads split a
            // batch this way); mask 0 = one segment
            for mask in 0u32..(1 << docs.len()) {
                let dir = tempfile::tempdir().unwrap();
                let index = LineIndex::create(
                    dir.path(),
                    IndexOptions {
                        positions,
                        keep_marks: true,
                    },
                )
                .unwrap();
                let mut w = index.writer(50_000_000, 1).unwrap();
                for second in [false, true] {
                    for (i, d) in docs.iter().enumerate() {
                        if (mask >> i & 1 == 1) == second {
                            w.add(d).unwrap();
                        }
                    }
                    w.commit(None).unwrap();
                }
                let o = SearchOptions {
                    query: format!("{A} {B}"),
                    match_nikud: true,
                    cross_line: true,
                    ..Default::default()
                };
                assert_eq!(
                    passing(&index, &o, &texts),
                    vec![(2, true)],
                    "positions={positions} mask={mask:06b}"
                );
            }
        }
    }

    #[test]
    fn cross_line_every_split_both_flavours() {
        // 0: F A | 1: B C F   (split after A)
        // 2: F A B | 3: C F   (split after B)
        // 4: A B C            (in-line)  | 5: F
        // 6: F A (heading follows) | 7: B C (no_cross)
        // 8: F A (book 1) | 9: B C (book 2)
        // 10: C F | 11: A B   (wrong order across)
        let texts: Vec<String> = vec![
            format!("{XF} {XA}"),
            format!("{XB} {XC} {XF}"),
            format!("{XF} {XA} {XB}"),
            format!("{XC} {XF}"),
            format!("{XA} {XB} {XC}"),
            XF.to_string(),
            format!("{XF} {XA}"),
            format!("{XB} {XC}"),
            format!("{XF} {XA}"),
            format!("{XB} {XC}"),
            format!("{XC} {XF}"),
            format!("{XA} {XB}"),
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, if i == 9 { 2 } else { 1 }, t, None, i == 7))
            .collect();
        let mut by_flavour = Vec::new();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            let q = format!("{XA} {XB} {XC}");
            let ordered = SearchOptions {
                query: q.clone(),
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 0] }),
                cross_line: true,
                ..Default::default()
            };
            let got = passing(&index, &ordered, &texts);
            assert_eq!(
                got,
                vec![(0, true), (2, true), (4, false)],
                "positions={positions}"
            );
            // any order: line 10 + 11 crosses too (C F | A B spans 3
            // positions, F between: distance 1 = a window of 4)
            let any = SearchOptions {
                proximity: Some(ProximitySpec::AnyOrder { distance: 1 }),
                ..ordered.clone()
            };
            let got_any = passing(&index, &any, &texts);
            assert!(got_any.contains(&(10, true)), "positions={positions}");
            // option off: in-line only (unchanged)
            let off = SearchOptions {
                cross_line: false,
                ..ordered.clone()
            };
            assert_eq!(passing(&index, &off, &texts), vec![(4, false)]);
            // gaps across the break count words on both lines
            let gap = SearchOptions {
                query: format!("{XA} {XC}"),
                proximity: Some(ProximitySpec::Ordered { gaps: vec![1] }),
                cross_line: true,
                ..Default::default()
            };
            let got_gap = passing(&index, &gap, &texts);
            assert!(
                got_gap.contains(&(0, true)) && got_gap.contains(&(2, true)),
                "positions={positions}"
            );
            let tight = SearchOptions {
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                ..gap
            };
            assert!(!passing(&index, &tight, &texts).contains(&(0, true)));
            // words anywhere, exact from the bitmaps
            let anywhere = SearchOptions {
                query: q.clone(),
                cross_line: true,
                ..Default::default()
            };
            let words = passing(&index, &anywhere, &texts);
            assert!(words.contains(&(0, true)) && words.contains(&(4, false)));
            assert!(
                !words.iter().any(|&(id, _)| id == 6 || id == 8),
                "no_cross / other book"
            );
            by_flavour.push((got, got_any, got_gap, words));
        }
        assert_eq!(
            by_flavour[0], by_flavour[1],
            "both flavours give the same hits"
        );
    }

    /// Quoted phrases (issue #2 H57, Otzaria's rule): one phrase holding
    /// the whole query is a literal phrase that may cross a line; a phrase
    /// among other words is required in the line besides them; an
    /// acronym's gershayim quotes nothing; a phrase word is matched as
    /// written (no expansion of its own).
    #[test]
    fn quoted_phrases_both_flavours() {
        // 0: A B C        1: B A C (not adjacent in order)
        // 2: F A | 3: B   (the phrase across the break)
        // 4: A X B F      5: C A B F
        let texts: Vec<String> = vec![
            format!("{XA} {XB} {XC}"),
            format!("{XB} {XA} {XC}"),
            format!("{XF} {XA}"),
            XB.to_string(),
            format!("{XA} {XC} {XB} {XF}"),
            format!("{XC} {XA} {XB} {XF}"),
            format!("{XF}{XA} {XB}"),
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, 1, t, None, false))
            .collect();
        let mut by_flavour = Vec::new();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            let whole = SearchOptions {
                query: format!("\"{XA} {XB}\""),
                ..Default::default()
            };
            let got_whole = passing(&index, &whole, &texts);
            assert_eq!(
                got_whole,
                vec![(0, false), (2, true), (5, false)],
                "positions={positions}"
            );
            // the user's looser distance does not loosen the phrase
            let loose = SearchOptions {
                max_word_distance: Some(5),
                ..whole.clone()
            };
            assert_eq!(passing(&index, &loose, &texts), got_whole);
            // mixed: the phrase in the line, F anywhere in it
            let mixed = SearchOptions {
                query: format!("\"{XA} {XB}\" {XF}"),
                ..Default::default()
            };
            let got_mixed = passing(&index, &mixed, &texts);
            assert_eq!(got_mixed, vec![(5, false)], "positions={positions}");
            // without quotes the same words are plain words
            let plain = SearchOptions {
                query: format!("{XA} {XB} {XF}"),
                ..Default::default()
            };
            assert_eq!(
                passing(&index, &plain, &texts),
                vec![(4, false), (5, false)]
            );
            // a phrase word is literal: a prefix option does not reach it
            let prefixed = SearchOptions {
                advanced_prefixes: true,
                ..whole.clone()
            };
            assert_eq!(passing(&index, &prefixed, &texts), got_whole);
            let unquoted = SearchOptions {
                query: format!("{XA} {XB}"),
                advanced_prefixes: true,
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                ..Default::default()
            };
            assert!(
                passing(&index, &unquoted, &texts).contains(&(6, false)),
                "positions={positions}"
            );
            by_flavour.push((got_whole, got_mixed));
        }
        assert_eq!(
            by_flavour[0], by_flavour[1],
            "both flavours give the same hits"
        );
        // the acronym's gershayim quotes nothing: the words stay plain
        let acronym = format!("{XA}\"{XB}");
        let o = SearchOptions {
            query: format!("{acronym} {XC}"),
            ..Default::default()
        };
        let r = o.to_request(false).unwrap();
        assert!(r.required_phrases.is_empty() && r.proximity.is_none() && !r.cross_line);
        let o = SearchOptions {
            query: format!("\"{XA} {XB}\" {XC}"),
            ..Default::default()
        };
        let r = o.to_request(false).unwrap();
        assert_eq!(r.required_phrases.len(), 1);
        assert_eq!(r.groups.len(), 3);
    }

    /// Issue #10 follow-up: in Otzaria's lexical fuzzy mode a quoted part of
    /// a longer query keeps each word's own slot (fuzzy, dictionary forms),
    /// in order, at most one word between neighbours; the other words only
    /// need to be in the line. Outside that mode the part stays literal.
    #[test]
    fn lexical_fuzzy_quoted_part_keeps_its_slots() {
        let torah = "\u{05EA}\u{05D5}\u{05E8}\u{05D4}";
        let torat = "\u{05EA}\u{05D5}\u{05E8}\u{05EA}";
        let shalom = "\u{05E9}\u{05DC}\u{05D5}\u{05DD}";
        let moshe = "\u{05DE}\u{05E9}\u{05D4}";
        let rabbenu = "\u{05E8}\u{05D1}\u{05E0}\u{05D5}";
        let texts: Vec<String> = vec![
            format!("{torat} {XA} {moshe} {rabbenu}"), // 0: fuzzy word, one-word gap
            format!("{shalom} {moshe} {XB} {rabbenu}"), // 1: dictionary form inside the phrase
            format!("{moshe} {torah} {rabbenu}"),      // 2: out of order
            format!("{torah} {XA} {XB} {moshe} {rabbenu}"), // 3: two-word gap
            format!("{torah} {moshe}"),                // 4: no third word
            format!("{rabbenu} {torah} {moshe}"),      // 5: exact, adjacent
            format!("{torah} {moshe} {rabbenu}"),      // 6: every typed word in order
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| line(i as u64, i as u64, 1, t))
            .collect();
        let forms = WordOptions {
            lexical_forms: vec![shalom.into()],
            ..Default::default()
        };
        let fuzzy = SearchOptions {
            query: format!("\"{torah}~1 {moshe}~1\" {rabbenu}~1"),
            words: [(0, forms)].into_iter().collect(),
            lexical_fuzzy: true,
            ..Default::default()
        };
        let r = fuzzy.to_request(false).unwrap();
        assert_eq!(
            (r.required_phrases.len(), r.required_phrase_gaps.clone()),
            (1, vec![vec![1]])
        );
        // outside fuzzy mode: the literal phrase, no gaps sent
        let literal = SearchOptions {
            lexical_fuzzy: false,
            ..fuzzy.clone()
        };
        assert!(literal
            .to_request(false)
            .unwrap()
            .required_phrase_gaps
            .is_empty());
        let mut by_flavour = Vec::new();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            let got = passing(&index, &fuzzy, &texts);
            assert_eq!(
                got,
                vec![(0, false), (1, false), (5, false), (6, false)],
                "positions={positions}"
            );
            // counts agree with the passing lines
            let mut r = index.search_options(&fuzzy).unwrap();
            let hit_texts: Vec<&str> = r
                .hits
                .iter()
                .map(|h| texts[h.line_id as usize].as_str())
                .collect();
            if r.count_needs_text() {
                r.count_batch(&hit_texts).unwrap();
            }
            let c = r.counts();
            assert!(c.exact);
            assert_eq!(c.total, 4, "positions={positions}");
            // the literal phrase: the words as written, adjacent
            assert_eq!(
                passing(&index, &literal, &texts),
                vec![(5, false), (6, false)],
                "positions={positions}"
            );
            by_flavour.push(got);
            // relevance: every typed word in order (2000) first, then the
            // exact phrase (its BM25), then the rest
            let ranked = SearchOptions {
                order: crate::ResultsOrder::Relevance,
                ..fuzzy.clone()
            };
            let r = index.search_options(&ranked).unwrap();
            let ids: Vec<u64> = r.hits.iter().map(|h| h.line_id).collect();
            if positions {
                assert_eq!(&ids[..2], &[6, 5]);
                let mut sorted = ids.clone();
                sorted.sort();
                assert_eq!(sorted, [0, 1, 5, 6]);
                // the quoted words score no clause of their own: 1000 for the
                // unquoted exact word + 1 per phrase word (+ BM25 parts),
                // the 2000 boost on line 6 only
                let score =
                    |id: u64| r.scores().unwrap()[ids.iter().position(|&i| i == id).unwrap()];
                for id in [0, 1, 5] {
                    assert!(
                        (1002.0..1012.0).contains(&score(id)),
                        "line {id}: {}",
                        score(id)
                    );
                }
                assert!((3002.0..3012.0).contains(&score(6)), "line 6: {}", score(6));
            } else {
                assert_eq!(
                    r.notices(),
                    [crate::NOTICE_RELEVANCE_NEEDS_POSITIONS.to_string()]
                );
            }
        }
        assert_eq!(by_flavour[0], by_flavour[1]);
    }

    #[test]
    fn cross_line_skips_line_edge_enumerators() {
        // Otzaria's content_range: the break joins content words; a trailing
        // enumerator of L and a leading one of L + 1 are skipped, for gaps and
        // for matching. One pair per book.
        const Q: &str = "\u{05e7}";
        let texts: Vec<String> = vec![
            format!("{XF} {XA} {{{Q}}}"), // 0 | 1: phrase across {q} | (q)
            format!("({Q}) {XB} {XC}"),
            format!("{XF} {XA} (49):"), // 2 | 3: trailing number
            format!("{XB} {XC}"),
            format!("{XF} {XA}"), // 4 | 5: q only as an enumerator
            format!("({Q}) {XF}"),
            format!("{XF} {XA}"), // 6 | 7: q as a word (control)
            format!("{XF} {Q}"),
            format!("({Q})"), // 8 | 9: a line of only an enumerator
            format!("{XA} {XB}"),
        ];
        let books = [1, 1, 2, 2, 3, 3, 4, 4, 5, 5];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, books[i], t, None, false))
            .collect();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            let phrase = SearchOptions {
                query: format!("{XA} {XB} {XC}"),
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 0] }),
                cross_line: true,
                ..Default::default()
            };
            assert_eq!(
                passing(&index, &phrase, &texts),
                vec![(0, true), (2, true)],
                "positions={positions}"
            );
            let gap = SearchOptions {
                query: format!("{XA} {XC}"),
                proximity: Some(ProximitySpec::Ordered { gaps: vec![1] }),
                cross_line: true,
                ..Default::default()
            };
            assert_eq!(
                passing(&index, &gap, &texts),
                vec![(0, true), (2, true)],
                "positions={positions}"
            );
            let anywhere = SearchOptions {
                query: format!("{XA} {Q}"),
                cross_line: true,
                ..Default::default()
            };
            // line 0 holds q in-line (its own enumerator: in-line words are not edge-limited)
            assert_eq!(
                passing(&index, &anywhere, &texts),
                vec![(0, false), (6, true)],
                "positions={positions}"
            );
            let none = SearchOptions {
                query: format!("{Q} {XA}"),
                cross_line: true,
                ..Default::default()
            };
            assert!(
                !passing(&index, &none, &texts)
                    .iter()
                    .any(|&(id, _)| id == 8),
                "positions={positions}"
            );
        }
    }

    #[test]
    fn cross_line_deleted_next_line_and_in_line_wins() {
        let texts: Vec<String> = vec![
            format!("{XF} {XA}"),
            format!("{XB} {XF}"),
            format!("{XA} {XB}"),
            format!("{XB}"),
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, 1, t, None, false))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let index = build(dir.path(), IndexOptions::default(), &docs);
        let o = SearchOptions {
            query: format!("{XA} {XB}"),
            proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
            cross_line: true,
            ..Default::default()
        };
        // line 2 is in-line (its next line also continues: in-line wins)
        assert_eq!(passing(&index, &o, &texts), vec![(0, true), (2, false)]);
        let mut w = index.writer(50_000_000, 1).unwrap();
        w.delete(1);
        w.commit(None).unwrap();
        assert_eq!(passing(&index, &o, &texts), vec![(2, false)]);
    }

    /// The chained cross-line pass (`SEFORIM_CROSS_LINE=chained`) equals the
    /// default bitmap pass: hits, next line ids, windows and counts,
    /// over an enumerated fixture (phrases, ordered / any-order distances,
    /// proximity, words anywhere, partial matching, a negative, a book filter,
    /// resume, no-cross lines, edge enumerators, a deleted line) on both
    /// flavours and on layouts of one to five segments built deterministically
    /// (one indexing thread, a commit per segment: pairs across a segment
    /// boundary). Every search crossing lines in a test also asserts the two
    /// passes' pairs equal inside `cross_line::find`.
    #[test]
    fn cross_line_chained_pass_equals_legacy() {
        const Q: &str = "\u{05e7}";
        let words = [XA, XB, XC, XF];
        // an enumerated corpus: every line 1-3 words, some edge enumerators
        let mut texts: Vec<String> = Vec::new();
        for i in 0..40usize {
            let n = 1 + i % 3;
            let mut line: Vec<String> = (0..n)
                .map(|j| words[(i * 7 + j * 3 + i / 5) % 4].to_string())
                .collect();
            if i % 9 == 4 {
                line.insert(0, format!("({Q})"));
            }
            if i % 11 == 6 {
                line.push(format!("{{{Q}}}"));
            }
            texts.push(line.join(" "));
        }
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, 1 + (i / 13) as u64, t, None, i % 10 == 7))
            .collect();
        let requests: Vec<SearchOptions> = {
            let base = |q: String| SearchOptions {
                query: q,
                cross_line: true,
                ..Default::default()
            };
            vec![
                SearchOptions {
                    proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                    ..base(format!("{XA} {XB}"))
                },
                SearchOptions {
                    proximity: Some(ProximitySpec::Ordered { gaps: vec![0, 0] }),
                    ..base(format!("{XA} {XB} {XC}"))
                },
                SearchOptions {
                    proximity: Some(ProximitySpec::Ordered { gaps: vec![2] }),
                    ..base(format!("{XC} {XA}"))
                },
                SearchOptions {
                    proximity: Some(ProximitySpec::AnyOrder { distance: 1 }),
                    ..base(format!("{XB} {XF}"))
                },
                SearchOptions {
                    max_word_distance: Some(2),
                    require_ordered: true,
                    ..base(format!("{XA} {XC}"))
                },
                SearchOptions {
                    max_word_distance: Some(1),
                    ..base(format!("{XF} {XB}"))
                },
                base(format!("{XA} {XB} {XC}")),
                base(format!("{XA} {Q}")),
                SearchOptions {
                    word_match: Some(crate::options::WordMatchSpec::AtLeast { count: 2 }),
                    ..base(format!("{XA} {XB} {XC}"))
                },
                SearchOptions {
                    exclude: Some(crate::options::ExcludeOptions {
                        query: XF.into(),
                        ..Default::default()
                    }),
                    ..base(format!("{XA} {XB}"))
                },
                SearchOptions {
                    books: Some(vec![2]),
                    ..base(format!("{XB} {XC}"))
                },
                SearchOptions {
                    after_position: Some(15),
                    proximity: Some(ProximitySpec::Ordered { gaps: vec![1] }),
                    ..base(format!("{XC} {XB}"))
                },
            ]
        };
        for positions in [true, false] {
            // 1..=5 segments: the docs split in order into `parts` commits
            for parts in 1..=5usize {
                let dir = tempfile::tempdir().unwrap();
                let index = LineIndex::create(
                    dir.path(),
                    IndexOptions {
                        positions,
                        keep_marks: false,
                    },
                )
                .unwrap();
                let mut w = index.writer(50_000_000, 1).unwrap();
                for chunk in docs.chunks(docs.len().div_ceil(parts)) {
                    for d in chunk {
                        w.add(d).unwrap();
                    }
                    w.commit(None).unwrap();
                }
                w.delete(21);
                w.commit(None).unwrap();
                for (n, o) in requests.iter().enumerate() {
                    let run = |legacy: bool| {
                        index
                            .test_only_chained_cross
                            .store(!legacy, std::sync::atomic::Ordering::Relaxed);
                        let mut r = index.search_options(o).unwrap();
                        let hits = r.hits.clone();
                        let windows: Vec<String> = hits
                            .iter()
                            .map(|h| {
                                let next = h.next_line_id.map(|x| texts[x as usize].as_str());
                                format!(
                                    "{:?}",
                                    r.session.locate_pair(&texts[h.line_id as usize], next)
                                )
                            })
                            .collect();
                        let hit_texts: Vec<&str> = hits
                            .iter()
                            .map(|h| texts[h.line_id as usize].as_str())
                            .collect();
                        if r.count_needs_text() {
                            r.count_batch(&hit_texts).unwrap();
                        }
                        (hits, windows, r.counts())
                    };
                    let legacy = run(true);
                    let chained = run(false);
                    index
                        .test_only_chained_cross
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    assert_eq!(
                        chained, legacy,
                        "positions={positions} segments={parts} request {n}"
                    );
                }
            }
        }
    }

    /// Resume after a position (FtsLib's `afterPosition`): cross-line hits
    /// are bounded by their first line, like the in-line ones.
    #[test]
    fn resume_after_position_cross_line() {
        let texts: Vec<String> = vec![
            format!("{XF} {XA}"),
            format!("{XB} {XF}"),
            format!("{XA} {XB}"),
            format!("{XB}"),
        ];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, 1, t, None, false))
            .collect();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            let o = |after: Option<u64>| SearchOptions {
                query: format!("{XA} {XB}"),
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0] }),
                cross_line: true,
                after_position: after,
                ..Default::default()
            };
            assert_eq!(
                passing(&index, &o(None), &texts),
                vec![(0, true), (2, false)]
            );
            assert_eq!(passing(&index, &o(Some(0)), &texts), vec![(2, false)]);
            assert_eq!(passing(&index, &o(Some(1)), &texts), vec![(2, false)]);
            assert_eq!(passing(&index, &o(Some(2)), &texts), vec![]);
            assert_eq!(index.search_options(&o(Some(2))).unwrap().hits.len(), 0);
        }
    }

    /// Otzaria's section rule: a heading line (`<h...`) opens a new section
    /// and belongs to it; the lines before a book's first heading are one
    /// section; a footnote line (`section_of`) takes its anchor's section.
    fn section_fixture() -> (Vec<String>, Vec<LineDoc>) {
        // book 1: S0 = lines 0..2 (A | B | F), S3 = lines 3..5 (heading F | A | C);
        // notes book 9 (fed right after its book, as the hosts do): line 6 (B),
        // a footnote of line 4 (in S3); book 2: line 7 (A B C); book 3: line 8 (A B)
        let texts: Vec<String> = vec![
            XA.to_string(),
            XB.to_string(),
            XF.to_string(),
            format!("<h2>{XF}</h2>"),
            XA.to_string(),
            XC.to_string(),
            XB.to_string(),
            format!("{XA} {XB} {XC}"),
            format!("{XA} {XB}"),
        ];
        let book = |i: usize| match i {
            6 => 9,
            7 => 2,
            8 => 3,
            _ => 1,
        };
        let docs = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, book(i), t, (i == 6).then_some(4), false))
            .collect();
        (texts, docs)
    }

    #[test]
    fn same_section_follows_the_heading_rule() {
        let (texts, docs) = section_fixture();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            let ids = |o: &SearchOptions| -> Vec<u64> {
                passing(&index, o, &texts)
                    .into_iter()
                    .map(|h| h.0)
                    .collect()
            };
            let same = |q: String| SearchOptions {
                query: q,
                same_section: true,
                ..Default::default()
            };
            assert_eq!(
                ids(&same(format!("{XA} {XB}"))),
                vec![0, 1, 4, 6, 7, 8],
                "positions={positions}"
            );
            // the heading belongs to the section it opens, not to the one before
            assert_eq!(ids(&same(format!("{XF} {XA}"))), vec![0, 2, 3, 4]);
            assert_eq!(ids(&same(format!("{XA} {XB} {XC}"))), vec![4, 5, 6, 7]);
            let two = SearchOptions {
                word_match: Some(WordMatchSpec::AtLeast { count: 2 }),
                ..same(format!("{XA} {XB} {XC}"))
            };
            assert_eq!(ids(&two), vec![0, 1, 4, 5, 6, 7, 8]);
            // negative scope: sections holding the negative word are dropped whole
            let neg = SearchOptions {
                query: XA.to_string(),
                exclude: Some(ExcludeOptions {
                    query: XC.to_string(),
                    same_section: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            assert_eq!(ids(&neg), vec![0, 8]);
            assert!(!index.search_options(&neg).unwrap().count_needs_text());
        }
    }

    /// The section keys a reference computes from the texts by Otzaria's rule
    /// (`reference_of_line`): per line, the line id of its section's opener.
    fn reference_sections(docs: &[LineDoc]) -> std::collections::HashMap<u64, u64> {
        let mut out = std::collections::HashMap::new();
        let mut last: Option<(u64, u64)> = None;
        for d in docs {
            let key = match d.section_of {
                Some(anchor) => out[&anchor],
                None if d.text.starts_with("<h") => d.line_id,
                None => match last {
                    Some((book, k)) if book == d.book_id => k,
                    _ => d.line_id,
                },
            };
            if d.section_of.is_none() {
                last = Some((d.book_id, key));
            }
            out.insert(d.line_id, key);
        }
        out
    }

    /// A brute-force same-section search over the texts: the lines holding a
    /// word (whole-word, on the plain text) inside a section that holds at
    /// least `min` of the words; minus the sections holding every `exclude`
    /// word.
    fn reference_same_section(
        docs: &[LineDoc],
        words: &[&str],
        min: usize,
        exclude: &[&str],
    ) -> Vec<u64> {
        let sections = reference_sections(docs);
        let has = |d: &LineDoc, w: &str| {
            let plain = d.text.replace("<h2>", " ").replace("</h2>", " ");
            plain.split_whitespace().any(|t| t == w)
        };
        let mut words_in: std::collections::HashMap<u64, std::collections::HashSet<&str>> =
            Default::default();
        let mut excl_in: std::collections::HashMap<u64, std::collections::HashSet<&str>> =
            Default::default();
        for d in docs {
            for &w in words {
                if has(d, w) {
                    words_in.entry(sections[&d.line_id]).or_default().insert(w);
                }
            }
            for &w in exclude {
                if has(d, w) {
                    excl_in.entry(sections[&d.line_id]).or_default().insert(w);
                }
            }
        }
        let mut out: Vec<u64> = docs
            .iter()
            .filter(|d| {
                let s = sections[&d.line_id];
                words.iter().any(|w| has(d, w))
                    && words_in.get(&s).map_or(0, |set| set.len()) >= min
                    && (exclude.is_empty()
                        || excl_in.get(&s).map_or(0, |set| set.len()) < exclude.len())
            })
            .map(|d| d.position)
            .collect();
        out.sort_unstable();
        out
    }

    /// Lines over four words and headings, several books and footnotes, fed
    /// by several writers (a commit and a new writer every few lines: the
    /// resumed book continues its section) and searched against the
    /// brute-force reference.
    #[test]
    fn same_section_equals_a_brute_force_reference() {
        let words = [XA, XB, XC, XF];
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut docs: Vec<LineDoc> = Vec::new();
        let mut id = 0u64;
        for book in 1..=4u64 {
            let first_line = id;
            for _ in 0..25 {
                let r = next();
                let text = if r % 6 == 0 {
                    format!("<h2>{}</h2>", words[(r >> 8) as usize % 4])
                } else {
                    let n = 1 + (r >> 4) as usize % 2;
                    (0..n)
                        .map(|k| words[(r >> (12 + 4 * k)) as usize % 4])
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                docs.push(xline(id, book, &text, None, false));
                id += 1;
            }
            // the book's notes book: footnotes of some of its lines
            for k in 0..4u64 {
                let r = next();
                let anchor = first_line + (r % 25);
                docs.push(xline(
                    id,
                    100 + book,
                    words[(r >> 8) as usize % 4],
                    Some(anchor),
                    false,
                ));
                let _ = k;
                id += 1;
            }
        }
        let texts: Vec<String> = docs.iter().map(|d| d.text.clone()).collect();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = LineIndex::create(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
            )
            .unwrap();
            for chunk in docs.chunks(11) {
                let mut w = index.writer(50_000_000, 1).unwrap();
                for l in chunk {
                    w.add(l).unwrap();
                }
                w.commit(None).unwrap();
            }
            let ids = |o: &SearchOptions| -> Vec<u64> {
                passing(&index, o, &texts)
                    .into_iter()
                    .map(|h| h.0)
                    .collect()
            };
            for (q, min) in [
                (vec![XA, XB], 2),
                (vec![XA, XC, XF], 3),
                (vec![XB, XC, XF], 2),
                (vec![XA, XB, XC, XF], 3),
            ] {
                let o = SearchOptions {
                    query: q.join(" "),
                    same_section: true,
                    word_match: (min < q.len()).then_some(WordMatchSpec::AtLeast { count: min }),
                    ..Default::default()
                };
                assert_eq!(
                    ids(&o),
                    reference_same_section(&docs, &q, min, &[]),
                    "query {q:?} min {min} positions={positions}"
                );
            }
            let neg = SearchOptions {
                query: XA.to_string(),
                exclude: Some(ExcludeOptions {
                    query: format!("{XB} {XC}"),
                    same_section: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            assert_eq!(
                ids(&neg),
                reference_same_section(&docs, &[XA], 1, &[XB, XC]),
                "negative positions={positions}"
            );
        }
    }

    #[test]
    fn partial_modes_ignore_order_and_count_distinct_words() {
        // 0: B A (reverse order) | 1: A alone | 2: A C
        let texts: Vec<String> = vec![format!("{XB} {XA}"), XA.to_string(), format!("{XA} {XC}")];
        let docs: Vec<LineDoc> = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, 1, t, None, false))
            .collect();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            let ids = |o: &SearchOptions| -> Vec<u64> {
                passing(&index, o, &texts)
                    .into_iter()
                    .map(|h| h.0)
                    .collect()
            };
            let ordered = |q: String, m: WordMatchSpec| SearchOptions {
                query: q,
                word_match: Some(m),
                proximity: Some(ProximitySpec::Ordered { gaps: vec![0; 2] }),
                ..Default::default()
            };
            // most of 2 = 2 and at least 2 need both words, in any order
            assert_eq!(
                ids(&ordered(format!("{XA} {XB}"), WordMatchSpec::MostWords)),
                vec![0],
                "positions={positions}"
            );
            assert_eq!(
                ids(&ordered(
                    format!("{XA} {XB}"),
                    WordMatchSpec::AtLeast { count: 2 }
                )),
                vec![0]
            );
            // a word typed twice counts once: A A B at least 2 = A and B
            assert_eq!(
                ids(&ordered(
                    format!("{XA} {XA} {XB}"),
                    WordMatchSpec::AtLeast { count: 2 }
                )),
                vec![0]
            );
            assert_eq!(
                ids(&ordered(format!("{XA} {XA} {XB}"), WordMatchSpec::AnyWord)),
                vec![0, 1, 2]
            );
        }
    }

    // Otzaria's `scope_engine` fixture (otzaria_search_engine 5babbce,
    // search_engine_tests.rs): one book, its lines in order. Otzaria's line id
    // id_base + k is our line k - 1 (line id = position = ordinal), book 7.
    // 0: h1 heading | 1: h2 heading (section A) | 2: S_EINO S_MITKAVEN S_BESHABAT
    // 3: S_MITASEK S_BACHALAVIM | 4: h2 heading (section B) | 5: S_NADON ...
    // 6: S_MITASEK ... S_EINO S_MITKAVEN ...
    const S_MITKAVEN: &str = "\u{05de}\u{05ea}\u{05db}\u{05d5}\u{05d9}\u{05df}";
    const S_MITASEK: &str = "\u{05de}\u{05ea}\u{05e2}\u{05e1}\u{05e7}";
    const S_BACHALAVIM: &str = "\u{05d1}\u{05d7}\u{05dc}\u{05d1}\u{05d9}\u{05dd}";
    const S_NADON: &str = "\u{05e0}\u{05d3}\u{05d5}\u{05df}";
    const S_BESHABAT: &str = "\u{05d1}\u{05e9}\u{05d1}\u{05ea}";

    fn otzaria_scope_fixture() -> (Vec<String>, Vec<LineDoc>) {
        let texts: Vec<String> = vec![
            "<h1>\u{05e1}\u{05e4}\u{05e8} \u{05d4}\u{05d1}\u{05d3}\u{05d9}\u{05e7}\u{05d4}</h1>".into(),
            "<h2>\u{05e1}\u{05d9}\u{05de}\u{05df} \u{05d0}</h2>".into(),
            "\u{05d3}\u{05d9}\u{05df} \u{05d0}\u{05d9}\u{05e0}\u{05d5} \u{05de}\u{05ea}\u{05db}\u{05d5}\u{05d9}\u{05df} \u{05d1}\u{05e9}\u{05d1}\u{05ea}".into(),
            "\u{05d5}\u{05d3}\u{05d9}\u{05df} \u{05de}\u{05ea}\u{05e2}\u{05e1}\u{05e7} \u{05d1}\u{05d7}\u{05dc}\u{05d1}\u{05d9}\u{05dd} \u{05d5}\u{05e2}\u{05e8}\u{05d9}\u{05d5}\u{05ea}".into(),
            "<h2>\u{05e1}\u{05d9}\u{05de}\u{05df} \u{05d1}</h2>".into(),
            "\u{05db}\u{05d0}\u{05df} \u{05e0}\u{05d3}\u{05d5}\u{05df} \u{05e8}\u{05e7} \u{05d1}\u{05de}\u{05dc}\u{05d0}\u{05db}\u{05ea} \u{05e9}\u{05d1}\u{05ea}".into(),
            "\u{05de}\u{05ea}\u{05e2}\u{05e1}\u{05e7} \u{05d5}\u{05d2}\u{05dd} \u{05d0}\u{05d9}\u{05e0}\u{05d5} \u{05de}\u{05ea}\u{05db}\u{05d5}\u{05d9}\u{05df} \u{05d1}\u{05d0}\u{05d5}\u{05ea}\u{05d4} \u{05e9}\u{05d5}\u{05e8}\u{05d4}".into(),
        ];
        let docs = texts
            .iter()
            .enumerate()
            .map(|(i, t)| xline(i as u64, 7, t, None, false))
            .collect();
        (texts, docs)
    }

    /// Runs `check` on the Otzaria scope fixture in both index flavours.
    fn with_otzaria_scope(check: impl Fn(&LineIndex, &[String], bool)) {
        let (texts, docs) = otzaria_scope_fixture();
        for positions in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let index = build(
                dir.path(),
                IndexOptions {
                    positions,
                    keep_marks: false,
                },
                &docs,
            );
            check(&index, &texts, positions);
        }
    }

    fn scope_ids(index: &LineIndex, o: &SearchOptions, texts: &[String]) -> Vec<u64> {
        passing(index, o, texts).into_iter().map(|h| h.0).collect()
    }

    // Otzaria same_section_scope_matches_across_lines_under_one_heading (5babbce)
    #[test]
    fn otzaria_same_section_scope_matches_across_lines_under_one_heading() {
        with_otzaria_scope(|index, texts, positions| {
            let same = |q: String| SearchOptions {
                query: q,
                same_section: true,
                ..Default::default()
            };
            assert_eq!(
                scope_ids(index, &same(format!("{S_MITKAVEN} {S_MITASEK}")), texts),
                vec![2, 3, 6],
                "positions={positions}"
            );
            // the two words sit in different sections: no hit
            assert_eq!(
                scope_ids(index, &same(format!("{S_BESHABAT} {S_NADON}")), texts),
                Vec::<u64>::new(),
                "positions={positions}"
            );
        });
    }

    // Otzaria same_section_negative_scope_excludes_whole_section (5babbce)
    #[test]
    fn otzaria_same_section_negative_scope_excludes_whole_section() {
        with_otzaria_scope(|index, texts, positions| {
            let neg = |ex: String| SearchOptions {
                query: S_MITKAVEN.to_string(),
                same_section: true,
                exclude: Some(ExcludeOptions {
                    query: ex,
                    same_section: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            // section A holds both negative words (on line 3, not a hit line): dropped whole
            assert_eq!(
                scope_ids(index, &neg(format!("{S_MITASEK} {S_BACHALAVIM}")), texts),
                vec![6],
                "positions={positions}"
            );
            // no section holds both negative words: nothing dropped
            assert_eq!(
                scope_ids(index, &neg(format!("{S_BACHALAVIM} {S_NADON}")), texts),
                vec![2, 6],
                "positions={positions}"
            );
        });
    }

    // Otzaria same_section_scope_count_matches_search (5babbce)
    #[test]
    fn otzaria_same_section_scope_count_matches_search() {
        with_otzaria_scope(|index, texts, positions| {
            let o = SearchOptions {
                query: format!("{S_MITKAVEN} {S_MITASEK}"),
                same_section: true,
                ..Default::default()
            };
            let mut r = index.search_options(&o).unwrap();
            let hit_texts: Vec<&str> = r
                .hits
                .iter()
                .map(|h| texts[h.line_id as usize].as_str())
                .collect();
            if r.count_needs_text() {
                r.count_batch(&hit_texts).unwrap();
            }
            let c = r.counts();
            assert!(c.exact, "positions={positions}");
            assert_eq!(c.total, 3, "positions={positions}");
            assert_eq!(c.books, vec![(7, 3)], "positions={positions}");
        });
    }

    // Otzaria word_match_same_section_counts_distinct_words_per_section (5babbce)
    #[test]
    fn otzaria_word_match_same_section_counts_distinct_words_per_section() {
        with_otzaria_scope(|index, texts, positions| {
            let q = format!("{S_MITKAVEN} {S_BACHALAVIM} {S_NADON}");
            let mode = |m: WordMatchSpec| SearchOptions {
                query: q.clone(),
                same_section: true,
                word_match: Some(m),
                ..Default::default()
            };
            // most of 3 = 2: section A has two words, section B has two
            assert_eq!(
                scope_ids(index, &mode(WordMatchSpec::MostWords), texts),
                vec![2, 3, 5, 6],
                "positions={positions}"
            );
            // all three: no section holds them all
            assert_eq!(
                scope_ids(index, &mode(WordMatchSpec::AtLeast { count: 3 }), texts),
                Vec::<u64>::new(),
                "positions={positions}"
            );
        });
    }

    // Otzaria any_word_in_section_scope_matches_lines_with_any_word (5babbce)
    #[test]
    fn otzaria_any_word_in_section_scope_matches_lines_with_any_word() {
        with_otzaria_scope(|index, texts, positions| {
            let o = SearchOptions {
                query: format!("{S_MITKAVEN} {S_BACHALAVIM}"),
                same_section: true,
                word_match: Some(WordMatchSpec::AnyWord),
                ..Default::default()
            };
            assert_eq!(
                scope_ids(index, &o, texts),
                vec![2, 3, 6],
                "positions={positions}"
            );
        });
    }
}
