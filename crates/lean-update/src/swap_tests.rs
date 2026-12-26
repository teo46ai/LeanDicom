use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A program folder of the old version with one file of the user.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lean-update-{}-{n}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for (name, text) in [
            ("Viewer.exe", "old program"),
            ("LICENSE", "old license"),
            ("mine.txt", "mine"),
        ] {
            fs::write(dir.join(name), text).unwrap();
        }
        Self(dir)
    }
    fn place(&self) -> Place {
        Place::of(&self.0.join("Viewer.exe")).unwrap()
    }
    fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.0.join(name)).ok()
    }
    /// (program, license, new file) and the untouched file of the user.
    fn state(&self) -> [Option<String>; 3] {
        assert_eq!(self.read("mine.txt").as_deref(), Some("mine"));
        ["Viewer.exe", "LICENSE", "EXTRA"].map(|n| self.read(n))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const NEW: [(&str, &str); 3] = [
    (PROGRAM, "new program"),
    ("LICENSE", "new license"),
    ("EXTRA", "extra"),
];

fn old() -> [Option<String>; 3] {
    [Some("old program".into()), Some("old license".into()), None]
}
fn new() -> [Option<String>; 3] {
    NEW.map(|f| Some(f.1.into()))
}

fn prepared(folder: &Folder) -> Prepared {
    let place = folder.place();
    let lock = place.lock().unwrap();
    let dir = place.work().join("new");
    fs::create_dir(&dir).unwrap();
    let files = NEW
        .iter()
        .map(|(name, text)| {
            fs::write(dir.join(name), text).unwrap();
            Entry {
                name: (*name).into(),
                size: text.len() as u64,
                sha256: platform::sha256(text.as_bytes()).unwrap(),
            }
        })
        .collect();
    Prepared {
        place,
        manifest: Manifest {
            version: Version(0, 1, 10),
            size: 1,
            sha256: [0; 32],
            files,
        },
        lock: Some(lock),
    }
}

/// The installing process was killed: the lock is gone, everything else stays.
fn killed(p: Prepared) {
    let mut p = std::mem::ManuallyDrop::new(p);
    drop(p.lock.take());
}

#[test]
fn files_are_replaced_and_the_name_of_the_program_is_kept() {
    let f = Folder::new();
    let p = prepared(&f);
    let journal = p.put_in_place().unwrap();
    assert_eq!(f.state(), new());
    assert!(f.read(PROGRAM).is_none());
    // And back, twice.
    roll_back(&p.place, &journal).unwrap();
    assert_eq!(f.state(), old());
    roll_back(&p.place, &journal).unwrap();
    assert_eq!(f.state(), old());
    drop(p);
    assert!(!f.0.join(WORK).exists());
}

#[test]
fn a_prepared_update_that_is_not_used_leaves_nothing() {
    let f = Folder::new();
    drop(prepared(&f));
    assert_eq!(f.state(), old());
    assert!(!f.0.join(WORK).exists());
}

#[test]
fn a_file_changed_after_the_check_is_not_installed() {
    let f = Folder::new();
    let p = prepared(&f);
    fs::write(p.place.work().join("new/EXTRA"), "exträ").unwrap();
    assert_eq!(p.put_in_place().unwrap_err(), Error::Mismatch("file"));
    assert_eq!(f.state(), old());
}

#[test]
fn a_locked_file_stops_the_exchange_and_everything_comes_back() {
    let f = Folder::new();
    let p = prepared(&f);
    let held = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(f.0.join("Viewer.exe"))
        .unwrap();
    assert_eq!(p.put_in_place().unwrap_err(), Error::File("replace"));
    drop(held);
    assert_eq!(f.state(), old());
    drop(p);
    assert!(!f.0.join(WORK).exists());
    // The next attempt works.
    prepared(&f).put_in_place().unwrap();
    assert_eq!(f.state(), new());
}

#[test]
fn only_one_process_installs() {
    let f = Folder::new();
    let p = prepared(&f);
    assert_eq!(f.place().lock().unwrap_err(), Error::Busy);
    // Another window that starts now does not disturb it.
    recover(&f.place(), Version(0, 1, 9));
    assert!(p.recheck().is_ok());
}

#[test]
fn an_interrupted_exchange_is_finished_at_the_next_start() {
    // Killed after every possible number of moves.
    for moves in 0..=5 {
        let f = Folder::new();
        let p = prepared(&f);
        let place = p.place.clone();
        let journal = p.put_in_place().unwrap();
        // The state after `moves` single moves, made by undoing the later ones.
        let (saved, fresh) = (place.work().join("old"), place.work().join("new"));
        let mut at = 5;
        for (name, before) in journal.files.iter().rev() {
            for undo in [true, *before]
                .iter()
                .take(1 + usize::from(*before))
                .enumerate()
            {
                if at <= moves {
                    break;
                }
                at -= 1;
                let target = place.target(name);
                if undo.0 == 0 {
                    fs::rename(&target, fresh.join(name)).unwrap();
                } else {
                    fs::rename(saved.join(name), &target).unwrap();
                }
            }
        }
        killed(p);
        recover(&place, Version(0, 1, 9));
        assert_eq!(f.state(), old(), "after {moves} moves");
        assert!(!place.work().exists());
    }
}

#[test]
fn a_new_version_that_runs_is_kept_by_recover() {
    let f = Folder::new();
    let p = prepared(&f);
    p.put_in_place().unwrap();
    killed(p);
    recover(&f.place(), Version(0, 1, 10));
    assert_eq!(f.state(), new());
    assert!(!f.0.join(WORK).exists());
}

#[test]
fn a_journal_cut_short_changes_nothing() {
    let f = Folder::new();
    let place = f.place();
    drop(place.lock().unwrap());
    for text in [
        "",
        "to 0.1.10\nprogram Viewer.exe\nreplace LICEN",
        "to 0.1.10\nprogram V\nadd ../x\nend\n",
    ] {
        let _ = fs::create_dir(place.work());
        fs::write(place.work().join("journal"), text).unwrap();
        assert_eq!(Journal::read(&place), None);
        recover(&place, Version(0, 1, 9));
        assert_eq!(f.state(), old());
    }
}

#[test]
fn the_start_report_needs_a_running_update() {
    let f = Folder::new();
    report_started(&f.place(), "t");
    assert!(!f.0.join(WORK).exists());
    let p = prepared(&f);
    p.put_in_place().unwrap();
    report_started(&p.place, "t");
    assert_eq!(
        fs::read_to_string(p.place.work().join("started")).unwrap(),
        "t"
    );
}

#[test]
fn a_program_that_ends_at_once_is_rolled_back() {
    let f = Folder::new();
    let p = prepared(&f);
    // "new program" is not an executable file: it cannot even be started.
    assert_eq!(p.apply().unwrap_err(), Error::NotStarted);
    assert_eq!(f.state(), old());
    assert!(!f.0.join(WORK).exists());
}

#[test]
fn a_file_in_place_of_the_work_folder_is_not_touched() {
    let f = Folder::new();
    fs::write(f.0.join(WORK), "x").unwrap();
    assert_eq!(f.place().lock().unwrap_err(), Error::File("work folder"));
    recover(&f.place(), Version(0, 1, 9));
    assert_eq!(f.read(WORK).as_deref(), Some("x"));
}
