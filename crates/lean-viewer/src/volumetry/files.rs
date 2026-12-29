//! Files of the Volumetry window: the project, exports and imports with their dialogs. Reading,
//! computing and writing happen on a thread of their own. An export never replaces a file; only the
//! project replaces its own earlier version, and only when nobody else has changed it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, SystemTime};

use egui::{RichText, Ui};
use lean_index::{SourceId, StudyIndex};
use lean_series_volume::SeriesRef;
use lean_volumetry::dicomseg as seg;
use lean_volumetry::doc::{Document, Mark, Origin, Segment};
use lean_volumetry::export::{self, Row, Solid};
use lean_volumetry::grid::Grid;
use lean_volumetry::mask::Mask;
use lean_volumetry::place::{Fit, Planes};
use lean_volumetry::project::{self, Fault, Foreign, Key};
use lean_volumetry::surface::Surface;
use lean_volumetry::{measure, nifti};

use super::compare::{self, Exam, Follow, Visit};
use super::ops::Source;
use super::panel::Act;
use crate::export::{check_target, file_name, neutral_name, publish_file, replace_file};
use crate::shell::{Backend, Pick};
use crate::theme::{self, M, P};

/// Largest file that is read, and largest content after unpacking.
const MOST_FILE: u64 = 1 << 30;
const MOST_CONTENT: usize = 2 << 30;
const MOST_TRIANGLES: usize = 3_000_000;

/// What identifies the open series, for the files made from it.
pub struct Passport {
    pub key: Key,
    pub source: seg::Source,
    pub exam: Exam,
    pub patient: lean_index::StudyPatient,
    /// Folders of the images; nothing is written into them.
    roots: Vec<PathBuf>,
}

impl Passport {
    pub fn new(index: &StudyIndex, r: &SeriesRef, g: &Grid) -> Option<Self> {
        let plan = lean_series_volume::assess(index, r).ok()?;
        let study = index.studies.iter().find(|s| s.key == r.study)?;
        let series = study.series.iter().find(|s| s.key == r.series)?;
        let stack = series.candidates.get(r.candidate)?;
        let mut key = Key::new(g);
        let uid = |k: &lean_index::UidKey| k.uid().unwrap_or("").to_owned();
        let text = |t: &Option<lean_dicom::FreeText>| {
            t.as_ref()
                .map_or(String::new(), |t| t.as_str().trim().to_owned())
        };
        key.study = uid(&study.key);
        key.series = uid(&series.key);
        key.frame_of_reference = (stack.signature.frame_of_reference.as_deref())
            .unwrap_or("")
            .to_owned();
        let mut images = Vec::with_capacity(plan.order.len());
        for i in &plan.order {
            let x = stack.instances.get(*i)?;
            let many = x.frames > 1 || stack.group.is_some();
            let name = x.sop_uid.as_deref().unwrap_or("").to_owned();
            images.push((name, many.then_some(x.frame + 1)));
        }
        if images.len() != g.n()[2] {
            return None;
        }
        key.images = images
            .iter()
            .map(|(name, frame)| (name.clone(), frame.unwrap_or(0)))
            .collect();
        let folder = |s: SourceId| Some(index.source(s)?.path.parent()?.to_path_buf());
        let mut roots: Vec<PathBuf> = (stack.instances.iter())
            .filter_map(|i| folder(i.source))
            .collect();
        roots.sort();
        roots.dedup();
        let d = &study.demographics;
        let source = seg::Source {
            class: (stack.signature.sop_class.as_deref())
                .unwrap_or("")
                .to_owned(),
            study: key.study.clone(),
            series: key.series.clone(),
            frame_of_reference: key.frame_of_reference.clone(),
            patient_name: text(&d.patient_name),
            patient_id: text(&d.patient_id),
            patient_birth: text(&d.birth_date),
            patient_sex: text(&d.sex),
            study_date: text(&study.date),
            study_time: text(&study.time),
            study_description: text(&d.study_description),
            accession: text(&d.accession),
            images,
            thickness_mm: None,
        };
        let first = stack.instances.first()?.acquisition.0;
        let number = |i: usize| Some(f64::from(first[i])).filter(|v| v.is_finite());
        use lean_dicom::Acquisition as A;
        let exam = Exam {
            date: source.study_date.clone(),
            modality: (stack
                .signature
                .modality
                .as_deref()
                .or(series.modality.as_deref()))
            .unwrap_or("")
            .to_owned(),
            voxel: g.spacing(),
            thickness: number(A::THICKNESS),
            kvp: number(A::KVP),
        };
        Some(Self {
            key,
            source,
            exam,
            patient: study.patient,
            roots,
        })
    }

    /// Why no DICOM Segmentation can point at these images.
    fn refusal(&self) -> Option<&'static str> {
        let s = &self.source;
        let named = !s.class.is_empty() && !s.study.is_empty() && !s.series.is_empty();
        if !named || s.images.iter().any(|i| i.0.is_empty()) {
            Some("The images have no complete DICOM identifiers to point at.")
        } else if s.frame_of_reference.is_empty() {
            Some("The images have no frame of reference.")
        } else {
            None
        }
    }
}

// --- writing ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Project,
    Seg,
    Nifti,
    Stl,
    Obj,
    Ply,
    Csv,
    Json,
    /// The volumes of a structure at several examinations.
    Course,
}

