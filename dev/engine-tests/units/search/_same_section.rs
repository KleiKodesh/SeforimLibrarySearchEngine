//! The same-section scope's walk (`search::_same_section`): what it finds, against a brute-force
//! reference, and what it reads. (Its rules on small fixtures are in `searcher.rs`.)

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use seforim_engine::*;

const A: &str = "\u{05d0}\u{05d1}\u{05d2}";
const B: &str = "\u{05d3}\u{05d4}\u{05d5}";
const C: &str = "\u{05d6}\u{05d7}\u{05d8}";
const D: &str = "\u{05d9}\u{05db}\u{05dc}";
const WORDS: [&str; 4] = [A, B, C, D];

/// A line whose id is its position.
fn line(id: u64, book: u64, section: u64, text: &str) -> LineDoc {
    LineDoc {
        line_id: id,
        position: id,
        book_id: book,
        text: text.into(),
        scope_key: Some(section),
        no_cross: false,
        extra: Vec::new(),
    }
}

/// Deletes `gone` and adds `lines` in one commit: a segment of its own.
fn edit(index: &LineIndex, gone: &[u64], lines: &[LineDoc]) {
    let mut w = index.writer(50_000_000, 1).unwrap();
    w.no_merges();
    gone.iter().for_each(|&id| w.delete(id));
    for l in lines {
        w.add(l).unwrap();
    }
    w.commit(None).unwrap();
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) % n
    }

    /// One to three words, the first of `WORDS` less often than the last.
    fn text(&mut self) -> String {
        (0..1 + self.below(3))
            .map(|_| WORDS[(self.below(4).max(self.below(4))) as usize])
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn has(line: &LineDoc, word: &str) -> bool {
    line.text.split(' ').any(|w| w == word)
}

/// The sections holding at least `min` of `words`, over every line.
fn sections_with(live: &BTreeMap<u64, LineDoc>, words: &[&str], min: usize) -> HashSet<u64> {
    let mut held: HashMap<u64, HashSet<&str>> = HashMap::new();
    for l in live.values() {
        held.entry(l.scope_key.unwrap())
            .or_default()
            .extend(words.iter().copied().filter(|w| has(l, w)));
    }
    held.into_iter()
        .filter(|(_, words)| words.len() >= min)
        .map(|(key, _)| key)
        .collect()
}

fn found(index: &LineIndex, o: &SearchOptions) -> Vec<u64> {
    index
        .search_options(o)
        .unwrap()
        .hits
        .iter()
        .map(|h| h.line_id)
        .collect()
}

/// Random small libraries: books of sections of 1 to 9 lines; on half of them each book is followed
/// by its notes book, whose lines belong to sections of the book; the lines spread at random over
/// three commits and a peer index (or all in one segment), some later rewritten, some deleted.
/// Searched with every number of words, at least N of them, negative words, book filters, position
/// ranges that start and end inside sections, and a cross-line search with the negative scope.
///
/// Catches: a section dropped because its words sit in different segments or in the peer; a deleted
/// or old line's word counted; a section cut by a position range judged by its part in the range;
/// a section opened too late for "at least N"; a word counted twice for one section; a hit outside
/// the scope.
#[test]
fn same_section_walk_equals_a_brute_force_reference() {
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let (mut hits, mut cut) = (0, 0);
    for round in 0..40u64 {
        let notes = round % 2 == 0;
        let one_segment = round % 5 == 0;
        let mut lines: Vec<LineDoc> = Vec::new();
        for book in 1..=4u64 {
            let mut keys = Vec::new();
            let mut key = lines.len() as u64;
            for i in 0..12 + random.below(20) {
                let id = lines.len() as u64;
                if i > 0 && random.below(5) == 0 {
                    key = id;
                }
                keys.push(key);
                lines.push(line(id, book, key, &random.text()));
            }
            let footnotes = if notes { random.below(6) } else { 0 };
            for _ in 0..footnotes {
                let anchor = keys[random.below(keys.len() as u64) as usize];
                lines.push(line(lines.len() as u64, 100 + book, anchor, &random.text()));
            }
        }
        // where each line goes (3: the peer), and the edits after
        let at: Vec<u64> = lines
            .iter()
            .map(|_| if one_segment { 0 } else { random.below(4) })
            .collect();
        let fate: Vec<u64> = lines
            .iter()
            .map(|_| if one_segment { 9 } else { random.below(10) })
            .collect();
        let (rewritten, gone) = (|i: usize| fate[i] < 2, |i: usize| fate[i] == 2);
        let mut live: BTreeMap<u64, LineDoc> = BTreeMap::new();
        for (i, l) in lines.iter().enumerate().filter(|(i, _)| !gone(*i)) {
            live.insert(i as u64, l.clone());
        }
        let first: Vec<LineDoc> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                if rewritten(i) {
                    LineDoc {
                        text: random.text(),
                        ..l.clone()
                    }
                } else {
                    l.clone()
                }
            })
            .collect();
        for positions in [true, false] {
            let options = IndexOptions {
                positions,
                keep_marks: false,
            };
            let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let library = LineIndex::create_sample(dirs[0].path(), options).unwrap();
            let peer = Arc::new(LineIndex::create_sample(dirs[1].path(), options).unwrap());
            let part = |p: u64| -> Vec<LineDoc> {
                (0..lines.len())
                    .filter(|&i| at[i] == p)
                    .map(|i| first[i].clone())
                    .collect()
            };
            let changes = |mine: &dyn Fn(u64) -> bool| -> (Vec<u64>, Vec<LineDoc>) {
                let own: Vec<usize> = (0..lines.len()).filter(|&i| mine(at[i])).collect();
                (
                    own.iter()
                        .copied()
                        .filter(|&i| rewritten(i) || gone(i))
                        .map(|i| i as u64)
                        .collect(),
                    own.iter()
                        .copied()
                        .filter(|&i| rewritten(i))
                        .map(|i| lines[i].clone())
                        .collect(),
                )
            };
            edit(&library, &[], &part(0));
            if !one_segment {
                edit(&library, &[], &part(1));
                edit(&library, &[], &part(2));
                let (old, new) = changes(&|p| p < 3);
                edit(&library, &old, &new);
                edit(&peer, &[], &part(3));
                let (old, new) = changes(&|p| p == 3);
                edit(&peer, &old, &new);
                library.attach_peers(vec![peer.clone()]).unwrap();
            }
            for query in 0..12 {
                let mut words = WORDS.to_vec();
                words.rotate_left(random.below(4) as usize);
                let mut q = words.split_off(random.below(3) as usize);
                if random.below(2) == 0 {
                    q.reverse();
                }
                let min = 1 + random.below(q.len() as u64) as usize;
                let exclude: Vec<&str> = words
                    .iter()
                    .copied()
                    .take(random.below(3) as usize)
                    .collect();
                // a book filter holds the notes book of each of its books (as the hosts' do);
                // position ranges are tried where every section's lines are neighbours
                let books: Option<Vec<u64>> = (random.below(2) == 0).then(|| {
                    let one = 1 + random.below(4);
                    let two = 1 + random.below(4);
                    vec![one, 100 + one, two, 100 + two]
                });
                let ranges: Option<Vec<(u64, u64)>> = (!notes && random.below(3) > 0).then(|| {
                    (0..1 + random.below(2))
                        .map(|_| {
                            let from = random.below(lines.len() as u64);
                            (from, from + random.below(30))
                        })
                        .collect()
                });
                let in_scope = |l: &LineDoc| {
                    books.as_ref().is_none_or(|b| b.contains(&l.book_id))
                        && ranges
                            .as_ref()
                            .is_none_or(|r| r.iter().any(|&(a, b)| (a..=b).contains(&l.position)))
                };
                let blocked = if exclude.is_empty() {
                    HashSet::new()
                } else {
                    sections_with(&live, &exclude, exclude.len())
                };
                let options = |q: &[&str]| SearchOptions {
                    books: books.clone(),
                    position_ranges: ranges.clone(),
                    exclude: Some(ExcludeOptions {
                        same_section: true,
                        ..Default::default()
                    }),
                    ..ftslib_query_syntax::opts_neg(&q.join(" "), &exclude.join(" "))
                };
                let what = format!("round {round} query {query}: {q:?} min {min} not {exclude:?} books {books:?} ranges {ranges:?} positions={positions}");

                let o = SearchOptions {
                    same_section: true,
                    // no meaning in the section scope
                    cross_line: random.below(2) == 0,
                    word_match: (min < q.len()).then_some(WordMatchSpec::AtLeast { count: min }),
                    ..options(&q)
                };
                let holding = sections_with(&live, &q, min);
                let want: Vec<u64> = live
                    .values()
                    .filter(|l| in_scope(l) && q.iter().any(|w| has(l, w)))
                    .filter(|l| {
                        holding.contains(&l.scope_key.unwrap())
                            && !blocked.contains(&l.scope_key.unwrap())
                    })
                    .map(|l| l.line_id)
                    .collect();
                assert_eq!(found(&library, &o), want, "{what}");
                assert_eq!(
                    library.count_options(&o, None).unwrap().total,
                    want.len() as u64,
                    "{what}"
                );
                hits += want.len();
                if ranges.is_some() {
                    // hits a search of the lines in range alone would miss
                    let ranged: BTreeMap<u64, LineDoc> = live
                        .iter()
                        .filter(|(_, l)| in_scope(l))
                        .map(|(k, l)| (*k, l.clone()))
                        .collect();
                    let alone = sections_with(&ranged, &q, min);
                    cut += want
                        .iter()
                        .filter(|id| !alone.contains(&live[*id].scope_key.unwrap()))
                        .count();
                }

                if positions && !exclude.is_empty() && q.len() > 1 {
                    let crossing = SearchOptions {
                        cross_line: true,
                        max_word_distance: Some(4),
                        ..options(&q[..2])
                    };
                    let all = SearchOptions {
                        exclude: None,
                        terms: ftslib_query_syntax::opts_plain(&q[..2].join(" ")).terms,
                        ..crossing.clone()
                    };
                    let mut want = found(&library, &all);
                    want.retain(|id| !blocked.contains(&live[id].scope_key.unwrap()));
                    assert_eq!(found(&library, &crossing), want, "cross-line, {what}");
                }
            }
        }
    }
    assert!(
        hits > 2_000 && cut > 20,
        "too little to compare: {hits} hits, {cut} in sections cut by a range"
    );
}

