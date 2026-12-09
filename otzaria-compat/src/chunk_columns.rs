//! Otzaria's chunk-recipe columns, written with each line through the writer's
//! generic hook ([`engine::LineHook`]):
//!
//! * `chunk_key`, `line_hash`, `line_check`: one value per Otzaria line of the
//!   row (a row holding a newline is several), from the book's raw rows set
//!   before its lines are added ([`set_book_chunk_keys`]; Otzaria's
//!   `add_text_book_impl` keys, semantic_keys.rs `column_values`);
//! * `text_hash`: the book's `libraryBookContentFingerprint`, on every line;
//! * a line with no book rows set (a user document, a host without chunk keys)
//!   gets `line_hash` from its own pieces, as Otzaria hashes a document's text.
//!
//! A commit after keys were set records the recipe in
//! [`crate::semantic::CHUNK_KEYS_FILE`]. Field handles are resolved once per
//! writer; per line the cost is one map lookup by line id (as before).

use std::collections::HashMap;
use std::path::Path;

use crate::engine::{ExtraKind, ExtraSink, LineDoc, LineHook, LineIndex, LineWriter, Result};
use crate::semantic::{
    CHUNK_KEYS_FILE, CHUNK_KEY_FIELD, LINE_CHECK_FIELD, LINE_HASH_FIELD, TEXT_HASH_FIELD, WINDOW_KEYS_FIELD,
};
use seforim_vectors::chunker::{BookNote, LineColumns};
use tantivy::schema::Field;

/// The hook: the columns' handles and the values set for lines not added yet.
pub struct ChunkColumns {
    chunk_key: Option<Field>,
    line_hash: Option<Field>,
    text_hash: Option<Field>,
    line_check: Option<Field>,
    window_keys: Option<Field>,
    /// Per piece columns and the book's text hash, by line id.
    stash: HashMap<u64, (Vec<LineColumns>, Option<u64>)>,
    /// Keys were set: the commit records the recipe.
    set: bool,
}

impl ChunkColumns {
    /// The hook for this writer's schema; None when it declares none of the columns.
    pub fn for_writer(writer: &LineWriter) -> Result<Option<Self>> {
        let f = |name| writer.extra_field(name, ExtraKind::U64);
        let me = ChunkColumns {
            chunk_key: f(CHUNK_KEY_FIELD)?,
            line_hash: f(LINE_HASH_FIELD)?,
            text_hash: f(TEXT_HASH_FIELD)?,
            line_check: f(LINE_CHECK_FIELD)?,
            window_keys: f(WINDOW_KEYS_FIELD)?,
            stash: HashMap::new(),
            set: false,
        };
        let any = me.chunk_key.is_some()
            || me.line_hash.is_some()
            || me.text_hash.is_some()
            || me.line_check.is_some();
        Ok(any.then_some(me))
    }
}

impl LineHook for ChunkColumns {
    fn extra(&mut self, line: &LineDoc, out: &mut ExtraSink<'_>) {
        match self.stash.remove(&line.line_id) {
            Some((pieces, text_hash)) => {
                for c in pieces {
                    if let Some(field) = self.chunk_key {
                        out.add_u64(field, c.chunk_key);
                    }
                    if let Some(field) = self.line_hash {
                        out.add_u64(field, c.line_hash);
                    }
                    if let Some(field) = self.line_check {
                        out.add_u64(field, u64::from(c.line_check));
                    }
                    if let Some(field) = self.window_keys {
                        for &v in &c.window_keys {
                            out.add_u64(field, v);
                        }
                    }
                }
                if let (Some(field), Some(hash)) = (self.text_hash, text_hash) {
                    out.add_u64(field, hash);
                }
            }
            None => {
                if let Some(field) = self.line_hash {
                    for piece in line.text.split('\n') {
                        let plain = seforim_vectors::chunker::normalize_text_for_indexing(piece);
                        out.add_u64(field, seforim_vectors::chunker::line_dedup_hash(&plain));
                    }
                }
            }
        }
    }

    fn after_commit(&mut self, dir: &Path) -> Result<()> {
        // keys of lines never added are not carried past the commit
        self.stash.clear();
        if self.set {
            let identity = seforim_vectors::chunker::ChunkerConfig::production().identity();
            std::fs::write(
                dir.join(CHUNK_KEYS_FILE),
                format!("{{\"identity\":{identity}}}"),
            )?;
        }
        Ok(())
    }

