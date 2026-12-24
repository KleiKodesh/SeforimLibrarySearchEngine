//! A keyed vector set's lines found in the host's library when the library is at another
//! version than the set (lines added, removed or moved since the set was built).
//!
//! A set names a line by `(book.id, lineIndex)` of the library version it was built for, and
//! holds each line's window keys in its key file (`Engine::line_hashes`: the line's first
//! window's key). The key is the first 8 bytes of the SHA-256 of the exact text that window
//! was embedded from (`seforim_text::key`), computed by the recipe the published sets were
//! built with (`seforim_text::book_windows`, SeforimSemanticSearch tools/build-plan). Here the
//! same recipe runs over the book's rows as the host's library holds them now, so a set line
//! lands on the line of the current library whose first window has its key: at its own index
//! when that line is unchanged, at its new index when it moved, nowhere when its text (or, for
//! a short line embedded with its neighbours, a neighbour) changed. A line found nowhere is
//! not shown; a wrong line never is.
//!
//! Cost: the recipe reads the whole book (a line's section counts headings from the book's
//! start, and a moved line may be anywhere in it): one read of each book a page's hits name,
//! only while the set is behind the library.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use seforim_semantic::resolver::{
    book_id_of, BookSet, CandidateResolver, ResolveError, ResolvedLine, SearchFilters,
    SelectedSlot, SlotRef, VectorHit,
};
use seforim_semantic::CancellationToken;

/// One `line_note` row of a book, as the host decoded it (`seforim_text::Note`).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct BookNote {
    /// `line.lineIndex` of the note's line.
    pub line_index: i64,
    /// `line_note.charPos`, `None` when NULL.
    #[serde(default)]
    pub char_pos: Option<i64>,
    /// `line_note.hasMarker`.
    #[serde(default)]
    pub has_marker: bool,
    /// The note's body, decoded.
    pub body: String,
}

/// Each line's first-window key, in row order, for a book whose rows (`line.content`, decoded,
/// in `(lineIndex, id)` order, NULL as empty) and notes (`(lineIndex, noteIndex)` order) are
/// these; `None` for a line the recipe embeds nothing of. Empty for a book with no text.
pub fn first_window_keys(rows: &[String], notes: &[BookNote]) -> Result<Vec<Option<u64>>, String> {
    let mut keys: Vec<Option<u64>> = Vec::new();
    let notes = notes.iter().map(|n| seforim_text::Note {
        line_index: n.line_index,
        char_pos: n.char_pos,
        has_marker: n.has_marker,
        body: n.body.as_bytes().to_vec(),
    });
    let book = seforim_text::book_windows(rows.iter().map(|r| r.as_bytes()), notes, |w| {
        let at = w.row as usize;
        if keys.len() <= at {
            keys.resize(at + 1, None);
        }
        if w.window == 0 {
            keys[at] = Some(seforim_text::key(&w.text));
        }
    })
    .map_err(|e| format!("book rows: {}", e.0))?;
    if book.is_some() {
        keys.resize(rows.len(), None);
    }
    Ok(keys)
}

/// Where each set line is in the current book: `lines[i]` (a set line index) whose key in the
/// set is `set_keys[i]` lands on the current line with that first-window key, its own index
/// first, else the nearest one holding it (a book may repeat a line's text); `None` when no
/// current line has the key or the set holds none for the line.
pub fn relocate(
    lines: &[u64],
    set_keys: &[Option<u64>],
    current: &[Option<u64>],
) -> Vec<Option<u64>> {
    let mut at: HashMap<u64, Vec<u64>> = HashMap::new();
    for (i, k) in current.iter().enumerate() {
        if let Some(k) = k {
            at.entry(*k).or_default().push(i as u64);
        }
    }
    lines
        .iter()
        .zip(set_keys)
        .map(|(&line, key)| {
            let places = at.get(&(*key)?)?;
            places.iter().copied().min_by_key(|&p| p.abs_diff(line))
        })
        .collect()
}

