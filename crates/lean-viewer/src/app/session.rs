//! The patient session. One tab is one patient; the session presents one or more studies (`Part`)
//! of that patient in a single stack list.
//!
//! - Each study stays in its own catalog; series, stacks and files are not merged. `stacks()` is
//!   only an addressing surface: a pane, a thumbnail and a pending job carry a position (`usize`)
//!   that does not change during the session, so the same local series / frame order in two studies
//!   causes no confusion.
//! - Positions are only appended and never reused: adding a study does not touch open panes, and
//!   the positions of a closed study stay empty (a late result cannot land on the position of
//!   another study).
//! - Cards are built per study: the same SeriesNumber in two studies never becomes one card.
//!
//! Same-patient rule (`kin`): PatientID (0010,0020), Issuer of Patient ID (0010,0021) and birth
//! date must all match. Equality of the (64-bit) digest alone is not enough; the fields are
//! compared in memory. A name, a folder, a series number or a similar spelling does not merge;
//! leading zeros are not stripped. In every uncertain case the study stays in its own tab and the
//! reason is shown.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use lean_index::{StudyPatient, UidKey};

use crate::catalog::{self, Cards, Catalog, Stack};
use crate::demo::DemoDir;
use crate::open::Root;

/// One study of the session: its own catalog, its source and its positions in the session.
#[derive(Clone)]
pub struct Part {
    /// Unique for the whole application; kept across a rescan.
    pub id: u64,
    pub catalog: Arc<Catalog>,
    /// Position of the study in the catalog.
    pub at: usize,
    pub files: Option<Arc<DemoDir>>,
    pub roots: Vec<Root>,
    base: usize,
}

impl Part {
    pub fn new(id: u64, catalog: Arc<Catalog>, at: usize, files: Option<Arc<DemoDir>>) -> Self {
        Self {
            id,
            catalog,
            at,
            files,
            roots: Vec::new(),
            base: 0,
        }
    }

    pub fn study(&self) -> &catalog::Study {
        &self.catalog.studies[self.at]
    }

    /// Its positions in the session.
    pub fn slots(&self) -> Range<usize> {
        self.base..self.base + self.study().stacks.len()
    }

    /// C++ `StudyIdentity::label`: date and modality, for example "2026-01-31 · CT / MR". Name and
    /// ID are not shown.
    pub fn title(&self) -> String {
        let s = self.study();
        let date = s
            .date
            .as_deref()
            .filter(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
            .map_or_else(
                || "No date".to_string(),
                |d| format!("{}-{}-{}", &d[0..4], &d[4..6], &d[6..8]),
            );
        let mut kinds: Vec<&str> = Vec::new();
        for m in &s.modalities {
            let m = match m.trim() {
                "CR" | "DX" => "X-ray",
                other => other,
            };
            if !m.is_empty() && !kinds.contains(&m) {
                kinds.push(m);
            }
        }
        let kinds = if kinds.is_empty() {
            String::new()
        } else {
            format!(" · {}", kinds.join(" / "))
        };
        let sample = if self.files.is_some() {
            "Synthetic · "
        } else {
            ""
        };
        format!("{sample}{date}{kinds}")
    }

    /// The reason shown in the tooltip when the patient identity is not reliable.
    pub fn identity_note(&self) -> Option<&'static str> {
        match self.study().patient {
            StudyPatient::Known(_) => None,
            StudyPatient::Missing => Some("No patient ID: the study is kept separate"),
            StudyPatient::Conflict => Some("Conflicting patient ID: the study is kept separate"),
        }
    }
}

/// Header and cards of one study in the list (a range of `cards().list`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Order of `parts()`.
    pub part: usize,
    pub cards: Range<usize>,
}

/// Text of a study header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// Date, time if present, and modality.
    pub title: String,
    /// Study description (empty if absent).
    pub note: String,
    /// Short distinguishing text over the image: the date and, when needed, the time or an index.
    pub short: String,
}

/// The patient session. Immutable; adding or removing a study produces a new session (stacks are
/// shared).
pub struct Study {
    parts: Vec<Part>,
    stacks: Vec<Arc<Stack>>,
    cards: [OnceLock<(Cards, Vec<Section>)>; 2],
}