impl Kind {
    pub const EXPORTS: [Self; 7] = [
        Self::Seg,
        Self::Nifti,
        Self::Stl,
        Self::Obj,
        Self::Ply,
        Self::Csv,
        Self::Json,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Project => "LeanDicom Project (.ldseg)",
            Self::Seg => "DICOM Segmentation (.dcm)",
            Self::Nifti => "NIfTI label map (.nii.gz)",
            Self::Stl => "STL surfaces (.stl)",
            Self::Obj => "OBJ surfaces (.obj)",
            Self::Ply => "PLY surfaces (.ply)",
            Self::Csv => "Measurements, table (.csv)",
            Self::Json => "Measurements, JSON (.json)",
            Self::Course => "Volumes over time (.csv)",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Project => "ldseg",
            Self::Seg => "dcm",
            Self::Nifti => "nii.gz",
            Self::Stl => "stl",
            Self::Obj => "obj",
            Self::Ply => "ply",
            Self::Csv | Self::Course => "csv",
            Self::Json => "json",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::Project => {
                "Everything needed to go on later: segments, contours, colors and what was \
                 accepted. It opens again only with the same images, which it knows by their DICOM \
                 identifiers. Name and number of the patient are not in it, the date of the \
                 examination is; the undo steps are not kept."
            }
            Self::Seg => {
                "Binary segments on the slices of this series, for archives and other DICOM \
                 programs. Segments may overlap."
            }
            Self::Nifti => {
                "One number for each segment. Where segments overlap, the later one counts. The \
                 file does not say which examination it belongs to."
            }
            Self::Stl => {
                "Smoothed surfaces in millimeters (patient coordinates, LPS), one file for each \
                 segment. Their volume differs slightly from that of the voxels."
            }
            Self::Obj | Self::Ply => {
                "Smoothed surfaces in millimeters (patient coordinates, LPS), all segments in one \
                 file. Their volume differs slightly from that of the voxels."
            }
            Self::Course => {
                "The volumes of one structure at the examinations you matched, with their dates, \
                 changes and what may have influenced them."
            }
            Self::Csv | Self::Json => {
                "Volumes, surface areas, diameters and values of the voxels, with units. Names of \
                 segments are written as they are."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    All,
    Shown,
    Active,
}

pub struct Form {
    pub kind: Kind,
    pub what: What,
    pub folder: Option<String>,
    pub name: String,
    /// Name, number, birth date and study texts go into the DICOM file.
    pub patient: bool,
    pub error: String,
    /// A table that is ready to be written.
    text: Option<String>,
    /// The window closes when the file is written.
    leaving: bool,
}

/// A file as it was when this program wrote or read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Home {
    path: PathBuf,
    size: u64,
    changed: Option<SystemTime>,
}

impl Home {
    fn of(path: &Path) -> Option<Self> {
        let m = std::fs::metadata(path).ok()?;
        Some(Self {
            path: path.to_path_buf(),
            size: m.len(),
            changed: m.modified().ok(),
        })
    }
}

/// Everything a thread needs to make a file.
struct Work {
    kind: Kind,
    doc: Document,
    /// The chosen segments of the document.
    parts: Vec<Segment>,
    source: Arc<Source>,
    passport: Arc<Passport>,
    patient: bool,
    unit: &'static str,
    text: Option<String>,
}

/// Date and time of day as DICOM writes them (UTC).
fn moment() -> (String, String) {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (y, m, d) = crate::info::civil_date((secs / 86_400) as i64);
    let s = secs % 86_400;
    (
        format!("{y:04}{m:02}{d:02}"),
        format!("{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60),
    )
}

/// The standard library seeds its hashers from the random numbers of the system.
fn random() -> u128 {
    use std::hash::{BuildHasher, RandomState};
    let one = || u128::from(RandomState::new().hash_one(SystemTime::now()));
    one() << 64 | one()
}

const STOPPED: &str = "Cancelled.";

/// The contents of the files, each with what is added to the name.
fn make(w: &Work, tick: Tick<'_>) -> Result<Vec<(String, Vec<u8>)>, String> {
    let g = &w.source.grid;
    let one = |b: Vec<u8>| Ok(vec![(String::new(), b)]);
    let said = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::Interrupted => STOPPED.to_owned(),
        _ => format!("The file could not be made: {e}."),
    };
    let stopped = || !tick(0.0);
    match w.kind {
        Kind::Project => {
            let mut notes = BTreeMap::new();
            notes.insert("program".into(), "LeanDicom".into());
            notes.insert("version".into(), env!("CARGO_PKG_VERSION").into());
            w.passport.exam.note(&mut notes);
            one(project::write(&w.passport.key, &w.doc, &notes))
        }
        Kind::Seg => {
            let mut source = w.passport.source.clone();
            if !w.patient {
                for t in [
                    &mut source.patient_name,
                    &mut source.patient_id,
                    &mut source.patient_birth,
                    &mut source.patient_sex,
                    &mut source.study_description,
                    &mut source.accession,
                ] {
                    t.clear();
                }
            }
            let (date, time) = moment();
            let stamp = seg::Stamp {
                date,
                time,
                uids: std::array::from_fn(|_| seg::uid(random())),
                version: env!("CARGO_PKG_VERSION").into(),
            };
            let parts: Vec<seg::Part<'_>> = (w.parts.iter())
                .map(|s| seg::Part {
                    name: &s.name,
                    color: s.color,
                    mask: &s.mask,
                    by_hand: s.marks.values().all(|m| m.origin == Origin::Manual),
                })
                .collect();
            let mut out = Vec::new();
            seg::write(&mut out, &parts, g, &source, &stamp, tick).map_err(said)?;
            one(out)
        }
        Kind::Nifti => {
            let masks: Vec<&Mask> = w.parts.iter().map(|s| &s.mask).collect();
            let mut out = Vec::new();
            nifti::write(&mut out, &masks, g, true, tick).map_err(said)?;
            one(out)
        }
        Kind::Stl | Kind::Obj | Kind::Ply => {
            let mut solids = Vec::new();
            for (i, s) in w.parts.iter().enumerate() {
                let surface = Surface::build(&s.mask, g, MOST_TRIANGLES, &stopped)
                    .map_err(|_| STOPPED.to_owned())?;
                let mm3 = lean_volumetry::measure::volume_mm3(&s.mask, g);
                let small = g.spacing().into_iter().fold(f64::INFINITY, f64::min);
                let (at, faces) = surface.fitted(mm3, small);
                solids.push(Solid {
                    name: &s.name,
                    color: s.color,
                    at,
                    faces,
                });
                if !tick((i + 1) as f32 / (w.parts.len() + 1) as f32) {
                    return Err(STOPPED.into());
                }
            }
            let mut out = Vec::new();
            match w.kind {
                Kind::Obj => export::obj(&mut out, &solids, g.origin()).map_err(said)?,
                Kind::Ply => export::ply(&mut out, &solids, g.origin()).map_err(said)?,
                _ => {
                    let many = solids.len() > 1;
                    let mut files = Vec::new();
                    for (i, s) in solids.iter().enumerate() {
                        let mut out = Vec::new();
                        export::stl(&mut out, s, g.origin()).map_err(said)?;
                        let more = if many {
                            format!("_{}_{}", i + 1, plain(s.name))
                        } else {
                            String::new()
                        };
                        files.push((more, out));
                    }
                    return Ok(files);
                }
            }
            one(out)
        }
        Kind::Course => {
            let text = w.text.as_deref().ok_or("There is nothing to write.")?;
            one(format!("\u{feff}{text}").into_bytes())
        }
        Kind::Csv | Kind::Json => {
            let mut known = Vec::new();
            for (i, s) in w.parts.iter().enumerate() {
                let stop = |_| STOPPED.to_owned();
                known.push((
                    measure::shape(&s.mask, g, &stopped).map_err(stop)?,
                    measure::values(&s.mask, w.source.image(), &stopped).map_err(stop)?,
                ));
                if !tick((i + 1) as f32 / w.parts.len() as f32) {
                    return Err(STOPPED.into());
                }
            }
            let rows: Vec<Row<'_>> = (w.parts.iter().zip(&known).enumerate())
                .map(|(i, (s, (shape, values)))| Row {
                    name: &s.name,
                    group: &s.group,
                    label: i as u32 + 1,
                    shape: shape.as_ref().ok_or("The segment is empty."),
                    values: values.as_ref(),
                })
                .collect();
            if w.kind == Kind::Csv {
                // The mark tells spreadsheets that the text is UTF-8.
                return one(format!("\u{feff}{}", export::csv(&rows, w.unit)).into_bytes());
            }
            let (date, time) = moment();
            let notes = [
                (
                    "program",
                    format!("LeanDicom {}", env!("CARGO_PKG_VERSION")),
                ),
                ("written_utc", format!("{date} {time}")),
                (
                    "volume_method",
                    "voxels times voxel volume; every slice counts with its full thickness".into(),
                ),
                ("use", "research and education; not for clinical use".into()),
            ];
            one(export::json(&rows, w.unit, &notes).into_bytes())
        }
    }
}

/// A segment's name as a part of a file name.
fn plain(name: &str) -> String {
    let t: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .take(40)
        .collect();
    t.trim_matches('-').to_owned()
}

/// Publishes all files or none.
fn publish(
    dir: &Path,
    name: &str,
    ext: &str,
    files: &[(String, Vec<u8>)],
) -> Result<String, String> {
    let mut done: Vec<PathBuf> = Vec::new();
    let mut first = String::new();
    for (more, bytes) in files {
        let stem = &name[..name.len() - ext.len() - 1];
        let full = format!("{stem}{more}.{ext}");
        match publish_file(dir, &full, bytes) {
            Ok(p) => done.push(p),
            Err(e) => {
                for p in &done {
                    let _ = std::fs::remove_file(p);
                }
                return Err(e);
            }
        }
        if first.is_empty() {
            first = full;
        }
    }
    Ok(match files.len() {
        1 => first,
        n => format!("{first} and {} more", n - 1),
    })
}

// --- reading ---

struct One {
    name: String,
    color: Option<[u8; 3]>,
    planes: Planes,
    mask: Option<Mask>,
}

/// A file that was read and waits for the user's word.
pub struct Incoming {
    pub file: String,
    pub format: &'static str,
    /// Of a project: the whole document.
    doc: Option<Document>,
    found: Vec<One>,
    pub notes: Vec<String>,
    /// The voxels do not lie on those of this series: how far off, millimeters.
    pub off: Option<f64>,
    home: Option<Home>,
}

impl Incoming {
    pub fn names(&self) -> Vec<(&str, u64)> {
        match &self.doc {
            Some(d) => (d.segments.iter())
                .map(|s| (s.name.as_str(), s.mask.count()))
                .collect(),
            None => (self.found.iter())
                .map(|s| {
                    let n = s.mask.as_ref().map_or(0, |m| m.count());
                    (s.name.as_str(), n)
                })
                .collect(),
        }
    }
}

fn foreign(f: Foreign) -> String {
    match f {
        Foreign::Study => "The project belongs to another examination.".into(),
        Foreign::Series => "The project belongs to another series of this examination.".into(),
        Foreign::Size => "The project was made on a volume of another size.".into(),
        Foreign::Images(n) => {
            format!("{n} slices of the project are other images than those that are open.")
        }
        Foreign::Place => "The images lie elsewhere now than when the project was made.".into(),
    }
}

/// Reads and checks. An error is a sentence for the user.
fn take(bytes: &[u8], p: &Passport, g: &Grid) -> Result<Incoming, String> {
    let mut in_ = Incoming {
        file: String::new(),
        format: "LeanDicom project",
        doc: None,
        found: Vec::new(),
        notes: Vec::new(),
        off: None,
        home: None,
    };
    if bytes.starts_with(b"LDSEG") {
        let x = project::read(bytes, MOST_CONTENT).map_err(|e| match e {
            Fault::NotAProject => "This is not a LeanDicom project.",
            Fault::Newer => "The project was made by a newer version of LeanDicom.",
            Fault::Damaged => "The project file is damaged. Nothing was read from it.",
        })?;
        x.key.check(&p.key).map_err(foreign)?;
        if x.document.n != g.n() {
            return Err(foreign(Foreign::Size));
        }
        in_.doc = Some(x.document);
        return Ok(in_);
    }
    if bytes.get(128..132) == Some(b"DICM") {
        in_.format = "DICOM Segmentation";
        let x = seg::read(bytes, MOST_CONTENT)?;
        let mine = &p.key.frame_of_reference;
        if x.frame_of_reference.is_empty() || mine.is_empty() {
            in_.notes.push(
                "There is no frame of reference to compare. Check that the segments lie where \
                 they should."
                    .into(),
            );
        } else if x.frame_of_reference != *mine {
            return Err(
                "The segmentation belongs to images with another frame of reference. Its places \
                 mean nothing in this series."
                    .into(),
            );
        }
        if x.study != p.key.study {
            in_.notes
                .push("The segmentation names another examination.".into());
        } else if !x.series.is_empty() && !x.series.contains(&p.key.series) {
            in_.notes
                .push("The segmentation was made on another series of this examination.".into());
        }
        if x.fractional {
            in_.notes
                .push("The file holds shares of voxels; one half and more counts as set.".into());
        }
        in_.found = (x.segments.into_iter())
            .map(|s| One {
                name: s.name,
                color: s.color,
                planes: s.planes,
                mask: None,
            })
            .collect();
    } else {
        in_.format = "NIfTI";
        let x = nifti::read(bytes, MOST_CONTENT)?;
        if !x.placed {
            return Err("The file does not say where its voxels lie in the patient.".into());
        }
        in_.notes.push(
            "A NIfTI file does not say whose images it belongs to. Check that the segments lie \
             where they should."
                .into(),
        );
        in_.found = (x.labels.into_iter())
            .map(|(n, planes)| One {
                name: format!("Label {n}"),
                color: None,
                planes,
                mask: None,
            })
            .collect();
    }
    if in_.found.is_empty() {
        return Err("The file holds no segment.".into());
    }
    let mut lost = 0;
    for f in &mut in_.found {
        match f.planes.fit(g) {
            Fit::Exact { outside } => {
                lost += outside;
                f.mask = f.planes.exact(g);
            }
            Fit::Different { off_mm } => {
                in_.off = Some(in_.off.unwrap_or(0.0).max(off_mm));
            }
        }
    }
    if lost > 0 {
        in_.notes.push(format!(
            "{lost} voxels lie outside this series and are left out."
        ));
    }
    Ok(in_)
}

/// A project of another examination, for its volumes only.
fn visit(bytes: &[u8], name: &str, p: &Passport) -> Result<Visit, String> {
    let x = project::read(bytes, MOST_CONTENT)
        .map_err(|_| "Only an undamaged LeanDicom project can be added here.")?;
    if x.key.series == p.key.series {
        return Err("This is a project of the series that is open.".into());
    }
    let g = compare::grid_of(&x.key).ok_or("The project does not say where its slices lie.")?;
    let exam = Exam::read(&x.notes, &g);
    let doubtful = x.key.study != p.key.study;
    let who = (x.key.series, name.to_owned(), exam);
    Ok(Visit::of(&x.document, &g, None, who, doubtful))
}

/// The nearest voxel decides. Only after the user agreed.
fn resample(mut x: Incoming, g: &Grid, tick: Tick<'_>) -> Result<Incoming, String> {
    let all = x.found.len() as f32;
    for (i, f) in x.found.iter_mut().enumerate() {
        if f.mask.is_none() {
            f.mask =
                (f.planes.sampled(g, &|| !tick(i as f32 / all))).map_err(|_| STOPPED.to_owned())?;
        }
        if f.mask.is_none() {
            return Err(
                "The slices of the file have no even distance: they cannot be fitted to \
                        this series."
                    .into(),
            );
        }
    }
    x.off = None;
    x.notes.push(
        "Fitted to this series by the nearest voxel: volumes differ from those of the file.".into(),
    );
    Ok(x)
}

// --- the threads ---

enum Outcome {
    /// Name of the file; of a project also its place and the state it holds.
    Written(String, Option<(Home, u64, Document)>),
    Read(Box<Incoming>),
    Visit(Box<Visit>),
}

struct Job {
    what: &'static str,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicU32>,
    result: Receiver<Result<Outcome, String>>,
    leaving: bool,
}

type Tick<'a> = &'a (dyn Fn(f32) -> bool + Sync);

fn start(
    what: &'static str,
    wake: impl Fn() + Send + 'static,
    f: impl FnOnce(Tick<'_>) -> Result<Outcome, String> + Send + 'static,
) -> Result<Job, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicU32::new(0));
    let (tx, result) = channel();
    let (s, d) = (stop.clone(), done.clone());
    std::thread::Builder::new()
        .name("volumetry-file".into())
        .spawn(move || {
            let tick = |x: f32| {
                d.fetch_max((x * 1000.0) as u32, Ordering::Relaxed);
                !s.load(Ordering::Acquire)
            };
            let _ = tx.send(f(&tick));
            wake();
        })
        .map_err(|_| "The work could not be started.".to_owned())?;
    Ok(Job {
        what,
        stop,
        done,
        result,
        leaving: false,
    })
}