/// One book of the host's library as it is now: each first-window key, with the lines holding it.
pub type BookPlaces = HashMap<u64, Vec<u32>>;

/// [`BookPlaces`] of a book whose rows and notes are these ([`first_window_keys`]).
pub fn book_places(rows: &[String], notes: &[BookNote]) -> Result<BookPlaces, String> {
    let mut places = BookPlaces::new();
    for (line, key) in first_window_keys(rows, notes)?.into_iter().enumerate() {
        if let (Some(key), Ok(line)) = (key, u32::try_from(line)) {
            places.entry(key).or_default().push(line);
        }
    }
    Ok(places)
}

/// The books a session's host gave the rows of (`add_book_rows`), by `book.id`.
pub type Relocation = Arc<HashMap<u64, Arc<BookPlaces>>>;

/// The vector set's resolver with each line moved to where it is in the host's library now
/// (combined search's `relocate_lines` option, through SeforimSemanticSearch's resolver hook,
/// before fusion): a line of a book in `books` lands on the line whose first window has its key
/// (its own index first, else the nearest), and is left out when none has; a line of any other
/// book is left out and its book recorded in `missing`, for the host to give its rows.
pub struct Relocating {
    inner: Arc<dyn CandidateResolver>,
    books: Relocation,
    missing: Arc<Mutex<BTreeSet<u64>>>,
    generation: u64,
}

impl Relocating {
    /// Over `inner` (the set's own resolver), with the books given so far.
    pub fn new(
        inner: Arc<dyn CandidateResolver>,
        books: Relocation,
        missing: Arc<Mutex<BTreeSet<u64>>>,
    ) -> Self {
        use std::hash::{Hash, Hasher};
        let mut ids: Vec<u64> = books.keys().copied().collect();
        ids.sort_unstable();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        ("relocated", ids).hash(&mut hasher);
        Self {
            generation: (inner.generation() ^ hasher.finish()) & !(1 << 63),
            inner,
            books,
            missing,
        }
    }
}

impl CandidateResolver for Relocating {
    fn generation(&self) -> u64 {
        self.generation
    }

    fn selected_slots(
        &self,
        filters: Option<&SearchFilters>,
        set_generation: u64,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<SelectedSlot>>, ResolveError> {
        self.inner.selected_slots(filters, set_generation, cancel)
    }

    fn admissible_books(
        &self,
        filters: Option<&SearchFilters>,
    ) -> Result<Option<BookSet>, ResolveError> {
        self.inner.admissible_books(filters)
    }

    fn resolve(
        &self,
        hits: &[VectorHit],
        filters: Option<&SearchFilters>,
        cancel: &CancellationToken,
    ) -> Result<Vec<ResolvedLine>, ResolveError> {
        let mut lines = self.inner.resolve(hits, filters, cancel)?;
        let mut missing = self.missing.lock().unwrap_or_else(|e| e.into_inner());
        lines.retain_mut(|line| {
            let Some(book) = book_id_of(&line.file_path) else {
                return false;
            };
            let Some(places) = self.books.get(&book) else {
                missing.insert(book);
                return false;
            };
            let set_line = line.segment;
            let Some(at) = places.get(&line.line_hash).and_then(|p| {
                p.iter()
                    .copied()
                    .min_by_key(|&p| u64::from(p).abs_diff(set_line))
            }) else {
                return false;
            };
            line.segment = u64::from(at);
            line.line_id = book << 32 | u64::from(at);
            true
        });
        // two set lines of one text may land on one line: kept once, for the better hit
        // (the inner resolver's order)
        let mut seen = HashSet::new();
        lines.retain(|line| seen.insert((line.file_path.clone(), line.line_id)));
        Ok(lines)
    }

    fn unreached(
        &self,
        filters: Option<&SearchFilters>,
        set_generation: u64,
        cancel: &CancellationToken,
    ) -> Result<Vec<SlotRef>, ResolveError> {
        self.inner.unreached(filters, set_generation, cancel)
    }
}
