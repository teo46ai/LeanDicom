//! Synthetic DICOM Part 10 writer. Hand-written and INDEPENDENT of the `dicom-rs` writer
//! (Explicit/Implicit VR Little Endian). No patient data; UIDs are synthetic.
#![allow(dead_code)]

pub mod jpeg;
pub mod jpeg50;
pub mod jpeg_color;
pub mod streams;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

pub const EXPLICIT_LE: &str = "1.2.840.10008.1.2.1";
pub const IMPLICIT_LE: &str = "1.2.840.10008.1.2";
pub const CT_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.2";
pub const MR_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.4";

#[derive(Clone)]
pub struct Synth {
    pub ts: String,
    elements: BTreeMap<(u16, u16), (&'static str, Vec<u8>)>,
    pixel: Option<(&'static str, Vec<u8>)>,
    encapsulated: Option<Vec<u8>>,
    /// Elements written AS IS after the Pixel Data header (BOT, parts, delimiter).
    raw_items: Option<Vec<u8>>,
    pub omit_ts: bool,
}

pub fn pad(mut v: Vec<u8>, with: u8) -> Vec<u8> {
    if v.len() % 2 == 1 {
        v.push(with);
    }
    v
}

impl Synth {
    /// 16-bit unsigned CT, 4x3, valid geometry and calibration.
    pub fn ct() -> Self {
        let mut s = Self {
            ts: EXPLICIT_LE.into(),
            elements: BTreeMap::new(),
            pixel: None,
            encapsulated: None,
            raw_items: None,
            omit_ts: false,
        };
        s.ui(0x0008, 0x0016, CT_SOP_CLASS)
            .ui(0x0008, 0x0018, "1.2.826.0.1.3680043.10.999.1.1")
            .cs(0x0008, 0x0060, "CT")
            .ui(0x0020, 0x000D, "1.2.826.0.1.3680043.10.999.1")
            .ui(0x0020, 0x000E, "1.2.826.0.1.3680043.10.999.1.2")
            .ui(0x0020, 0x0052, "1.2.826.0.1.3680043.10.999.1.3")
            .is(0x0020, 0x0013, "7")
            .ds(0x0020, 0x0032, "-100.5\\20\\30")
            .ds(0x0020, 0x0037, "1\\0\\0\\0\\1\\0")
            .us(0x0028, 0x0002, 1)
            .cs(0x0028, 0x0004, "MONOCHROME2")
            .ds(0x0028, 0x0030, "0.7\\0.9")
            .ds(0x0028, 0x1052, "-1024")
            .ds(0x0028, 0x1053, "1")
            .shape(4, 3, 16, 16, 0);
        let px = s.ramp16(12);
        s.pixel_ow(px);
        s
    }

    /// Rows, columns, BitsAllocated, BitsStored, PixelRepresentation (HighBit = stored-1).
    pub fn shape(&mut self, rows: u16, cols: u16, alloc: u16, stored: u16, rep: u16) -> &mut Self {
        self.us(0x0028, 0x0010, rows)
            .us(0x0028, 0x0011, cols)
            .us(0x0028, 0x0100, alloc)
            .us(0x0028, 0x0101, stored)
            .us(0x0028, 0x0102, stored.wrapping_sub(1))
            .us(0x0028, 0x0103, rep)
    }

    pub fn ramp16(&self, n: usize) -> Vec<u8> {
        (0..n as u16)
            .flat_map(|i| (i * 257 + 3).to_le_bytes())
            .collect()
    }

    pub fn raw(&mut self, g: u16, e: u16, vr: &'static str, v: Vec<u8>) -> &mut Self {
        self.elements.insert((g, e), (vr, v));
        self
    }
    pub fn remove(&mut self, g: u16, e: u16) -> &mut Self {
        self.elements.remove(&(g, e));
        self
    }
    pub fn us(&mut self, g: u16, e: u16, v: u16) -> &mut Self {
        self.raw(g, e, "US", v.to_le_bytes().to_vec())
    }
    pub fn ss(&mut self, g: u16, e: u16, v: i16) -> &mut Self {
        self.raw(g, e, "SS", v.to_le_bytes().to_vec())
    }
    pub fn ds(&mut self, g: u16, e: u16, v: &str) -> &mut Self {
        self.raw(g, e, "DS", pad(v.as_bytes().to_vec(), b' '))
    }
    pub fn is(&mut self, g: u16, e: u16, v: &str) -> &mut Self {
        self.raw(g, e, "IS", pad(v.as_bytes().to_vec(), b' '))
    }
    pub fn cs(&mut self, g: u16, e: u16, v: &str) -> &mut Self {
        self.raw(g, e, "CS", pad(v.as_bytes().to_vec(), b' '))
    }
    pub fn lo(&mut self, g: u16, e: u16, v: &str) -> &mut Self {
        self.raw(g, e, "LO", pad(v.as_bytes().to_vec(), b' '))
    }
    pub fn ui(&mut self, g: u16, e: u16, v: &str) -> &mut Self {
        self.raw(g, e, "UI", pad(v.as_bytes().to_vec(), 0))
    }
    pub fn pixel_ow(&mut self, v: Vec<u8>) -> &mut Self {
        self.pixel = Some(("OW", pad(v, 0)));
        self.raw_items = None;
        self
    }
    pub fn pixel_ob(&mut self, v: Vec<u8>) -> &mut Self {
        self.pixel = Some(("OB", pad(v, 0)));
        self.raw_items = None;
        self
    }
    pub fn no_pixel(&mut self) -> &mut Self {
        self.pixel = None;
        self.encapsulated = None;
        self.raw_items = None;
        self
    }
    /// Encapsulated (undefined length) PixelData: empty offset table + single part.
    pub fn pixel_encapsulated(&mut self, fragment: Vec<u8>) -> &mut Self {
        self.pixel = None;
        self.encapsulated = Some(pad(fragment, 0));
        self.raw_items = None;
        self
    }
    /// Encapsulated PixelData: `items` (including BOT and delimiter) are written as is after the
    /// header.
    pub fn pixel_items(&mut self, items: Vec<u8>) -> &mut Self {
        self.pixel = None;
        self.encapsulated = None;
        self.raw_items = Some(items);
        self
    }
    /// P-bit `codes` (row order) are encoded and written as `.70` with `parts` even-length parts.
    pub fn jpeg_lossless(&mut self, codes: &[u16], parts: usize) -> &mut Self {
        let tag = |e| {
            let v = &self.elements[&(0x0028, e)].1;
            u16::from_le_bytes([v[0], v[1]])
        };
        let (rows, columns, stored) = (tag(0x0010), tag(0x0011), tag(0x0101));
        let data = jpeg::stream(codes, rows, columns, stored as u8, &jpeg::flat());
        let items = jpeg::items(&jpeg::split_even(&data, parts));
        self.transfer_syntax("1.2.840.10008.1.2.4.70")
            .pixel_items(items)
    }
    /// `codes` are encoded for `.57` with `predictor` (1–7), `parts` parts.
    pub fn jpeg_lossless_57(&mut self, codes: &[u16], parts: usize, predictor: u8) -> &mut Self {
        let tag = |e| {
            let v = &self.elements[&(0x0028, e)].1;
            u16::from_le_bytes([v[0], v[1]])
        };
        let (rows, columns, stored) = (tag(0x0010), tag(0x0011), tag(0x0101));
        let data =
            jpeg::stream_predicted(codes, rows, columns, stored as u8, predictor, &jpeg::flat());
        let items = jpeg::items(&jpeg::split_even(&data, parts));
        self.transfer_syntax("1.2.840.10008.1.2.4.57")
            .pixel_items(items)
    }
    /// Converts valid uncompressed 8/16-bit Pixel Data to JPEG Lossless SV1 (3 parts). `broken`:
    /// the stream is cut in half (EOI kept): the "entropy-truncated" refusal.
    pub fn jpeg_lossless_native(&mut self, broken: bool) -> &mut Self {
        self.jpeg_lossless_native_with(1, broken)
    }
    /// The same conversion with `.57` (Process 14) and `predictor` (1–7); a predictor other than 1
    /// is invalid in `.70`.
    pub fn jpeg_lossless_57_native(&mut self, predictor: u8, broken: bool) -> &mut Self {
        self.jpeg_lossless_native_with(predictor, broken)
            .transfer_syntax("1.2.840.10008.1.2.4.57")
    }
    fn jpeg_lossless_native_with(&mut self, predictor: u8, broken: bool) -> &mut Self {
        let tag = |e| {
            let v = &self.elements[&(0x0028, e)].1;
            u16::from_le_bytes([v[0], v[1]])
        };
        let (rows, columns, alloc, stored) = (tag(0x0010), tag(0x0011), tag(0x0100), tag(0x0101));
        let (_, native) = self.pixel.take().expect("uncompressed pixel");
        let mask = ((1u32 << stored) - 1) as u16;
        let n = usize::from(rows) * usize::from(columns);
        let codes: Vec<u16> = if alloc == 16 {
            (0..n)
                .map(|i| u16::from_le_bytes([native[2 * i], native[2 * i + 1]]) & mask)
                .collect()
        } else {
            (0..n).map(|i| u16::from(native[i]) & mask).collect()
        };
        let mut data = jpeg::stream_predicted(
            &codes,
            rows,
            columns,
            stored as u8,
            predictor,
            &jpeg::flat(),
        );
        if broken {
            let keep = data.len() / 2;
            data.splice(keep..data.len() - 2, []);
        }
        let items = jpeg::items(&jpeg::split_even(&data, 3));
        self.transfer_syntax("1.2.840.10008.1.2.4.70")
            .pixel_items(items)
    }
    /// Converts valid uncompressed 8-bit Pixel Data to `.50` JPEG Baseline (asymmetric
    /// quantization, `parts` even-length parts). `broken`: entropy is cut in half (EOI kept).
    pub fn jpeg_baseline_native(&mut self, parts: usize, broken: bool) -> &mut Self {
        let tag = |e| {
            let v = &self.elements[&(0x0028, e)].1;
            u16::from_le_bytes([v[0], v[1]])
        };
        let (rows, columns) = (tag(0x0010), tag(0x0011));
        let (_, native) = self.pixel.take().expect("uncompressed pixel");
        let n = usize::from(rows) * usize::from(columns);
        let mut data = jpeg50::encode(&native[..n], columns, rows, &jpeg50::quant());
        if broken {
            let keep = data.len() * 3 / 4;
            data.splice(keep..data.len() - 2, []);
        }
        self.jpeg_baseline(&data, parts)
    }
    /// A ready `.50` stream with `parts` even-length parts (last part padded with `00` if needed).
    pub fn jpeg_baseline(&mut self, data: &[u8], parts: usize) -> &mut Self {
        let items = jpeg::items(&jpeg::split_even(data, parts));
        self.transfer_syntax("1.2.840.10008.1.2.4.50")
            .pixel_items(items)
    }
    /// Converts valid uncompressed 8/16-bit Pixel Data to RLE Lossless (runs row by row). `broken`:
    /// the first repeat run exceeds the row boundary.
    pub fn rle(&mut self, broken: bool) -> &mut Self {
        let tag = |e| {
            let v = &self.elements[&(0x0028, e)].1;
            usize::from(u16::from_le_bytes([v[0], v[1]]))
        };
        let (rows, columns, bytes) = (tag(0x0010), tag(0x0011), tag(0x0100) / 8);
        let (_, native) = self.pixel.take().expect("uncompressed pixel");
        let segments: Vec<Vec<u8>> = (0..bytes)
            .map(|index| {
                // Segment 0 most significant byte.
                let plane: Vec<u8> = (0..rows * columns)
                    .map(|i| native[i * bytes + bytes - 1 - index])
                    .collect();
                let mut out = Vec::new();
                if broken {
                    out.extend([129, 0]);
                }
                for row in plane.chunks(columns) {
                    let mut at = 0;
                    while at < row.len() {
                        let run = row[at..]
                            .iter()
                            .take(128)
                            .take_while(|&&b| b == row[at])
                            .count();
                        if run > 1 {
                            out.extend([(257 - run) as u8, row[at]]);
                            at += run;
                        } else {
                            out.extend([0, row[at]]);
                            at += 1;
                        }
                    }
                }
                if out.len() % 2 == 1 {
                    out.push(0);
                }
                out
            })
            .collect();
        let mut words = [0u32; 16];
        words[0] = bytes as u32;
        let mut at = 64;
        for (i, s) in segments.iter().enumerate() {
            words[i + 1] = at;
            at += s.len() as u32;
        }
        let mut fragment: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        segments.iter().for_each(|s| fragment.extend_from_slice(s));
        self.transfer_syntax("1.2.840.10008.1.2.5")
            .pixel_encapsulated(fragment)
    }
    /// Color RLE Lossless: `frames` holds interleaved 8-bit components, one entry per frame; each
    /// frame becomes one fragment of three segments (component order). `table`: a Basic Offset
    /// Table with one entry per frame, otherwise an empty one.
    pub fn rle_color(&mut self, frames: &[Vec<u8>], table: bool) -> &mut Self {
        let v = &self.elements[&(0x0028, 0x0011)].1;
        let columns = usize::from(u16::from_le_bytes([v[0], v[1]]));
        let parts: Vec<Vec<u8>> = frames.iter().map(|f| rle_frame(f, columns)).collect();
        let one: Vec<Vec<Vec<u8>>> = parts.into_iter().map(|p| vec![p]).collect();
        self.transfer_syntax("1.2.840.10008.1.2.5")
            .pixel_items(clip_items(&one, table))
    }
    /// Color `.50`: one complete JPEG stream per frame, each split into `parts` fragments.
    pub fn jpeg_color(&mut self, frames: &[Vec<u8>], parts: usize, table: bool) -> &mut Self {
        let split: Vec<Vec<Vec<u8>>> = frames.iter().map(|f| jpeg::split_even(f, parts)).collect();
        self.transfer_syntax("1.2.840.10008.1.2.4.50")
            .pixel_items(clip_items(&split, table))
    }
    pub fn transfer_syntax(&mut self, uid: &str) -> &mut Self {
        self.ts = uid.into();
        self
    }

    fn put(out: &mut Vec<u8>, g: u16, e: u16, vr: &str, v: &[u8], implicit: bool) {
        out.extend_from_slice(&g.to_le_bytes());
        out.extend_from_slice(&e.to_le_bytes());
        if implicit {
            out.extend_from_slice(&(v.len() as u32).to_le_bytes());
        } else if matches!(
            vr,
            "OB" | "OW" | "OF" | "SQ" | "UN" | "UT" | "OD" | "OL" | "OV" | "UC" | "UR"
        ) {
            out.extend_from_slice(vr.as_bytes());
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(&(v.len() as u32).to_le_bytes());
        } else {
            out.extend_from_slice(vr.as_bytes());
            out.extend_from_slice(&(v.len() as u16).to_le_bytes());
        }
        out.extend_from_slice(v);
    }

    /// Data set body (without Part 10 meta).
    pub fn dataset_bytes(&self) -> Vec<u8> {
        let implicit = self.ts == IMPLICIT_LE;
        let mut out = Vec::new();
        for (&(g, e), (vr, v)) in &self.elements {
            Self::put(&mut out, g, e, vr, v, implicit);
        }
        if let Some((vr, v)) = &self.pixel {
            Self::put(&mut out, 0x7FE0, 0x0010, vr, v, implicit);
        }
        if let Some(items) = &self.raw_items {
            out.extend_from_slice(&[
                0xE0, 0x7F, 0x10, 0x00, b'O', b'B', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
            ]);
            out.extend_from_slice(items);
        }
        if let Some(frag) = &self.encapsulated {
            out.extend_from_slice(&[
                0xE0, 0x7F, 0x10, 0x00, b'O', b'B', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
            ]);
            out.extend_from_slice(&[0xFE, 0xFF, 0x00, 0xE0, 0, 0, 0, 0]);
            out.extend_from_slice(&[0xFE, 0xFF, 0x00, 0xE0]);
            out.extend_from_slice(&(frag.len() as u32).to_le_bytes());
            out.extend_from_slice(frag);
            out.extend_from_slice(&[0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0]);
        }
        out
    }

    /// Complete Part 10 file.
    pub fn build(&self) -> Vec<u8> {
        let uid = |g: u16, e: u16| {
            self.elements
                .get(&(g, e))
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| pad(b"1.2.3".to_vec(), 0))
        };
        let mut meta = Vec::new();
        Self::put(&mut meta, 2, 1, "OB", &[0, 1], false);
        Self::put(&mut meta, 2, 2, "UI", &uid(0x0008, 0x0016), false);
        Self::put(&mut meta, 2, 3, "UI", &uid(0x0008, 0x0018), false);
        if !self.omit_ts {
            Self::put(
                &mut meta,
                2,
                0x10,
                "UI",
                &pad(self.ts.as_bytes().to_vec(), 0),
                false,
            );
        }
        Self::put(
            &mut meta,
            2,
            0x12,
            "UI",
            &pad(b"1.2.826.0.1.3680043.10.999".to_vec(), 0),
            false,
        );
        let mut out = vec![0u8; 128];
        out.extend_from_slice(b"DICM");
        Self::put(
            &mut out,
            2,
            0,
            "UL",
            &(meta.len() as u32).to_le_bytes(),
            false,
        );
        out.extend_from_slice(&meta);
        out.extend_from_slice(&self.dataset_bytes());
        out
    }

    pub fn write_temp(&self) -> TempFile {
        TempFile::new(&self.build())
    }
}

/// PackBits per row, header and three segments (PS3.5 Annex G).
pub fn rle_frame(px: &[u8], columns: usize) -> Vec<u8> {
    let mut words = [0u32; 16];
    words[0] = 3;
    let mut body = Vec::new();
    for c in 0..3 {
        words[c + 1] = 64 + body.len() as u32;
        let plane: Vec<u8> = px[c..].iter().step_by(3).copied().collect();
        for row in plane.chunks(columns) {
            let mut at = 0;
            while at < row.len() {
                let same = |i: usize| {
                    row[i..]
                        .iter()
                        .take(128)
                        .take_while(|&&b| b == row[i])
                        .count()
                };
                let run = same(at);
                if run > 2 {
                    body.extend([(257 - run) as u8, row[at]]);
                    at += run;
                } else {
                    let end = (at + 1..row.len().min(at + 128))
                        .find(|&i| same(i) > 2)
                        .unwrap_or(row.len().min(at + 128));
                    body.push((end - at - 1) as u8);
                    body.extend_from_slice(&row[at..end]);
                    at = end;
                }
            }
        }
        if body.len() % 2 == 1 {
            body.push(0);
        }
    }
    words
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .chain(body)
        .collect()
}

/// Encapsulated value: offset table, the fragments of every frame, delimiter.
pub fn clip_items(frames: &[Vec<Vec<u8>>], table: bool) -> Vec<u8> {
    let item = |v: &[u8]| {
        let mut out = vec![0xFE, 0xFF, 0x00, 0xE0];
        out.extend((v.len() as u32).to_le_bytes());
        out.extend_from_slice(v);
        out
    };
    let mut offsets = Vec::new();
    let mut body = Vec::new();
    for f in frames {
        offsets.extend((body.len() as u32).to_le_bytes());
        f.iter().for_each(|part| body.extend(item(part)));
    }
    let mut out = item(if table { &offsets } else { &[] });
    out.extend(body);
    out.extend([0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0]);
    out
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Temporary file; removed when dropped.
pub struct TempFile {
    pub path: PathBuf,
}

impl TempFile {
    pub fn new(bytes: &[u8]) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("lean-dicom-test-{}-{n}.dcm", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        Self { path }
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn read(bytes: &[u8]) -> lean_dicom::Result<lean_dicom::DicomMetadata> {
    lean_dicom::DicomReader::default()
        .read_metadata_from(std::io::Cursor::new(bytes.to_vec()), bytes.len() as u64)
        .map(|(m, _)| m)
}

pub fn decode(
    bytes: &[u8],
) -> lean_dicom::Result<(lean_dicom::DicomMetadata, lean_dicom::DecodedFrame)> {
    let r = lean_dicom::DicomReader::default();
    let (m, _) = r.read_metadata_from(std::io::Cursor::new(bytes.to_vec()), bytes.len() as u64)?;
    let f = r.decode_frame_from(std::io::Cursor::new(bytes.to_vec()), bytes.len() as u64, &m)?;
    Ok((m, f))
}
