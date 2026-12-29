//! Surfaces and tables for other programs.
//!
//! Surfaces are in patient coordinates of DICOM (LPS), millimeters. STL cannot say so itself:
//! its header names it, and the program that opens it has to be told.

use std::fmt::Write as _;
use std::io::{self, Write};

use lean_geometry::Vec3;

use crate::measure::{Shape, Values};

pub struct Solid<'a> {
    pub name: &'a str,
    pub color: [u8; 3],
    /// Relative to `origin`.
    pub at: Vec<Vec3>,
    pub faces: Vec<[u32; 3]>,
}

pub fn stl(mut to: impl Write, s: &Solid<'_>, origin: Vec3) -> io::Result<()> {
    let mut head = [b' '; 80];
    let text = b"LeanDicom surface; millimeters; SPACE=LPS";
    head[..text.len()].copy_from_slice(text);
    to.write_all(&head)?;
    to.write_all(&(s.faces.len() as u32).to_le_bytes())?;
    let mut out = Vec::with_capacity(50 * 4096);
    for t in &s.faces {
        let p = t.map(|i| s.at[i as usize]);
        let n = (p[1] - p[0]).cross(p[2] - p[0]);
        let n = n * (1.0 / n.length().max(1e-12));
        for v in [n, p[0] + origin, p[1] + origin, p[2] + origin] {
            for c in [v.x, v.y, v.z] {
                out.extend((c as f32).to_le_bytes());
            }
        }
        out.extend([0, 0]);
        if out.len() >= 50 * 4096 {
            to.write_all(&out)?;
            out.clear();
        }
    }
    to.write_all(&out)?;
    to.flush()
}

/// Names of a file without anything that could end a line or a word early.
fn word(s: &str) -> String {
    let w: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if w.is_empty() { "segment".into() } else { w }
}

