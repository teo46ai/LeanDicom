//! Synthetic input for the file-I/O-free grouping measurement (used only by
//! `examples/index_bench.rs`).
#![doc(hidden)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use lean_dicom::{Calibration, TransferSyntax};
use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};

use crate::grouping::finalize;
use crate::identity::{Collected, Common, Ids, Interner};
use crate::model::StackClass;
use crate::progress::ScanId;

pub struct SyntheticTiming {
    pub instances: usize,
    pub regular_volumes: usize,
    pub total: Duration,
    pub grouping: Duration,
    pub sorting: Duration,
}

/// `series` series × `per_series` axial slices; records come in a deterministically shuffled order.
pub fn synthetic_grouping(series: usize, per_series: usize) -> SyntheticTiming {
    let mut names = Interner::default();
    let class = names.intern("1.2.840.10008.5.1.4.1.1.2".into()).0;
    let image_type = names.intern("ORIGINAL\\PRIMARY\\AXIAL".into()).0;
    let modality = names.intern("CT".into()).0;
    let study = names.intern("1.2.3.1".into()).0;
    let mut items = Vec::with_capacity(series * per_series);
    for s in 0..series {
        let series_sym = names.intern(format!("1.2.3.1.{s}").into()).0;
        for k in 0..per_series {
            let plane = ImagePlane::new(
                PatientPoint::new(0.0, 0.0, k as f64 * 1.5),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                PixelSpacing::from_dicom([0.5, 0.5]),
                512,
                512,
            )
            .ok();
            let source = crate::model::SourceId(items.len() as u32);
            items.push(Collected {
                source,
                path: PathBuf::from(format!("series{s:04}/img{k:05}.dcm")),
                file_size: 524_966,
                modified: None,
                ids: Ids {
                    study: Some(study),
                    series: Some(series_sym),
                    sop_class: Some(class),
                    frame_ref: None,
                    modality: Some(modality),
                    image_type,
                },
                common: Common {
                    sop: Some(format!("1.2.3.1.{s}.{k}").into()),
                    photometric: "MONOCHROME2",
                    rows: 512,
                    columns: 512,
                    samples: 1,
                    bits_allocated: 16,
                    bits_stored: 16,
                    high_bit: 15,
                    pixel_representation: 0,
                    spacing: Some([0.5, 0.5]),
                    echo: None,
                    temporal: None,
                    b_value: None,
                    decodable: true,
                    refusal: None,
                    frames: 1,
                    transfer_syntax: TransferSyntax::ExplicitVrLittleEndian,
                    plane,
                    geometry_problem: None,
                    calibration: Calibration::default(),
                    series_number: Some(s as i64),
                    description: None,
                    protocol: None,
                    instance_number: Some(k as i64 + 1),
                    acquisition_number: None,
                    echo_time: None,
                    trigger_time: None,
                    acquisition_time_s: None,
                    acquired: None,
                    patient: lean_dicom::PatientGroup::Missing,
                    study_date: None,
                    hu_units: false,
                    demographics: Default::default(),
                    acquisition: Default::default(),
                    study_time: None,
                    enhanced: None,
                    object_frames: 1,
                },
            });
        }
    }
    // Deterministic shuffle (LCG): independence from arrival order is also measured.
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    for i in (1..items.len()).rev() {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        items.swap(i, (x >> 33) as usize % (i + 1));
    }
    let n = items.len();
    let t = Instant::now();
    let (index, times) = finalize(ScanId(0), items, &names);
    let total = t.elapsed();
    let regular_volumes = index
        .candidates()
        .filter(|c| c.class == StackClass::RegularVolumeCandidate)
        .count();
    SyntheticTiming {
        instances: n,
        regular_volumes,
        total,
        grouping: times.grouping,
        sorting: times.sorting,
    }
}

pub struct AnalysisBench {
    pub instances: usize,
    pub candidates: usize,
    pub groups: usize,
    pub relationships: usize,
    pub volume_candidates: usize,
    pub basic_grouping: Duration,
    pub stats: crate::series::AnalysisStats,
}

struct Gen<'a> {
    names: &'a mut Interner,
    items: Vec<Collected>,
    counter: u64,
}

