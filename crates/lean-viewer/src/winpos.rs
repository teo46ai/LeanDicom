//! The last size, position and maximized state of the main window (C++ `rememberGeometry`).
//!
//! It lives in a separate one-line file next to the preferences file: the preferences file is not
//! touched at start-up or at exit, and two open instances do not overwrite each other's
//! preferences. It holds five numbers only. A value that cannot be read, makes no sense, or belongs
//! to a display that is no longer connected silently falls back to the default. The key is the
//! Turkish word `pencere` and stays that way so that earlier files remain readable.

use std::path::Path;

pub const FILE_NAME: &str = "pencere.txt";

/// Outer position and inner size, in physical pixels; the values from before maximizing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
}

/// Position and size of a connected display (physical pixels).
pub type Screen = (i32, i32, u32, u32);

const MAX_SIDE: u32 = 16_384;
const MAX_AT: i32 = 100_000;

impl Place {
    fn parse(text: &str) -> Option<Self> {
        let mut f = text.trim().strip_prefix("pencere=")?.split(';');
        let mut next = || f.next().map(str::trim);
        let p = Self {
            x: next()?.parse().ok()?,
            y: next()?.parse().ok()?,
            w: next()?.parse().ok()?,
            h: next()?.parse().ok()?,
            maximized: match next()? {
                "0" => false,
                "1" => true,
                _ => return None,
            },
        };
        let sane = f.next().is_none()
            && (320..=MAX_SIDE).contains(&p.w)
            && (240..=MAX_SIDE).contains(&p.h)
            && p.x.abs() <= MAX_AT
            && p.y.abs() <= MAX_AT;
        sane.then_some(p)
    }

    fn render(&self) -> String {
        format!(
            "pencere={};{};{};{};{}\n",
            self.x,
            self.y,
            self.w,
            self.h,
            u8::from(self.maximized)
        )
    }

    /// Is enough of the window title bar visible on a display to grab it.
    pub fn reachable(&self, screens: &[Screen]) -> bool {
        screens.iter().any(|&(x, y, w, h)| {
            let across = (self.x + self.w as i32).min(x + w as i32) - self.x.max(x);
            let top = self.y;
            across >= 120 && top >= y - 16 && top <= y + h as i32 - 60
        })
    }
}

pub fn load(dir: &Path) -> Option<Place> {
    let path = dir.join(FILE_NAME);
    if std::fs::metadata(&path).ok()?.len() > 256 {
        return None;
    }
    Place::parse(&std::fs::read_to_string(path).ok()?)
}

/// Writes only if it changed; an error does not matter (the next start has the default size).
pub fn save(dir: &Path, place: Place) {
    if load(dir) != Some(place) {
        write(dir, FILE_NAME, &place.render());
    }
}

/// The layout of the Volumetry window, one short line beside the place of the main window.
const VOLUMETRY: &str = "volumetry.txt";

pub fn volumetry(dir: &Path) -> Option<crate::volumetry::views::Plan> {
    let path = dir.join(VOLUMETRY);
    let small = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 256);
    let text = small.then(|| std::fs::read_to_string(path).ok())??;
    crate::volumetry::views::Plan::read(text.trim())
}

pub fn save_volumetry(dir: &Path, plan: &crate::volumetry::views::Plan) {
    if volumetry(dir).map(|p| p.text()) != Some(plan.text()) {
        write(dir, VOLUMETRY, &plan.text());
    }
}

fn write(dir: &Path, name: &str, text: &str) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, dir.join(name)).is_ok() {
        return;
    }
    let _ = std::fs::remove_file(&tmp);
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: Place = Place {
        x: -1900,
        y: 40,
        w: 1600,
        h: 900,
        maximized: true,
    };

    #[test]
    fn a_place_round_trips_and_nonsense_is_ignored() {
        assert_eq!(Place::parse(&P.render()), Some(P));
        for bad in [
            "",
            "pencere=",
            "pencere=1;2;3;4;0",
            "pencere=0;0;1280;820;2",
            "pencere=0;0;1280;820;0;9",
            "pencere=0;0;999999;820;0",
            "pencere=x;0;1280;820;0",
            "başka=0;0;1280;820;0",
        ] {
            assert_eq!(Place::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_window_on_a_missing_screen_is_not_reachable() {
        let one = [(0, 0, 1920, 1080)];
        let two = [(0, 0, 1920, 1080), (-1920, 0, 1920, 1080)];
        assert!(!P.reachable(&one));
        assert!(P.reachable(&two));
        assert!(!Place { y: -400, ..P }.reachable(&two));
        assert!(!Place { y: 1070, ..P }.reachable(&two));
        assert!(!P.reachable(&[]));
    }

    #[test]
    fn the_layout_of_the_volumetry_window_round_trips() {
        use crate::volumetry::views::{Layout, Plan};
        let dir = std::env::temp_dir().join(format!("lean-winpos-v-{}", std::process::id()));
        assert!(volumetry(&dir).is_none());
        let plan = Plan::of(Layout::ALL[6]);
        save_volumetry(&dir, &plan);
        assert_eq!(volumetry(&dir).map(|p| p.text()), Some(plan.text()));
        std::fs::write(dir.join(VOLUMETRY), "quad aacc 1 2 3").unwrap();
        assert!(volumetry(&dir).is_none(), "nonsense gives the default");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn saving_creates_only_its_own_file() {
        let dir = std::env::temp_dir().join(format!("lean-winpos-{}", std::process::id()));
        save(&dir, P);
        assert_eq!(load(&dir), Some(P));
        save(&dir, Place { w: 1000, ..P });
        assert_eq!(load(&dir).map(|p| p.w), Some(1000));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
