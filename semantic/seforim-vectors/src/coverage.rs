//! What a vector set's directory holds and how much of the host's library it covers
//! (otzaria_search_engine 7.2.0 `semantic_vectors_info` = sidecar `segment_set::info`, and
//! `semantic_coverage` = `LiveResolver::coverage` on recomputed keys). No database here: the
//! host feeds every book's lines; the engine computes each line's key with the set's recipe.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::chunker::{book_lines, BookNote, ChunkKey, Chunker, ChunkerConfig, LineRef};
use crate::install::{self, Kind};
use crate::set::SegmentSet;
use crate::{Error, Result};

/// One segment of [`VectorsDirInfo`] (Otzaria `SemanticSegmentInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirSegmentInfo {
    pub id: String,
    pub kind: String,
    pub from_library_version: u32,
    pub to_library_version: u32,
    pub slots: u64,
    pub slots_dead: u64,
    pub foreign_unresolved: u64,
    pub size: u64,
}

/// Otzaria's `SemanticVectorsInfo`: what the set's small files say, nothing opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VectorsDirInfo {
    /// Whether anything is installed; every other field is empty when not.
    pub present: bool,
    pub identity_digest: String,
    /// The model family bound into the set's identity (`identity.model.family_id`).
    pub model_family_id: String,
    pub library_version: u32,
    pub library_release_tag: String,
    pub generation: u64,
    pub segments: Vec<DirSegmentInfo>,
    pub slots_live: u64,
    pub slots_dead: u64,
    pub bytes_on_disk: u64,
    pub needs_compaction: bool,
    /// CURRENT's generation could not be read and PREVIOUS's was.
    pub recovered_from_previous: bool,
    /// The set's chunking identity (`identity.model.chunking_identity`), 0 when absent.
    #[serde(default)]
    pub chunking_identity: u64,
    /// The generation's [`CoveredBooks::set_key`], from set.json alone: a cheap stamp to
    /// validate a cached covered-books answer (Otzaria's app `coveredBooksStamp`).
    #[serde(default)]
    pub set_key: String,
}

/// segment_set::info: the generation CURRENT names (one condemned by a scrub's verdict
/// passed over for PREVIOUS's), from its set.json alone. `present: false` when nothing is
/// installed; a `corrupt` error when neither pointer names a generation that reads, and an
/// `incompatible` one for a version-1 artifact (a `manifest.json` and no pointers).
pub fn dir_info(dir: &Path) -> Result<VectorsDirInfo> {
    install::dir_info(dir)
}

/// Otzaria's `SemanticCoverage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Coverage {
    /// Lines the recipe embeds (a key exists): the lines a vector could exist for.
    pub live_keyed_lines: u64,
    /// Those whose key the set holds.
    pub covered_lines: u64,
    /// Books with a keyed line.
    pub books_live: u32,
    /// Books with a covered line.
    pub books_covered: u32,
    pub vectors_library_version: u32,
    /// `covered_lines / live_keyed_lines`, 0 when no line is keyed.
    pub ratio: f64,
}

/// Otzaria's `SemanticCoveredBooks` ([`CoverageCounter::covered_books`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CoveredBooks {
    /// The name (Otzaria: index `filePath`) of every book fed with one
    /// ([`CoverageCounter::add_named_book`]) that has a live line whose text the set holds a
    /// vector for; sorted and distinct.
    pub file_paths: Vec<String>,
    /// What the answer depends on in the set, opaque, compare for equality only: the identity
    /// digest, then `:<sha256>/<dead slots>` per segment of the generation read. It changes
    /// when the vectors served change (an install, a compaction, a fallback to PREVIOUS) and
    /// not otherwise (retiring PREVIOUS keeps it). It says nothing of the host's library:
    /// recompute after the library changes too.
    pub set_key: String,
    /// The generation read (no cache key: a fallback goes back to an older one).
    pub generation: u64,
    pub vectors_library_version: u32,
    /// CURRENT's generation did not open and PREVIOUS's was read.
    pub recovered_from_previous: bool,
}

/// `semantic_coverage` / `semantic_covered_books` (otzaria_search_engine 7.6.1
/// `coverage_of_set`), fed book by book: [`CoverageCounter::open`] reads every key of the
/// generation the set serves that a live vector holds (a slot a later delta deleted covers
/// nothing), and the own key of every alias row whose vector's key is among them; then
/// [`CoverageCounter::add_book`] / [`CoverageCounter::add_named_book`] take each live book's
/// lines in order (a PDF's not at all).
pub struct CoverageCounter {
    keys: Vec<u64>,
    chunker: Chunker,
    coverage: Coverage,
    covered: BTreeSet<String>,
    set_key: String,
    generation: u64,
    recovered: bool,
}