/// Position of a closed study: shows nothing.
fn closed_slot() -> Arc<Stack> {
    Arc::new(Stack {
        label: String::new(),
        title: String::new(),
        named: false,
        number: None,
        body_part: None,
        slices: Vec::new(),
        displayable: false,
        conflict: false,
        notes: Vec::new(),
        volume: None,
        clip: false,
        missing: 0,
        clip_limited: false,
        acquired: None,
        angio: None,
        object: Default::default(),
        group: None,
    })
}

impl Study {
    pub fn new(part: Part) -> Self {
        Self {
            parts: Vec::new(),
            stacks: Vec::new(),
            cards: Default::default(),
        }
        .with(part)
    }

    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// Session positions; a closed position is an empty stack.
    pub fn stacks(&self) -> &[Arc<Stack>] {
        &self.stacks
    }

    /// The study that owns the position.
    pub fn part_of(&self, slot: usize) -> Option<&Part> {
        self.parts.iter().find(|p| p.slots().contains(&slot))
    }

    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.parts.iter().position(|p| p.id == id)
    }

    pub fn part(&self, id: u64) -> Option<&Part> {
        self.parts.iter().find(|p| p.id == id)
    }

    /// Whether two positions are in the same study. Different studies are not treated as sharing a
    /// coordinate system.
    pub fn same_part(&self, a: usize, b: usize) -> bool {
        self.part_of(a)
            .zip(self.part_of(b))
            .is_some_and(|(a, b)| a.id == b.id)
    }

    /// A new study is appended; existing positions do not change.
    pub fn with(&self, mut part: Part) -> Self {
        part.base = self.stacks.len();
        let mut stacks = self.stacks.clone();
        stacks.extend(part.study().stacks.iter().cloned());
        let mut parts = self.parts.clone();
        parts.push(part);
        Self {
            parts,
            stacks,
            cards: Default::default(),
        }
    }

    /// The study is removed; its positions stay empty and the positions of other studies do not
    /// change.
    pub fn without(&self, id: u64) -> Self {
        let mut stacks = self.stacks.clone();
        let empty = closed_slot();
        for p in self.parts.iter().filter(|p| p.id == id) {
            for s in p.slots() {
                stacks[s] = empty.clone();
            }
        }
        Self {
            parts: self.parts.iter().filter(|p| p.id != id).cloned().collect(),
            stacks,
            cards: Default::default(),
        }
    }

    /// For a study whose content did not change, only the source folders are updated.
    pub fn with_roots(&self, id: u64, roots: &[Root]) -> Self {
        let mut parts = self.parts.clone();
        for p in parts.iter_mut().filter(|p| p.id == id) {
            p.roots = roots.to_vec();
        }
        Self {
            parts,
            stacks: self.stacks.clone(),
            cards: Default::default(),
        }
    }

    /// A rescanned study: the old positions become empty and the new ones are appended. Returns old
    /// position → new position (by series identity and candidate order; a stack without a
    /// counterpart is not mapped).
    pub fn replaced(&self, id: u64, mut part: Part) -> (Self, HashMap<usize, usize>) {
        part.id = id;
        let place = self.parts.iter().position(|p| p.id == id);
        let mut next = self.without(id).with(part);
        let new = next.parts.pop().expect("just added");
        let mut map = HashMap::new();
        if let Some(old) = self.part(id) {
            let ident = |s: &Stack| {
                s.volume
                    .as_ref()
                    .map(|r| (r.series.clone(), r.candidate))
                    .filter(|(k, _)| matches!(k, UidKey::Uid(_)))
            };
            for (k, s) in old.study().stacks.iter().enumerate() {
                let to = ident(s).and_then(|id| {
                    new.study()
                        .stacks
                        .iter()
                        .position(|n| ident(n).as_ref() == Some(&id))
                });
                if let Some(to) = to {
                    map.insert(old.base + k, new.base + to);
                }
            }
        }
        let place = place.unwrap_or(next.parts.len()).min(next.parts.len());
        next.parts.insert(place, new);
        (next, map)
    }

    /// Study order in the list: newest to oldest (date, time); studies without a date last; ties
    /// keep the opening order.
    fn listed(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.parts.len()).collect();
        let when = |i: usize| {
            let s = self.parts[i].study();
            let clean = |v: &Option<String>| v.as_deref().unwrap_or("").trim().to_string();
            (clean(&s.date), clean(&s.time))
        };
        order.sort_by(|&a, &b| {
            when(b)
                .cmp(&when(a))
                .then(self.parts[a].id.cmp(&self.parts[b].id))
        });
        order
    }

    fn sheet(&self, plan_order: bool) -> &(Cards, Vec<Section>) {
        self.cards[usize::from(plan_order)].get_or_init(|| {
            let mut cards = Cards::empty(self.stacks.len());
            let mut sections = Vec::new();
            for i in self.listed() {
                let p = &self.parts[i];
                let s = p.study();
                let from = cards.list.len();
                cards.append(catalog::cards(&s.stacks, s.trusted(), plan_order), p.base);
                sections.push(Section {
                    part: i,
                    cards: from..cards.list.len(),
                });
            }
            (cards, sections)
        })
    }

    /// Cards in list order (study by study). The position is the identity; a card is presentation
    /// only.
    pub fn cards(&self, plan_order: bool) -> &Cards {
        &self.sheet(plan_order).0
    }

    pub fn sections(&self, plan_order: bool) -> &[Section] {
        &self.sheet(plan_order).1
    }

    /// First positions of the cards, in list order.
    pub fn order(&self, plan_order: bool) -> Vec<usize> {
        self.cards(plan_order)
            .list
            .iter()
            .map(catalog::Card::first)
            .collect()
    }

    /// The first stack to open automatically: the first displayable card in the list without a
    /// conflict.
    pub fn first_displayable(&self, plan_order: bool) -> Option<usize> {
        self.order(plan_order)
            .into_iter()
            .find(|&i| self.stacks[i].displayable && !self.stacks[i].conflict)
    }

    /// The synthetic demo session (the demo never shares a session with a real study).
    pub fn synthetic(&self) -> bool {
        self.parts.iter().any(|p| p.files.is_some())
    }

    /// Study headers (in `parts()` order). Two studies that look the same are told apart by time,
    /// description or a stable index suffix.
    pub fn headings(&self) -> Vec<Heading> {
        let base: Vec<(String, Option<String>, String)> = self
            .parts
            .iter()
            .map(|p| {
                let s = p.study();
                (
                    p.title(),
                    s.time.as_deref().and_then(crate::info::clock),
                    crate::info::study_note(&s.demographics).unwrap_or_default(),
                )
            })
            .collect();
        let count = |f: &dyn Fn(usize) -> bool| (0..base.len()).filter(|&k| f(k)).count();
        let rank = |i: usize, f: &dyn Fn(usize) -> bool| (0..=i).filter(|&k| f(k)).count();
        base.iter()
            .enumerate()
            .map(|(i, (title, clock, note))| {
                let title = match clock {
                    Some(c) => match title.split_once(" · ") {
                        Some((d, kinds)) if self.parts[i].files.is_none() => {
                            format!("{d} {c} · {kinds}")
                        }
                        _ if self.parts[i].files.is_none() => format!("{title} {c}"),
                        _ => title.clone(),
                    },
                    None => title.clone(),
                };
                let same = |k: usize| base[k] == base[i];
                let title = if count(&same) > 1 {
                    format!("{title} · {}", rank(i, &same))
                } else {
                    title
                };
                // Short distinguishing text: the date; on the same date the time; if that is the
                // same too, an index.
                let day = |k: usize| base[k].0.split(" · ").next().unwrap_or("").to_string();
                let on_day = |k: usize| day(k) == day(i);
                let short = if count(&on_day) < 2 {
                    day(i)
                } else {
                    let clocked = |k: usize| on_day(k) && base[k].1 == *clock;
                    match clock {
                        Some(c) if count(&clocked) < 2 => format!("{} {c}", day(i)),
                        _ => format!("{} · {}", day(i), rank(i, &on_day)),
                    }
                };
                Heading {
                    title,
                    note: note.clone(),
                    short,
                }
            })
            .collect()
    }
}