struct Spec {
    study: usize,
    series: usize,
    image_type: &'static str,
    echo: Option<i64>,
    temporal: Option<i64>,
    echo_time: Option<f64>,
    acq: Option<i64>,
    modality: &'static str,
}

impl Gen<'_> {
    fn add(&mut self, sp: &Spec, k: usize, plane: Option<ImagePlane>, frame: &str) {
        let n = &mut *self.names;
        let ids = Ids {
            study: Some(n.intern(format!("1.9.{}", sp.study).into()).0),
            series: Some(n.intern(format!("1.9.{}.{}", sp.study, sp.series).into()).0),
            sop_class: Some(n.intern("1.2.840.10008.5.1.4.1.1.4".into()).0),
            frame_ref: Some(n.intern(format!("1.9.{}.for.{frame}", sp.study).into()).0),
            modality: Some(n.intern(sp.modality.into()).0),
            image_type: n.intern(sp.image_type.into()).0,
        };
        self.counter += 1;
        let source = crate::model::SourceId(self.items.len() as u32);
        self.items.push(Collected {
            source,
            path: PathBuf::from(format!("s{}/{}/{k}.dcm", sp.study, sp.series)),
            file_size: 40_000,
            modified: None,
            ids,
            common: Common {
                sop: Some(format!("1.9.{}.{}.{}.{}", sp.study, sp.series, k, self.counter).into()),
                photometric: "MONOCHROME2",
                rows: 256,
                columns: 256,
                samples: 1,
                bits_allocated: 16,
                bits_stored: 12,
                high_bit: 11,
                pixel_representation: 0,
                spacing: Some([0.9, 0.9]),
                echo: sp.echo,
                temporal: sp.temporal,
                b_value: None,
                decodable: true,
                refusal: None,
                frames: 1,
                transfer_syntax: TransferSyntax::ExplicitVrLittleEndian,
                plane,
                geometry_problem: None,
                calibration: Calibration::default(),
                series_number: Some(sp.series as i64),
                description: None,
                protocol: None,
                instance_number: Some(k as i64 + 1),
                acquisition_number: sp.acq,
                echo_time: sp.echo_time,
                trigger_time: None,
                acquisition_time_s: None,
                acquired: None,
                patient: lean_dicom::PatientGroup::Missing,
                study_date: None,
                hu_units: false,
                demographics: Default::default(),
                acquisition: Default::default(),
                study_time: None,
                enhanced: None,
                object_frames: 1,
            },
        });
    }
}

fn plane(o: [f64; 3], x: [f64; 3], y: [f64; 3]) -> Option<ImagePlane> {
    ImagePlane::new(
        PatientPoint::new(o[0], o[1], o[2]),
        Vec3::new(x[0], x[1], x[2]),
        Vec3::new(y[0], y[1], y[2]),
        PixelSpacing::from_dicom([0.9, 0.9]),
        256,
        256,
    )
    .ok()
}

