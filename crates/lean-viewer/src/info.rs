//! "DICOM Information" (C++ `DicomInformation::text`, `dicom_information.h:34-77`).
//!
//! An instant summary of the frame in the active pane; built from the records in the index, with no
//! file reads. By the owner's decision the patient and study fields are shown as in the C++
//! program; the top strip and the corner text use the helpers here too.

use crate::app::App;

/// Window title and empty-state text.
pub const TITLE: &str = "DICOM Information";
pub const EMPTY: &str = "Open an image to see its information.";

fn text_of(v: &Option<lean_dicom::FreeText>) -> Option<String> {
    v.as_ref()
        .map(|v| v.as_str().trim().to_string())
        .filter(|v| !v.is_empty())
}

/// C++ `normalizedPatientName`: `^` becomes a space and whitespace is collapsed.
pub fn patient_name(d: &lean_dicom::Demographics) -> Option<String> {
    text_of(&d.patient_name).map(|n| normalize_name(&n))
}

fn normalize_name(n: &str) -> String {
    n.replace('^', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Today's date (UTC; no time zone dependency): `(year, month, day)`.
pub fn today() -> (i32, u32, u32) {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400) as i64;
    civil(days)
}

/// Days since 1970-01-01 → calendar date (Howard Hinnant's `civil_from_days`).
pub(crate) fn civil_date(days: i64) -> (i32, u32, u32) {
    civil(days)
}

fn civil(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((yoe + era * 400 + i64::from(m <= 2)) as i32, m, d)
}

pub(crate) fn parse_date(raw: &str) -> Option<(i32, u32, u32)> {
    let t = raw.trim();
    if t.len() != 8 || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (y, m, d) = (
        t[0..4].parse().ok()?,
        t[4..6].parse().ok()?,
        t[6..8].parse().ok()?,
    );
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some((y, m, d))
}

/// C++ `ageInYears`.
fn age(birth: (i32, u32, u32), today: (i32, u32, u32)) -> Option<i32> {
    if birth > today {
        return None;
    }
    let mut years = today.0 - birth.0;
    // Qt `QDate::addYears`: 29 February → 28 February in a non-leap year (C++ `ageYears`).
    let leap = |y: i32| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let day = if (birth.1, birth.2) == (2, 29) && !leap(today.0) {
        28
    } else {
        birth.2
    };
    if (today.1, today.2) < (birth.1, day) {
        years -= 1;
    }
    Some(years)
}

/// Sex code for display: F and M as they are, anything else —.
fn sex(raw: Option<&str>) -> &'static str {
    match raw.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
        Some("F") => "F",
        Some("M") => "M",
        _ => "—",
    }
}

/// Birth date with age: "yyyy-mm-dd (N y)".
pub fn birth_with_age(raw: Option<&str>, today: (i32, u32, u32)) -> String {
    let raw = raw.unwrap_or("").trim();
    match parse_date(raw) {
        None if raw.is_empty() => "—".into(),
        None => raw.into(),
        Some(b) => match age(b, today) {
            Some(y) => format!("{} ({y} y)", date(raw)),
            None => date(raw),
        },
    }
}

/// Birth date with age and sex: "yyyy-mm-dd (N y, F)".
pub fn birth_with_age_and_sex(
    raw: Option<&str>,
    sex_raw: Option<&str>,
    today: (i32, u32, u32),
) -> String {
    let raw = raw.unwrap_or("").trim();
    let b = parse_date(raw);
    let birth = match b {
        Some(_) => date(raw),
        None if raw.is_empty() => "—".into(),
        None => raw.into(),
    };
    let gender = sex(sex_raw);
    match b.and_then(|b| age(b, today)) {
        // Without a sex, no separator and no dash are written (not "56 y, —").
        Some(y) if gender == "—" => format!("{birth} ({y} y)"),
        Some(y) => format!("{birth} ({y} y, {gender})"),
        None if gender == "—" => birth,
        None => format!("{birth} ({gender})"),
    }
}

/// Top strip (C++ `viewer_window.cpp:2470-2472`): name, "Patient ID", "Born/Sex".
pub fn strip(d: &lean_dicom::Demographics, today: (i32, u32, u32)) -> [String; 3] {
    [
        patient_name(d).unwrap_or_else(|| "—".into()),
        format!(
            "Patient ID: {}",
            text_of(&d.patient_id).unwrap_or_else(|| "—".into())
        ),
        birth_and_sex(
            text_of(&d.birth_date).as_deref(),
            text_of(&d.sex).as_deref(),
            today,
        ),
    ]
}