/// Patient relation between two studies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kin {
    Same,
    /// A different person, or uncertain. A short reason in cases where the user might take them for
    /// the same person.
    Apart(Option<&'static str>),
}

fn field(v: &Option<lean_dicom::FreeText>) -> Option<&str> {
    v.as_ref()
        .map(|v| v.as_str().trim())
        .filter(|v| !v.is_empty())
}

/// The same-patient rule (see the module header). The only thing that merges is equality of the
/// three fields; the name can only separate.
pub fn kin(a: &catalog::Study, b: &catalog::Study) -> Kin {
    let (x, y) = (&a.demographics, &b.demographics);
    let name =
        |d: &lean_dicom::Demographics| crate::info::patient_name(d).map(|n| n.to_lowercase());
    let same_name = name(x).is_some() && name(x) == name(y);
    let (Some(id_a), Some(id_b)) = (field(&x.patient_id), field(&y.patient_id)) else {
        return Kin::Apart(same_name.then_some(
            "Same name, but the patient ID is missing: kept \
                                               separate",
        ));
    };
    if id_a != id_b {
        return Kin::Apart(same_name.then_some("Same name, different patient ID: kept separate"));
    }
    let (StudyPatient::Known(ka), StudyPatient::Known(kb)) = (a.patient, b.patient) else {
        return Kin::Apart(Some(
            "Same patient ID, but the study's own identity fields conflict: kept separate",
        ));
    };
    let issuer = match (field(&x.patient_issuer), field(&y.patient_issuer)) {
        (Some(i), Some(j)) if i == j => true,
        (None, None) => false,
        (Some(_), Some(_)) => {
            return Kin::Apart(Some("Same patient ID, different issuer: kept separate"));
        }
        _ => {
            return Kin::Apart(Some(
                "Same patient ID, the issuer is given in only one study: kept separate",
            ));
        }
    };
    match (field(&x.birth_date), field(&y.birth_date)) {
        (Some(i), Some(j)) if i == j => {}
        (None, None) if issuer => {}
        (None, None) => {
            return Kin::Apart(Some(
                "Same patient ID, but no issuer and no birth date: kept separate",
            ));
        }
        (Some(_), Some(_)) => {
            return Kin::Apart(Some("Same patient ID, different birth date: kept separate"));
        }
        _ => {
            return Kin::Apart(Some(
                "Same patient ID, the birth date is given in only one study: kept separate",
            ));
        }
    }
    // If the issuer is unknown the ID may be a local one: without any name component in common,
    // they are not treated as the same person.
    if !issuer && let (Some(m), Some(n)) = (name(x), name(y)) {
        let parts: Vec<&str> = m.split_whitespace().collect();
        if !n.split_whitespace().any(|w| parts.contains(&w)) {
            return Kin::Apart(Some(
                "Same patient ID, different name and no issuer: kept separate",
            ));
        }
    }
    if ka != kb {
        return Kin::Apart(Some(
            "The patient identity could not be verified: kept separate",
        ));
    }
    Kin::Same
}

