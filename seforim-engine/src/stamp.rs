//! The index version stamp (review item NE-051): written beside every index
//! the engine creates (`index_stamp.json`, atomically: temp file + rename)
//! and checked on every open, together with the schema spec
//! ([`crate::schema::SchemaSpec::save`] / [`crate::schema::SchemaSpec::load`]).
//!
//! It records what decides the index's terms and layout: the index format
//! generation ([`INDEX_FORMAT`], hosts' `IndexFormatVersion` /
//! `indexSchemaVersion` must equal it, `tools/release/check_sync.py`), the
//! tokenizer (scanner) version and the normalizer (folding / marks) version,
//! plus the engine's crate version for information only.
//!
//! On open: the same format, tokenizer and normalizer open as before (the
//! engine version alone never matters); an older or unknown value is
//! [`crate::Error::NeedsRebuild`]; a value newer than this engine knows is
//! [`crate::Error::NewerEngine`] (the index is not touched: an older engine
//! must not rebuild over an index a newer one wrote).
//!
//! An index without a stamp (built before the stamp existed) opens as the
//! current format when its schema spec is there: the spec itself came with
//! `tantivy22`, and the tokenizer / normalizer did not change since, so no
//! forced rebuild. The first bump of any value below makes such an index
//! older (a missing stamp then reads as generation 22 / 1 / 1).

use std::fs;
use std::path::Path;

use crate::{Error, Result};

/// The stamp's file name, beside `schema_spec.json`.
pub const STAMP_FILE: &str = "index_stamp.json";
/// The index format name (hosts' constants equal it).
pub const INDEX_FORMAT: &str = "tantivy22";
/// The format generation ([`INDEX_FORMAT`]'s number): bump both together.
pub const FORMAT_GENERATION: u32 = 22;
/// The tokenizer (scanner, word model) version: bump when a text yields
/// other terms or positions.
pub const TOKENIZER_VERSION: u32 = 1;
/// The normalizer (quote / presentation-form folding, mark handling)
/// version: bump when a term is stored in another form.
pub const NORMALIZER_VERSION: u32 = 1;

/// A stamp as stored.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stamp {
    pub format: String,
    pub format_generation: u32,
    pub tokenizer: u32,
    pub normalizer: u32,
    /// The engine (crate) version that wrote it; information only.
    pub engine: String,
}

impl Stamp {
    /// This engine's stamp.
    pub fn current() -> Stamp {
        Stamp {
            format: INDEX_FORMAT.into(),
            format_generation: FORMAT_GENERATION,
            tokenizer: TOKENIZER_VERSION,
            normalizer: NORMALIZER_VERSION,
            engine: env!("CARGO_PKG_VERSION").into(),
        }
    }

    /// Ok when this engine reads an index with this stamp.
    pub fn check(&self) -> Result<()> {
        let parts = [
            ("format", self.format_generation, FORMAT_GENERATION),
            ("tokenizer", self.tokenizer, TOKENIZER_VERSION),
            ("normalizer", self.normalizer, NORMALIZER_VERSION),
        ];
        if let Some((name, theirs, ours)) = parts.iter().find(|(_, t, o)| t > o) {
            return Err(Error::NewerEngine(format!(
                "the index was written by a newer engine ({} {name} {theirs}, this engine reads {ours})",
                self.engine
            )));
        }
        if let Some((name, theirs, ours)) = parts.iter().find(|(_, t, o)| t != o) {
            return Err(Error::NeedsRebuild(format!(
                "the index's {name} version {theirs} is older than {ours}"
            )));
        }
        if self.format != INDEX_FORMAT {
            return Err(Error::NeedsRebuild(format!(
                "the index format '{}' is not '{INDEX_FORMAT}'",
                self.format
            )));
        }
        Ok(())
    }
}

/// Writes this engine's stamp beside the index (temp file + rename).
pub fn write(dir: &Path) -> Result<()> {
    let json = serde_json::to_string_pretty(&Stamp::current()).expect("stamp serializes");
    let tmp = dir.join(format!("{STAMP_FILE}.tmp"));
    fs::write(&tmp, json)?;
    fs::rename(&tmp, dir.join(STAMP_FILE))?;
    Ok(())
}

/// Checks the stamp beside the index (none: the pre-stamp `tantivy22`
/// index, read as current; see the module doc).
pub fn check(dir: &Path) -> Result<()> {
    let path = dir.join(STAMP_FILE);
    if !path.exists() {
        return Ok(());
    }
    let stamp: Stamp = serde_json::from_str(&fs::read_to_string(path)?)
        .map_err(|e| Error::NeedsRebuild(format!("the index stamp does not read: {e}")))?;
    stamp.check()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    fn put(dir: &Path, f: impl FnOnce(&mut Stamp)) {
        let mut s = Stamp::current();
        f(&mut s);
        fs::write(dir.join(STAMP_FILE), serde_json::to_string(&s).unwrap()).unwrap();
    }

    #[test]
    fn stamp_written_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        check(p).unwrap(); // missing: read as current
        write(p).unwrap();
        assert!(!p.join(format!("{STAMP_FILE}.tmp")).exists());
        check(p).unwrap();
        put(p, |s| s.engine = "99.0.0".into()); // engine version alone: no matter
        check(p).unwrap();
        put(p, |s| s.tokenizer = 0);
        assert_eq!(check(p).unwrap_err().kind(), ErrorKind::NeedsRebuild);
        put(p, |s| s.format_generation -= 1);
        assert_eq!(check(p).unwrap_err().kind(), ErrorKind::NeedsRebuild);
        put(p, |s| s.format = "other".into());
        assert_eq!(check(p).unwrap_err().kind(), ErrorKind::NeedsRebuild);
        put(p, |s| s.normalizer += 1);
        assert_eq!(check(p).unwrap_err().kind(), ErrorKind::NewerEngine);
        put(p, |s| {
            s.format_generation += 1;
            s.tokenizer = 0
        });
        assert_eq!(check(p).unwrap_err().kind(), ErrorKind::NewerEngine);
        fs::write(p.join(STAMP_FILE), "{bad").unwrap();
        assert_eq!(check(p).unwrap_err().kind(), ErrorKind::NeedsRebuild);
    }
}
