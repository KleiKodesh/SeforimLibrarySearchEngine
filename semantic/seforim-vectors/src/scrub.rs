//! Verifying a whole vector set on demand (otzaria_search_engine 7.6.1
//! `verifySemanticVectors`, the sidecar's `segment_set::scrub`).
//!
//! Every block of every segment of the generation the set opens is read and checked against
//! its CRC, the check opening leaves out. A segment that fails is condemned by a verdict
//! (`segments/<id>.corrupt`) naming the SHA-256 of the bytes that failed, so every later open
//! and [`crate::coverage::dir_info`] pass its generation over rather than serve it, until an
//! install writes the segment again; the verification then fails `corrupt`. When the bytes
//! that failed are no longer the file's (an install replaced it while they were read), nothing
//! is condemned and the report is marked `superseded`: verify again. A cancel records nothing.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::{condemn, fail, read_pointer, sha256_hex, verify_blocks_counted, Kind};
use crate::set::SegmentSet;
use crate::{Error, Result};

/// The sidecar's `ScrubReport` (JSON at the C ABI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrubReport {
    /// The generation verified.
    pub generation: u64,
    /// Its segments.
    pub segments: u32,
    /// Bytes of the block-summed sections checked.
    pub bytes_checked: u64,
    pub elapsed_ms: u64,
    /// An install replaced bytes that failed while they were read: nothing was condemned.
    pub superseded: bool,
}

/// segment_set::scrub over the set at `dir`. `missing` when nothing is installed; `corrupt`
/// when the set does not open or a segment fails (then condemned); `Cancelled`.
pub fn scrub(dir: &Path, cancel: Option<&AtomicBool>) -> Result<ScrubReport> {
    let started = Instant::now();
    if !dir.is_dir() || matches!((read_pointer(dir, "CURRENT"), read_pointer(dir, "PREVIOUS")), (Ok(None), Ok(None))) {
        if dir.join("manifest.json").is_file() {
            return Err(fail(Kind::Incompatible, format!("{} holds a version-1 artifact, which this build does not read", dir.display())));
        }
        return Err(fail(Kind::Missing, format!("no semantic vectors are installed at {}", dir.display())));
    }
    // A set that does not open (a file it names gone or unreadable included) is damage.
    let set = SegmentSet::open(dir).map_err(|e| match e {
        Error::Io(e) => fail(Kind::Corrupt, format!("{}: {e}", dir.display())),
        e => e,
    })?;
    if set.entries().is_empty() {
        return Err(fail(Kind::Incompatible, format!("{} is a single segment, not a vector set", dir.display())));
    }
    let segments = set.parts().0;
    let mut bytes_checked = 0u64;
    let report = |bytes_checked, superseded| ScrubReport {
        generation: set.generation(),
        segments: segments.len() as u32,
        bytes_checked,
        elapsed_ms: started.elapsed().as_millis() as u64,
        superseded,
    };
    // The ids the open read, as the sidecar's `set.document`: no second read of the pointers.
    for (segment, (id, _)) in segments.iter().zip(set.entries()) {
        match verify_blocks_counted(segment.bytes(), cancel) {
            Ok((_, bytes)) => bytes_checked += bytes,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => {
                // The bytes that failed are the ones mapped, whatever the path holds now.
                let failed = sha256_hex(segment.bytes());
                let reason = e.to_string();
                if !condemn(dir, id, &failed, &reason, cancel)? {
                    return Ok(report(bytes_checked, true));
                }
                return Err(fail(Kind::Corrupt, format!("segment {id} was found damaged and is condemned: {reason}")));
            }
        }
    }
    Ok(report(bytes_checked, false))
}
