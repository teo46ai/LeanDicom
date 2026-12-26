//! Test program for `tools/roi_reference/compare.py` (not part of the product). For each case line
//! on stdin, it writes the pixel set and statistics of the accelerated scanner. `--fault`: shifts
//! points to prove that the comparison catches a half-pixel error.

use std::io::{BufRead, Write};

use lean_geometry::PixelPoint;
use lean_geometry::roi::{RoiShape, Scale, members, statistics};

fn main() {
    let shift = if std::env::args().any(|a| a == "--fault") {
        0.5
    } else {
        0.0
    };
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("girdi");
        let mut t = line.split_ascii_whitespace();
        let mut word = || t.next().expect("missing field");
        let (id, kind) = (word().to_owned(), word().to_owned());
        let mut number = || word().parse::<f64>().expect("number");
        let (columns, rows) = (number() as usize, number() as usize);
        let (slope, intercept) = (number(), number());
        let (has_pad, pad, limit) = (number() != 0.0, number() as i32, number() as i32);
        let points: Vec<PixelPoint> = (0..number() as usize)
            .map(|_| {
                let (x, y) = (number(), number());
                PixelPoint::new(x + shift, y + shift)
            })
            .collect();
        let values: Vec<i32> = (0..number() as usize).map(|_| number() as i32).collect();
        let shape = match kind.as_str() {
            "R" => RoiShape::Rectangle(points[0], points[1]),
            "E" => RoiShape::Ellipse(points[0], points[1]),
            _ => RoiShape::Polygon(&points),
        };
        let mut set = Vec::new();
        members(columns, rows, shape, || false, |run| set.extend(run)).ok();
        let simple = kind == "P" && lean_geometry::is_simple_polygon(&points);
        write!(
            out,
            "{id} simple {} members {}",
            u8::from(simple),
            set.len()
        )
        .expect("output");
        for i in set {
            write!(out, " {i}").expect("output");
        }
        let scale = Scale {
            slope,
            intercept,
            padding: has_pad.then(|| (pad.min(limit), pad.max(limit))),
        };
        let stats = if values.is_empty() {
            None
        } else {
            statistics(&values, columns, rows, shape, scale, || false).ok()
        };
        match stats {
            Some(s) => writeln!(
                out,
                " stats {} {:?} {:?} {:?} {:?}",
                s.count, s.mean, s.sd, s.min, s.max
            ),
            None => writeln!(out, " stats 0"),
        }
        .expect("output");
    }
}