/// The docs read follow the scope and the rarest word, not the library: the same in a library of
/// 500 lines and of 5,000, for a book, for a position range that cuts a section, with a peer, and
/// for a negative word. Every line outside the scope holds the common words, and one of them the
/// rare one.
///
/// Catches: a word's postings read outside the scope; a common word read before the rare one; words
/// read after no section is left; a negative word read on after every possible section has it.
#[test]
fn same_section_reads_do_not_grow_outside_the_scope() {
    let mut per_size = Vec::new();
    for lines in [500u64, 5_000] {
        // books of 100 lines, sections of 10; B in every line, A in every second; C in line 205
        // (book 2) and in the last line; D in line 3
        let docs: Vec<LineDoc> = (0..lines)
            .map(|i| {
                let mut text = B.to_string();
                for (word, holds) in [
                    (A, i % 2 == 0),
                    (C, i == 205 || i == lines - 1),
                    (D, i == 3),
                ] {
                    if holds {
                        text = format!("{text} {word}");
                    }
                }
                line(i, i / 100, i / 10 * 10, &text)
            })
            .collect();
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let library = LineIndex::create_sample(dirs[0].path(), IndexOptions::default()).unwrap();
        edit(&library, &[], &docs);
        let peer =
            Arc::new(LineIndex::create_sample(dirs[1].path(), IndexOptions::default()).unwrap());
        edit(
            &peer,
            &[],
            &(0..30)
                .map(|i| line((1 << 40) + i, 900, 1 << 40, B))
                .collect::<Vec<_>>(),
        );
        library.attach_peers(vec![peer.clone()]).unwrap();

        let reads = |q: &str, change: SearchOptions, hits: usize| {
            let before = library.same_section_docs_read();
            let o = SearchOptions {
                terms: ftslib_query_syntax::opts_plain(q).terms,
                same_section: true,
                ..change
            };
            assert_eq!(found(&library, &o).len(), hits, "{q} in {lines} lines");
            library.same_section_docs_read() - before
        };
        let book = |b: u64| SearchOptions {
            books: Some(vec![b]),
            ..Default::default()
        };
        let range = |a: u64, b: u64| SearchOptions {
            position_ranges: Some(vec![(a, b)]),
            ..Default::default()
        };
        let both = format!("{A} {B}");
        let rare = format!("{B} {C}");
        let common = [reads(&both, book(1), 100), reads(&both, range(203, 211), 9)];
        // book 1 holds 50 A and 100 B; a batch more at a word's end
        assert!((150..=150 + 2 * 64).contains(&common[0]), "{common:?}");
        assert!(common[1] <= 11 + 10 + 20 + 2 * 64, "{common:?}");
        // C is in no line of book 1, so B is not read; in range 206..=208 it is found in the cut section
        assert_eq!(reads(&rare, book(1), 0), 0);
        let cut = reads(&rare, range(206, 208), 3);
        assert!(cut >= 1 + 10, "{cut}");
        // the negative pair D, B: B is read until the one section holding D has it, in the first
        // batch. (A alone is read by the search itself, not by the section scope.)
        let before = library.same_section_docs_read();
        let not = SearchOptions {
            exclude: Some(ExcludeOptions {
                same_section: true,
                ..Default::default()
            }),
            ..ftslib_query_syntax::opts_neg(A, &format!("{B} {D}"))
        };
        assert_eq!(found(&library, &not).len() as u64, lines / 2 - 5);
        let negative = library.same_section_docs_read() - before;
        // (the peer's 30 lines are one batch, read at the same time)
        assert_eq!(negative, 1 + 64 + 30);
        per_size.push((common, cut));
    }
    assert_eq!(per_size[0], per_size[1]);
}

