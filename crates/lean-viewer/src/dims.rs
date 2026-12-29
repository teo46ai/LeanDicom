//! The dimensions of an Enhanced CT or MR object on screen: their names, the group that a choice
//! leads to, and the slice of the new group that lies at the same place in the patient.

use lean_geometry::ImagePlane;
use lean_geometry::navigation::{Frame, share_coordinates};
use lean_index::{Axis, AxisKind, AxisValue, GroupInfo};

/// One and several values of a dimension in running text.
pub fn nouns(kind: AxisKind) -> (&'static str, &'static str) {
    match kind {
        AxisKind::Stack => ("stack", "stacks"),
        AxisKind::Spacing => ("pixel spacing", "pixel spacings"),
        AxisKind::FrameType => ("frame type", "frame types"),
        AxisKind::Component => ("component", "components"),
        AxisKind::Echo => ("echo", "echoes"),
        AxisKind::BValue => ("b-value", "b-values"),
        AxisKind::Direction => ("direction", "directions"),
        AxisKind::Velocity => ("velocity encoding", "velocity encodings"),
        AxisKind::Energy => ("energy", "energies"),
        AxisKind::Phase => ("phase", "phases"),
        AxisKind::Contrast => ("contrast state", "contrast states"),
        AxisKind::Inversion => ("inversion time", "inversion times"),
        AxisKind::Flip => ("flip angle", "flip angles"),
        AxisKind::Repetition => ("repetition time", "repetition times"),
        AxisKind::Voltage => ("tube voltage", "tube voltages"),
        AxisKind::Acquisition => ("acquisition", "acquisitions"),
        AxisKind::Unknown => ("unknown value", "unknown values"),
    }
}

/// What stands before a value; empty if the value speaks for itself.
fn caption(kind: AxisKind) -> &'static str {
    match kind {
        AxisKind::Stack => "Stack",
        AxisKind::Echo => "TE",
        AxisKind::BValue => "b",
        AxisKind::Direction => "Direction",
        AxisKind::Velocity => "Venc",
        AxisKind::Phase => "Phase",
        AxisKind::Contrast => "Contrast",
        AxisKind::Inversion => "TI",
        AxisKind::Flip => "Flip",
        AxisKind::Repetition => "TR",
        AxisKind::Acquisition => "Acquisition",
        AxisKind::Unknown => "Unknown dimension",
        AxisKind::Spacing | AxisKind::FrameType | AxisKind::Component => "",
        AxisKind::Energy | AxisKind::Voltage => "",
    }
}

/// A value with its caption, in the full form of the selector list.
pub fn value_long(kind: AxisKind, value: &AxisValue) -> String {
    if kind == AxisKind::Direction && !value.text.starts_with(|c: char| c.is_ascii_digit()) {
        return match value.text.as_str() {
            "NONE" => "no direction".to_owned(),
            "not stated" => "direction not stated".to_owned(),
            text => text.to_lowercase(),
        };
    }
    match caption(kind) {
        "" if value.text == "not stated" => format!("{} not stated", nouns(kind).0),
        "" => value.text.clone(),
        caption => format!("{caption} {}", value.text),
    }
}

/// The short form: a direction without its components, and of a frame type only the words that
/// not all of them have.
pub fn value_short(axis: &Axis, value: usize) -> String {
    let Some(v) = axis.values.get(value) else {
        return String::new();
    };
    let long = value_long(axis.kind, v);
    match axis.kind {
        AxisKind::Direction => long.split(" (").next().unwrap_or(&long).to_owned(),
        AxisKind::FrameType => {
            let common = |w: &str| {
                axis.values
                    .iter()
                    .all(|v| v.text.split(' ').any(|o| o == w))
            };
            let own: Vec<&str> = (long.split(' '))
                .filter(|w| *w != "NONE" && !common(w))
                .collect();
            if own.is_empty() { long } else { own.join(" ") }
        }
        _ => long,
    }
}

