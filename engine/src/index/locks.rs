//! The locks that let several processes use one index directory at once
//! (Otzaria and Kitvei HaKodesh on the same files).
//!
//! Sections:
//! - [`update`]: ONE updater per directory (`.seforim-update.lock`), held by a
//!   host's update session, every writer, the background merge and the
//!   FM sidecar repair. Readers never take it.
//! - [`open`]: every open handle holds a SHARED lock (`.seforim-open.lock`);
//!   wiping the directory needs it EXCLUSIVE (no handle open anywhere).
//!
//! Both are OS file locks (fs4: `flock` on Unix, `LockFileEx` on Windows):
//! the OS drops them when the holding process ends, however it ends, so a
//! crash never leaves a stale lock. Nothing reads a lock file's contents.
//! The files are named `.seforim-*`; a wipe keeps them.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use fs4::fs_std::FileExt;

use crate::{Error, Result};

/// True for the name of a file of these locks (a wipe keeps it).
pub(crate) fn is_lock_file(name: &str) -> bool {
    name.starts_with(".seforim-")
}

/// The busy error's message prefix (hosts recognize a busy error by it).
pub const BUSY_PREFIX: &str = "busy: ";

fn busy(message: String) -> Error {
    Error::Busy(message)
}

fn lock_file(dir: &Path, name: &str, create: bool) -> std::io::Result<File> {
    if create {
        std::fs::create_dir_all(dir)?;
        OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(name))
    } else {
        OpenOptions::new().read(true).open(dir.join(name))
    }
}

/// The key of a directory in the per-process registries.
fn dir_key(dir: &Path) -> PathBuf {
    std::fs::canonicalize(dir)
        .or_else(|_| std::path::absolute(dir))
        .unwrap_or_else(|_| dir.to_path_buf())
}

