//! From a downloaded package to a running new version, and back if it does not start.
//!
//! Everything happens in the folder `.leandicom-update` next to the program, so every move stays on
//! one disk:
//!
//! - `lock`: held by the one process that installs; Windows removes it when that process ends.
//! - `package.zip`, `new/`: the download and its unpacked files.
//! - `journal`: which files are being replaced. It exists from before the first move until the new
//!   version has shown a picture or the old files are back.
//! - `old/`: the replaced files.
//! - `started`: written by the new version after its first picture.
//!
//! The installing process keeps running, without a window, until the new version has started. If it
//! is killed or the power fails, `recover` finishes the work at the next start. Files the package
//! does not name are never touched.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use crate::manifest::{self, Digest, Entry, Manifest, PROGRAM};
use crate::{Error, Offer, Result, Source, Version, keys, package_name, platform, zip};

const WORK: &str = ".leandicom-update";
/// First argument of a new version that is started for the first time; its token follows.
pub const AFTER_UPDATE: &str = "--after-update";
/// Argument of the old version after it was put back.
pub const UPDATE_FAILED: &str = "--update-failed";
const START_LIMIT: Duration = if cfg!(feature = "local-test") {
    Duration::from_secs(12)
} else {
    Duration::from_secs(90)
};
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;

/// The folder of the running program and its file name there.
#[derive(Debug, Clone)]
pub struct Place {
    dir: PathBuf,
    program: String,
}

impl Place {
    pub fn of_this_program() -> Option<Self> {
        Self::of(&std::env::current_exe().ok()?)
    }

    pub fn of(program: &Path) -> Option<Self> {
        Some(Self {
            dir: program.parent()?.to_path_buf(),
            program: program.file_name()?.to_str()?.to_owned(),
        })
    }

    fn work(&self) -> PathBuf {
        self.dir.join(WORK)
    }

    /// Where a file of the package goes. The program keeps the name the user gave it.
    fn target(&self, name: &str) -> PathBuf {
        self.dir
            .join(if name == PROGRAM { &self.program } else { name })
    }

    /// Creates the work folder and takes the lock.
    fn lock(&self) -> Result<File> {
        let work = self.work();
        match fs::create_dir(&work) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // A link in its place could lead anywhere.
                let kind = fs::symlink_metadata(&work)
                    .map_err(|_| Error::ReadOnly)?
                    .file_type();
                if !kind.is_dir() || kind.is_symlink() {
                    return Err(Error::File("work folder"));
                }
            }
            Err(_) => return Err(Error::ReadOnly),
        }
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(work.join("lock"))
            .map_err(|e| match e.raw_os_error() {
                // Sharing violation, or the file of a process that is just ending.
                Some(32 | 5) => Error::Busy,
                _ => Error::ReadOnly,
            })
    }

    /// Removes what an ended installation left behind. The caller holds the lock.
    fn clean(&self) {
        let work = self.work();
        for file in ["package.zip", "started", "journal"] {
            let _ = fs::remove_file(work.join(file));
        }
        for dir in ["new", "old"] {
            let _ = fs::remove_dir_all(work.join(dir));
        }
    }

    /// Lets go of the lock and removes the folder if it is empty.
    fn leave(&self, lock: File) {
        drop(lock);
        let _ = fs::remove_dir(self.work());
    }
}

/// Bytes done and bytes in all.
pub type Progress<'a> = &'a dyn Fn(u64, u64);

/// A verified new version next to the program, not yet in place. Dropping it removes it.
pub struct Prepared {
    place: Place,
    manifest: Manifest,
    lock: Option<File>,
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Prepared({})", self.manifest.version)
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if let Some(lock) = self.lock.take() {
            self.place.clean();
            self.place.leave(lock);
        }
    }
}