// --- the window's side ---

pub enum Page {
    Write(Form),
    Take(Box<Incoming>),
    /// Volumes over time; the present segments as they were when it was opened.
    Compare(Box<Visit>),
    /// The window is about to close with segments that are in no file.
    Leave,
}

/// What the dialogs ask the window to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    /// The way to a file: `Kind::Project` or the exports.
    Open,
    Save,
    SaveAs,
    Export(Kind),
    Compare,
    AddVisit,
    ExportCourse,
    Folder,
    Write,
    Resample,
    Add,
    Replace,
    Leave,
    SaveFirst,
    Cancel,
}

/// What the system's dialog was asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    Folder,
    Segments,
    Visit,
}

#[derive(Default)]
pub struct Files {
    pub page: Option<Page>,
    job: Option<Job>,
    picking: Option<(Ask, Receiver<Pick>)>,
    pub follow: Follow,
    /// The present segments, for the way back to the comparison.
    here: Option<Box<Visit>>,
    pub home: Option<Home>,
    folder: Option<String>,
    pub shell: Option<Backend>,
    pub owner: Option<isize>,
    pub passport: Option<Arc<Passport>>,
    /// The segments came whole from the project just now.
    fresh: bool,
    /// Files written so far, for tests.
    pub written: u64,
}

