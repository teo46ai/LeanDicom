//! Validation of path text from the clipboard (safe code; the real and fake clipboards use the same
//! path).
//!
//! The input is a bounded UTF-16 buffer. NUL is searched for only inside this buffer. Error
//! messages do not contain the content (the path).

/// Windows long path limit (UTF-16 units, excluding NUL).
pub const MAX_UNITS: usize = 32_767;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathTextError {
    /// Empty or whitespace only.
    Empty,
    /// Exceeds the [`MAX_UNITS`] limit.
    TooLarge,
    /// No NUL within the limit, invalid UTF-16, a control character, or a single/inner quote mark.
    Malformed,
    /// More than one line.
    MultiLine,
}

impl PathTextError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "No path on the clipboard (text is empty).",
            Self::TooLarge => "The clipboard text is too long for a folder path.",
            Self::Malformed => "The clipboard text is not a valid folder path.",
            Self::MultiLine => {
                "The clipboard text has more than one line; copy a single folder path."
            }
        }
    }
}

/// `units`: the whole buffer (including the trailing NUL). Leading/trailing whitespace and a single
/// line ending are removed; matching double quotes at the start and end, as in the Windows "Copy as
/// path" format, are removed.
pub fn clean(units: &[u16]) -> Result<String, PathTextError> {
    let end = units
        .iter()
        .position(|&u| u == 0)
        .ok_or(PathTextError::Malformed)?;
    let body = &units[..end];
    if body.len() > MAX_UNITS {
        return Err(PathTextError::TooLarge);
    }
    let text = String::from_utf16(body).map_err(|_| PathTextError::Malformed)?;
    let text = text.trim();
    if text.contains(['\r', '\n']) {
        return Err(PathTextError::MultiLine);
    }
    let text = match text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        Some(inner) => inner,
        None => text,
    };
    if text.contains('"') || text.chars().any(char::is_control) {
        return Err(PathTextError::Malformed);
    }
    if text.trim().is_empty() {
        return Err(PathTextError::Empty);
    }
    Ok(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    #[test]
    fn quoted_turkish_path_is_kept_lossless() {
        let p = r#""C:\Sentetik klasör\ğüşİıÖç 01""#;
        assert_eq!(clean(&units(p)).unwrap(), r"C:\Sentetik klasör\ğüşİıÖç 01");
        assert_eq!(clean(&units("  D:\\a b\r\n")).unwrap(), "D:\\a b");
        // Astral characters (surrogate pairs) are kept losslessly.
        assert_eq!(clean(&units("C:\\x😀")).unwrap(), "C:\\x😀");
    }

    #[test]
    fn invalid_text_is_rejected() {
        assert_eq!(
            clean(&units("C:\\a\r\nC:\\b")),
            Err(PathTextError::MultiLine)
        );
        assert_eq!(clean(&units("   ")), Err(PathTextError::Empty));
        assert_eq!(clean(&units("\"\"")), Err(PathTextError::Empty));
        assert_eq!(clean(&units("\"C:\\a")), Err(PathTextError::Malformed));
        assert_eq!(clean(&units("C:\\a\tb")), Err(PathTextError::Malformed));
        // No NUL: not searched outside the limit.
        assert_eq!(
            clean(&[b'C' as u16, b':' as u16]),
            Err(PathTextError::Malformed)
        );
        // Unpaired surrogate.
        assert_eq!(clean(&[0xD800, 0]), Err(PathTextError::Malformed));
        let long: Vec<u16> = std::iter::repeat_n(b'a' as u16, MAX_UNITS + 1)
            .chain([0])
            .collect();
        assert_eq!(clean(&long), Err(PathTextError::TooLarge));
    }

    #[test]
    fn nul_ends_the_text_inside_the_buffer() {
        let mut u = units("C:\\a");
        u.extend([b'x' as u16, b'y' as u16]);
        assert_eq!(clean(&u).unwrap(), "C:\\a");
    }
}
