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
//!
//! [`window_passage`]: what a card shows for a hit, the text of the window it was found in, cut
//! by the same recipe.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use seforim_semantic::resolver::{
    book_id_of, BookSet, CandidateResolver, ResolveError, ResolvedLine, SearchFilters,
    SelectedSlot, SlotRef, VectorHit,
};
use seforim_semantic::CancellationToken;

use crate::tokenizer::character_classifier::{
    fold_presentation_form, is_attached_mark, is_hebrew_letter, is_word_mark,
};

/// One `line_note` row of a book, as the host decoded it (`seforim_text::Note`).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct BookNote {
    /// `line.lineIndex` of the note's line (not read by [`window_passage`]: its notes are the row's).
    #[serde(default)]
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

/// The passage window `window` of a line was embedded from, as shown: the line's stored row
/// (`line.content`, decoded) with its notes (`noteIndex` order) put back in place, normalised
/// and cut by the recipe itself, with the points, accents, maqaf and the other marks the recipe
/// drops before the model kept. `None` when the line has no such window (under 5 letters: none).
///
/// A line shorter than 20 characters is embedded with its neighbours; its passage is the line
/// alone. The marks travel through the recipe on their letters ([`Carrier`]), and the passage is
/// checked against the embedded text; if they differ the embedded text itself is returned, its
/// letters right and its marks missing. Always missing, as the recipe has no place for them: a
/// mark that does not follow a Hebrew letter directly (after a space, a digit or a tag) and
/// entities other than spaces.
pub fn window_passage(row: &str, notes: &[BookNote], window: u8) -> Result<Option<String>, String> {
    let embedded = line_windows(row, notes)?;
    let Some((at, embedded)) = embedded.into_iter().find(|((_, w), _)| *w == window) else {
        return Ok(None);
    };
    let mut carrier = Carrier::new(row, notes);
    let row = carrier.carry(row);
    let notes: Vec<BookNote> = notes
        .iter()
        .map(|n| BookNote {
            body: carrier.carry(&n.body),
            ..n.clone()
        })
        .collect();
    let shown = line_windows(&row, &notes)?
        .into_iter()
        .find(|(place, _)| *place == at)
        .map(|(_, text)| carrier.unpack(&text))
        .filter(|(_, letters)| *letters == embedded)
        .map(|(shown, _)| shown);
    Ok(Some(shown.unwrap_or(embedded)))
}

/// Every window of one row alone: its (text line in the row, window) and embedded text.
fn line_windows(row: &str, notes: &[BookNote]) -> Result<Vec<((u32, u8), String)>, String> {
    let notes = notes.iter().map(|n| seforim_text::Note {
        line_index: 0,
        char_pos: n.char_pos,
        has_marker: n.has_marker,
        body: n.body.as_bytes().to_vec(),
    });
    let mut windows = Vec::new();
    seforim_text::book_windows([row.as_bytes()], notes, |w| {
        windows.push(((w.ordinal, w.window), w.text));
    })
    .map_err(|e| format!("line row: {}", e.0))?;
    Ok(windows)
}

const PRIVATE_USE: std::ops::RangeInclusive<u32> = 0xE000..=0xF8FF;
/// Private-use characters that stand for a letter; the rest stand for punctuation.
const LETTER_CODES: std::ops::RangeInclusive<u32> = 0xE000..=0xF7FF;

/// Takes marks through the recipe, which drops them: each letter with its marks is one
/// private-use character for as long as the recipe runs, so it is counted, cut and spaced as
/// the bare letter is. The marks themselves stay behind it (the recipe drops them), so a
/// note's `charPos` still counts the same units. Punctuation the recipe drops or replaces only
/// after cutting (maqaf, paseq, sof pasuq, nun hafukha, geresh, gershayim) travels the same way.
struct Carrier {
    /// Private-use characters the line itself has: not used.
    taken: HashSet<char>,
    codes: HashMap<String, char>,
    /// Each code's shown text and what the recipe embeds for it.
    texts: HashMap<char, (String, Option<char>)>,
    next_letter: std::ops::RangeInclusive<u32>,
    next_other: std::iter::Rev<std::ops::RangeInclusive<u32>>,
}

