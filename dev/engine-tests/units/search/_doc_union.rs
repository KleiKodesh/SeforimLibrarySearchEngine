//! `seforim_engine::search::_doc_union`: the union of many terms' postings
//! (one dominant spelling asked outside the heap, the rest in it) names the
//! same docs and positions as each term's postings read on its own, under
//! random seeks and advances.

use std::collections::BTreeMap;

use seforim_engine::search::_doc_union::DocUnion;
use seforim_engine::*;
use tantivy::postings::Postings;
use tantivy::schema::IndexRecordOption;
use tantivy::DocSet;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Each term's docs and positions, read from its own postings.
fn oracle(
    inverted: &tantivy::InvertedIndexReader,
    field: tantivy::schema::Field,
    terms: &[String],
) -> BTreeMap<u32, Vec<u32>> {
    let mut out: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for t in terms {
        let Some(mut p) = inverted
            .read_postings(
                &tantivy::Term::from_field_text(field, t),
                IndexRecordOption::WithFreqsAndPositions,
            )
            .unwrap()
        else {
            continue;
        };
        while p.doc() != tantivy::TERMINATED {
            let mut pos = Vec::new();
            p.append_positions_with_offset(0, &mut pos);
            out.entry(p.doc()).or_default().extend(pos);
            p.advance();
        }
    }
    for v in out.values_mut() {
        v.sort_unstable();
        v.dedup();
    }
    out
}

#[test]
fn a_union_of_skewed_terms_names_each_terms_docs_and_positions() {
    // one spelling in most lines, a few common ones, many rare ones
    let rare: Vec<String> = (0..60)
        .map(|i| {
            format!(
                "לו{}",
                "אבגדהוזחטי"
                    .chars()
                    .nth(i % 10)
                    .unwrap()
                    .to_string()
                    .repeat(1 + i / 10)
            )
        })
        .collect();
    let mut r = Rng(0x5DEE_CE66_D1CE_4E5B);
    let texts: Vec<String> = (0..3000)
        .map(|_| {
            let n = 1 + r.below(12) as usize;
            (0..n)
                .map(|_| match r.below(20) {
                    0..=7 => "לו".to_string(),
                    8..=9 => "ללו".to_string(),
                    10 => rare[r.below(rare.len() as u64) as usize].clone(),
                    _ => "אמר".to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let index = LineIndex::create_sample(
        dir.path(),
        IndexOptions {
            positions: true,
            keep_marks: false,
        },
    )
    .unwrap();
    let mut w = index.writer(50_000_000, 1).unwrap();
    for (i, text) in texts.iter().enumerate() {
        w.add(&LineDoc {
            line_id: 1 + i as u64,
            position: i as u64,
            book_id: 1,
            text: text.clone(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        })
        .unwrap();
    }
    w.commit(None).unwrap();
    let searcher = index.searcher();
    let field = index.fields().text;
    for segment in searcher.segment_readers() {
        let inverted = segment.inverted_index(field).unwrap();
        let sets: Vec<Vec<String>> = vec![
            rare.clone(),
            [vec!["לו".to_string()], rare.clone()].concat(),
            [
                vec!["לו".to_string(), "ללו".to_string(), "אמר".to_string()],
                rare.clone(),
            ]
            .concat(),
            vec!["ללו".to_string(), rare[3].clone()],
            vec!["לו".to_string()],
        ];
        for (k, terms) in sets.iter().enumerate() {
            let want = oracle(&inverted, field, terms);
            let first = |from: u32| {
                want.range(from..)
                    .next()
                    .map_or(tantivy::TERMINATED, |(d, _)| *d)
            };
            for round in 0..20u64 {
                let mut u = DocUnion::open(
                    &inverted,
                    field,
                    terms,
                    IndexRecordOption::WithFreqsAndPositions,
                )
                .unwrap()
                .unwrap();
                let mut cur = u.doc();
                assert_eq!(cur, first(0), "set {k}: the first doc");
                while cur != tantivy::TERMINATED {
                    if r.below(3) > 0 {
                        let mut pos = Vec::new();
                        u.positions(&mut pos);
                        assert_eq!(&pos, &want[&cur], "set {k}: positions of doc {cur}");
                    }
                    let (got, expect) = match r.below(4) {
                        0 => (u.advance(), first(cur + 1)),
                        // a seek behind the current doc moves nothing
                        1 => (u.seek(cur.saturating_sub(r.below(3) as u32)), cur),
                        _ => {
                            let target = cur + 1 + r.below(if round < 10 { 2 } else { 40 }) as u32;
                            (u.seek(target), first(target))
                        }
                    };
                    assert_eq!(got, expect, "set {k}: after doc {cur}");
                    assert_eq!(u.doc(), got);
                    cur = got;
                }
            }
        }
    }
}
