//! Zero-tolerance comparison. A geometry/length mismatch is an error BEFORE the pixel comparison.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    pub wrong: usize,
    pub max_abs: u32,
    /// First differing pixel: (column, row, expected, got).
    pub first: Option<(usize, usize, u32, u32)>,
}

/// `bpp` 1 (Gray8) or 2 (little-endian Gray16).
pub fn diff(
    expected: &[u8],
    actual: &[u8],
    columns: usize,
    rows: usize,
    bpp: usize,
) -> Result<Diff, String> {
    if !matches!(bpp, 1 | 2) {
        return Err(format!("format: {bpp} bytes/pixel"));
    }
    let len = columns
        .checked_mul(rows)
        .and_then(|n| n.checked_mul(bpp))
        .ok_or("geometry overflow")?;
    if expected.len() != len || actual.len() != len || len == 0 {
        return Err(format!(
            "length: {columns}x{rows}x{bpp}={len}, expected {}, got {}",
            expected.len(),
            actual.len()
        ));
    }
    let value = |p: &[u8]| p.iter().rev().fold(0u32, |v, &b| (v << 8) | u32::from(b));
    let mut out = Diff {
        wrong: 0,
        max_abs: 0,
        first: None,
    };
    for (i, (e, a)) in expected
        .chunks_exact(bpp)
        .zip(actual.chunks_exact(bpp))
        .enumerate()
    {
        let (e, a) = (value(e), value(a));
        if e != a {
            out.wrong += 1;
            out.max_abs = out.max_abs.max(e.abs_diff(a));
            out.first.get_or_insert((i % columns, i / columns, e, a));
        }
    }
    Ok(out)
}
