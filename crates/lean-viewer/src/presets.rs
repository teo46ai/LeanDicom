//! Window presets: the fixed built-in ones and the user's saved presets.
//!
//! Panes hold a preset by identity, not by index: when a user preset is deleted or the list is
//! reordered, no pane shifts to another W/L value. A window changed by hand becomes `Manual`
//! ("Custom") and its numeric value stays in the pane itself.

use std::sync::RwLock;

use crate::ui::PRESETS;

/// The selected preset of a pane or of the MPR window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetRef {
    /// The fixed index in `ui::PRESETS`; the built-in list does not change.
    Builtin(usize),
    /// Permanent identity of a user preset.
    User(u32),
    /// A manually set window ("Custom").
    Manual,
}

impl Default for PresetRef {
    fn default() -> Self {
        Self::Builtin(0)
    }
}

/// The most user presets (the same limit as C++).
pub const MAX_USER: usize = 100;
/// The most characters in a preset name.
pub const MAX_NAME: usize = 40;
/// Limit of the level (L); the width (W) is in `[MIN_WIDTH, MAX_WIDTH]`. `WindowDrag` does not take
/// W below 1; the drawing contract requires a positive, finite width.
pub const MAX_LEVEL: f64 = 65_536.0;
pub const MIN_WIDTH: f64 = 1.0;
pub const MAX_WIDTH: f64 = 131_072.0;

#[derive(Debug, Clone, PartialEq)]
pub struct UserPreset {
    pub id: u32,
    pub name: String,
    pub level: f64,
    pub width: f64,
}

static USER: RwLock<Vec<UserPreset>> = RwLock::new(Vec::new());

/// The saved user presets (applied with Save).
pub fn user() -> Vec<UserPreset> {
    USER.read().map(|v| v.clone()).unwrap_or_default()
}

pub fn set_user(list: Vec<UserPreset>) {
    if let Ok(mut v) = USER.write() {
        *v = list;
    }
}

/// Window of the preset: `None` no preset (deleted or manual), `Some(None)` DICOM / automatic.
pub fn window(r: PresetRef) -> Option<Option<(f64, f64)>> {
    match r {
        PresetRef::Builtin(i) => PRESETS.get(i).map(|p| p.window),
        PresetRef::User(id) => USER
            .read()
            .ok()?
            .iter()
            .find(|p| p.id == id)
            .map(|p| Some((p.level, p.width))),
        PresetRef::Manual => None,
    }
}

/// The name shown in the drop-down list; a preset that is not found shows as "Custom".
pub fn name(r: PresetRef) -> String {
    match r {
        PresetRef::Builtin(i) => PRESETS.get(i).map_or("Custom", |p| p.name).to_string(),
        PresetRef::User(id) => USER
            .read()
            .ok()
            .and_then(|v| v.iter().find(|p| p.id == id).map(|p| p.name.clone()))
            .unwrap_or_else(|| "Custom".into()),
        PresetRef::Manual => "Custom".into(),
    }
}

/// Drop-down list: the built-in ones in a fixed order, then the user presets.
pub fn entries() -> Vec<(PresetRef, String)> {
    let mut out: Vec<_> = PRESETS
        .iter()
        .enumerate()
        .map(|(i, p)| (PresetRef::Builtin(i), p.name.to_string()))
        .collect();
    out.extend(user().into_iter().map(|p| (PresetRef::User(p.id), p.name)));
    out
}

/// Number text: a decimal comma (as used in Turkish) or a point; thousands separators, exponents
/// and inner spaces are not accepted.
pub fn parse_number(text: &str) -> Result<f64, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("The value is empty".into());
    }
    let separators = t.chars().filter(|c| *c == ',' || *c == '.').count();
    let valid = t.chars().enumerate().all(|(i, c)| {
        c.is_ascii_digit() || c == ',' || c == '.' || (i == 0 && (c == '-' || c == '+'))
    });
    if !valid || separators > 1 || !t.chars().any(|c| c.is_ascii_digit()) {
        return Err(format!("“{t}” is not a number (for example 40 or -600.5)"));
    }
    t.replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("“{t}” is not a number"))
}

/// A manually entered window: `(level, width)`; the same limits as a preset.
pub fn parse_window(level: &str, width: &str) -> Result<(f64, f64), String> {
    let w = parse_number(width).map_err(|e| format!("Width (W): {e}"))?;
    if !(MIN_WIDTH..=MAX_WIDTH).contains(&w) {
        return Err(format!(
            "Width (W) must be between {MIN_WIDTH} and {MAX_WIDTH}"
        ));
    }
    let l = parse_number(level).map_err(|e| format!("Level (L): {e}"))?;
    if l.abs() > MAX_LEVEL {
        return Err(format!("Level (L) must be within ±{MAX_LEVEL}"));
    }
    Ok((l, w))
}

/// Visible and safe text for a name: no control characters and no `;` separator.
pub fn clean_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("The name cannot be empty".into());
    }
    if n.chars().count() > MAX_NAME {
        return Err(format!("The name can have at most {MAX_NAME} characters"));
    }
    if n.chars().any(|c| c.is_control() || c == ';') {
        return Err("The name cannot contain control characters or ';'".into());
    }
    Ok(n.to_string())
}

