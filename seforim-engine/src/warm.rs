//! Warm-up: reading a file's pages so the OS caches them (see
//! [`crate::LineIndex::warm_up`]).

/// Reads one byte of every 4 KB page of `bytes` (a file mapping: each read
/// faults the page in; the OS reads ahead). Returns the length.
pub fn touch_pages(bytes: &[u8]) -> u64 {
    let mut sum = 0u8;
    for page in bytes.chunks(4096) {
        sum = sum.wrapping_add(page[0]);
    }
    std::hint::black_box(sum);
    bytes.len() as u64
}

#[cfg(test)]
mod tests {
    #[test]
    fn warm_up_reads_the_index_and_searches_still_work() {
        let dir = tempfile::tempdir().unwrap();
        let index = crate::LineIndex::create_sample(
            dir.path(),
            crate::IndexOptions {
                positions: true,
                keep_marks: false,
            },
        )
        .unwrap();
        let mut w = index.writer(30_000_000, 1).unwrap();
        for i in 0..50u64 {
            w.add(&crate::LineDoc {
                line_id: i,
                position: i,
                book_id: 1,
                text: "alpha beta gamma".into(),
                scope_key: None,
                no_cross: false,
                extra: Vec::new(),
            })
            .unwrap();
        }
        w.commit(None).unwrap();
        w.merge_all().unwrap();
        let without = index.warm_up(false).unwrap();
        let with = index.warm_up(true).unwrap();
        assert!(without > 0 && with > without, "{without} {with}");
        let hits = index
            .search_options(&crate::test_syntax::opts_plain("beta"))
            .unwrap();
        assert_eq!(hits.counts().total, 50);
    }
}
