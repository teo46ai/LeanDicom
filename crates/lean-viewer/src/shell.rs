//! The folder picker provider. Safe code; the Win32 calls are in `lean_platform_windows::shell`.
//! Tests and the smoke run use the fake provider: no real system dialog opens.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// Result of the picker. Messages contain no path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Chosen(String),
    Cancelled,
    Failed(String),
}

/// The fake provider: the test supplies the picker's answer (the sender is kept for a late answer).
#[derive(Default)]
pub struct Fake {
    pub pending: Option<Sender<Pick>>,
    pub picks: usize,
    /// The copied texts, and whether the clipboard is busy.
    pub copied: Vec<String>,
    pub busy: bool,
}

#[derive(Clone)]
pub enum Backend {
    System,
    Fake(Arc<Mutex<Fake>>),
}

impl Backend {
    /// Starts the picker; the UI does not wait, and the result arrives on a channel. `owner`:
    /// handle of the main window.
    pub fn begin_pick(&self, owner: Option<isize>) -> Receiver<Pick> {
        let (tx, rx) = channel();
        match self {
            Self::System => system::pick(owner, tx),
            Self::Fake(f) => {
                let mut f = f.lock().unwrap_or_else(|e| e.into_inner());
                f.picks += 1;
                f.pending = Some(tx);
            }
        }
        rx
    }

    /// The same for one file to open.
    pub fn begin_pick_file(&self, owner: Option<isize>, title: &'static str) -> Receiver<Pick> {
        let (tx, rx) = channel();
        match self {
            Self::System => system::pick_a_file(owner, title, tx),
            Self::Fake(f) => {
                let mut f = f.lock().unwrap_or_else(|e| e.into_inner());
                f.picks += 1;
                f.pending = Some(tx);
            }
        }
        rx
    }

    /// Writes the text to the system clipboard. The returned error message carries no content.
    pub fn copy_text(&self, owner: Option<isize>, text: &str) -> Result<(), &'static str> {
        match self {
            Self::System => system::copy(owner, text),
            Self::Fake(f) => {
                let mut f = f.lock().unwrap_or_else(|e| e.into_inner());
                if f.busy {
                    return Err("Could not copy: the clipboard is busy");
                }
                f.copied.push(text.to_string());
                Ok(())
            }
        }
    }

    pub fn is_system(&self) -> bool {
        matches!(self, Self::System)
    }
}

#[cfg(windows)]
mod system {
    use super::Pick;
    use lean_platform_windows::shell::{
        ClipError, Owner, PickError, pick_file, pick_folder, write_text,
    };
    use std::sync::mpsc::Sender;

    pub fn copy(owner: Option<isize>, text: &str) -> Result<(), &'static str> {
        let owner = owner
            .and_then(Owner::validate)
            .ok_or("Could not copy: the main window was not found")?;
        write_text(owner, text).map_err(|e| match e {
            ClipError::Busy => {
                "Could not copy: the clipboard is open in another application; try \
                                again"
            }
            ClipError::OwnerGone => "Could not copy: the main window was not found",
            _ => "Could not copy",
        })
    }

    pub fn pick(owner: Option<isize>, tx: Sender<Pick>) {
        show(owner, tx, pick_folder);
    }

    pub fn pick_a_file(owner: Option<isize>, title: &'static str, tx: Sender<Pick>) {
        show(owner, tx, move |o| pick_file(o, title));
    }

    fn show(
        owner: Option<isize>,
        tx: Sender<Pick>,
        ask: impl FnOnce(Owner) -> Result<Option<std::path::PathBuf>, PickError> + Send + 'static,
    ) {
        let Some(owner) = owner.and_then(Owner::validate) else {
            let _ = tx.send(Pick::Failed(
                "The folder picker could not be opened: the main window was not found.".into(),
            ));
            return;
        };
        // The modal picker runs on its own STA worker; the UI thread keeps drawing and polls for
        // the result.
        let fail = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("klasor-secici".into())
            .spawn(move || {
                let result = match ask(owner) {
                    Ok(None) => Pick::Cancelled,
                    Ok(Some(path)) => match path.into_os_string().into_string() {
                        Ok(text) => Pick::Chosen(text),
                        Err(_) => {
                            Pick::Failed("The path of the selected folder is not Unicode.".into())
                        }
                    },
                    Err(e) => Pick::Failed(e.message()),
                };
                let _ = tx.send(result);
            });
        if spawned.is_err() {
            let _ = fail.send(Pick::Failed(
                "The folder picker could not be started.".into(),
            ));
        }
    }
}

#[cfg(not(windows))]
mod system {
    use super::Pick;
    use std::sync::mpsc::Sender;

    pub fn copy(_: Option<isize>, _: &str) -> Result<(), &'static str> {
        Err("Could not copy: this system has no clipboard")
    }

    pub fn pick_a_file(_: Option<isize>, _: &'static str, _: [&'static str; 2], tx: Sender<Pick>) {
        pick(None, tx);
    }

    pub fn pick(_: Option<isize>, tx: Sender<Pick>) {
        let _ = tx.send(Pick::Failed(
            "The folder picker is not available on this system.".into(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fake clipboard receives the full text; with a busy clipboard no success is reported, and
    /// the message carries no content.
    #[test]
    fn copying_reports_only_what_happened() {
        let fake = Arc::new(Mutex::new(Fake::default()));
        let b = Backend::Fake(fake.clone());
        assert!(b.copy_text(None, "ŞÜKRÜ 1.2.840").is_ok());
        fake.lock().unwrap().busy = true;
        let why = b.copy_text(None, "GİZLİ").unwrap_err();
        assert!(why.contains("busy") && !why.contains("GİZLİ"));
        assert_eq!(fake.lock().unwrap().copied, ["ŞÜKRÜ 1.2.840"]);
    }

    #[test]
    fn fake_backend_answers_through_the_channel() {
        let fake = Arc::new(Mutex::new(Fake::default()));
        let b = Backend::Fake(fake.clone());
        let rx = b.begin_pick(None);
        fake.lock()
            .unwrap()
            .pending
            .take()
            .unwrap()
            .send(Pick::Cancelled)
            .unwrap();
        assert_eq!(rx.recv().unwrap(), Pick::Cancelled);
    }
}
