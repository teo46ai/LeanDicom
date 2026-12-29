//! The backend boundary. Types of the external library do not leave this module.
//!
//! `Backend` produces only the metadata data set from a byte stream and gives type-independent
//! access to its values. Adding a new reader means implementing these two traits; `lean-geometry`,
//! `lean-pixel` and the viewer layers do not change. Static dispatch: no `Box<dyn>`.

use std::io::Read;

use dicom_core::Tag;
use dicom_core::value::PrimitiveValue;
use dicom_object::{InMemDicomObject, OpenFileOptions};

use crate::error::{DicomError, InvalidReason, Result, TagId};

/// Type-independent access to a metadata data set that has been read.
///
/// The methods report a missing or empty element as `Ok(None)` and a value that cannot be parsed as
/// `Err(InvalidTagValue)`. They do not log raw values.
pub trait Dataset {
    fn has(&self, tag: TagId) -> bool;
    /// Trimmed text. `None` if empty.
    fn text(&self, tag: TagId) -> Result<Option<String>>;
    /// Multi-valued text (separated by `\`).
    fn texts(&self, tag: TagId) -> Result<Option<Vec<String>>>;
    fn int(&self, tag: TagId) -> Result<Option<i64>>;
    fn floats(&self, tag: TagId) -> Result<Option<Vec<f64>>>;
    /// Whether the element is a Sequence with at least one item (a presence test).
    fn has_sequence_items(&self, tag: TagId) -> bool;
    /// AT (tag) values. `None` if empty; `Err(InvalidTagValue)` if it cannot be decoded as AT.
    fn tags(&self, tag: TagId) -> Result<Option<Vec<TagId>>>;
}

pub trait Backend {
    type Data: Dataset;
    /// `stream` holds the bytes from the start of the file (preamble included) up to the PixelData
    /// header, without private elements and without sequences the metadata model does not ask for;
    /// the backend sees nothing beyond this limit.
    fn read_header<R: Read>(&self, stream: R) -> Result<Self::Data>;
}

/// `dicom-rs` (dicom-object 0.10) backend.
#[derive(Debug, Clone, Copy, Default)]
pub struct DicomRs;

pub struct DicomRsData(InMemDicomObject);

fn tag(t: TagId) -> Tag {
    Tag(t.0, t.1)
}

impl Dataset for DicomRsData {
    fn has(&self, t: TagId) -> bool {
        self.0.get(tag(t)).is_some()
    }

    fn text(&self, t: TagId) -> Result<Option<String>> {
        let Some(e) = self.0.get(tag(t)) else {
            return Ok(None);
        };
        let s = e.to_str().map_err(|_| DicomError::InvalidTagValue(t))?;
        let s = s.trim_matches(|c: char| c == ' ' || c == '\0');
        Ok((!s.is_empty()).then(|| s.to_owned()))
    }

    fn texts(&self, t: TagId) -> Result<Option<Vec<String>>> {
        let Some(e) = self.0.get(tag(t)) else {
            return Ok(None);
        };
        let v = e
            .to_multi_str()
            .map_err(|_| DicomError::InvalidTagValue(t))?;
        let v: Vec<String> = v
            .iter()
            .map(|s| s.trim_matches(|c: char| c == ' ' || c == '\0').to_owned())
            .collect();
        Ok((!v.iter().all(String::is_empty) && !v.is_empty()).then_some(v))
    }

    fn int(&self, t: TagId) -> Result<Option<i64>> {
        let Some(e) = self.0.get(tag(t)) else {
            return Ok(None);
        };
        if e.value().multiplicity() == 0 {
            return Ok(None);
        }
        e.to_int::<i64>()
            .map(Some)
            .map_err(|_| DicomError::InvalidTagValue(t))
    }

    fn floats(&self, t: TagId) -> Result<Option<Vec<f64>>> {
        let Some(e) = self.0.get(tag(t)) else {
            return Ok(None);
        };
        if e.value().multiplicity() == 0 {
            return Ok(None);
        }
        e.to_multi_float64()
            .map(Some)
            .map_err(|_| DicomError::InvalidTagValue(t))
    }

    fn has_sequence_items(&self, t: TagId) -> bool {
        debug_assert!(crate::scan::ASKED.contains(&t), "{t:?} is left out");
        self.0
            .get(tag(t))
            .and_then(|e| e.items())
            .is_some_and(|i| !i.is_empty())
    }

    fn tags(&self, t: TagId) -> Result<Option<Vec<TagId>>> {
        let Some(e) = self.0.get(tag(t)) else {
            return Ok(None);
        };
        match e.value().primitive() {
            Some(PrimitiveValue::Empty) => Ok(None),
            Some(PrimitiveValue::Tags(v)) if v.is_empty() => Ok(None),
            Some(PrimitiveValue::Tags(v)) => Ok(Some(v.iter().map(|x| TagId(x.0, x.1)).collect())),
            _ => Err(DicomError::InvalidTagValue(t)),
        }
    }
}

impl Backend for DicomRs {
    type Data = DicomRsData;

    fn read_header<R: Read>(&self, stream: R) -> Result<DicomRsData> {
        let obj = OpenFileOptions::new()
            .read_until(Tag(0x7FE0, 0x0010))
            .from_reader(stream)
            .map_err(|_| DicomError::InvalidDicom(InvalidReason::BackendParse))?;
        Ok(DicomRsData(obj.into_inner()))
    }
}
