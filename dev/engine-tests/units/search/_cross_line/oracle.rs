//! A brute-force text reference for cross-line matching: every live line
//! located on its text alone, else joined with the line after it (the next
//! position alive, the same book, neither line flagged no-cross) by the
//! search's own text locator. The cross-line pass (bitmaps, then the pairs'
//! positions or the host's texts) must find exactly these lines.

use seforim_engine::{LineDoc, SnippetSession};

/// (line id, crossed) in catalog order of every line of `lines` (the live
/// lines, any order) in `in_scope` that passes on its text: alone (crossed
/// false), else with the next line joined and a matched word on each line
/// (crossed true). `in_scope`: the request's line filters (books, resume
/// position) and no line the negative query holds (the session's text
/// locator does not apply it on an index with positions).
pub(crate) fn text_hits(
    session: &mut SnippetSession,
    lines: &[&LineDoc],
    mut in_scope: impl FnMut(&LineDoc) -> bool,
) -> Vec<(u64, bool)> {
    let mut lines = lines.to_vec();
    lines.sort_by_key(|l| l.position);
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if !in_scope(l) {
            continue;
        }
        if session.locate_pair(&l.text, None).is_some() {
            out.push((l.line_id, false));
            continue;
        }
        let Some(n) = lines.get(i + 1) else { continue };
        if n.position != l.position + 1 || n.book_id != l.book_id || l.no_cross || n.no_cross {
            continue;
        }
        let Some(s) = session.locate_pair(&l.text, Some(&n.text)) else {
            continue;
        };
        let Some(at) = s.break_at else { continue };
        // the marks' starts (UTF-16 offsets into `L + "\n" + next`) on both sides of the break
        let starts: Vec<usize> = s.marks.chunks(3).map(|m| m[0] as usize).collect();
        if starts.iter().any(|&st| st < at) && starts.iter().any(|&st| st > at) {
            out.push((l.line_id, true));
        }
    }
    out
}