/// Downloads, verifies and unpacks `offer`. Nothing the user has is changed.
pub fn prepare(
    source: &Source,
    offer: &Offer,
    current: Version,
    place: &Place,
    cancelled: &dyn Fn() -> bool,
    progress: Progress<'_>,
) -> Result<Prepared> {
    let lock = place.lock()?;
    if place.work().join("journal").exists() {
        place.leave(lock);
        return Err(Error::Busy);
    }
    place.clean();
    // From here on `Drop` cleans up.
    let mut prepared = Prepared {
        place: place.clone(),
        manifest: Manifest {
            version: offer.version,
            size: 0,
            sha256: [0; 32],
            files: Vec::new(),
        },
        lock: Some(lock),
    };
    let list = crate::manifest_name(offer.version);
    let get = |name: &str, limit| {
        platform::get_bytes(&source.file(offer.version, name), limit, cancelled)
    };
    let raw = get(&list, manifest::LIMIT)?;
    let signature = match get(&format!("{list}.sig"), manifest::SIGNATURE_LIMIT) {
        Err(platform::NetError::Status(404)) => return Err(Error::Signature),
        r => r?,
    };
    let manifest = manifest::verify(&raw, &signature, &keys::trusted())?;
    // A correct signature on an older list, or on that of another release, is not this update.
    if manifest.version != offer.version || manifest.version <= current {
        return Err(Error::Mismatch("version"));
    }
    let need = manifest.size + 2 * manifest.unpacked() + 16 * 1024 * 1024;
    if platform::free_space(&place.dir).is_some_and(|free| free < need) {
        return Err(Error::NoSpace);
    }
    let work = place.work();
    let path = work.join("package.zip");
    let url = source.file(offer.version, &package_name(manifest.version));
    download(&url, &path, &manifest, cancelled, progress)?;
    let archive = fs::read(&path).map_err(|_| Error::File("read package"))?;
    if platform::sha256(&archive) != Some(manifest.sha256) {
        return Err(Error::Mismatch("package"));
    }
    let new = work.join("new");
    fs::create_dir(&new).map_err(|_| Error::File("new folder"))?;
    zip::unpack(&archive, &manifest.files, &mut |entry, content| {
        if cancelled() {
            return Err(Error::Cancelled);
        }
        if platform::sha256(content) != Some(entry.sha256) {
            return Err(Error::Mismatch("file"));
        }
        write_new(&new.join(&entry.name), content)
    })?;
    let _ = fs::remove_file(&path);
    prepared.manifest = manifest;
    Ok(prepared)
}

fn write_new(path: &Path, content: &[u8]) -> Result<()> {
    let write = || {
        let mut f = File::create_new(path)?;
        f.write_all(content)?;
        f.sync_all()
    };
    write().map_err(|_| Error::File("write"))
}

fn download(
    url: &str,
    path: &Path,
    manifest: &Manifest,
    cancelled: &dyn Fn() -> bool,
    progress: Progress<'_>,
) -> Result<()> {
    let mut file = File::create_new(path).map_err(|_| Error::File("package"))?;
    let mut done = 0u64;
    progress(0, manifest.size);
    platform::get(url, manifest.size, cancelled, &mut |part| {
        file.write_all(part)?;
        done += part.len() as u64;
        progress(done, manifest.size);
        Ok(())
    })?;
    if done != manifest.size {
        return Err(Error::Mismatch("size"));
    }
    file.sync_all().map_err(|_| Error::File("package"))
}

/// The journal: versions, the program name, and for every file whether an older one existed.
#[derive(Debug, PartialEq)]
struct Journal {
    to: Version,
    program: String,
    /// (name in the package, a file was there before).
    files: Vec<(String, bool)>,
}

impl Journal {
    fn text(&self) -> String {
        let mut out = format!("to {}\nprogram {}\n", self.to, self.program);
        for (name, before) in &self.files {
            out += &format!("{} {name}\n", if *before { "replace" } else { "add" });
        }
        out + "end\n"
    }

    /// `None` also for a journal that was not written to its end.
    fn read(place: &Place) -> Option<Self> {
        let text = fs::read_to_string(place.work().join("journal")).ok()?;
        let mut lines = text.strip_suffix("end\n")?.lines();
        let to = Version::parse(lines.next()?.strip_prefix("to ")?)?;
        let program = lines.next()?.strip_prefix("program ")?.to_owned();
        let files = lines
            .map(|l| {
                let (kind, name) = l.split_once(' ')?;
                let before = matches!(kind, "replace");
                ((before || kind == "add") && manifest::plain_name(name))
                    .then(|| (name.to_owned(), before))
            })
            .collect::<Option<_>>()?;
        Some(Self { to, program, files })
    }
}

/// Puts the old files back. Can be repeated: it goes by what is really there.
fn roll_back(place: &Place, journal: &Journal) -> Result<()> {
    let (old, new) = (place.work().join("old"), place.work().join("new"));
    let mut failed = false;
    for (name, before) in journal.files.iter().rev() {
        let (target, saved, aside) = (place.target(name), old.join(name), new.join(name));
        let moved = if *before {
            saved.exists()
        } else {
            !aside.exists() && target.exists()
        };
        if !moved {
            continue;
        }
        if *before && fs::rename(&saved, &target).is_ok() {
            continue;
        }
        if target.exists() {
            let _ = fs::remove_file(&aside);
            failed |= fs::rename(&target, &aside).is_err();
        }
        if *before {
            failed |= fs::rename(&saved, &target).is_err();
        }
    }
    if failed {
        Err(Error::File("put the previous version back"))
    } else {
        Ok(())
    }
}

impl Prepared {
    pub fn version(&self) -> Version {
        self.manifest.version
    }

    /// Files of the package that are still what the signed list says.
    fn recheck(&self) -> Result<()> {
        let same = |e: &Entry| -> Option<Digest> {
            platform::sha256(&fs::read(self.place.work().join("new").join(&e.name)).ok()?)
        };
        match self
            .manifest
            .files
            .iter()
            .all(|e| same(e) == Some(e.sha256))
        {
            true => Ok(()),
            false => Err(Error::Mismatch("file")),
        }
    }