/// What the state has to do with the result of a thread.
pub enum News {
    Say(String),
    Warn(String),
    /// A project was written: this state is safe.
    Saved(String, u64, Document, bool),
}

impl Files {
    /// The dialogs take all input.
    pub fn modal(&self) -> bool {
        self.page.is_some() || self.job.is_some()
    }

    pub fn fresh(&self) -> bool {
        self.fresh
    }

    pub fn busy(&self) -> bool {
        self.job.is_some() || self.picking.is_some()
    }

    pub fn working(&self) -> bool {
        self.job.is_some()
    }

    pub fn escape(&mut self) {
        match &self.job {
            Some(j) => j.stop.store(true, Ordering::Release),
            None => self.page = None,
        }
    }

    /// Results of the threads and of the system's dialogs.
    pub fn poll(&mut self, source: &Arc<Source>, wake: impl Fn() + Send + 'static) -> Vec<News> {
        let mut news = Vec::new();
        if let Some((ask, rx)) = &self.picking {
            let ask = *ask;
            let pick = match rx.try_recv() {
                Ok(p) => Some(p),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Pick::Cancelled),
            };
            if let Some(p) = pick {
                self.picking = None;
                match (p, &mut self.page) {
                    (Pick::Chosen(p), _) if ask != Ask::Folder => {
                        let path = PathBuf::from(p);
                        let done = if ask == Ask::Visit {
                            self.read_visit(path, wake)
                        } else {
                            self.read(path, source, wake)
                        };
                        if let Err(e) = done {
                            news.push(News::Warn(e));
                        }
                    }
                    (Pick::Chosen(p), Some(Page::Write(f))) => {
                        f.folder = Some(p);
                        f.error.clear();
                    }
                    (Pick::Failed(e), Some(Page::Write(f))) => f.error = e,
                    (Pick::Failed(e), _) => news.push(News::Warn(e)),
                    _ => {}
                }
            }
        }
        let Some(job) = &self.job else { return news };
        let result = match job.result.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return news,
            Err(TryRecvError::Disconnected) => Err("The work ended without a result.".into()),
        };
        let leaving = job.leaving;
        self.job = None;
        match result {
            Ok(Outcome::Written(name, project)) => {
                self.written += 1;
                self.page = None;
                let text = format!("Saved: {name}");
                match project {
                    Some((home, revision, doc)) => {
                        self.home = Some(home);
                        news.push(News::Saved(text, revision, doc, leaving));
                    }
                    None => news.push(News::Say(text)),
                }
            }
            Ok(Outcome::Read(x)) => self.page = Some(Page::Take(x)),
            Ok(Outcome::Visit(v)) => {
                self.follow.add(*v);
                self.page = self.here.take().map(Page::Compare);
            }
            Err(e) => match &mut self.page {
                // The dialog is still there: the user can choose something else.
                Some(Page::Write(f)) => f.error = e,
                _ => {
                    self.page = None;
                    news.push(News::Warn(e));
                }
            },
        }
        news
    }

    pub fn read(
        &mut self,
        path: PathBuf,
        source: &Arc<Source>,
        wake: impl Fn() + Send + 'static,
    ) -> Result<(), String> {
        let (source, p) = (source.clone(), self.passport.clone().ok_or(NO_PASSPORT)?);
        self.page = None;
        self.job = Some(start("Opening…", wake, move |tick| {
            let home = Home::of(&path).ok_or("The file was not found.")?;
            if home.size > MOST_FILE {
                return Err("The file is too large to be a segmentation.".into());
            }
            let bytes = std::fs::read(&path).map_err(|_| "The file could not be read.")?;
            if !tick(0.3) {
                return Err(STOPPED.into());
            }
            let mut x = take(&bytes, &p, &source.grid)?;
            x.file = path
                .file_name()
                .map_or(String::new(), |n| n.to_string_lossy().into_owned());
            x.home = x.doc.is_some().then_some(home);
            Ok(Outcome::Read(Box::new(x)))
        })?);
        Ok(())
    }

    /// A project of another examination for the comparison.
    pub fn read_visit(
        &mut self,
        path: PathBuf,
        wake: impl Fn() + Send + 'static,
    ) -> Result<(), String> {
        let p = self.passport.clone().ok_or(NO_PASSPORT)?;
        if let Some(Page::Compare(v)) = self.page.take() {
            self.here = Some(v);
        }
        self.job = Some(start("Opening…", wake, move |_| {
            let home = Home::of(&path).ok_or("The file was not found.")?;
            if home.size > MOST_FILE {
                return Err("The file is too large to be a project.".into());
            }
            let bytes = std::fs::read(&path).map_err(|_| "The file could not be read.")?;
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            Ok(Outcome::Visit(Box::new(visit(&bytes, &name, &p)?)))
        })?);
        Ok(())
    }

    pub fn form(&mut self, kind: Kind, leaving: bool) {
        self.page = Some(Page::Write(Form {
            kind,
            what: What::All,
            folder: self.folder.clone(),
            name: neutral_name("Volumetry"),
            patient: false,
            error: String::new(),
            text: None,
            leaving,
        }));
    }

    /// Carries out a command of the dialogs. The document may only change through the result.
    #[allow(clippy::too_many_arguments)]
    pub fn act(
        &mut self,
        what: Do,
        source: &Arc<Source>,
        doc: &Document,
        revision: u64,
        unit: &'static str,
        wake: impl Fn() + Send + Clone + 'static,
    ) -> Result<Option<Document>, String> {
        let filled = doc.segments.iter().any(|s| !s.mask.is_empty());
        match what {
            Do::Open => {
                if let Some(s) = &self.shell {
                    let rx =
                        s.begin_pick_file(self.owner, "Open Segmentation (.ldseg, DICOM, NIfTI)");
                    self.picking = Some((Ask::Segments, rx));
                }
            }
            Do::Folder => {
                if let Some(s) = &self.shell {
                    self.picking = Some((Ask::Folder, s.begin_pick(self.owner)));
                }
            }
            Do::AddVisit => {
                if let Some(s) = &self.shell {
                    let rx = s.begin_pick_file(self.owner, "Add Project (.ldseg)");
                    self.picking = Some((Ask::Visit, rx));
                }
            }
            Do::ExportCourse => {
                let Some(Page::Compare(here)) = &self.page else {
                    return Ok(None);
                };
                let Some(id) = doc.active else {
                    return Ok(None);
                };
                let text = compare::csv(&self.follow.course(here, id));
                self.form(Kind::Course, false);
                if let Some(Page::Write(f)) = &mut self.page {
                    f.text = Some(text);
                }
            }
            Do::Compare if !filled => {
                return Err("There is nothing to compare: all segments are empty.".into());
            }
            Do::Compare => {}
            Do::Save | Do::SaveAs | Do::SaveFirst | Do::Export(_) if !filled => {
                return Err("There is nothing to save: all segments are empty.".into());
            }
            Do::Export(k) => self.form(k, false),
            Do::SaveAs => self.form(Kind::Project, false),
            Do::Save | Do::SaveFirst => {
                let leaving = what == Do::SaveFirst;
                let Some(home) = self.home.clone() else {
                    self.form(Kind::Project, leaving);
                    return Ok(None);
                };
                let work = self.work(Kind::Project, What::All, doc, source, false, unit)?;
                let doc = doc.clone();
                self.page = None;
                let mut job = start("Saving…", wake, move |tick| {
                    let bytes = make(&work, tick)?.swap_remove(0).1;
                    let there = Home::of(&home.path);
                    if there.as_ref().is_some_and(|h| *h != home) {
                        return Err(
                            "The project file was changed by another program. It was not \
                             replaced; use Save Project As."
                                .into(),
                        );
                    }
                    replace_file(&home.path, &bytes)?;
                    let home = Home::of(&home.path).ok_or("The saved file was not found again.")?;
                    let name = home.path.file_name().unwrap_or_default();
                    let name = name.to_string_lossy().into_owned();
                    Ok(Outcome::Written(name, Some((home, revision, doc))))
                })?;
                job.leaving = leaving;
                self.job = Some(job);
            }
            Do::Write => {
                let Some(Page::Write(f)) = &self.page else {
                    return Ok(None);
                };
                let kind = f.kind;
                let text = f.text.clone();
                let work = (self.work(kind, f.what, doc, source, f.patient, unit))
                    .map(|w| Work { text, ..w });
                let checked = work.and_then(|w| {
                    let name = file_name(&f.name, kind.extension())?;
                    let dir = f.folder.as_ref().ok_or("Choose a target folder.")?;
                    let dir = check_target(Path::new(dir), &w.passport.roots)?;
                    Ok((w, dir, name))
                });
                let (work, dir, name) = match checked {
                    Ok(x) => x,
                    Err(e) => {
                        if let Some(Page::Write(f)) = &mut self.page {
                            f.error = e;
                        }
                        return Ok(None);
                    }
                };
                self.folder = f.folder.clone();
                let leaving = f.leaving;
                let doc = (kind == Kind::Project).then(|| doc.clone());
                let mut job = start("Saving…", wake, move |tick| {
                    let files = make(&work, tick)?;
                    if !tick(1.0) {
                        return Err(STOPPED.into());
                    }
                    let said = publish(&dir, &name, kind.extension(), &files)?;
                    let project =
                        doc.and_then(|d| Some((Home::of(&dir.join(&name))?, revision, d)));
                    Ok(Outcome::Written(said, project))
                })?;
                job.leaving = leaving;
                self.job = Some(job);
            }
            Do::Resample => {
                let Some(Page::Take(x)) = self.page.take() else {
                    return Ok(None);
                };
                let source = source.clone();
                self.job = Some(start("Fitting…", wake, move |tick| {
                    resample(*x, &source.grid, tick).map(|x| Outcome::Read(Box::new(x)))
                })?);
            }
            Do::Add | Do::Replace => {
                let Some(Page::Take(x)) = self.page.take() else {
                    return Ok(None);
                };
                self.fresh = what == Do::Replace && x.home.is_some();
                if self.fresh {
                    self.home = x.home.clone();
                }
                return Ok(Some(joined(*x, doc, what == Do::Replace)));
            }
            Do::Leave | Do::Cancel => self.page = None,
        }
        Ok(None)
    }

    fn work(
        &self,
        kind: Kind,
        what: What,
        doc: &Document,
        source: &Arc<Source>,
        patient: bool,
        unit: &'static str,
    ) -> Result<Work, String> {
        let passport = self.passport.clone().ok_or(NO_PASSPORT)?;
        let parts: Vec<Segment> = (doc.segments.iter())
            .filter(|s| match what {
                What::All => true,
                What::Shown => s.visible,
                What::Active => doc.active == Some(s.id),
            })
            .filter(|s| !s.mask.is_empty())
            .cloned()
            .collect();
        if parts.is_empty() {
            return Err("None of these segments holds anything.".into());
        }
        let refused = match kind {
            Kind::Seg => passport.refusal(),
            Kind::Nifti => nifti::refusal(&source.grid),
            _ => None,
        };
        if let Some(r) = refused {
            return Err(r.into());
        }
        Ok(Work {
            kind,
            doc: doc.clone(),
            parts,
            source: source.clone(),
            passport,
            patient,
            unit,
            text: None,
        })
    }

    /// Draws the open dialog.
    pub fn show(&self, doc: &Document, saved: bool, ctx: &egui::Context, acts: &mut Vec<Act>) {
        if self.busy() {
            // Progress, and the answer of the system's dialog.
            ctx.request_repaint_after(Duration::from_millis(60));
        }
        if !self.modal() {
            return;
        }
        egui::Modal::new(egui::Id::unique("volumetry-files")).show(ctx, |ui| {
            let wide = matches!((&self.job, &self.page), (None, Some(Page::Compare(_))));
            ui.set_width(if wide { 620.0 } else { 440.0 });
            ui.spacing_mut().item_spacing.y = M.space[1];
            match (&self.job, &self.page) {
                (Some(j), _) => {
                    theme::dialog_title(ui, j.what);
                    let x = j.done.load(Ordering::Relaxed) as f32 / 1000.0;
                    ui.add(egui::ProgressBar::new(x).desired_height(8.0));
                    theme::dialog_footer(ui, |ui| button(ui, "Cancel", false, Do::Cancel, acts));
                }
                (None, Some(Page::Write(f))) => self.write_page(f, ui, acts),
                (None, Some(Page::Take(x))) => take_page(x, doc, saved, ui, acts),
                (None, Some(Page::Compare(v))) => {
                    compare::page(&self.follow, v, doc.active, ui, acts);
                }
                (None, Some(Page::Leave)) => {
                    theme::dialog_title(ui, "Save the segments?");
                    small(
                        ui,
                        "They are in no file yet. After the window is closed they stay available \
                         until this study is closed or LeanDicom ends.",
                        P.text_secondary,
                    );
                    theme::dialog_footer(ui, |ui| {
                        button(ui, "Save Project…", true, Do::SaveFirst, acts);
                        button(ui, "Close Window", false, Do::Leave, acts);
                        button(ui, "Cancel", false, Do::Cancel, acts);
                    });
                }
                _ => {}
            }
        });
    }

    fn write_page(&self, f: &Form, ui: &mut Ui, acts: &mut Vec<Act>) {
        let project = f.kind == Kind::Project;
        theme::dialog_title(ui, if project { "Save Project" } else { "Export" });
        let mut new = (f.kind, f.what, f.name.clone(), f.patient);
        if !project && f.kind != Kind::Course {
            row(ui, "Format", |ui| {
                egui::ComboBox::from_id_salt("volumetry-format")
                    .selected_text(f.kind.name())
                    .width(300.0)
                    .show_ui(ui, |ui| {
                        for k in Kind::EXPORTS {
                            ui.selectable_value(&mut new.0, k, k.name());
                        }
                    });
            });
            row(ui, "Segments", |ui| {
                for (w, t) in [
                    (What::All, "All"),
                    (What::Shown, "Visible"),
                    (What::Active, "Active"),
                ] {
                    ui.radio_value(&mut new.1, w, t);
                }
            });
        }
        small(ui, f.kind.about(), P.text_secondary);
        if f.kind == Kind::Seg {
            ui.checkbox(&mut new.3, "Include patient and study details");
            small(
                ui,
                if f.patient {
                    "! The file will hold the patient's name, number and birth date."
                } else {
                    "Without them an archive may refuse the file. The identifiers of the images \
                     are always in it: this is not anonymization."
                },
                if f.patient { P.warning } else { P.muted },
            );
        }
        ui.add_space(M.space[1]);
        row(ui, "Folder", |ui| {
            let b = egui::Button::new("Choose Folder…");
            if ui.add_enabled(self.picking.is_none(), b).clicked() {
                acts.push(Act::File(Do::Folder));
            }
            let text = match (&self.picking, &f.folder) {
                (Some(_), _) => "choosing…",
                (None, Some(p)) => p.as_str(),
                _ => "not selected",
            };
            ui.add(egui::Label::new(text).truncate())
                .on_hover_text(text);
        });
        row(ui, "File name", |ui| {
            ui.add(egui::TextEdit::singleline(&mut new.2).desired_width(300.0));
        });
        if !f.error.is_empty() {
            small(ui, &f.error, P.warning);
        }
        let ready = f.folder.is_some() && self.picking.is_none();
        theme::dialog_footer(ui, |ui| {
            let b = ui.add_enabled(ready, theme::primary("Save"));
            super::panel::placed(ui, "file:Save", &b);
            if b.on_disabled_hover_text("Choose a folder first.").clicked() {
                acts.push(Act::File(Do::Write));
            }
            button(ui, "Cancel", false, Do::Cancel, acts);
        });
        if new != (f.kind, f.what, f.name.clone(), f.patient) {
            acts.push(Act::Fill(new.0, new.1, new.2, new.3));
        }
    }

    pub fn fill(&mut self, kind: Kind, what: What, name: String, patient: bool) {
        if let Some(Page::Write(f)) = &mut self.page {
            f.error.clear();
            (f.kind, f.what, f.name, f.patient) = (kind, what, name, patient);
        }
    }
}

