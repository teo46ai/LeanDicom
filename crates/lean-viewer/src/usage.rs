//! What the program is offered for. The text is shown once at the first ordinary start,
//! stays on the About page of the settings and is named by the experimental windows.
//!
//! The text has a version: when it changes, it is shown once again. The answer is kept in a small
//! file of its own beside the settings, so exported settings never carry it to another person.
//! Nothing here is part of the license; `DISCLAIMER.md` holds the same two paragraphs.

use std::path::Path;

/// Raised when `TEXT` changes in meaning. Rewording that keeps the meaning does not raise it, so
/// a person who has answered is not asked again.
pub const VERSION: u32 = 1;
/// The file name is a fixed identifier from earlier versions: renaming it would ask every person
/// who has already answered once more.
pub const FILE_NAME: &str = "kullanim-uyarisi.txt";
pub const TITLE: &str = "Intended Use";

pub const TEXT: &str = "This software is intended for educational, research and software \
                        development purposes. It is not intended for clinical diagnosis, treatment \
                        planning, patient monitoring or medical decision-making. It has not been \
                        clinically validated. Visualization, reconstruction and measurement \
                        results may contain errors.";

/// The one-line form for the main window and the window title.
pub const SHORT: &str = "For education, research, and software development. Not for clinical use.";
/// What stays visible where the whole line has no room.
pub const NOT_CLINICAL: &str = "Not for clinical use.";

/// The short form for the experimental windows (hover text of their "experimental" mark).
pub const MODULE: &str = "Experimental feature · For education, research, and software \
                          development. Not for clinical diagnosis, treatment planning or medical \
                          decisions. It has not been clinically validated; images and \
                          measurements may contain errors.";

/// The version of the text this person has answered; 0 when none or when the file is not ours.
pub fn seen(dir: &Path) -> u32 {
    let path = dir.join(FILE_NAME);
    match std::fs::metadata(&path) {
        Ok(m) if m.len() <= 64 => {}
        _ => return 0,
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| t.trim().strip_prefix("surum=")?.trim().parse().ok())
        .unwrap_or(0)
}

/// Whether the text is to be shown now. Without a place to keep the answer it is shown at every
/// start: a session that writes nothing cannot remember.
pub fn due(dir: Option<&Path>) -> bool {
    dir.is_none_or(|d| seen(d) < VERSION)
}

/// Keeps the answer. A failure is not an error of the program: the text comes again next time.
pub fn record(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let tmp = dir.join(format!("{FILE_NAME}.{}.tmp", std::process::id()));
    let done = std::fs::write(&tmp, format!("surum={VERSION}\n")).is_ok()
        && std::fs::rename(&tmp, dir.join(FILE_NAME)).is_ok();
    if !done {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("lean-usage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn shown_until_answered_and_again_when_the_text_changes() {
        let d = dir("answer");
        assert!(due(Some(&d)), "nothing kept yet");
        assert!(record(&d));
        assert_eq!(seen(&d), VERSION);
        assert!(!due(Some(&d)));
        // An older answer does not cover a newer text.
        std::fs::write(d.join(FILE_NAME), format!("surum={}\n", VERSION - 1)).unwrap();
        assert!(due(Some(&d)));
        // Only the answer file is left behind.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_session_without_a_folder_and_a_file_that_is_not_ours_ask_again() {
        assert!(due(None));
        let d = dir("foreign");
        std::fs::create_dir_all(&d).unwrap();
        for text in ["", "surum=", "surum=x", "yes", &"9".repeat(200)] {
            std::fs::write(d.join(FILE_NAME), text).unwrap();
            assert_eq!(seen(&d), 0, "{text:?}");
            assert!(due(Some(&d)));
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_texts_say_what_they_must_and_claim_nothing() {
        for must in [
            "educational, research and software development",
            "has not been clinically validated",
        ] {
            assert!(TEXT.contains(must));
        }
        assert!(MODULE.contains("has not been clinically validated"));
        assert!(SHORT.ends_with(NOT_CLINICAL));
        for claim in ["approved", "certified", "cleared", "exempt", "compliant"] {
            for text in [TEXT, MODULE, SHORT] {
                assert!(!text.to_lowercase().contains(claim), "{claim}");
            }
        }
    }
}