/// "Phase 2 · b 1000"; empty for an object with a single group.
pub fn group_name(group: &GroupInfo) -> String {
    (group.axes.iter().zip(group.at.iter()))
        .map(|(a, &v)| value_short(a, usize::from(v)))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Time of a phase after the first one, if the object states times of one kind for all of them.
pub fn after_first(axis: &Axis, value: usize) -> Option<String> {
    let first = axis.values.first()?.time_ms?;
    let all = axis
        .values
        .iter()
        .all(|v| v.time_ms.is_some_and(|t| t.0 == first.0));
    let ms = axis.values.get(value)?.time_ms?.1 - first.1;
    (all && value > 0 && ms.is_finite() && ms > 0.0).then(|| {
        if ms < 1000.0 {
            format!("+{ms:.0} ms")
        } else {
            format!("+{:.1} s", ms / 1000.0)
        }
    })
}

/// What a card says about an object with several groups: "30 slices × 4 phases" only if every
/// combination exists and all have the same number of slices.
pub fn count_text(groups: &[(&GroupInfo, usize)]) -> String {
    let total: usize = groups.iter().map(|g| g.1).sum();
    let slices = |n: usize| format!("{n} slice{}", if n == 1 { "" } else { "s" });
    let Some((first, len)) = groups.first() else {
        return slices(0);
    };
    let cells: usize = first.axes.iter().map(|a| a.values.len()).product();
    if cells != groups.len() || groups.iter().any(|g| g.1 != *len) {
        return format!("{} in {} groups", slices(total), groups.len());
    }
    let mut out = slices(*len);
    for axis in first.axes.iter() {
        out.push_str(&format!(" × {} {}", axis.values.len(), nouns(axis.kind).1));
    }
    out
}

/// The group shown when `value` is chosen on `axis`: the one that keeps most of the other values.
/// Not every combination exists (b=0 has no direction), so the others may have to change.
pub fn pick(groups: &[&GroupInfo], now: usize, axis: usize, value: u16) -> Option<usize> {
    let from = groups.get(now)?;
    let others = |g: &GroupInfo| {
        (g.at.iter().zip(from.at.iter()).enumerate())
            .filter(|(i, _)| *i != axis)
            .fold((0usize, 0u32), |(changed, far), (_, (a, b))| {
                (
                    changed + usize::from(a != b),
                    far + u32::from(a.abs_diff(*b)),
                )
            })
    };
    (groups.iter().enumerate())
        .filter(|(_, g)| g.at.get(axis) == Some(&value))
        .min_by_key(|(i, g)| (others(g), *i))
        .map(|(i, _)| i)
}

/// Two slices closer than this along their normal are the same slice of the patient.
pub const SAME_PLACE_MM: f64 = 0.1;

/// Where a change of group leads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Landing {
    Same(usize),
    /// The nearest slice and its distance in mm: this group has none at the place itself.
    Near(usize, f64),
    /// The two groups cannot be compared.
    Unknown,
}

impl Landing {
    /// What the user must know about the slice; `None` if it is the same place.
    pub fn note(self) -> Option<String> {
        match self {
            Self::Same(_) => None,
            Self::Near(_, mm) => Some(format!(
                "no slice at this position: nearest is {mm:.1} mm away"
            )),
            Self::Unknown => Some("position cannot be matched".into()),
        }
    }
}

