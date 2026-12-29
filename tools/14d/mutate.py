"""Puts one deliberate mistake at a time into a temporary copy of the sources and shows that a test
of the volumetry core fails. The copy and its rules are those of tools/14c/mutate.py.

    python tools/14d/mutate.py
"""
import importlib.util
import pathlib
import sys

spec = importlib.util.spec_from_file_location("mutate", pathlib.Path(__file__).parents[1] / "14c" / "mutate.py")
mutate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mutate)

V = "crates/lean-volumetry/src/"
mutate.MISTAKES = [
    ("volume of leaning slices from the spacings", V + "grid.rs", "area.dot(*step).abs()", "area.length() * step.length()"),
    ("one thickness for uneven slices", V + "grid.rs", "area.length() * thickness[z]", "area.length() * thickness[0]"),
    ("slope of the values left out", V + "image.rs", "f64::from(code) * self.slope + self.intercept", "f64::from(code) + 0.0 * self.slope + self.intercept"),
    ("tiles of a block mixed up", V + "mask.rs", "part(0, t % across * TILE[0])", "part(0, t / across * TILE[0])"),
    ("shared tiles taken from the wrong side", V + "mask.rs", "[op(u64::MAX, 0), op(0, u64::MAX),", "[op(0, u64::MAX), op(u64::MAX, 0),"),
    ("erased by hand, taken back by a machine", V + "doc.rs", "want = want.minus(&self.segments[at].veto);", "want = want.clone();"),
    ("a new name counts as saved", V + "doc.rs", "self.saved == self.revision && same()", "self.saved == self.revision && (same() || true)"),
    ("one step undone, the next one lost", V + "doc.rs", "let step = self.future.pop()?;", "let step = self.future.pop()?;\n        self.future.clear();"),
    ("last slice between two drawn ones left out", V + "interpolate.rs", "for at in from + 1..to {", "for at in from + 1..to - 1 {"),
    ("the greatest distance not in millimeters", V + "grow.rs", "let most = limits.reach_mm * limits.reach_mm;", "let most = limits.reach_mm;"),
    ("NIfTI left and right exchanged", V + "nifti.rs", "Some([row(-1.0, |v| v.x), row(-1.0, |v| v.y),", "Some([row(1.0, |v| v.x), row(-1.0, |v| v.y),"),
    ("NIfTI slope left out", V + "nifti.rs", "raw * slope + shift", "raw + 0.0 * slope + shift"),
    ("SEG bits in the wrong order", V + "dicomseg.rs", "data[i / 8] >> (i % 8) & 1", "data[i / 8] >> (7 - i % 8) & 1"),
    ("overlap measured with the wrong set", V + "score.rs", "found.and(truth)", "found.or(truth)"),
    ("surface in a file not fitted", V + "surface.rs", "missing.abs() < mm3 * 1e-4", "missing.abs() < mm3 * 1e4"),
]
mutate.TESTS = ["--release", "-p", "lean-volumetry"]

if __name__ == "__main__":
    sys.exit(mutate.main())