impl CoverageCounter {
    pub fn open(dir: &Path, cancel: Option<&AtomicBool>) -> Result<CoverageCounter> {
        let info = install::dir_info(dir)?;
        if !info.present {
            return Err(Error::Format(format!(
                "vector install [{}]: no semantic vectors are installed at {}",
                Kind::Missing.tag(),
                dir.display()
            )));
        }
        // A reader: no lock, so an install never waits for it. An install's garbage
        // collection can remove the generation mid-open: open once more (as Otzaria).
        // Installs that move both pointers past the opened generation before its key is read
        // leave no pointer naming it: open again; still so, the set is busy, not damaged.
        let mut attempt = 0;
        let (set, set_key) = loop {
            let set = SegmentSet::open(dir).or_else(|_| SegmentSet::open(dir))?;
            if let Some(key) = install::generation_set_key(dir, set.generation()) {
                break (set, key);
            }
            attempt += 1;
            if attempt == 3 {
                return Err(Error::Format(format!(
                    "vector install [{}]: generation {} of {} was replaced while it was read; try again once the install has finished",
                    Kind::Busy.tag(),
                    set.generation(),
                    dir.display()
                )));
            }
        };
        let chunking = set.chunking_identity().unwrap_or(info.chunking_identity);
        let mut keys = Vec::new();
        let (segments, _, _) = set.parts();
        for (seg, opened) in segments.iter().enumerate() {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(Error::Cancelled);
            }
            keys.extend((0..opened.slot_count()).filter(|&slot| set.is_live(seg as u16, slot)).map(|slot| ChunkKey(opened.key(slot)).column_value()));
        }
        keys.sort_unstable();
        keys.dedup();
        let mut aliases = Vec::new();
        for opened in segments {
            aliases.extend(
                opened
                    .occurrence_rows_iter()
                    .filter(|(key, alias, _)| *alias && keys.binary_search(&ChunkKey(*key).column_value()).is_ok())
                    .map(|(_, _, anchor)| ChunkKey(anchor).column_value()),
            );
        }
        keys.extend(aliases);
        keys.sort_unstable();
        keys.dedup();
        let config = ChunkerConfig::by_identity(chunking).ok_or_else(|| {
            Error::Format(format!(
                "vector install [{}]: the set's chunking identity {} is not a recipe this build implements",
                Kind::Incompatible.tag(),
                chunking
            ))
        })?;
        let chunker = Chunker::new(config).map_err(|e| Error::Invalid(e.0))?;
        Ok(CoverageCounter {
            keys,
            chunker,
            coverage: Coverage { vectors_library_version: set.library_version(), ..Default::default() },
            covered: BTreeSet::new(),
            set_key,
            generation: set.generation(),
            recovered: set.recovered(),
        })
    }

    /// One book's lines, in order, each with its section (its key is the recipe's window-0
    /// key, short lines with their section context). Returns whether a line is covered.
    pub fn add_book(&mut self, lines: &[LineRef<'_>]) -> bool {
        let (mut keyed, mut covered) = (false, false);
        for index in 0..lines.len() {
            let Some(text) = self.chunker.embedded_text(lines, index) else { continue };
            let value = ChunkKey::of(&text).column_value();
            self.coverage.live_keyed_lines += 1;
            keyed = true;
            if self.keys.binary_search(&value).is_ok() {
                self.coverage.covered_lines += 1;
                covered = true;
            }
        }
        self.coverage.books_live += u32::from(keyed);
        self.coverage.books_covered += u32::from(covered);
        covered
    }

    /// [`Self::add_book`] for the book named `name` (Otzaria: its index `filePath`), listed
    /// by [`Self::covered_books`] when a line is covered.
    pub fn add_named_book(&mut self, name: &str, lines: &[LineRef<'_>]) -> bool {
        let covered = self.add_book(lines);
        if covered {
            self.covered.insert(name.to_string());
        }
        covered
    }

    /// One book from its raw rows and notes (`lineIndex, id` order, notes in `lineIndex,
    /// noteIndex` order): its lines rebuilt as Otzaria indexes them ([`book_lines`]: a row
    /// holding a newline gives several lines, heading-count sections), then [`Self::add_book`]
    /// (or [`Self::add_named_book`] with `name`).
    pub fn add_book_rows(&mut self, name: Option<&str>, rows: &[&[u8]], notes: &[BookNote]) -> bool {
        let lines = book_lines(rows, notes);
        let refs: Vec<LineRef<'_>> = lines.iter().map(|l| l.as_ref()).collect();
        match name {
            Some(name) => self.add_named_book(name, &refs),
            None => self.add_book(&refs),
        }
    }

    /// Otzaria's `semanticCoveredBooks`: the covered books fed so far by name, and the set's
    /// state the answer is for.
    pub fn covered_books(&self) -> CoveredBooks {
        CoveredBooks {
            file_paths: self.covered.iter().cloned().collect(),
            set_key: self.set_key.clone(),
            generation: self.generation,
            vectors_library_version: self.coverage.vectors_library_version,
            recovered_from_previous: self.recovered,
        }
    }

    pub fn result(&self) -> Coverage {
        let mut out = self.coverage.clone();
        out.ratio = if out.live_keyed_lines == 0 { 0.0 } else { out.covered_lines as f64 / out.live_keyed_lines as f64 };
        out
    }
}

/// The host's live library as compaction asks it (Otzaria's `LiveKeys`, there read off its
/// index's chunk-key column): fed book by book, each line's window-0 key at the set's recipe
/// (0 for a line that is not embedded), as [`CoverageCounter::add_book`] computes it. With it
/// a compaction of the set's library version re-anchors every record on the live line that
/// holds its text and prunes records whose book no longer holds it.
pub struct HostLiveKeys {
    chunker: Chunker,
    library_version: u32,
    books: HashMap<String, Vec<(u32, u64)>>,
}

impl HostLiveKeys {
    /// For the set at `dir` (its recipe), `library_version` = the library the host holds
    /// (Otzaria's `live_library_version`).
    pub fn open(dir: &Path, library_version: u32) -> Result<HostLiveKeys> {
        let info = install::dir_info(dir)?;
        if !info.present {
            return Err(Error::Format(format!(
                "vector install [{}]: no semantic vectors are installed at {}",
                Kind::Missing.tag(),
                dir.display()
            )));
        }
        let config = ChunkerConfig::by_identity(info.chunking_identity).ok_or_else(|| {
            Error::Format(format!(
                "vector install [{}]: the set's chunking identity {} is not a recipe this build implements",
                Kind::Incompatible.tag(),
                info.chunking_identity
            ))
        })?;
        let chunker = Chunker::new(config).map_err(|e| Error::Invalid(e.0))?;
        Ok(HostLiveKeys { chunker, library_version, books: HashMap::new() })
    }

    /// One live book (`name` as the set names it, `id:<bookId>`), its lines in order.
    pub fn add_book(&mut self, name: &str, lines: &[LineRef<'_>]) {
        let keys = (0..lines.len())
            .map(|i| (i as u32, self.chunker.embedded_text(lines, i).map_or(0, |t| ChunkKey::of(&t).column_value())))
            .collect();
        self.books.insert(name.to_string(), keys);
    }

    /// One live book from its raw rows and notes ([`book_lines`]).
    pub fn add_book_rows(&mut self, name: &str, rows: &[&[u8]], notes: &[BookNote]) {
        let lines = book_lines(rows, notes);
        let refs: Vec<LineRef<'_>> = lines.iter().map(|l| l.as_ref()).collect();
        self.add_book(name, &refs);
    }
}

impl crate::install::compact::LiveKeySource for HostLiveKeys {
    fn library_version(&self) -> u32 {
        self.library_version
    }

    fn book_keys(&self, book: &str, out: &mut Vec<(u32, u64)>) -> Result<bool> {
        out.clear();
        match self.books.get(book) {
            Some(keys) => {
                out.extend_from_slice(keys);
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oxv::{self, TestBook, TestCodec, TestSegment, TestSlot};
    use sha2::Digest;
    use std::fs;

    fn sha(bytes: &[u8]) -> String {
        sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A set of one base segment holding `keys`, its set.json given the production recipe's
    /// identity and model family `fam`.
    fn set_with(dir: &Path, keys: &[u64]) {
        set_with_aliases(dir, keys, &[]);
    }

    /// [`set_with`], plus alias occurrence rows `(vector key, hint, own key)` in book 0.
    fn set_with_aliases(dir: &Path, keys: &[u64], aliases: &[(u64, u32, u64)]) {
        let tmp = dir.with_extension("seg");
        let seg = TestSegment {
            dims: 4,
            codec: TestCodec::F32,
            delta: false,
            from: 0,
            to: 5,
            tag: "v5".into(),
            books: vec![TestBook {
                name: "id:1".into(),
                slots: keys.iter().enumerate().map(|(i, &key)| TestSlot { key, hint: i as u32, window: 0, vector: vec![1.0, 0.0, 0.0, 0.0] }).collect(),
                ..Default::default()
            }],
            occurrences: aliases.iter().map(|&(key, hint, _)| (key, 0, hint, 0, true)).collect(),
            tombstones: vec![],
        };
        let anchors = aliases.iter().map(|&(key, hint, own)| ((key, 0, hint), own)).collect();
        oxv::write_segment_anchored(&tmp, &seg, &anchors).unwrap();
        crate::set::write_test_set(dir, 3, &[(&tmp, vec![0], None)]).unwrap();
        let set = dir.join("gen-000003").join("set.json");
        let mut doc: serde_json::Value = serde_json::from_slice(&fs::read(&set).unwrap()).unwrap();
        doc["identity"] = serde_json::json!({"model": {"family_id": "fam", "chunking_identity": ChunkerConfig::production().identity()}});
        doc["identity_digest"] = serde_json::json!("ab");
        doc["segments"][0]["sha256"] = serde_json::json!("cd");
        doc["stats"] = serde_json::json!({"slots": 3, "slots_dead": 1, "foreign": 0, "foreign_unresolved": 0, "bytes": 0});
        let bytes = serde_json::to_vec_pretty(&doc).unwrap();
        fs::write(&set, &bytes).unwrap();
        let pointer = serde_json::json!({"generation": 3, "set": "gen-000003/set.json", "set_sha256": sha(&bytes)});
        fs::write(dir.join("CURRENT"), pointer.to_string()).unwrap();
    }

    #[test]
    fn dir_info_reads_the_small_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("set");
        assert!(!dir_info(&dir).unwrap().present);
        set_with(&dir, &[1, 2, 3]);
        let info = dir_info(&dir).unwrap();
        assert!(info.present && !info.recovered_from_previous);
        assert_eq!((info.generation, info.library_version, info.library_release_tag.as_str()), (3, 5, "test"));
        assert_eq!((info.model_family_id.as_str(), info.identity_digest.as_str()), ("fam", "ab"));
        assert_eq!((info.segments.len(), info.slots_live, info.slots_dead), (1, 2, 1));
        assert_eq!(info.segments[0].kind, "base");
        assert_eq!(info.chunking_identity, ChunkerConfig::production().identity());
        assert_eq!(info.set_key, "ab:cd/1");
        // dead over 5 % of the slots: the sidecar's default policy compacts it
        assert!(info.needs_compaction);
        // a verdict on the bytes the generation names passes; one that does not read as a
        // verdict (no `reason`) names nothing and condemns (files.rs `read_verdict`)
        let doc: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("gen-000003").join("set.json")).unwrap()).unwrap();
        let held = doc["segments"][0]["sha256"].as_str().unwrap().to_string();
        let verdict = dir.join("segments").join(format!("{}.corrupt", info.segments[0].id));
        fs::write(&verdict, serde_json::json!({"sha256": held, "reason": "old"}).to_string()).unwrap();
        assert!(dir_info(&dir).unwrap().present);
        fs::write(&verdict, serde_json::json!({"sha256": held}).to_string()).unwrap();
        assert_eq!(install::error_kind(&dir_info(&dir).unwrap_err()), Some(Kind::Corrupt));
        // a scrub's verdict condemns the generation, and nothing else is readable
        fs::write(dir.join("segments").join(format!("{}.corrupt", info.segments[0].id)), "{}").unwrap();
        let e = dir_info(&dir).unwrap_err();
        assert_eq!(install::error_kind(&e), Some(Kind::Corrupt));
        // a version-1 artifact is refused
        let v1 = tmp.path().join("v1");
        fs::create_dir_all(&v1).unwrap();
        fs::write(v1.join("manifest.json"), "{}").unwrap();
        assert_eq!(install::error_kind(&dir_info(&v1).unwrap_err()), Some(Kind::Incompatible));
    }

    #[test]
    fn coverage_counts_keyed_and_covered_lines_per_book() {
        let tmp = tempfile::tempdir().unwrap();
        let chunker = Chunker::production();
        let long1 = "alpha beta gamma delta epsilon zeta";
        let long2 = "eta theta iota kappa lambda mu nu xi";
        let book = [
            LineRef { text: long1, section: 1 },
            LineRef { text: "abc", section: 1 },
            LineRef { text: "short line", section: 1 },
            LineRef { text: long2, section: 1 },
        ];
        let key = |i: usize| ChunkKey::of(&chunker.embedded_text(&book, i).unwrap()).column_value();
        let dir = tmp.path().join("set");
        assert_eq!(install::error_kind(&CoverageCounter::open(&dir, None).err().unwrap()), Some(Kind::Missing));
        // slot 0 is dead (set_with): its key covers nothing, as a search returns nothing from it
        set_with(&dir, &[key(3), key(0), key(2), 99]);
        let mut c = CoverageCounter::open(&dir, None).unwrap();
        assert!(c.add_named_book("b/one.txt", &book));
        assert!(!c.add_named_book("b/none.txt", &[LineRef { text: "nothing here is stored anywhere", section: 0 }]));
        assert!(!c.add_book(&[LineRef { text: "abc", section: 0 }]));
        // the same text under another name is covered too: vectors are keyed by text
        assert!(c.add_named_book("a/copy.txt", &book[..1]));
        let r = c.result();
        // "abc" is under min_embeddable_chars: no key; the short line keys with its context
        assert_eq!((r.live_keyed_lines, r.covered_lines, r.books_live, r.books_covered), (5, 3, 3, 2));
        assert_eq!(r.vectors_library_version, 5);
        assert_eq!(r.ratio, 0.6);
        let covered = c.covered_books();
        assert_eq!(covered.file_paths, vec!["a/copy.txt".to_string(), "b/one.txt".to_string()]);
        assert_eq!((covered.generation, covered.vectors_library_version, covered.recovered_from_previous), (3, 5, false));
        // the identity digest, then sha256 / dead slots per segment (set_with writes "ab", "cd")
        assert_eq!(covered.set_key, "ab:cd/1");
        let cancel = AtomicBool::new(true);
        assert!(matches!(CoverageCounter::open(&dir, Some(&cancel)), Err(Error::Cancelled)));
    }

    #[test]
    fn an_alias_covers_its_short_line_only_through_a_live_vector() {
        let tmp = tempfile::tempdir().unwrap();
        let chunker = Chunker::production();
        let lines = ["alpha beta gamma delta epsilon zeta", "eta theta iota kappa lambda mu nu xi", "omicron pi rho sigma tau upsilon"];
        let book: Vec<LineRef<'_>> = lines.iter().map(|text| LineRef { text, section: 1 }).collect();
        let key = |i: usize| ChunkKey::of(&chunker.embedded_text(&book, i).unwrap()).column_value();
        let dir = tmp.path().join("set");
        // slot 0 (dead) and slot 1 (live) each lend their vector to an alias row: the alias of
        // the live vector covers its own line, the dead one's does not
        set_with_aliases(&dir, &[key(0) ^ 1, key(0) ^ 2], &[(key(0) ^ 1, 7, key(1)), (key(0) ^ 2, 8, key(2))]);
        let mut c = CoverageCounter::open(&dir, None).unwrap();
        assert!(!c.add_book(&book[1..2]));
        assert!(c.add_book(&book[2..3]));
    }

    #[test]
    fn coverage_from_rows_counts_the_lines_otzaria_rebuilds() {
        let tmp = tempfile::tempdir().unwrap();
        let rows: [&[u8]; 3] = [b"<h2>head</h2>", b"alpha beta gamma delta epsilon zeta
short line", b"eta theta iota kappa lambda mu nu xi"];
        let notes = [BookNote { line_index: 3, char_pos: -1, has_marker: false, body: "a note body that is long enough".into() }];
        let lines = book_lines(&rows, &notes);
        // the row holding a newline gives two lines
        assert_eq!(lines.len(), 4);
        let refs: Vec<LineRef<'_>> = lines.iter().map(|l| l.as_ref()).collect();
        let chunker = Chunker::production();
        let key = |i: usize| ChunkKey::of(&chunker.embedded_text(&refs, i).unwrap()).column_value();
        let dir = tmp.path().join("set");
        set_with(&dir, &[0xdead, key(1), key(2)]);
        let mut by_rows = CoverageCounter::open(&dir, None).unwrap();
        by_rows.add_book_rows(Some("r"), &rows, &notes);
        assert_eq!(by_rows.covered_books().file_paths, vec!["r".to_string()]);
        let mut by_lines = CoverageCounter::open(&dir, None).unwrap();
        by_lines.add_book(&refs);
        assert_eq!(by_rows.result(), by_lines.result());
        assert_eq!(by_rows.result().covered_lines, 2);
    }

    #[test]
    fn host_live_keys_give_each_lines_window_zero_key() {
        use crate::install::compact::LiveKeySource;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("set");
        assert_eq!(install::error_kind(&HostLiveKeys::open(&dir, 5).err().unwrap()), Some(Kind::Missing));
        set_with(&dir, &[1]);
        let mut live = HostLiveKeys::open(&dir, 5).unwrap();
        let long1 = "alpha beta gamma delta epsilon zeta";
        let book = [LineRef { text: long1, section: 1 }, LineRef { text: "abc", section: 1 }];
        live.add_book("id:3", &book);
        let mut out = Vec::new();
        assert!(live.book_keys("id:3", &mut out).unwrap());
        let chunker = Chunker::production();
        let k0 = ChunkKey::of(&chunker.embedded_text(&book, 0).unwrap()).column_value();
        // "abc" is under min_embeddable_chars: not embedded
        assert_eq!(out, vec![(0, k0), (1, 0)]);
        assert!(!live.book_keys("id:4", &mut out).unwrap());
        assert_eq!(live.library_version(), 5);
    }

    #[test]
    fn display_window_text_is_the_embedded_window() {
        let chunker = Chunker::production();
        let lines = [
            LineRef { text: "first  line of the section", section: 1 },
            LineRef { text: "short one", section: 1 },
            LineRef { text: "third\tline", section: 1 },
            LineRef { text: "other section", section: 2 },
        ];
        assert_eq!(chunker.display_window_text(&lines, 1, 0).as_deref(), Some("first line of the section short one third line"));
        assert_eq!(chunker.display_window_text(&lines, 1, crate::chunker::ALIAS_WINDOW), None);
        assert_eq!(chunker.display_window_text(&lines[1..2], 0, 0), None);
        assert_eq!(chunker.display_window_text(&lines, 0, 0), None);
        let long: String = (0..200).map(|i| format!("w{i:03}")).collect::<Vec<_>>().join(" ");
        let alone = [LineRef { text: &long, section: 0 }];
        let windows = chunker.embedded_windows(&alone, 0);
        assert!(windows.len() > 2);
        let w1 = &windows[1];
        let piece: String = long.chars().skip(w1.chars.start as usize).take((w1.chars.end - w1.chars.start) as usize).collect();
        assert_eq!(chunker.display_window_text(&alone, 0, w1.ordinal), Some(format!("\u{2026}{}\u{2026}", piece.trim())));
        let last = windows.last().unwrap();
        assert!(chunker.display_window_text(&alone, 0, last.ordinal).unwrap().ends_with("w199"));
        assert_eq!(chunker.display_window_text(&alone, 0, 0), None);
    }

    /// Otzaria's `context_window`: a section that is unknown where the walk reads it means no
    /// window (the line's own text); one past where the walk stops is not read.
    #[test]
    fn an_unknown_section_leaves_the_line_alone() {
        let chunker = Chunker::production();
        let texts = ["first  line of the section", "short one", "third	line", "fourth line here", "fifth"];
        let known = |i: usize| Some([1, 1, 1, 1, 2][i]);
        assert_eq!(chunker.display_window_text_with(&texts, known, 1, 0).as_deref(), Some("first line of the section short one third line fourth line here"));
        // the line's own section unknown
        assert_eq!(chunker.display_window_text_with(&texts, |i| (i != 1).then(|| 1), 1, 0), None);
        // a neighbour's section unknown
        assert_eq!(chunker.display_window_text_with(&texts, |i| (i != 0).then(|| 1), 1, 0), None);
        // beyond the production reach (2): not read
        assert_eq!(
            chunker.display_window_text_with(&texts, |i| (i != 4).then(|| 1), 1, 0).as_deref(),
            Some("first line of the section short one third line fourth line here")
        );
        // the walk stops at another section before an unknown one
        let stops = |i: usize| [Some(9), Some(1), Some(1), Some(2), None][i];
        assert_eq!(chunker.display_window_text_with(&texts, stops, 1, 0).as_deref(), Some("short one third line"));
    }
}
