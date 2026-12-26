//! The percentages between two sections. Every place that shows one takes it from here: panel,
//! picture and saved image cannot disagree.

use lean_volume::vessel::measure::{self, Measures};

/// The diameter the comparison uses, for both sections alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Criterion {
    /// Diameter of the circle with the area of the outline.
    #[default]
    Equivalent,
    /// Least width of the outline between two parallel lines.
    MinFeret,
}

impl Criterion {
    pub fn name(self) -> &'static str {
        match self {
            Self::Equivalent => "Equivalent diameter",
            Self::MinFeret => "Min. Feret",
        }
    }
    pub fn of(self, m: &Measures) -> f64 {
        match self {
            Self::Equivalent => m.equivalent,
            Self::MinFeret => m.feret_min,
        }
    }
}

/// A number the way it is written on screen: a fixed count of decimals.
pub fn fixed(v: f64, digits: usize) -> String {
    format!("{v:.digits$}")
}

/// Reference first, then the seen section; the percentages say by how much the seen one is
/// smaller and are below zero where it is larger. Geometry only.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ratio {
    pub criterion: Criterion,
    pub diameters: [f64; 2],
    pub areas: [f64; 2],
    pub diameter: f64,
    pub area: f64,
}

/// `None` unless all four sizes are real and above zero. Computed from the sizes as they are,
/// not from what is written on screen.
pub fn ratio(reference: &Measures, seen: &Measures, criterion: Criterion) -> Option<Ratio> {
    let diameters = [criterion.of(reference), criterion.of(seen)];
    let areas = [reference.area, seen.area];
    let real = |v: &f64| v.is_finite() && *v > 1e-6;
    if !diameters.iter().chain(&areas).all(real) {
        return None;
    }
    Some(Ratio {
        criterion,
        diameters,
        areas,
        diameter: measure::reduction(diameters[1], diameters[0])?,
        area: measure::reduction(areas[1], areas[0])?,
    })
}

fn one(name: &str, by: f64, sizes: [f64; 2], unit: &str) -> String {
    // A larger seen section is a widening with its own ratio, never a narrowing of zero.
    let (word, by) = if by <= -0.5 {
        ("widening", -by)
    } else {
        ("narrowing", by.max(0.0))
    };
    format!(
        "{name} {word} {by:.0}% · {} → {} {unit}",
        fixed(sizes[0], 1),
        fixed(sizes[1], 1)
    )
}

impl Ratio {
    /// The two lines as they are shown and saved.
    pub fn lines(&self) -> [String; 2] {
        [
            one(self.criterion.name(), self.diameter, self.diameters, "mm"),
            one("Area", self.area, self.areas, "mm²"),
        ]
    }
    pub fn short(&self) -> [String; 2] {
        let short = |by: f64| {
            if by <= -0.5 {
                format!("+{:.0}%", -by)
            } else {
                format!("{:.0}%", by.max(0.0))
            }
        };
        [short(self.diameter), short(self.area)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle(d: f64) -> Measures {
        measure::of(&measure::ellipse([0.0; 2], d / 2.0, d / 2.0, 0.0, 720)).unwrap()
    }

    #[test]
    fn eight_to_four_is_fifty_and_seventy_five() {
        let r = ratio(&circle(8.0), &circle(4.0), Criterion::Equivalent).unwrap();
        assert!((r.diameter - 50.0).abs() < 1e-9 && (r.area - 75.0).abs() < 1e-9);
        let [d, a] = r.lines();
        assert_eq!(d, "Equivalent diameter narrowing 50% · 8.0 → 4.0 mm");
        assert_eq!(a, "Area narrowing 75% · 50.3 → 12.6 mm²");
        // The same section twice: nothing, and not a widening of minus zero.
        let same = ratio(&circle(8.0), &circle(8.0), Criterion::Equivalent).unwrap();
        assert_eq!(same.diameter, 0.0);
        assert!(same.lines()[0].contains("narrowing 0% ·"));
    }

    #[test]
    fn a_larger_section_is_a_widening_with_its_ratio() {
        let r = ratio(&circle(4.0), &circle(8.0), Criterion::Equivalent).unwrap();
        assert!((r.diameter + 100.0).abs() < 1e-9 && (r.area + 300.0).abs() < 1e-9);
        let [d, a] = r.lines();
        assert_eq!(d, "Equivalent diameter widening 100% · 4.0 → 8.0 mm");
        assert!(a.starts_with("Area widening 300%"));
    }

    #[test]
    fn an_ellipse_differs_by_criterion_and_says_which() {
        let round = circle(8.0);
        let flat = measure::of(&measure::ellipse([0.0; 2], 4.0, 2.0, 0.3, 720)).unwrap();
        let e = ratio(&round, &flat, Criterion::Equivalent).unwrap();
        let f = ratio(&round, &flat, Criterion::MinFeret).unwrap();
        // Equivalent diameter √(8·4) = 5.66; least width 4. The area is that of the outline.
        assert!((e.diameter - 29.29).abs() < 0.05, "{}", e.diameter);
        assert!((f.diameter - 50.0).abs() < 0.05, "{}", f.diameter);
        assert!((e.area - 50.0).abs() < 0.05 && e.area == f.area);
        assert!(f.lines()[0].starts_with("Min. Feret narrowing 50%"));
    }

    #[test]
    fn nothing_from_a_size_that_is_not_one() {
        let mut none = circle(8.0);
        none.area = 0.0;
        assert_eq!(ratio(&none, &circle(4.0), Criterion::Equivalent), None);
        assert_eq!(ratio(&circle(4.0), &none, Criterion::Equivalent), None);
        let mut bad = circle(8.0);
        bad.equivalent = f64::NAN;
        assert_eq!(ratio(&bad, &circle(4.0), Criterion::Equivalent), None);
        bad.equivalent = f64::INFINITY;
        assert_eq!(ratio(&circle(4.0), &bad, Criterion::Equivalent), None);
    }
}