    fn after_rollback(&mut self) {
        // keys set since the last commit go with the dropped lines
        self.stash.clear();
        self.set = false;
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Installs the hook on a writer whose schema declares any of the columns
/// (call right after opening it, before any line). Returns whether it did.
pub fn install(writer: &mut LineWriter) -> Result<bool> {
    if writer.hook_mut::<ChunkColumns>().is_some() {
        return Ok(true);
    }
    match ChunkColumns::for_writer(writer)? {
        Some(hook) => {
            writer.set_hook(Box::new(hook));
            Ok(true)
        }
        None => Ok(false),
    }
}

fn hook(writer: &mut LineWriter) -> Result<&mut ChunkColumns> {
    install(writer)?;
    match writer.hook_mut::<ChunkColumns>() {
        Some(h) if h.chunk_key.is_some() => Ok(h),
        _ => Err(crate::engine::Error::Unsupported(
            "the index has no chunk_key column: rebuild it".into(),
        )),
    }
}

/// One book's semantic chunk keys from its raw rows (`lineIndex, id` order,
/// `row_line_ids[i]` the line id of row `i`) and its `line_note` rows: the
/// book's lines as Otzaria indexes them, each keyed by the production recipe.
/// Call before the book's lines are added; each line takes its row's values.
pub fn set_book_chunk_keys(
    writer: &mut LineWriter,
    row_line_ids: &[u64],
    rows: &[&[u8]],
    notes: &[BookNote],
) -> Result<()> {
    let hook = hook(writer)?;
    if row_line_ids.len() != rows.len() {
        return Err(crate::engine::Error::Unsupported(
            "one line id per row".into(),
        ));
    }
    let values = seforim_vectors::chunker::book_line_columns(rows, notes);
    let note_rows: Vec<crate::text::BookNoteRow> = notes
        .iter()
        .map(|n| crate::text::BookNoteRow {
            line_index: n.line_index,
            char_pos: n.char_pos,
            has_marker: n.has_marker,
            body: n.body.clone(),
        })
        .collect();
    let text_hash = crate::text::book_content_fingerprint(rows.iter().copied(), &note_rows);
    hook.stash.extend(
        row_line_ids
            .iter()
            .copied()
            .zip(values.into_iter().map(|v| (v, text_hash))),
    );
    hook.set = true;
    Ok(())
}

/// TEST: a line's `chunk_key` values as given (a test set's synthetic keys).
#[allow(dead_code)]
pub fn test_chunk_keys(writer: &mut LineWriter, line_id: u64, values: Vec<u64>) {
    let hook = hook(writer).expect("chunk_key column");
    hook.stash.insert(
        line_id,
        (
            values
                .into_iter()
                .map(|v| LineColumns {
                    chunk_key: v,
                    line_hash: 0,
                    line_check: 0,
                    window_keys: Vec::new(),
                })
                .collect(),
            None,
        ),
    );
    hook.set = true;
}

/// Each line's `lineHash` (its first Otzaria line's; 0 = no signature or the
/// line is not in the index), the attached user indexes included: what
/// identical-text grouping keys on (Otzaria's `ResultGrouping::IdenticalText`).
///
/// User's note (2026-11-23): this grouping is pointless functionality that
/// shouldn't exist; it is kept only so the Otzaria host behaves as Otzaria does.
pub fn line_hashes(index: &LineIndex, line_ids: &[u64]) -> Result<Vec<u64>> {
    index.first_values(LINE_HASH_FIELD, line_ids)
}

#[cfg(test)]
mod tests {
    use crate::engine::{IndexOptions, LineDoc};

    #[test]
    fn rollback_drops_the_chunk_keys_set_since_the_commit() {
        let dir = tempfile::tempdir().unwrap();
        let index = crate::semantic::create_sample(dir.path(), IndexOptions::default()).unwrap();
        let mut w = index.writer(50_000_000, 1).unwrap();
        super::test_chunk_keys(&mut w, 1, vec![42]);
        w.rollback().unwrap();
        let doc = LineDoc {
            line_id: 1,
            position: 1,
            book_id: 1,
            text: "alpha".into(),
            scope_key: None,
            no_cross: false,
            extra: Vec::new(),
        };
        w.add(&doc).unwrap();
        w.commit(None).unwrap();
        assert!(!dir.path().join(crate::semantic::CHUNK_KEYS_FILE).exists());
        assert_eq!(
            index.column_values("chunk_key", &[1]).unwrap(),
            vec![Vec::<u64>::new()]
        );
    }
}