/// The third pair of the strip is built only from the fields that exist; the label follows the
/// content.
fn birth_and_sex(birth: Option<&str>, sex_raw: Option<&str>, today: (i32, u32, u32)) -> String {
    let has_birth = birth.is_some_and(|b| !b.trim().is_empty());
    match (has_birth, sex(sex_raw)) {
        (false, "—") => "Born/Sex: —".into(),
        (false, gender) => format!("Sex: {gender}"),
        (true, "—") => format!("Born: {}", birth_with_age_and_sex(birth, None, today)),
        (true, _) => format!(
            "Born/Sex: {}",
            birth_with_age_and_sex(birth, sex_raw, today)
        ),
    }
}

/// DICOM TM → "HH:MM" (tab discriminator).
pub fn clock(raw: &str) -> Option<String> {
    time(tm_seconds(raw)?).map(|t| t[..5].to_string())
}

/// Study description (tab discriminator); at most 24 characters.
pub fn study_note(d: &lean_dicom::Demographics) -> Option<String> {
    let text = text_of(&d.study_description)?;
    let short: String = text.chars().take(24).collect();
    Some(if short.len() < text.len() {
        format!("{short}…")
    } else {
        short
    })
}

/// Corner text date and time (C++ `updateSliceOverlay`): "yyyy-mm-dd  HH:MM:ss"; StudyTime if the
/// slice has no time.
pub fn when(date_raw: Option<&str>, slice_time: Option<f64>, study_time: Option<&str>) -> String {
    let d = date_raw
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| match parse_date(t) {
            Some(_) => format!("{}/{}/{}", &t[6..8], &t[4..6], &t[0..4]),
            None => t.to_string(),
        })
        .unwrap_or_default();
    let t = slice_time
        .or_else(|| study_time.and_then(tm_seconds))
        .and_then(time);
    match (d.is_empty(), t) {
        (_, None) => d,
        (true, Some(t)) => t,
        (false, Some(t)) => format!("{d}  {t}"),
    }
}

/// DICOM TM (`HHMMSS.frac`; including the old `HH:MM:SS`) → seconds of the day.
fn tm_seconds(raw: &str) -> Option<f64> {
    let t: String = raw.trim().chars().filter(|c| *c != ':').collect();
    let (whole, frac) = t.split_once('.').unwrap_or((&t, ""));
    if whole.len() < 2 || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let part = |a: usize| whole.get(a..a + 2).map_or(Ok(0), str::parse::<u32>);
    let (h, m, s) = (part(0).ok()?, part(2).ok()?, part(4).ok()?);
    if h > 23 || m > 59 || s > 60 {
        return None;
    }
    let f = if frac.is_empty() {
        0.0
    } else {
        format!("0.{frac}").parse::<f64>().ok()?
    };
    Some(f64::from(h * 3600 + m * 60 + s) + f)
}

/// `yyyymmdd` → `yyyy-mm-dd`; any other form as it is.
fn date(text: &str) -> String {
    let t = text.trim();
    if t.len() == 8 && t.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &t[0..4], &t[4..6], &t[6..8])
    } else {
        t.to_string()
    }
}

/// Seconds of the day → `HH:MM:ss` (C++ `DicomTime::text`).
pub fn time(seconds: f64) -> Option<String> {
    if !seconds.is_finite() || !(0.0..86_400.0).contains(&seconds) {
        return None;
    }
    let s = seconds.floor() as u32;
    Some(format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60))
}