const NO_PASSPORT: &str = "The images of this series could not be identified.";

/// The document with what the file held.
fn joined(x: Incoming, old: &Document, replace: bool) -> Document {
    let mut doc = if replace {
        Document::new(old.n)
    } else {
        old.clone()
    };
    let mut first = None;
    if let Some(d) = x.doc {
        if replace {
            return d;
        }
        for s in d.segments {
            let id = doc.create(Some(&s.name));
            first = first.or(Some(id));
            if let Some(new) = doc.get_mut(id) {
                *new = Segment { id, ..s };
            }
        }
    }
    for f in x.found {
        let Some(mask) = f.mask else { continue };
        let id = doc.create(Some(&f.name));
        first = first.or(Some(id));
        if let Some(new) = doc.get_mut(id) {
            let mark = Mark {
                origin: Origin::Imported,
                accepted: false,
            };
            let slices = mask.slice_counts();
            new.marks = (slices.iter().enumerate())
                .filter(|(_, n)| **n > 0)
                .map(|(z, _)| ((2, z as u32), mark))
                .collect();
            new.mask = mask;
            if let Some(c) = f.color {
                new.color = c;
            }
        }
    }
    doc.active = first.or(doc.active);
    doc
}

fn small(ui: &mut Ui, text: &str, color: egui::Color32) {
    ui.add(egui::Label::new(RichText::new(text).size(M.font_label).color(color)).wrap());
}