/// The slice of a group at the place of `from`. The order and the number of the slices have no part
/// in this.
pub fn land<'a>(
    from: Option<(&ImagePlane, Frame<'_>)>,
    slices: impl Iterator<Item = (Option<&'a ImagePlane>, Frame<'a>)>,
) -> Landing {
    /// Cosine of 1°, as for the orientations of a stack.
    const PARALLEL: f64 = 0.999_847_695_156_391_3;
    let Some((from, frame)) = from else {
        return Landing::Unknown;
    };
    let (n, o) = (from.normal(), from.origin().0);
    let mut best: Option<(usize, f64)> = None;
    for (i, (plane, own)) in slices.enumerate() {
        let Some(p) = plane.filter(|_| share_coordinates(frame, own)) else {
            continue;
        };
        let m = p.normal();
        if (n.x * m.x + n.y * m.y + n.z * m.z).abs() < PARALLEL {
            continue;
        }
        let at = p.origin().0;
        let mm = ((at.x - o.x) * n.x + (at.y - o.y) * n.y + (at.z - o.z) * n.z).abs();
        if best.is_none_or(|b| mm < b.1) {
            best = Some((i, mm));
        }
    }
    match best {
        Some((i, mm)) if mm <= SAME_PLACE_MM => Landing::Same(i),
        Some((i, mm)) => Landing::Near(i, mm),
        None => Landing::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lean_geometry::{PatientPoint, PixelSpacing, Vec3};
    use std::sync::Arc;

    fn group(axes: &Arc<[Axis]>, at: &[u16]) -> GroupInfo {
        GroupInfo {
            object: 1,
            head: Default::default(),
            axes: axes.clone(),
            at: at.into(),
            refused: None,
            note: None,
            real_world_mapping: false,
            object_frames: 0,
        }
    }

    fn axis(kind: AxisKind, values: &[&str]) -> Axis {
        Axis {
            kind,
            values: (values.iter())
                .map(|t| AxisValue {
                    text: (*t).into(),
                    time_ms: None,
                })
                .collect(),
        }
    }

    #[test]
    fn a_choice_keeps_the_other_values_or_the_nearest_ones() {
        let axes: Arc<[Axis]> = vec![
            axis(AxisKind::BValue, &["0", "1000"]),
            axis(AxisKind::Direction, &["none", "1 (1, 0, 0)", "2 (0, 1, 0)"]),
        ]
        .into();
        let all = [[0, 0], [1, 1], [1, 2]].map(|at| group(&axes, &at));
        let all: Vec<&GroupInfo> = all.iter().collect();
        // From b=0 there is no "b=1000 without direction": the first direction is shown.
        assert_eq!(pick(&all, 0, 0, 1), Some(1));
        // Back to b=0 from the second direction.
        assert_eq!(pick(&all, 2, 0, 0), Some(0));
        assert_eq!(pick(&all, 1, 1, 2), Some(2));
        assert_eq!(pick(&all, 1, 1, 9), None);
        assert_eq!(group_name(all[2]), "b 1000 · Direction 2");
        // Three of six combinations: no product is claimed.
        let sizes: Vec<_> = all.iter().map(|g| (*g, 10)).collect();
        assert_eq!(count_text(&sizes), "30 slices in 3 groups");
    }

    #[test]
    fn values_are_short_and_say_what_is_missing() {
        let types = axis(
            AxisKind::FrameType,
            &[
                "ORIGINAL PRIMARY DIFFUSION NONE",
                "DERIVED PRIMARY DIFFUSION ADC",
            ],
        );
        assert_eq!(value_short(&types, 0), "ORIGINAL");
        assert_eq!(value_short(&types, 1), "DERIVED ADC");
        let d = axis(AxisKind::Direction, &["NONE", "1 (1, 0, 0)", "not stated"]);
        let all: Vec<String> = (0..3).map(|k| value_short(&d, k)).collect();
        assert_eq!(all, ["no direction", "Direction 1", "direction not stated"]);
    }

    #[test]
    fn a_full_grid_is_written_as_a_product() {
        let axes: Arc<[Axis]> = vec![axis(AxisKind::Phase, &["1", "2", "3", "4"])].into();
        let all: Vec<GroupInfo> = (0..4).map(|k| group(&axes, &[k])).collect();
        let mut sizes: Vec<_> = all.iter().map(|g| (g, 30)).collect();
        assert_eq!(count_text(&sizes), "30 slices × 4 phases");
        sizes[2].1 = 29;
        assert_eq!(count_text(&sizes), "119 slices in 4 groups");
    }

    #[test]
    fn times_are_given_only_if_they_can_be_compared() {
        let mut a = axis(AxisKind::Phase, &["1", "2"]);
        assert_eq!(after_first(&a, 1), None);
        a.values[0].time_ms = Some((0, 500.0));
        a.values[1].time_ms = Some((0, 2500.0));
        assert_eq!(after_first(&a, 1).as_deref(), Some("+2.0 s"));
        a.values[1].time_ms = Some((2, 2500.0));
        assert_eq!(after_first(&a, 1), None, "times of different sources");
    }

    fn plane(z: f64) -> ImagePlane {
        ImagePlane::new(
            PatientPoint(Vec3::new(5.0, 6.0, z)),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
            PixelSpacing {
                row: 1.0,
                column: 1.0,
            },
            4,
            4,
        )
        .expect("plane")
    }

    #[test]
    fn the_place_in_the_patient_decides_and_not_the_index() {
        let f = |uid: &'static str| Frame {
            reference: Some(uid),
            series: None,
        };
        let from = plane(30.0);
        let from = Some((&from, f("A")));
        // Reversed, and one slice is missing.
        let planes = [plane(40.0), plane(30.05), plane(10.0)];
        let there = |k: usize, uid| (Some(&planes[k]), f(uid));
        assert_eq!(
            land(
                from,
                [there(0, "A"), there(1, "A"), there(2, "A")].into_iter()
            ),
            Landing::Same(1)
        );
        assert_eq!(
            land(from, [there(2, "A"), there(0, "A")].into_iter()),
            Landing::Near(1, 10.0)
        );
        // Another frame of reference is never compared.
        assert_eq!(land(from, [there(1, "B")].into_iter()), Landing::Unknown);
        assert_eq!(land(None, [there(1, "A")].into_iter()), Landing::Unknown);
    }
}