pub mod update {
    //! One updater per index directory, across processes.
    //!
    //! A process holds the OS lock on `.seforim-update.lock` through one
    //! shared hold; every [`UpdateLock`] in the process is a reference to it
    //! with its own [`Phase`]. The hold ends with the last reference. While it
    //! is held, `.seforim-update.owner.json` says who holds it (pid, start,
    //! the host's JSON, the newest live phase); the owner is reported only
    //! while the lock is really held.
    //!
    //! Yield: a taker that finds the holder in phase [`Phase::Sidecar`] (the
    //! engine's own sidecar repair) leaves `.seforim-update.wanted`; the
    //! repair stops at its next check and releases; the taker retries for up
    //! to [`YIELD_WAIT`] before it reports busy.

    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, Weak};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const LOCK_FILE: &str = ".seforim-update.lock";
    const OWNER_FILE: &str = ".seforim-update.owner.json";
    const WANTED_FILE: &str = ".seforim-update.wanted";

    /// How long a take waits for a yielding sidecar repair (or an owner
    /// record that is being written) before it reports busy.
    pub const YIELD_WAIT: Duration = Duration::from_secs(2);

    /// A request marker older than this is a leftover (its taker gave up or
    /// ended) and is ignored.
    const WANTED_MAX_AGE: Duration = Duration::from_secs(10);

    /// What the holder is doing.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Phase {
        /// A host's update session or a writer.
        Writing,
        /// The background merge after an update (its sidecar build included).
        Merging,
        /// The engine's automatic FM sidecar repair (yields to a taker).
        Sidecar,
    }

    impl Phase {
        pub fn as_str(self) -> &'static str {
            match self {
                Phase::Writing => "writing",
                Phase::Merging => "merging",
                Phase::Sidecar => "sidecar",
            }
        }
    }

    /// Who holds a directory's update lock.
    #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Owner {
        pub pid: u32,
        /// When the hold started (Unix ms).
        pub started_ms: u64,
        /// The newest live phase: `writing`, `merging` or `sidecar`.
        pub phase: String,
        /// The host's own description (plain text, e.g. the program's
        /// name), "" when none was given.
        #[serde(default)]
        pub host: String,
        /// True when the holder is this process.
        #[serde(default)]
        pub here: bool,
    }

    struct Hold {
        dir: PathBuf,
        file: File,
        started_ms: u64,
        state: Mutex<HoldState>,
    }

    #[derive(Default)]
    struct HoldState {
        /// The live references and their phases, oldest first.
        phases: Vec<(u64, Phase)>,
        host: String,
    }

    impl Hold {
        fn owner(&self, here: bool) -> Owner {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            Owner {
                pid: std::process::id(),
                started_ms: self.started_ms,
                phase: state.phases.last().map_or(Phase::Writing, |p| p.1).as_str().to_string(),
                host: state.host.clone(),
                here,
            }
        }

        /// Rewrites the owner record (best effort).
        fn publish(&self) {
            let owner = self.owner(false);
            if let Ok(text) = serde_json::to_vec(&owner) {
                let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                let tmp = self.dir.join(format!("{OWNER_FILE}.{}-{n}.tmp", std::process::id()));
                if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, self.dir.join(OWNER_FILE)).is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // the record goes BEFORE the lock: after the unlock it may be the
            // next holder's
            let _ = std::fs::remove_file(self.dir.join(OWNER_FILE));
            let _ = FileExt::unlock(&self.file);
        }
    }

    /// One reference to this process's hold of a directory's update lock.
    /// The OS lock is released when the last reference drops.
    pub struct UpdateLock {
        hold: Arc<Hold>,
        id: u64,
    }

    impl std::fmt::Debug for UpdateLock {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("UpdateLock").field("dir", &self.hold.dir).field("id", &self.id).finish()
        }
    }

    impl UpdateLock {
        /// Another reference to the same hold, with its own phase.
        pub fn join(&self, phase: Phase) -> UpdateLock {
            reference(&self.hold, phase)
        }

        /// Sets this reference's phase (the owner record shows the newest
        /// live reference's).
        pub fn set_phase(&self, phase: Phase) {
            {
                let mut state = self.hold.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(p) = state.phases.iter_mut().find(|p| p.0 == self.id) {
                    p.1 = phase;
                }
            }
            self.hold.publish();
        }

        /// The owner record as it reads now (with `here` true).
        pub fn owner(&self) -> Owner {
            self.hold.owner(true)
        }

        pub fn dir(&self) -> &Path {
            &self.hold.dir
        }
    }

    impl Drop for UpdateLock {
        fn drop(&mut self) {
            let left = {
                let mut state = self.hold.state.lock().unwrap_or_else(|e| e.into_inner());
                state.phases.retain(|p| p.0 != self.id);
                state.phases.len()
            };
            if left > 0 {
                self.hold.publish();
            }
        }
    }

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    fn reference(hold: &Arc<Hold>, phase: Phase) -> UpdateLock {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        hold.state.lock().unwrap_or_else(|e| e.into_inner()).phases.push((id, phase));
        hold.publish();
        UpdateLock { hold: hold.clone(), id }
    }

    /// This process's holds, by directory.
    static HOLDS: Mutex<Option<HashMap<PathBuf, Weak<Hold>>>> = Mutex::new(None);

    fn holds() -> std::sync::MutexGuard<'static, Option<HashMap<PathBuf, Weak<Hold>>>> {
        HOLDS.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn held_in(map: &mut Option<HashMap<PathBuf, Weak<Hold>>>, key: &Path) -> Option<Arc<Hold>> {
        let map = map.get_or_insert_with(HashMap::new);
        map.retain(|_, w| w.strong_count() > 0);
        map.get(key).and_then(Weak::upgrade)
    }

    /// The outcome of one attempt at the OS lock.
    enum Attempt {
        Taken(UpdateLock),
        Busy,
    }

    /// Takes the OS lock for this process (the registry lock held).
    fn attempt(
        map: &mut Option<HashMap<PathBuf, Weak<Hold>>>,
        dir: &Path,
        key: PathBuf,
        phase: Phase,
        host: &str,
    ) -> Result<Attempt> {
        let file = lock_file(dir, LOCK_FILE, true)?;
        match FileExt::try_lock_exclusive(&file) {
            Ok(true) => {}
            Ok(false) => return Ok(Attempt::Busy),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(Attempt::Busy),
            Err(e) => return Err(e.into()),
        }
        let started_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let hold = Arc::new(Hold {
            dir: dir.to_path_buf(),
            file,
            started_ms,
            state: Mutex::new(HoldState { phases: Vec::new(), host: host.to_string() }),
        });
        map.get_or_insert_with(HashMap::new).insert(key, Arc::downgrade(&hold));
        Ok(Attempt::Taken(reference(&hold, phase)))
    }

    /// How a take behaves when another process holds the lock.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mode {
        /// Join this process's hold; ask a yielding holder and wait up to
        /// [`YIELD_WAIT`]; then report busy.
        Wait,
        /// Join this process's hold; never wait (None when busy).
        NoWait,
        /// Only a hold of its own: None when this or another process holds it.
        Alone,
    }

    fn take_with(dir: &Path, phase: Phase, host: Option<&str>, mode: Mode) -> Result<Option<UpdateLock>> {
        std::fs::create_dir_all(dir)?;
        let key = dir_key(dir);
        let host = host.unwrap_or("");
        let start = Instant::now();
        let mut asked = false;
        let result = loop {
            {
                let mut map = holds();
                if let Some(hold) = held_in(&mut map, &key) {
                    if mode == Mode::Alone {
                        break Ok(None);
                    }
                    if !host.is_empty() {
                        hold.state.lock().unwrap_or_else(|e| e.into_inner()).host = host.to_string();
                    }
                    break Ok(Some(reference(&hold, phase)));
                }
                match attempt(&mut map, dir, key.clone(), phase, host)? {
                    Attempt::Taken(lock) => break Ok(Some(lock)),
                    Attempt::Busy => {}
                }
            }
            if mode != Mode::Wait {
                break Ok(None);
            }
            // busy in another process: ask a yielding repair, wait a little
            let owner = read_owner(dir);
            let yielding = owner.as_ref().is_some_and(|o| o.phase == Phase::Sidecar.as_str());
            if yielding && !asked {
                let _ = std::fs::write(dir.join(WANTED_FILE), std::process::id().to_string());
                asked = true;
            }
            // no record: it is being written (or the lock is being probed)
            if (yielding || owner.is_none()) && start.elapsed() < YIELD_WAIT {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            let owner = owner.map_or_else(|| "null".to_string(), |o| serde_json::to_string(&o).unwrap_or_default());
            break Err(busy(format!(
                "{BUSY_PREFIX}another process is updating {} (owner {owner})",
                dir.display()
            )));
        };
        if asked {
            let _ = std::fs::remove_file(dir.join(WANTED_FILE));
        }
        result
    }

    /// Takes the update lock of `dir` (created if missing) for this
    /// process, or joins this process's hold. `host`: the host's description
    /// for the owner record (plain text, e.g. the program's name; replaces
    /// an earlier one). Busy in another
    /// process: a yielding sidecar repair is asked to stop and waited for up
    /// to [`YIELD_WAIT`]; otherwise [`Error::Busy`] with the owner.
    pub fn take(dir: &Path, phase: Phase, host: Option<&str>) -> Result<UpdateLock> {
        Ok(take_with(dir, phase, host, Mode::Wait)?.expect("a waiting take returns a lock or an error"))
    }

    /// [`take`] without waiting or asking: None while another process holds it.
    pub fn try_take(dir: &Path, phase: Phase) -> Result<Option<UpdateLock>> {
        take_with(dir, phase, None, Mode::NoWait)
    }

    /// A hold of the caller's own: None while this process or another holds it.
    pub fn try_take_alone(dir: &Path, phase: Phase) -> Result<Option<UpdateLock>> {
        take_with(dir, phase, None, Mode::Alone)
    }

    /// True while this process holds the lock of `dir`.
    pub fn held_here(dir: &Path) -> bool {
        held_in(&mut holds(), &dir_key(dir)).is_some()
    }

    fn read_owner(dir: &Path) -> Option<Owner> {
        let bytes = std::fs::read(dir.join(OWNER_FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Who holds the update lock of `dir`: None when it is free. This
    /// process's hold is read from memory (`here` true); another process's
    /// from its record (its fields as written; `phase` "writing" and no
    /// pid when the record is missing or being written).
    pub fn owner(dir: &Path) -> Result<Option<Owner>> {
        let key = dir_key(dir);
        let mut map = holds();
        if let Some(hold) = held_in(&mut map, &key) {
            return Ok(Some(hold.owner(true)));
        }
        let Ok(file) = lock_file(dir, LOCK_FILE, false) else { return Ok(None) };
        // the registry lock stays held: no take in this process races the probe
        match FileExt::try_lock_shared(&file) {
            Ok(true) => {
                let _ = FileExt::unlock(&file);
                Ok(None)
            }
            Ok(false) => Ok(Some(read_owner(dir).unwrap_or(Owner {
                pid: 0,
                started_ms: 0,
                phase: Phase::Writing.as_str().into(),
                host: String::new(),
                here: false,
            }))),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(Some(read_owner(dir).unwrap_or(Owner {
                pid: 0,
                started_ms: 0,
                phase: Phase::Writing.as_str().into(),
                host: String::new(),
                here: false,
            }))),
            Err(e) => Err(e.into()),
        }
    }

    /// True when a taker in another process asked a yielding holder to
    /// stop (a fresh `.seforim-update.wanted`); a leftover marker is removed.
    pub fn yield_wanted(dir: &Path) -> bool {
        let path = dir.join(WANTED_FILE);
        let Ok(meta) = std::fs::metadata(&path) else { return false };
        let fresh = meta.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age < WANTED_MAX_AGE);
        if !fresh {
            let _ = std::fs::remove_file(&path);
        }
        fresh
    }
}

pub mod open {
    //! Every open index handle holds a SHARED lock on `.seforim-open.lock`;
    //! replacing the index (a wipe) needs it EXCLUSIVE, so it happens only
    //! when no handle in any process (this one included) has it open.

    use super::*;

    const LOCK_FILE: &str = ".seforim-open.lock";

    /// A held open lock (shared or exclusive), released on drop.
    pub struct OpenLock(File);

    impl std::fmt::Debug for OpenLock {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("OpenLock")
        }
    }

    impl Drop for OpenLock {
        fn drop(&mut self) {
            let _ = FileExt::unlock(&self.0);
        }
    }

    /// The shared lock of an open handle. `create` false (a read-only
    /// open): only an existing lock file is used; without one (or in a
    /// directory that cannot hold one) the handle has no lock (None).
    /// [`Error::Busy`] while the index is being replaced.
    pub fn shared(dir: &Path, create: bool) -> Result<Option<OpenLock>> {
        // no directory: nothing to open (the open fails on its own)
        if !dir.is_dir() {
            return Ok(None);
        }
        let file = match lock_file(dir, LOCK_FILE, create) {
            Ok(file) => file,
            // a directory we may not write: open the existing file to read
            Err(_) if create => match lock_file(dir, LOCK_FILE, false) {
                Ok(file) => file,
                Err(_) => return Ok(None),
            },
            Err(_) => return Ok(None),
        };
        match FileExt::try_lock_shared(&file) {
            Ok(true) => Ok(Some(OpenLock(file))),
            Ok(false) => Err(being_replaced(dir)),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Err(being_replaced(dir)),
            // a file system without locks: no lock
            Err(_) => Ok(None),
        }
    }

    fn being_replaced(dir: &Path) -> Error {
        busy(format!("{BUSY_PREFIX}the index in {} is being replaced by another handle or process", dir.display()))
    }

    /// The exclusive lock of a wipe: None while any handle (in any process,
    /// this one included) has the index open.
    pub fn exclusive(dir: &Path) -> Result<Option<OpenLock>> {
        let file = lock_file(dir, LOCK_FILE, true)?;
        match FileExt::try_lock_exclusive(&file) {
            Ok(true) => Ok(Some(OpenLock(file))),
            Ok(false) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}

/// Deletes everything in `dir` except the lock files (an index wipe).
pub(crate) fn wipe_contents(dir: &Path) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_some_and(is_lock_file) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}