fn paths(s: &catalog::Study) -> std::collections::HashSet<&std::path::Path> {
    s.stacks
        .iter()
        .flat_map(|s| s.slices.iter().map(|x| &*x.key.path))
        .collect()
}

/// Is this a new scan of the same study: the same StudyInstanceUID and the same patient or, for a
/// study whose identity cannot be proven, a shared source file (a rescan of the same folder). A
/// conflicting patient does not merge on the same UID.
pub fn same_study(a: &catalog::Study, b: &catalog::Study) -> bool {
    match (&a.key, &b.key) {
        (UidKey::Uid(x), UidKey::Uid(y)) if x == y => {
            kin(a, b) == Kin::Same || !paths(a).is_disjoint(&paths(b))
        }
        (UidKey::Unresolved(_), UidKey::Unresolved(_)) => !paths(a).is_disjoint(&paths(b)),
        _ => false,
    }
}

/// Whether two scans have the same content (same stacks, same file versions): then the new one can
/// be dropped without touching open panes and windows.
pub fn same_content(a: &catalog::Study, b: &catalog::Study) -> bool {
    a.stacks.len() == b.stacks.len()
        && a.stacks.iter().zip(&b.stacks).all(|(x, y)| {
            x.displayable == y.displayable
                && x.slices.len() == y.slices.len()
                && x.slices.iter().zip(&y.slices).all(|(m, n)| m.key == n.key)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(v: &str) -> Option<lean_dicom::FreeText> {
        (!v.is_empty()).then(|| lean_dicom::FreeText::new(v))
    }

    fn study(uid: &str, id: &str, issuer: &str, birth: &str, name: &str) -> catalog::Study {
        let patient =
            match lean_dicom::PatientGroup::from_fields(Some(id), Some(issuer), Some(birth)) {
                lean_dicom::PatientGroup::Key(k) => StudyPatient::Known(k),
                lean_dicom::PatientGroup::Missing => StudyPatient::Missing,
            };
        catalog::Study {
            stacks: vec![closed_slot(), closed_slot()],
            key: UidKey::Uid(uid.into()),
            patient,
            date: Some("20260101".into()),
            modalities: vec!["CT".into()],
            demographics: lean_dicom::Demographics {
                patient_id: text(id),
                patient_issuer: text(issuer),
                birth_date: text(birth),
                patient_name: text(name),
                ..Default::default()
            },
            time: None,
        }
    }

    #[test]
    fn only_a_consistent_identity_joins_two_studies() {
        let a = study("1.1", "0042", "", "19700101", "ORNEK^BIR");
        let same = |b: &catalog::Study| kin(&a, b) == Kin::Same && kin(b, &a) == Kin::Same;
        let apart = |b: &catalog::Study| matches!(kin(&a, b), Kin::Apart(Some(_)));
        assert!(same(&study("1.2", "0042", "", "19700101", "ORNEK^BIR")));
        // The spelling of the name does not separate; a shared component is enough.
        assert!(same(&study("1.2", "0042", "", "19700101", "Ornek Bir^X")));
        // A leading zero is not stripped; the same name does not merge.
        assert!(apart(&study("1.2", "42", "", "19700101", "ORNEK^BIR")));
        assert!(apart(&study("1.2", "0042", "H1", "19700101", "ORNEK^BIR")));
        assert!(apart(&study("1.2", "0042", "", "19710101", "ORNEK^BIR")));
        assert!(apart(&study("1.2", "0042", "", "", "ORNEK^BIR")));
        assert!(apart(&study("1.2", "0042", "", "19700101", "BASKA^KISI")));
        assert!(apart(&study("1.2", "", "", "19700101", "ORNEK^BIR")));
        // An unrelated person: no reason is given.
        assert_eq!(
            kin(&a, &study("1.2", "7", "", "19700101", "BASKA^KISI")),
            Kin::Apart(None)
        );
        // Without issuer and birth date the ID alone is not enough; with an issuer it is.
        let bare = |issuer| {
            let (x, y) = (
                study("1.1", "9", issuer, "", ""),
                study("1.2", "9", issuer, "", ""),
            );
            kin(&x, &y) == Kin::Same
        };
        assert!(!bare(""));
        assert!(bare("H1"));
        // Digest equality alone is not enough.
        let mut forged = study("1.2", "0042", "", "19800101", "ORNEK^BIR");
        forged.patient = a.patient;
        assert!(apart(&forged));
        // Same UID, different patient: not merged.
        assert!(!same_study(
            &a,
            &study("1.1", "0043", "", "19700101", "ORNEK^BIR")
        ));
    }

    #[test]
    fn slots_are_stable_when_studies_come_and_go() {
        let part = |id, date: &str| {
            let mut s = study(&format!("1.{id}"), "1", "", "19700101", "A");
            s.date = Some(date.into());
            Part::new(id, Arc::new(Catalog::of(vec![s])), 0, None)
        };
        let one = Study::new(part(1, "20200101"));
        let two = one.with(part(2, "20240101"));
        assert_eq!(two.stacks().len(), 4);
        assert_eq!(two.part(1).unwrap().slots(), 0..2);
        assert_eq!(two.part_of(3).unwrap().id, 2);
        assert!(!two.same_part(0, 2));
        // The list runs newest to oldest; cards do not cross a study boundary.
        assert_eq!(two.sections(true).len(), 2);
        assert_eq!(two.sections(true)[0].part, 1);
        assert_eq!(two.order(true), [2, 3, 0, 1]);
        assert_eq!(two.cards(true).of(0).unwrap().first(), 0);
        let closed = two.without(1);
        assert_eq!(closed.stacks().len(), 4);
        assert!(closed.part_of(0).is_none());
        assert!(closed.cards(true).of(0).is_none());
        assert_eq!(closed.part(2).unwrap().slots(), 2..4);
        // A closed position is not reused.
        assert_eq!(
            closed.with(part(3, "20250101")).part(3).unwrap().slots(),
            4..6
        );
        let (fresh, map) = two.replaced(1, part(9, "20200101"));
        assert_eq!(fresh.parts()[0].id, 1);
        assert_eq!(fresh.part(1).unwrap().slots(), 4..6);
        assert!(map.is_empty(), "a stack without identity is not mapped");
        // Two studies of the same day are told apart.
        let twins = one.with(part(2, "20200101"));
        let h = twins.headings();
        assert_ne!(h[0].title, h[1].title);
        assert_ne!(h[0].short, h[1].short);
    }
}
