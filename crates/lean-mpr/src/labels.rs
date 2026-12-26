//! Direction labels: derived from the real physical direction vector, not hard-coded (C++
//! `directionLabel`).

use lean_geometry::Vec3;

/// The dominant patient directions of the vector, largest to smallest, threshold 0.1 (multi-letter
/// oblique label: `LP`).
/// LPS: +x = L, −x = R, +y = P, −y = A, +z = S, −z = I.
pub fn direction_label(d: Vec3) -> String {
    let mut axes = [
        (d.x.abs(), if d.x >= 0.0 { 'L' } else { 'R' }),
        (d.y.abs(), if d.y >= 0.0 { 'P' } else { 'A' }),
        (d.z.abs(), if d.z >= 0.0 { 'S' } else { 'I' }),
    ];
    axes.sort_by(|a, b| b.0.total_cmp(&a.0));
    axes.iter().filter(|a| a.0 > 0.1).map(|a| a.1).collect()
}

pub fn axis_name(view: usize) -> &'static str {
    match view {
        0 => "Axial",
        1 => "Sagittal",
        _ => "Coronal",
    }
}

/// Edge labels: (left, right, top, bottom). Screen right = `u`, screen down = `v`.
pub fn edge_labels(u: Vec3, v: Vec3) -> [String; 4] {
    [
        direction_label(u * -1.0),
        direction_label(u),
        direction_label(v * -1.0),
        direction_label(v),
    ]
}