/// A comparison key that is aware of Turkish letters: "İ"→"i", "I"→"ı", then ı/i and the other
/// Turkish letters are mapped to their unaccented forms ("ışık", "IŞIK" and "isik" are the same).
/// User content and DICOM text may be Turkish, so search and name comparison keep this rule.
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(|c| match c {
            'I' => vec!['ı'],
            'İ' => vec!['i'],
            c => c.to_lowercase().collect(),
        })
        .map(|c| match c {
            'ı' => 'i',
            'ş' => 's',
            'ğ' => 'g',
            'ü' => 'u',
            'ö' => 'o',
            'ç' => 'c',
            c => c,
        })
        .filter(|c| *c != '\u{307}')
        .collect()
}

/// Validates a new or edited preset. `except`: identity of the preset being edited.
pub fn validate(
    list: &[UserPreset],
    except: Option<u32>,
    name: &str,
    level: &str,
    width: &str,
) -> Result<(String, f64, f64), String> {
    let name = clean_name(name)?;
    let key = fold(&name);
    let builtin = PRESETS.iter().any(|p| fold(p.name) == key);
    let taken = list
        .iter()
        .any(|p| Some(p.id) != except && fold(&p.name) == key);
    if builtin || taken || key == fold("Custom") {
        return Err(format!("The name “{name}” is already in use"));
    }
    let level = parse_number(level).map_err(|e| format!("Level (L): {e}"))?;
    let width = parse_number(width).map_err(|e| format!("Width (W): {e}"))?;
    if level.abs() > MAX_LEVEL {
        return Err(format!(
            "Level (L) must be between -{MAX_LEVEL:.0} and {MAX_LEVEL:.0}"
        ));
    }
    if !(MIN_WIDTH..=MAX_WIDTH).contains(&width) {
        return Err(format!(
            "Width (W) must be between {MIN_WIDTH:.0} and {MAX_WIDTH:.0}"
        ));
    }
    if except.is_none() && list.len() >= MAX_USER {
        return Err(format!("At most {MAX_USER} custom presets can be saved"));
    }
    Ok((name, level, width))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_window_is_checked() {
        assert_eq!(parse_window("-600,5", "1500"), Ok((-600.5, 1500.0)));
        assert!(parse_window("40", "0").unwrap_err().contains("Width"));
        assert!(parse_window("40", "").is_err());
        assert!(parse_window("99999", "10").unwrap_err().contains("Level"));
        assert!(parse_window("4x", "10").is_err());
    }

    #[test]
    fn turkish_numbers_accept_comma_or_point_and_reject_the_rest() {
        assert_eq!(parse_number("40"), Ok(40.0));
        assert_eq!(parse_number("-600,5"), Ok(-600.5));
        assert_eq!(parse_number(" 1500.25 "), Ok(1500.25));
        assert_eq!(parse_number("+7"), Ok(7.0));
        for bad in [
            "", "1.500,0", "1e3", "abc", "4 0", "--1", ",", "inf", "NaN", "1-",
        ] {
            assert!(parse_number(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn validation_reports_empty_duplicate_and_extreme_values() {
        let list = vec![UserPreset {
            id: 1,
            name: "Benim".into(),
            level: 10.0,
            width: 20.0,
        }];
        assert!(
            validate(&list, None, "  ", "1", "2")
                .unwrap_err()
                .contains("empty")
        );
        assert!(
            validate(&list, None, "BENİM", "1", "2")
                .unwrap_err()
                .contains("in use")
        );
        assert!(
            validate(&list, None, "bone", "1", "2")
                .unwrap_err()
                .contains("in use")
        );
        assert!(validate(&list, None, "Custom", "1", "2").is_err());
        // An edited preset can keep its own name.
        assert!(validate(&list, Some(1), "Benim", "1", "2").is_ok());
        assert!(
            validate(&list, None, "New", "70000", "2")
                .unwrap_err()
                .contains("Level")
        );
        assert!(
            validate(&list, None, "New", "0", "0")
                .unwrap_err()
                .contains("Width")
        );
        assert!(validate(&list, None, "New", "0", "-5").is_err());
        assert!(validate(&list, None, "New", "0", "200000").is_err());
        assert!(validate(&list, None, "a;b", "0", "1").is_err());
        assert!(validate(&list, None, &"x".repeat(41), "0", "1").is_err());
        assert_eq!(
            validate(&list, None, " New ", "-600,5", "1500"),
            Ok(("New".into(), -600.5, 1500.0))
        );
        let full: Vec<_> = (0..MAX_USER as u32)
            .map(|id| UserPreset {
                id,
                name: format!("s{id}"),
                level: 0.0,
                width: 1.0,
            })
            .collect();
        assert!(validate(&full, None, "New", "0", "1").is_err());
    }

    #[test]
    fn turkish_search_matches_dotted_and_dotless_i() {
        assert_eq!(fold("IŞIK"), fold("ışık"));
        assert_eq!(fold("İnme"), fold("inme"));
        assert_eq!(fold("Kısayollar"), "kisayollar");
        assert!(fold("Görünüm ve ekran").contains(&fold("GORUNUM")));
        assert!(fold("Pencere şablonları").contains(&fold("SABLON")));
    }
}