/// A segment large enough to be read in several parts at once (270,000 lines).
///
/// Catches: a line lost or doubled where two parts meet, and a section or its count lost between
/// parts.
#[test]
fn same_section_in_a_segment_read_in_parts() {
    const LINES: u64 = 270_000;
    // sections of 7 lines: A in line 2 of each, B in line 5 of two of three, every tenth section C
    let (is_a, is_b) = (|i: u64| i % 7 == 2, |i: u64| i % 7 == 5 && i / 7 % 3 > 0);
    let (dir, options) = (
        tempfile::tempdir().unwrap(),
        IndexOptions {
            positions: false,
            keep_marks: false,
        },
    );
    let index = LineIndex::create_sample(dir.path(), options).unwrap();
    let mut w = index.writer(1_000_000_000, 1).unwrap();
    for i in 0..LINES {
        let text = if is_a(i) {
            A
        } else if is_b(i) {
            B
        } else if i % 70 == 0 {
            C
        } else {
            D
        };
        w.add(&line(i, 1 + i / 50_000, i / 7 * 7, text)).unwrap();
    }
    w.commit(None).unwrap();
    let same = |q: String| SearchOptions {
        same_section: true,
        ..ftslib_query_syntax::opts_plain(&q)
    };
    // (the last section is cut after its A: its B is past the end)
    let holds = |section: u64| section % 3 > 0 && section * 7 + 5 < LINES;
    let want: Vec<u64> = (0..LINES)
        .filter(|&i| (is_a(i) || is_b(i)) && holds(i / 7))
        .collect();
    assert_eq!(found(&index, &same(format!("{A} {B}"))), want);
    let not = SearchOptions {
        exclude: Some(ExcludeOptions {
            same_section: true,
            ..Default::default()
        }),
        ..ftslib_query_syntax::opts_neg(A, &format!("{B} {C}"))
    };
    let want: Vec<u64> = (0..LINES)
        .filter(|&i| is_a(i) && !(holds(i / 7) && i / 7 % 10 == 0))
        .collect();
    assert_eq!(found(&index, &not), want);
}