/// A letter in `<sup>` / `<sub>` inside a word: the recipe joins it to the word when it sees
/// Hebrew letters around it, which it cannot when they are carried, so its tags are taken off.
static HANGING_LETTER: LazyLock<regex::Regex> = LazyLock::new(|| {
    const LETTER: &str = r"[\u{05D0}-\u{05EA}\u{FB1D}-\u{FB4E}\u{E000}-\u{F7FF}]";
    const BETWEEN: &str = r"(?:</?(?:b|i|em|strong|u|s|span|small|big|font|a)\b[^>]*>|[\u{0591}-\u{05BD}\u{05BF}\u{05C1}\u{05C2}\u{05C4}\u{05C5}\u{05C7}\u{0300}-\u{036F}\u{200B}-\u{200F}\u{202A}-\u{202E}\u{2066}-\u{2069}\u{FEFF}\u{FB1E}])*";
    regex::Regex::new(&format!(
        "(?i)({LETTER}{BETWEEN})(<su[pb]\\b[^>]*>)({BETWEEN}{LETTER}{BETWEEN})</su[pb]>({BETWEEN}{LETTER})"
    ))
    .expect("a valid pattern")
});

impl Carrier {
    fn new(row: &str, notes: &[BookNote]) -> Self {
        let private = |c: &char| PRIVATE_USE.contains(&u32::from(*c));
        Self {
            taken: row
                .chars()
                .chain(notes.iter().flat_map(|n| n.body.chars()))
                .filter(private)
                .collect(),
            codes: HashMap::new(),
            texts: HashMap::new(),
            next_letter: LETTER_CODES,
            next_other: (LETTER_CODES.end() + 1..=*PRIVATE_USE.end()).rev(),
        }
    }

    fn carry(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let punctuation = match c {
                '\u{05BE}' | '\u{05C0}' | '\u{05C3}' | '\u{05C6}' => Some(None),
                '\u{05F3}' => Some(Some('\'')),
                '\u{05F4}' => Some(Some('"')),
                _ => None,
            };
            if let Some(embedded) = punctuation {
                out.push(self.code(c.to_string(), embedded).unwrap_or(c));
                continue;
            }
            let Some(mut shown) = marked_letter(c) else {
                out.push(c);
                continue;
            };
            let mut marks = String::new();
            while let Some(mark) = chars.next_if(|&m| is_word_mark(m)) {
                marks.push(mark);
                if is_attached_mark(mark) {
                    shown.push(mark);
                }
            }
            let letter = shown.chars().next();
            let bare = shown.chars().nth(1).is_none();
            out.push(if bare {
                c
            } else {
                self.code(shown, letter).unwrap_or(c)
            });
            out.push_str(&marks);
        }
        loop {
            let joined = HANGING_LETTER.replace_all(&out, |c: &regex::Captures<'_>| {
                if c[2].to_ascii_lowercase().contains("footnote-marker") {
                    c[0].to_string()
                } else {
                    [&c[1], &c[3], &c[4]].concat()
                }
            });
            let joined = joined.into_owned();
            if joined == out {
                return out;
            }
            out = joined;
        }
    }

    /// The character that stands for `shown`, `None` when a line uses them all up.
    fn code(&mut self, shown: String, embedded: Option<char>) -> Option<char> {
        if let Some(&code) = self.codes.get(&shown) {
            return Some(code);
        }
        let code = loop {
            let next = if embedded.is_some_and(is_hebrew_letter) {
                self.next_letter.next()
            } else {
                self.next_other.next()
            };
            let code = char::from_u32(next?)?;
            if !self.taken.contains(&code) {
                break code;
            }
        };
        self.codes.insert(shown.clone(), code);
        self.texts.insert(code, (shown, embedded));
        Some(code)
    }

    /// A carried window's text as shown, and as the recipe embeds it.
    fn unpack(&self, text: &str) -> (String, String) {
        let (mut shown, mut embedded) = (
            String::with_capacity(text.len() * 2),
            String::with_capacity(text.len()),
        );
        for c in text.chars() {
            match self.texts.get(&c) {
                Some((text, letter)) => {
                    shown.push_str(text);
                    embedded.extend(letter);
                }
                None => {
                    shown.push(c);
                    embedded.push(c);
                }
            }
        }
        // a dropped mark between two spaces leaves one space
        (
            shown,
            embedded.split_whitespace().collect::<Vec<_>>().join(" "),
        )
    }
}

/// A Hebrew letter, or a presentation form of one letter as that letter and its marks.
fn marked_letter(c: char) -> Option<String> {
    if is_hebrew_letter(c) {
        return Some(c.to_string());
    }
    let folded = fold_presentation_form(c)?;
    let mut chars = folded.chars();
    (chars.next().is_some_and(is_hebrew_letter) && chars.all(is_attached_mark))
        .then(|| folded.to_string())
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