pub fn obj(mut to: impl Write, solids: &[Solid<'_>], origin: Vec3) -> io::Result<()> {
    let mut out = String::from("# LeanDicom surface; millimeters; SPACE=LPS\n");
    let mut first = 1;
    for (k, s) in solids.iter().enumerate() {
        let c = s.color.map(|v| f64::from(v) / 255.0);
        let _ = writeln!(out, "o {}_{}", k + 1, word(s.name));
        for p in &s.at {
            let p = *p + origin;
            let _ = writeln!(
                out,
                "v {:.4} {:.4} {:.4} {:.3} {:.3} {:.3}",
                p.x, p.y, p.z, c[0], c[1], c[2]
            );
            if out.len() > 1 << 20 {
                to.write_all(out.as_bytes())?;
                out.clear();
            }
        }
        for f in &s.faces {
            let [a, b, c] = f.map(|i| i + first);
            let _ = writeln!(out, "f {a} {b} {c}");
            if out.len() > 1 << 20 {
                to.write_all(out.as_bytes())?;
                out.clear();
            }
        }
        first += s.at.len() as u32;
    }
    to.write_all(out.as_bytes())?;
    to.flush()
}

pub fn ply(mut to: impl Write, solids: &[Solid<'_>], origin: Vec3) -> io::Result<()> {
    let (v, f) = solids
        .iter()
        .fold((0, 0), |a, s| (a.0 + s.at.len(), a.1 + s.faces.len()));
    write!(
        to,
        "ply\nformat binary_little_endian 1.0\ncomment LeanDicom surface; millimeters; SPACE=LPS\n\
         element vertex {v}\nproperty float x\nproperty float y\nproperty float z\n\
         property uchar red\nproperty uchar green\nproperty uchar blue\n\
         element face {f}\nproperty list uchar uint vertex_indices\nend_header\n"
    )?;
    let mut out = Vec::new();
    for s in solids {
        for p in &s.at {
            let p = *p + origin;
            for c in [p.x, p.y, p.z] {
                out.extend((c as f32).to_le_bytes());
            }
            out.extend(s.color);
        }
        to.write_all(&out)?;
        out.clear();
    }
    let mut first = 0;
    for s in solids {
        for f in &s.faces {
            out.push(3);
            for i in f {
                out.extend((i + first).to_le_bytes());
            }
        }
        to.write_all(&out)?;
        out.clear();
        first += s.at.len() as u32;
    }
    to.flush()
}

/// One segment in a table.
pub struct Row<'a> {
    pub name: &'a str,
    pub group: &'a str,
    pub label: u32,
    /// `None`: the volume could not be measured, and why.
    pub shape: Result<&'a Shape, &'a str>,
    pub values: Option<&'a Values>,
}

/// Text for a cell. A leading sign that a spreadsheet would run as a formula gets a quote.
pub fn cell(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{s}")
    } else {
        s.to_owned()
    };
    if s.contains([',', '"', '\n', '\r', ';']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// Comma-separated, a decimal point, units in the first line. `unit` is that of the values.
pub fn csv(rows: &[Row<'_>], unit: &str) -> String {
    let mut out = String::from(
        "Label,Segment,Group,Volume (mL),Volume (mm3),Voxels,Surface area (mm2),\
         Longest diameter (mm),Size X (mm),Size Y (mm),Size Z (mm),Center X (mm),Center Y (mm),\
         Center Z (mm),Largest slice,Largest slice area (mm2),",
    );
    for v in ["Mean", "SD", "Median", "Min", "Max", "P5", "P95"] {
        let _ = write!(out, "{v} ({unit}),");
    }
    out.push_str("Voxels without value,Note\n");
    for r in rows {
        let _ = write!(out, "{},{},{},", r.label, cell(r.name), cell(r.group));
        match r.shape {
            Ok(s) => {
                let _ = write!(
                    out,
                    "{:.4},{:.2},{},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{},{:.2},",
                    s.ml(),
                    s.mm3,
                    s.voxels,
                    s.area_mm2,
                    s.longest_mm,
                    s.size_mm[0],
                    s.size_mm[1],
                    s.size_mm[2],
                    s.center.x,
                    s.center.y,
                    s.center.z,
                    s.widest.0 + 1,
                    s.widest.1
                );
            }
            Err(_) => out.push_str(&",".repeat(13)),
        }
        match r.values {
            Some(v) => {
                let _ = write!(
                    out,
                    "{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{},",
                    v.mean,
                    v.deviation,
                    v.median,
                    v.min,
                    v.max,
                    v.percentiles[0],
                    v.percentiles[3],
                    v.padding
                );
            }
            None => out.push_str(&",".repeat(8)),
        }
        out.push_str(&cell(r.shape.err().unwrap_or("")));
        out.push('\n');
    }
    out
}

/// A text as JSON writes it.
pub fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 32 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn json(rows: &[Row<'_>], unit: &str, notes: &[(&str, String)]) -> String {
    let mut out = String::from("{\n");
    for (k, v) in notes {
        let _ = writeln!(out, "  {}: {},", quoted(k), quoted(v));
    }
    let _ = writeln!(
        out,
        "  \"value_unit\": {},\n  \"segments\": [",
        quoted(unit)
    );
    for (i, r) in rows.iter().enumerate() {
        let _ = write!(
            out,
            "    {{\"label\": {}, \"name\": {}, \"group\": {}",
            r.label,
            quoted(r.name),
            quoted(r.group)
        );
        match r.shape {
            Ok(s) => {
                let _ = write!(
                    out,
                    ", \"volume_ml\": {:.4}, \"volume_mm3\": {:.3}, \"voxels\": {}, \
                     \"surface_area_mm2\": {:.3}, \"longest_diameter_mm\": {:.3}, \
                     \"size_mm\": [{:.3}, {:.3}, {:.3}], \"center_lps_mm\": [{:.3}, {:.3}, {:.3}], \
                     \"largest_slice\": {}, \"largest_slice_area_mm2\": {:.3}",
                    s.ml(),
                    s.mm3,
                    s.voxels,
                    s.area_mm2,
                    s.longest_mm,
                    s.size_mm[0],
                    s.size_mm[1],
                    s.size_mm[2],
                    s.center.x,
                    s.center.y,
                    s.center.z,
                    s.widest.0 + 1,
                    s.widest.1
                );
            }
            Err(why) => {
                let _ = write!(out, ", \"not_measured\": {}", quoted(why));
            }
        }
        if let Some(v) = r.values {
            let _ = write!(
                out,
                ", \"values\": {{\"mean\": {:.4}, \"sd\": {:.4}, \"median\": {:.4}, \"min\": {:.4}, \
                 \"max\": {:.4}, \"p5\": {:.4}, \"p25\": {:.4}, \"p75\": {:.4}, \"p95\": {:.4}, \
                 \"voxels_without_value\": {}}}",
                v.mean,
                v.deviation,
                v.median,
                v.min,
                v.max,
                v.percentiles[0],
                v.percentiles[1],
                v.percentiles[2],
                v.percentiles[3],
                v.padding
            );
        }
        out.push_str(if i + 1 < rows.len() { "},\n" } else { "}\n" });
    }
    out.push_str("  ]\n}\n");
    out
}