    /// Replaces the files, the program last. On an error the old ones are back.
    fn put_in_place(&self) -> Result<Journal> {
        self.recheck()?;
        let place = &self.place;
        let (old, new) = (place.work().join("old"), place.work().join("new"));
        fs::create_dir(&old).map_err(|_| Error::File("backup folder"))?;
        let mut names: Vec<_> = self.manifest.files.iter().map(|f| f.name.clone()).collect();
        names.sort_by_key(|n| n == PROGRAM);
        let journal = Journal {
            to: self.manifest.version,
            program: place.program.clone(),
            files: names
                .into_iter()
                .map(|n| (n.clone(), place.target(&n).exists()))
                .collect(),
        };
        write_new(&place.work().join("journal"), journal.text().as_bytes())?;
        for (name, before) in &journal.files {
            let target = place.target(name);
            let (saved, fresh) = (old.join(name), new.join(name));
            // With a second name for the old file one rename replaces it, also while it runs: at no
            // moment is the program missing. Disks without hard links need two renames.
            let linked = *before
                && fs::hard_link(&target, &saved).is_ok()
                && (fs::rename(&fresh, &target).is_ok() || {
                    let _ = fs::remove_file(&saved);
                    false
                });
            let done = linked
                || ((!*before || fs::rename(&target, &saved).is_ok())
                    && fs::rename(&fresh, &target).is_ok());
            if !done {
                roll_back(place, &journal)?;
                let _ = fs::remove_file(place.work().join("journal"));
                return Err(Error::File("replace"));
            }
        }
        Ok(journal)
    }

    /// Replaces the files, starts the new version and waits for its first picture. The caller has
    /// closed its windows. `Err` means the old version is in place again, `NotStarted` that the new
    /// one was tried.
    pub fn apply(mut self) -> Result<()> {
        let journal = self.put_in_place()?;
        let token = format!("{:x}-{}", std::process::id(), self.manifest.version);
        let program = self.place.target(PROGRAM);
        let child = Command::new(&program).arg(AFTER_UPDATE).arg(&token).spawn();
        let started = child.is_ok_and(|c| wait(c, &self.place, &token));
        if !started {
            // A program that has just ended can stay locked for a moment.
            let mut back = roll_back(&self.place, &journal);
            for _ in 0..20 {
                if back.is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
                back = roll_back(&self.place, &journal);
            }
            // Without a complete way back the backup and the journal stay for `recover`.
            if back.is_err() {
                self.lock = None;
                return back;
            }
        }
        // `Drop` removes everything but the file this process runs from; that is left to `settle`.
        if started {
            Ok(())
        } else {
            Err(Error::NotStarted)
        }
    }

    /// Starts the previous version again after a failed update, with a word about it.
    pub fn start_again() -> bool {
        let own = |p: Place| {
            Command::new(p.target(PROGRAM))
                .arg(UPDATE_FAILED)
                .spawn()
                .is_ok()
        };
        Place::of_this_program().is_some_and(own)
    }
}

/// `true` when the new version has reported its first picture.
fn wait(mut child: Child, place: &Place, token: &str) -> bool {
    let report = place.work().join("started");
    let since = Instant::now();
    while since.elapsed() < START_LIMIT {
        // Asked before the report is read: a person may close the new version at once.
        let ended = !matches!(child.try_wait(), Ok(None));
        if fs::read_to_string(&report).is_ok_and(|t| t == token) {
            return true;
        }
        if ended {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Our own child, and it has shown nothing.
    let _ = child.kill();
    let _ = child.wait();
    false
}

/// Called by the new version after its first picture.
pub fn report_started(place: &Place, token: &str) {
    if place.work().join("journal").exists() {
        let part = place.work().join("started.part");
        if fs::write(&part, token).is_ok() {
            let _ = fs::rename(part, place.work().join("started"));
        }
    }
}

/// The new version, after `report_started`: waits until the installing process has ended and removes
/// what is left. That process runs from the replaced program file and cannot delete it itself.
pub fn settle(place: &Place, current: Version) {
    let since = Instant::now();
    while place.work().exists() && since.elapsed() < START_LIMIT {
        std::thread::sleep(Duration::from_millis(200));
        recover(place, current);
    }
}

/// At an ordinary start, after the first picture: finishes an update whose installing process
/// ended early. Does nothing while another process installs.
pub fn recover(place: &Place, current: Version) {
    if !place.work().exists() {
        return;
    }
    let Ok(lock) = place.lock() else { return };
    if let Some(journal) = Journal::read(place) {
        // The version the update leads to runs and shows pictures: keep it.
        if current != journal.to && roll_back(place, &journal).is_err() {
            return;
        }
    }
    place.clean();
    place.leave(lock);
}

#[cfg(test)]
#[path = "swap_tests.rs"]
mod tests;