fn row(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let left = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(egui::vec2(72.0, 24.0), left, |ui| {
            ui.set_min_width(72.0);
            ui.label(RichText::new(name).color(P.text_secondary));
        });
        add(ui);
    });
}

pub(super) fn button(ui: &mut Ui, name: &str, first: bool, what: Do, acts: &mut Vec<Act>) {
    let b = ui.add(if first {
        theme::primary(name)
    } else {
        theme::secondary(name)
    });
    super::panel::placed(ui, &format!("file:{name}"), &b);
    if b.clicked() {
        acts.push(Act::File(what));
    }
}

fn take_page(x: &Incoming, doc: &Document, saved: bool, ui: &mut Ui, acts: &mut Vec<Act>) {
    theme::dialog_title(ui, "Open Segmentation");
    small(ui, &format!("{} · {}", x.file, x.format), P.text);
    let names = x.names();
    egui::ScrollArea::vertical()
        .max_height(160.0)
        .show(ui, |ui| {
            for (name, n) in &names {
                let text = if x.off.is_some() {
                    (*name).to_owned()
                } else {
                    format!("{name}   {n} voxels")
                };
                small(ui, &text, P.text_secondary);
            }
        });
    for t in &x.notes {
        small(ui, &format!("! {t}"), P.warning);
    }
    if let Some(mm) = x.off {
        small(
            ui,
            &format!(
                "! The voxels of the file do not lie on those of this series (up to {mm:.2} mm \
                 off). They can be fitted by the nearest voxel; that changes shapes and volumes."
            ),
            P.warning,
        );
        theme::dialog_footer(ui, |ui| {
            button(ui, "Fit to This Series", true, Do::Resample, acts);
            button(ui, "Cancel", false, Do::Cancel, acts);
        });
        return;
    }
    let empty = doc.segments.iter().all(|s| s.mask.is_empty());
    if !empty {
        small(
            ui,
            if saved {
                "Replacing the present segments can be undone."
            } else {
                "The present segments are not saved. Replacing them can be undone as long as the \
                 window is open."
            },
            P.muted,
        );
    }
    theme::dialog_footer(ui, |ui| {
        if empty {
            button(ui, "Open", true, Do::Replace, acts);
        } else {
            button(ui, "Add to Segments", true, Do::Add, acts);
            button(ui, "Replace All", false, Do::Replace, acts);
        }
        button(ui, "Cancel", false, Do::Cancel, acts);
    });
}