fn number(v: f64) -> String {
    // C++ `QString::arg(v, 0, 'g', 8)`: 8 significant digits, no trailing zeros.
    let s = format!("{v:.8}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// Rows for the frame of the active pane; `EMPTY` if there is no image.
pub fn text(app: &App) -> String {
    let Some(study) = app.study.as_ref() else {
        return EMPTY.into();
    };
    let pane = app.pane();
    let Some(shown) = pane.shown.as_ref() else {
        // A series that cannot be displayed: only the non-personal technical state.
        let rows = if pane.assigned {
            clip_rows(app, pane.series)
        } else {
            Vec::new()
        };
        if rows.is_empty() {
            return EMPTY.into();
        }
        return format!("{EMPTY}\n{SECTION}{CLIP_TITLE}\n{}", rows.join("\n"));
    };
    let (series, index) = (shown.request.series, shown.request.slice);
    // The frame's own study (not another study of the patient).
    let Some(part) = study.part_of(series) else {
        return EMPTY.into();
    };
    let (catalog, record) = (&part.catalog, part.study());
    let stack = &study.stacks()[series];
    let Some(slice) = stack.slices.get(index) else {
        return EMPTY.into();
    };
    // Rows are collected in titled sections; an empty section is not written. A section row starts
    // with `SECTION` (the window draws it as a heading); values and labels are the same as before.
    let mut sections: Vec<(&str, Vec<String>)> = [
        "Active Frame",
        "Patient",
        "Study",
        "Series",
        CLIP_TITLE,
        "Image Geometry",
        "Acquisition",
        "Technical Identifiers",
    ]
    .into_iter()
    .map(|name| (name, Vec::new()))
    .collect();
    let mut add = |section: usize, label: &str, value: Option<String>| {
        if let Some(v) = value.filter(|v| !v.trim().is_empty()) {
            sections[section].1.push(format!("{label}: {v}"));
        }
    };
    const FRAME: usize = 0;
    const PATIENT: usize = 1;
    const STUDY: usize = 2;
    const SERIES: usize = 3;
    const CLIP: usize = 4;
    const GEOMETRY: usize = 5;
    const SCAN: usize = 6;
    const IDS: usize = 7;
    // Index record: the same SOP UID and file.
    let sop = slice.expected.sop_instance_uid.as_deref();
    let found = catalog
        .index
        .studies
        .iter()
        .filter(|s| s.key == record.key)
        .flat_map(|s| s.series.iter())
        .flat_map(|s| s.candidates.iter().map(move |c| (s, c)))
        .flat_map(|(s, c)| c.instances.iter().map(move |i| (s, c, i)))
        .filter(|(_, _, i)| stack.group.is_none() || i.frame == slice.key.frame)
        .find(|(_, _, i)| match sop {
            Some(uid) => i.sop_uid.as_deref() == Some(uid),
            None => catalog
                .index
                .sources
                .get(i.source.0 as usize)
                .is_some_and(|e| e.path.as_path() == &*slice.key.path),
        });
    let instance = found.map(|f| f.2);
    let signature = found.map(|f| &f.1.signature);

    let d = &record.demographics;
    add(FRAME, "Series", Some(stack.label.clone()));
    add(
        FRAME,
        "Slice",
        Some(format!("{} / {}", index + 1, stack.slices.len())),
    );
    add(
        FRAME,
        "Instance Number",
        slice.instance_number.map(|n| n.to_string()),
    );
    add(
        FRAME,
        "Frame in file",
        Some((slice.key.frame + 1).to_string()),
    );
    add(
        FRAME,
        "Acquisition time",
        slice
            .time_s
            .or_else(|| record.time.as_deref().and_then(tm_seconds))
            .and_then(time),
    );
    add(PATIENT, "Patient", patient_name(d));
    add(PATIENT, "Patient ID", text_of(&d.patient_id));
    add(PATIENT, "Issuer of patient ID", text_of(&d.patient_issuer));
    add(
        PATIENT,
        "Birth date",
        text_of(&d.birth_date).map(|b| birth_with_age(Some(&b), today())),
    );
    add(PATIENT, "Sex", text_of(&d.sex));
    add(STUDY, "Study date", record.date.as_deref().map(date));
    add(STUDY, "Study", text_of(&d.study_description));
    add(STUDY, "Institution", text_of(&d.institution));
    add(STUDY, "Accession number", text_of(&d.accession));
    add(SERIES, "Series number", stack.number.map(|n| n.to_string()));
    add(
        SERIES,
        "Modality",
        signature
            .and_then(|s| s.modality.as_deref())
            .map(Into::into),
    );
    add(SERIES, "Body part", stack.body_part.clone());
    if !stack.notes.is_empty() {
        add(SERIES, "Notes", Some(stack.notes.join(", ")));
    }
    add(
        GEOMETRY,
        "Matrix",
        Some(format!("{} × {}", shown.columns, shown.rows)),
    );
    if !slice.spacing_assumed {
        add(
            GEOMETRY,
            "Pixel spacing (row / column)",
            Some(format!(
                "{} / {} mm",
                number(slice.spacing.1),
                number(slice.spacing.0)
            )),
        );
    }
    if let Some(p) = &slice.plane {
        let o = p.origin();
        add(
            GEOMETRY,
            "Image position (x / y / z)",
            Some(format!(
                "{} / {} / {} mm",
                number(o.0.x),
                number(o.0.y),
                number(o.0.z)
            )),
        );
    }
    if let Some(s) = signature {
        add(GEOMETRY, "Image type", Some(s.image_type.to_string()));
        add(
            GEOMETRY,
            "Photometric / bits",
            Some(format!(
                "{} · {}/{} bit",
                s.photometric, s.bits_stored, s.bits_allocated
            )),
        );
    }
    if let Some(s) = signature {
        add(
            SCAN,
            "Phase number",
            s.temporal_position.map(|v| v.to_string()),
        );
        add(SCAN, "b-value", s.diffusion_b_value.map(number));
    }
    if let Some(i) = instance {
        add(
            SCAN,
            "Trigger time",
            i.trigger_time.map(|v| format!("{} ms", number(v))),
        );
    }
    add(
        IDS,
        "Study Instance UID",
        slice.expected.study_instance_uid.as_deref().map(Into::into),
    );
    add(
        IDS,
        "Series Instance UID",
        slice
            .expected
            .series_instance_uid
            .as_deref()
            .map(Into::into),
    );
    add(IDS, "SOP Instance UID", sop.map(Into::into));
    add(
        IDS,
        "Frame of Reference UID",
        slice.frame.as_deref().map(Into::into),
    );
    // C++ `AcquisitionInfo::text`: acquisition parameters on their own rows.
    let technical = slice.acquisition.text();
    if !technical.is_empty() {
        sections[SCAN].1.push(technical);
    }
    sections[CLIP].1 = clip_rows(app, series);
    let mut rows: Vec<String> = Vec::new();
    for (name, lines) in sections {
        if !lines.is_empty() {
            rows.push(format!("{SECTION}{name}"));
            rows.extend(lines);
        }
    }
    rows.join("\n")
}

const CLIP_TITLE: &str = "Clip and Grouping";

/// For multi-frame and angiography objects, the technical state without personal information:
/// object type, frame count, encoding, the records with the same number in the same study, and the
/// fixed reason for the grouping decision.
fn clip_rows(app: &App, series: usize) -> Vec<String> {
    let Some(study) = app.study.as_ref() else {
        return Vec::new();
    };
    let Some(stack) = study.stacks().get(series) else {
        return Vec::new();
    };
    let object = &stack.object;
    if let Some(g) = &stack.group {
        // The values of the group in full; for a direction these are its components.
        let mut rows = vec![
            format!("Object type: {}", object.kind),
            format!("Frames in object: {}", object.frames),
            format!("Encoding: {}", object.coding),
        ];
        for (axis, &v) in g.axes.iter().zip(g.at.iter()) {
            let Some(value) = axis.values.get(usize::from(v)) else {
                continue;
            };
            let (one, _) = crate::dims::nouns(axis.kind);
            rows.push(format!(
                "Group, {one} {}/{}: {}",
                v + 1,
                axis.values.len(),
                crate::dims::value_long(axis.kind, value)
            ));
        }
        return rows;
    }
    if object.frames < 2 && !object.kind.contains("X-Ray") && !object.kind.starts_with("Enhanced X")
    {
        return Vec::new();
    }
    let mut rows = vec![
        format!("Object type: {}", object.kind),
        format!("Frames in file: {}", object.frames),
        format!("Encoding: {}", object.coding),
    ];
    if let (Some(n), Some(part)) = (stack.number, study.part_of(series)) {
        let same = (study.stacks().iter().enumerate())
            .filter(|(i, s)| {
                s.number == Some(n) && study.part_of(*i).is_some_and(|p| p.id == part.id)
            })
            .count();
        rows.push(format!(
            "Same series number in the same study: {same} records"
        ));
    }
    let card = study.cards(app.plan_order).of(series);
    let state = match (card.filter(|c| c.grouped()), stack.clip_refusal()) {
        (Some(c), _) if c.clip => {
            let k = c.plans.iter().position(|p| p.stack == series).unwrap_or(0);
            format!("in a group, clip {}/{}", k + 1, c.plans.len())
        }
        (_, Some(why)) => format!("not grouped, reason: {why}"),
        _ if object.frames < 2 => {
            "single-frame file; the clip player is for multi-frame files".into()
        }
        _ if !app.plan_order => "off (Settings: group the same series number on one card)".into(),
        _ => "on its own; there is no other compatible clip with the same number".into(),
    };
    rows.push(format!("Grouping: {state}"));
    rows
}

/// Acquisition information over the image. Each row is one group, the most important first; a row
/// that does not fit can be split into its items. The values are only the given slice's own fields:
/// a missing field is not written, and a zero is written. Thickness (0018,0050) is not the distance
/// between slices.
pub fn technical_rows(a: &lean_dicom::Acquisition, short: bool) -> Vec<Vec<String>> {
    use lean_dicom::Acquisition as A;
    let v = |field: usize, before: &str, after: &str| {
        a.get(field)
            .map(|v| format!("{before}{}{after}", lean_dicom::g6(v)))
    };
    let mr = [A::TR, A::TE, A::TI, A::FLIP, A::FIELD_TESLA, A::B_VALUE]
        .iter()
        .any(|&f| a.get(f).is_some());
    let rows: Vec<Vec<Option<String>>> = match (mr, short) {
        (false, true) => vec![
            vec![v(A::THICKNESS, "", " mm"), v(A::KVP, "", " kVp")],
            vec![v(A::CURRENT_MA, "", " mA"), v(A::EXPOSURE_MAS, "", " mAs")],
        ],
        (true, true) => vec![
            vec![v(A::THICKNESS, "", " mm"), v(A::B_VALUE, "b ", "")],
            vec![v(A::TR, "TR ", ""), v(A::TE, "TE ", "")],
        ],
        (_, false) => vec![
            vec![v(A::THICKNESS, "Thickness ", " mm")],
            vec![v(A::KVP, "", " kVp"), v(A::CURRENT_MA, "", " mA")],
            vec![v(A::EXPOSURE_MAS, "", " mAs"), v(A::EXPOSURE_MS, "", " ms")],
            vec![v(A::TR, "TR ", " ms"), v(A::TE, "TE ", " ms")],
            vec![v(A::TI, "TI ", " ms"), v(A::FLIP, "Flip ", "°")],
            vec![v(A::B_VALUE, "b ", " s/mm²"), v(A::FIELD_TESLA, "", " T")],
            vec![
                v(A::PITCH, "Pitch ", ""),
                v(A::CTDI_VOL, "CTDIvol ", " mGy"),
            ],
            vec![v(A::AVERAGES, "NEX ", ""), v(A::ECHO_TRAIN, "ETL ", "")],
            vec![v(A::BANDWIDTH, "BW ", " Hz/px")],
        ],
    };
    rows.into_iter()
        .map(|r| r.into_iter().flatten().collect::<Vec<_>>())
        .filter(|r: &Vec<_>| !r.is_empty())
        .collect()
}

/// `technical_rows`: at most `most` rows that fit the `fits` width (in priority order).
pub fn technical_lines(
    rows: &[Vec<String>],
    most: usize,
    mut fits: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let mut out = Vec::new();
    for row in rows {
        let whole = row.join(" · ");
        if fits(&whole) {
            out.push(whole);
        } else {
            out.extend(row.iter().filter(|t| fits(t)).cloned());
        }
    }
    out.truncate(most);
    out
}

/// Prefix of a section heading row (only `text` produces it; the window reads it).
pub const SECTION: &str = "§ ";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn technical_rows_hold_only_the_slice_own_fields() {
        use lean_dicom::Acquisition as A;
        let mut ct = A::default();
        assert!(technical_rows(&ct, false).is_empty());
        for (f, v) in [
            (A::THICKNESS, 1.25),
            (A::KVP, 120.0),
            (A::CURRENT_MA, 0.0),
            (A::PITCH, 0.984),
        ] {
            ct.set(f, v);
        }
        let all = technical_lines(&technical_rows(&ct, false), 9, |_| true);
        // A zero is written; mAs, duration and CTDIvol are absent and are not invented.
        assert_eq!(all, ["Thickness 1.25 mm", "120 kVp · 0 mA", "Pitch 0.984"]);
        let mut mr = A::default();
        for (f, v) in [
            (A::THICKNESS, 3.0),
            (A::TR, 500.0),
            (A::TE, 15.0),
            (A::B_VALUE, 0.0),
        ] {
            mr.set(f, v);
        }
        let short = technical_lines(&technical_rows(&mr, true), 2, |_| true);
        assert_eq!(short, ["3 mm · b 0", "TR 500 · TE 15"]);
        // Narrow space: the row is split into its items, and the priority order stays.
        let narrow = technical_lines(&technical_rows(&mr, false), 3, |t| t.chars().count() <= 12);
        assert_eq!(narrow, ["TR 500 ms", "TE 15 ms", "b 0 s/mm²"]);
    }

    #[test]
    fn date_time_and_numbers_follow_the_cpp_text() {
        assert_eq!(date("20240131"), "2024-01-31");
        assert_eq!(date("2024-01-31"), "2024-01-31");
        assert_eq!(time(3723.9).as_deref(), Some("01:02:03"));
        assert_eq!(time(-1.0), None);
        assert_eq!(number(0.5), "0.5");
        assert_eq!(number(-120.0), "-120");
        assert_eq!(number(1.0 / 3.0), "0.33333333");
    }

    #[test]
    fn patient_strip_and_overlay_follow_the_cpp_text() {
        // Age is relative to today (C++ `QDate::currentDate`), not to the study date.
        assert_eq!(age((1980, 7, 7), (2026, 7, 6)), Some(45));
        assert_eq!(age((1980, 7, 7), (2026, 7, 7)), Some(46));
        assert_eq!(age((2000, 2, 29), (2026, 2, 28)), Some(26));
        assert_eq!(age((2000, 2, 29), (2028, 2, 28)), Some(27));
        assert_eq!(age((2030, 1, 1), (2026, 1, 1)), None);
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_454), (2026, 1, 1));
        let today = (2026, 12, 20);
        assert_eq!(
            birth_with_age_and_sex(Some("19800615"), Some("F"), today),
            "1980-06-15 (46 y, F)"
        );
        assert_eq!(
            birth_with_age_and_sex(Some("19801221"), Some("M"), today),
            "1980-12-21 (45 y, M)"
        );
        assert_eq!(birth_with_age_and_sex(None, Some("O"), today), "—");
        assert_eq!(
            birth_with_age_and_sex(Some("1980"), Some("F"), today),
            "1980 (F)"
        );
        assert_eq!(birth_with_age(Some("19800615"), today), "1980-06-15 (46 y)");
        assert_eq!(normalize_name("ORNEK^ FANTOM^^"), "ORNEK FANTOM");
        // All combinations of missing fields; the separator and the dash only when needed.
        let both = |b, s| birth_and_sex(b, s, today);
        assert_eq!(
            both(Some("19700101"), Some("F")),
            "Born/Sex: 1970-01-01 (56 y, F)"
        );
        assert_eq!(both(Some("19700101"), None), "Born: 1970-01-01 (56 y)");
        assert_eq!(both(Some("19700101"), Some("O")), "Born: 1970-01-01 (56 y)");
        assert_eq!(both(Some("1970"), Some("M")), "Born/Sex: 1970 (M)");
        assert_eq!(both(Some("1970"), None), "Born: 1970");
        assert_eq!(
            both(Some("20300101"), Some("F")),
            "Born/Sex: 2030-01-01 (F)"
        );
        assert_eq!(both(Some("20300101"), None), "Born: 2030-01-01");
        assert_eq!(both(None, Some("F")), "Sex: F");
        assert_eq!(both(Some("  "), Some("M")), "Sex: M");
        assert_eq!(both(None, None), "Born/Sex: —");
        assert_eq!(clock("101530.25").as_deref(), Some("10:15"));
        assert_eq!(clock("xx"), None);
        assert_eq!(
            strip(&lean_dicom::Demographics::default(), today),
            ["—", "Patient ID: —", "Born/Sex: —"].map(String::from)
        );
        assert_eq!(
            when(Some("20261220"), Some(3723.0), None),
            "20/12/2026  01:02:03"
        );
        assert_eq!(
            when(Some("20261220"), None, Some("101500.25")),
            "20/12/2026  10:15:00"
        );
        assert_eq!(when(None, None, Some("10:15:00")), "10:15:00");
        assert_eq!(when(None, None, None), "");
    }
}