/// Measurement of advanced analysis without disk I/O. `many_series_one_study`: many short series
/// under one study.
pub fn synthetic_analysis(target: usize, many_series_one_study: bool) -> AnalysisBench {
    let mut names = Interner::default();
    let mut g = Gen {
        names: &mut names,
        items: Vec::new(),
        counter: 0,
    };
    let ax = "ORIGINAL\\PRIMARY\\AXIAL";
    let (mut study, mut series) = (0usize, 0usize);
    let mut kind = 0usize;
    while g.items.len() < target {
        if !many_series_one_study && series % 12 == 0 {
            study += 1;
        }
        if many_series_one_study {
            study = 1;
        }
        series += 1;
        let base = Spec {
            study,
            series,
            image_type: ax,
            echo: None,
            temporal: None,
            echo_time: None,
            acq: None,
            modality: "MR",
        };
        let x = [1.0, 0.0, 0.0];
        let y = [0.0, 1.0, 0.0];
        if many_series_one_study {
            // Each series: 20 slices, same orientation; spread over 7 position bands
            // (continuity/matching candidates).
            let z0 = (series % 7) as f64 * 200.0 + (series / 7) as f64 * 0.7;
            for k in 0..20 {
                g.add(&base, k, plane([0.0, 0.0, z0 + k as f64 * 3.0], x, y), "a");
            }
            continue;
        }
        match kind % 7 {
            0 => {
                // CT 200 slices
                for k in 0..200 {
                    g.add(
                        &Spec {
                            modality: "CT",
                            ..base
                        },
                        k,
                        plane([0.0, 0.0, k as f64 * 1.25], x, y),
                        "a",
                    );
                }
            }
            1 => {
                // dynamic MR 4 phase x 40
                for p in 1..=4 {
                    for k in 0..40 {
                        g.add(
                            &Spec {
                                temporal: Some(p),
                                acq: Some(p),
                                ..base
                            },
                            (p as usize - 1) * 40 + k,
                            plane([0.0, 0.0, k as f64 * 4.0], x, y),
                            "a",
                        );
                    }
                }
            }
            2 => {
                // double echo 2 x 30
                for e in 1..=2 {
                    for k in 0..30 {
                        g.add(
                            &Spec {
                                echo: Some(e),
                                echo_time: Some(e as f64 * 4.6),
                                ..base
                            },
                            (e as usize - 1) * 30 + k,
                            plane([0.0, 0.0, k as f64 * 5.0], x, y),
                            "a",
                        );
                    }
                }
            }
            3 => {
                // lumbar: 5 angled blocks x 4
                let mut n = 0;
                for b in 0..5 {
                    let t = if b % 2 == 0 { 0.35f64 } else { -0.35 };
                    let yy = [0.0, t.cos(), t.sin()];
                    let nn = [0.0, -t.sin(), t.cos()];
                    for j in 0..4 {
                        let off = (j as f64 - 1.5) * 4.0;
                        g.add(
                            &base,
                            n,
                            plane([0.0, nn[1] * off, -(b as f64) * 30.0 + nn[2] * off], x, yy),
                            "a",
                        );
                        n += 1;
                    }
                }
            }
            4 => {
                // localizer + fragmented CT (3 parts)
                for k in 0..3 {
                    g.add(
                        &Spec {
                            image_type: "ORIGINAL\\PRIMARY\\LOCALIZER",
                            modality: "CT",
                            ..base
                        },
                        k,
                        plane(
                            [0.0, 0.0, k as f64 * 30.0],
                            [0.0, 1.0, 0.0],
                            [0.0, 0.0, -1.0],
                        ),
                        "a",
                    );
                }
                let tails = [
                    "ORIGINAL\\PRIMARY\\AXIAL\\A",
                    "ORIGINAL\\PRIMARY\\AXIAL\\B",
                    "ORIGINAL\\PRIMARY\\AXIAL\\C",
                ];
                for (b, t) in tails.iter().enumerate() {
                    series += 1;
                    for k in 0..50 {
                        g.add(
                            &Spec {
                                series,
                                image_type: t,
                                modality: "CT",
                                acq: Some(b as i64 + 1),
                                ..base
                            },
                            b * 50 + k,
                            plane([0.0, 0.0, (b * 50 + k) as f64 * 0.8], x, y),
                            "a",
                        );
                    }
                }
            }
            5 => {
                // radial fan 12
                for i in 0..12 {
                    let f = i as f64 * 0.2618;
                    g.add(
                        &base,
                        i,
                        plane(
                            [10.0 - f.cos() * 0.1, -5.0, 40.0],
                            [f.cos(), f.sin(), 0.0],
                            [0.0, 0.0, -1.0],
                        ),
                        "a",
                    );
                }
            }
            _ => {
                // relationship between candidates: two series in the same geometry
                for k in 0..30 {
                    g.add(&base, k, plane([0.0, 0.0, k as f64 * 5.0], x, y), "a");
                }
            }
        }
        kind += 1;
    }
    let mut items = g.items;
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    for i in (1..items.len()).rev() {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        items.swap(i, (x >> 33) as usize % (i + 1));
    }
    let n = items.len();
    let t = Instant::now();
    let (index, _) = finalize(ScanId(0), items, &names);
    let basic = t.elapsed();
    let a = crate::series::SeriesAnalyzer::new(crate::series::AnalysisOptions::default())
        .analyze(&index);
    AnalysisBench {
        instances: n,
        candidates: a.stats.candidates,
        groups: a.groups.len(),
        relationships: a.relationships.len(),
        volume_candidates: a.preview_volume_candidates().len(),
        basic_grouping: basic,
        stats: a.stats,
    }
}
