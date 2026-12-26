//! 12F: the synthetic thorax CT angiography of the owner's CDVR project (`phantom.rs`,
//! `build_thorax_cta`), on plain arrays: spine, ribs with cartilage, sternum, lungs, heart with
//! filled chambers, aorta with branches and plaques, coronary arteries, fat and skin. Not a
//! diagnostic image and not a model of a person; it only gives the views something to draw.

#[derive(Clone, Copy)]
struct V(f32, f32, f32);

impl V {
    fn minus(self, o: V) -> V {
        V(self.0 - o.0, self.1 - o.1, self.2 - o.2)
    }
    fn times(self, k: f32) -> V {
        V(self.0 * k, self.1 * k, self.2 * k)
    }
    fn dot(self, o: V) -> f32 {
        self.0 * o.0 + self.1 * o.1 + self.2 * o.2
    }
    fn length(self) -> f32 {
        self.dot(self).sqrt()
    }
}

fn to_segment(p: V, a: V, b: V) -> f32 {
    let ab = b.minus(a);
    let t = (p.minus(a).dot(ab) / ab.dot(ab).max(1e-8)).clamp(0.0, 1.0);
    p.minus(a).minus(ab.times(t)).length()
}

fn grain(p: V) -> f32 {
    let q = [
        p.dot(V(127.1, 311.7, 74.7)),
        p.dot(V(269.5, 183.3, 246.1)),
        p.dot(V(113.5, 271.9, 124.6)),
    ];
    ((q[0].sin() * 43758.547).fract()
        + (q[1].sin() * 29431.123).fract()
        + (q[2].sin() * 17389.91).fract())
        * 0.333333
}

/// Half extents in mm of the box the shape fills: left-right, front-back, foot-head.
pub const HALF_MM: [f64; 3] = [140.0, 122.5, 130.0];

/// The curves and tubes, in units of [`HALF_MM`].
pub struct Thorax {
    aorta: Vec<V>,
    supra_branches: [(V, V, f32); 3],
    lad: [V; 4],
    rca: [V; 4],
    pulm_branches: [(V, V, f32); 8],
    plaques: [(V, f32); 3],
}

impl Thorax {
    pub fn new() -> Self {
        let mut aorta_pts = Vec::with_capacity(28);
        for i in 0..28 {
            let t = i as f32 / 27.0;
            let pt = if t < 0.35 {
                // Ascending aorta rising from LV outflow tract
                let u = t / 0.35;
                V(
                    0.03 - 0.06 * u,
                    -0.10 - 0.04 * (u * std::f32::consts::PI).sin(),
                    -0.12 + 0.56 * u,
                )
            } else if t < 0.62 {
                // Aortic arch curving posteriorly and to the left
                let u = (t - 0.35) / 0.27;
                let ang = u * std::f32::consts::PI;
                V(-0.03 + 0.19 * u, -0.10 + 0.42 * u, 0.44 + 0.14 * ang.sin())
            } else {
                // Descending thoracic aorta running down anterior-left of spine
                let u = (t - 0.62) / 0.38;
                V(0.16 - 0.05 * u, 0.32 + 0.05 * u, 0.44 - 1.24 * u)
            };
            aorta_pts.push(pt);
        }

        // Supra-aortic branches (Brachiocephalic, LCC, LSubclavian)
        let supra_branches: [(V, V, f32); 3] = [
            (V(-0.02, -0.02, 0.53), V(-0.14, -0.04, 0.92), 0.036),
            (V(0.05, 0.08, 0.56), V(0.06, 0.05, 0.94), 0.028),
            (V(0.12, 0.20, 0.53), V(0.22, 0.18, 0.92), 0.030),
        ];

        // Coronary artery segments hugging the myocardium
        let lad_pts = [
            V(0.04, -0.14, -0.08),
            V(0.14, -0.26, -0.18),
            V(0.22, -0.31, -0.34),
            V(0.24, -0.27, -0.50),
        ];
        let rca_pts = [
            V(-0.02, -0.14, -0.09),
            V(-0.14, -0.23, -0.20),
            V(-0.17, -0.18, -0.38),
            V(-0.08, -0.08, -0.52),
        ];

        // Pulmonary arterial tree branches (right & left)
        let pulm_branches: [(V, V, f32); 8] = [
            (V(0.02, -0.02, 0.10), V(-0.34, 0.04, 0.14), 0.044),
            (V(-0.34, 0.04, 0.14), V(-0.56, -0.08, 0.34), 0.026),
            (V(-0.34, 0.04, 0.14), V(-0.60, 0.14, -0.10), 0.028),
            (V(-0.34, 0.04, 0.14), V(-0.52, -0.06, -0.36), 0.025),
            (V(0.02, -0.02, 0.10), V(0.34, 0.06, 0.16), 0.044),
            (V(0.34, 0.06, 0.16), V(0.55, -0.06, 0.38), 0.026),
            (V(0.34, 0.06, 0.16), V(0.60, 0.16, -0.06), 0.028),
            (V(0.34, 0.06, 0.16), V(0.52, 0.10, -0.38), 0.025),
        ];

        // Calcified aortic plaques
        let plaques: [(V, f32); 3] = [
            (V(0.03, 0.04, 0.59), 0.034),
            (V(0.14, 0.25, 0.50), 0.032),
            (V(0.15, 0.34, 0.15), 0.028),
        ];
        Self {
            aorta: aorta_pts,
            supra_branches,
            lad: lad_pts,
            rca: rca_pts,
            pulm_branches,
            plaques,
        }
    }

    /// HU of a voxel of `size` mm around a point in mm from the center: the mean of 27 points of a
    /// box twice as wide, like the blur of a CT edge. `x` to the patient's left, `y` posterior,
    /// `z` cranial.
    pub fn voxel(&self, at: [f64; 3], size: [f64; 3]) -> i16 {
        let mut sum = 0.0;
        for c in 0..27 {
            let step = [c % 3, c / 3 % 3, c / 9];
            let p: [f32; 3] = std::array::from_fn(|a| {
                ((at[a] + (f64::from(step[a]) - 1.0) * 0.66 * size[a]) / HALF_MM[a]) as f32
            });
            sum += self.hu(p);
        }
        (sum / 27.0).round().clamp(-1024.0, 3071.0) as i16
    }

    fn hu(&self, [x, y, z]: [f32; 3]) -> f32 {
        let s = self;
        if x.abs().max(y.abs()).max(z.abs()) > 1.0 {
            return -1000.0;
        }
        let p = V(x, y, z);

        // Subtle torso contour (wider laterally, flattened AP, posterior paraspinal groove)
        let chest_taper = 1.0 - 0.07 * z * z;
        let back_indent = 0.05 * (-((x * 4.5).powi(2))).exp() * y.max(0.0);
        let torso_r = ((x / (0.86 * chest_taper)).powi(2)
            + ((y + back_indent) / (0.64 * chest_taper)).powi(2))
        .sqrt();

        if torso_r > 1.0 {
            return -1000.0;
        }

        let micro = (grain(p.times(19.0)) - 0.5) * 18.0;

        // Base soft tissue layers: dermis -> subcutaneous fat -> muscle/mediastinum
        let mut hu: f32 = if torso_r > 0.965 {
            48.0 + micro * 0.5 // Skin dermis
        } else if torso_r > 0.89 {
            -92.0 + micro // Subcutaneous adipose
        } else {
            46.0 + micro * 0.7 // Musculature & mediastinal soft tissue
        };

        // Bilateral lungs (right & left lung lobes)
        let lung_rx =
            ((x + 0.39) / 0.34).powi(2) + ((y + 0.02) / 0.43).powi(2) + ((z - 0.04) / 0.76).powi(2);
        let lung_lx =
            ((x - 0.41) / 0.32).powi(2) + ((y + 0.03) / 0.42).powi(2) + ((z - 0.05) / 0.74).powi(2);

        if lung_rx < 1.0 || lung_lx < 1.0 {
            hu = -835.0 + micro * 2.2;
        }

        // Trachea & mainstem bronchial bifurcation
        let d_trachea = to_segment(p, V(0.0, 0.14, 0.95), V(0.0, 0.14, 0.24));
        let d_r_bronch = to_segment(p, V(0.0, 0.14, 0.24), V(-0.32, 0.12, 0.02));
        let d_l_bronch = to_segment(p, V(0.0, 0.14, 0.24), V(0.34, 0.13, 0.00));
        let airway_d = d_trachea.min(d_r_bronch * 1.25).min(d_l_bronch * 1.25);
        if airway_d < 0.055 {
            hu = -992.0;
        } else if airway_d < 0.072 {
            // Cartilaginous tracheal rings
            let ring = ((z * 52.0).sin() > 0.1) as i32 as f32;
            hu = 55.0 + 95.0 * ring;
        }

        // Pulmonary vasculature inside lungs
        for &(ba, bb, br) in &s.pulm_branches {
            let d = to_segment(p, ba, bb);
            if d < br {
                hu = hu.max(335.0 + (1.0 - d / br) * 45.0 + micro);
            }
        }

        // Heart (oblique ovoid shifted anteriorly and left)
        let hp = p.minus(V(0.11, -0.14, -0.22));
        // Rotate slightly toward cardiac apex
        let hx = hp.0 * 0.88 - hp.2 * 0.47;
        let hy = hp.1;
        let hz = hp.0 * 0.47 + hp.2 * 0.88;
        let heart_d = ((hx / 0.27).powi(2) + (hy / 0.23).powi(2) + (hz / 0.32).powi(2)).sqrt();
        if heart_d < 1.0 {
            // Myocardium wall
            hu = 58.0 + micro * 0.6;
            // Left ventricular contrast chamber
            let lv_d = (((hx - 0.06) / 0.14).powi(2)
                + ((hy + 0.02) / 0.13).powi(2)
                + ((hz + 0.02) / 0.21).powi(2))
            .sqrt();
            if lv_d < 1.0 {
                hu = 415.0 + micro;
            }
            // Right ventricular mild contrast chamber
            let rv_d = (((hx + 0.09) / 0.11).powi(2)
                + ((hy - 0.06) / 0.10).powi(2)
                + ((hz - 0.01) / 0.19).powi(2))
            .sqrt();
            if rv_d < 1.0 {
                hu = 255.0 + micro;
            }
        }

        // Thoracic Aorta (contrast lumen + arterial wall)
        let mut min_aorta = f32::MAX;
        for seg in s.aorta.windows(2) {
            let d = to_segment(p, seg[0], seg[1]);
            if d < min_aorta {
                min_aorta = d;
            }
        }
        let aorta_r = 0.082 - 0.012 * (0.5 - z * 0.5).clamp(0.0, 1.0);
        if min_aorta < aorta_r {
            hu = 495.0 + (1.0 - min_aorta / aorta_r) * 35.0 + micro;
        } else if min_aorta < aorta_r + 0.014 {
            hu = hu.max(76.0);
        }

        // Supra-aortic arterial branches
        for &(sa, sb, sr) in &s.supra_branches {
            let d = to_segment(p, sa, sb);
            if d < sr {
                hu = hu.max(475.0 + micro);
            }
        }

        // Coronary arteries (LAD & RCA)
        for seg in s.lad.windows(2) {
            if to_segment(p, seg[0], seg[1]) < 0.021 {
                hu = hu.max(455.0 + micro);
            }
        }
        for seg in s.rca.windows(2) {
            if to_segment(p, seg[0], seg[1]) < 0.020 {
                hu = hu.max(445.0 + micro);
            }
        }

        // Calcified aortic plaques
        for &(pc, pr) in &s.plaques {
            if p.minus(pc).length() < pr {
                hu = 1480.0 + micro * 2.0;
            }
        }

        // Articulated Thoracic Spine (9 vertebrae along Z)
        let spine_period = 2.0 / 9.0;
        let v_idx = ((z + 1.0) / spine_period).floor();
        let z_local = (z + 1.0) - (v_idx + 0.5) * spine_period; // [-period/2, +period/2]
        let in_disc = z_local.abs() > spine_period * 0.37;

        // Vertebral body centered at (0.0, 0.39)
        let vb_r = ((x / 0.135).powi(2) + ((y - 0.37) / 0.115).powi(2)).sqrt();
        if vb_r < 1.0 {
            if in_disc {
                hu = 92.0 + micro; // Intervertebral fibrocartilage disc
            } else if vb_r > 0.80 || z_local.abs() > spine_period * 0.29 {
                hu = 1160.0 + micro * 2.0; // Cortical endplate & shell
            } else {
                hu = 275.0 + micro * 2.5; // Trabecular bone marrow
            }
        }

        // Spinal canal + neural arch (pedicles, laminae, transverse & spinous processes)
        let canal_r = ((x / 0.068).powi(2) + ((y - 0.50) / 0.062).powi(2)).sqrt();
        if !in_disc {
            // Pedicles & laminae ring around canal
            let arch_r = ((x / 0.115).powi(2) + ((y - 0.505) / 0.098).powi(2)).sqrt();
            if arch_r < 1.0 && canal_r >= 1.0 {
                hu = 1120.0 + micro * 2.0;
            }
            // Bilateral transverse processes
            let d_tp_r = to_segment(
                p,
                V(-0.08, 0.49, z - z_local),
                V(-0.23, 0.54, z - z_local + 0.01),
            );
            let d_tp_l = to_segment(
                p,
                V(0.08, 0.49, z - z_local),
                V(0.23, 0.54, z - z_local + 0.01),
            );
            if d_tp_r < 0.033 || d_tp_l < 0.033 {
                hu = 1090.0 + micro * 2.0;
            }
            // Posteriorly & inferiorly angled spinous process
            let d_sp = to_segment(
                p,
                V(0.0, 0.56, z - z_local),
                V(0.0, 0.69, z - z_local - 0.07),
            );
            if d_sp < 0.030 {
                hu = 1180.0 + micro * 2.0;
            }
        }
        if canal_r < 1.0 {
            let cord_r = ((x / 0.038).powi(2) + ((y - 0.50) / 0.035).powi(2)).sqrt();
            hu = if cord_r < 1.0 { 38.0 } else { 12.0 };
        }

        // 8 Pairs of Curved Anatomical Ribs + Costal Cartilage + Sternum
        // Parametric angle around torso perimeter from posterior spine (pi/2) to anterior (-pi/2)
        let theta = y.atan2(x.abs().max(1e-4)); // +pi/2 posterior, 0 lateral, -pi/2 anterior
        // Expected chest wall radius at angle theta
        let rib_wall_rx = 0.78 * chest_taper;
        let rib_wall_ry = 0.56 * chest_taper;
        let r_rib_xy = ((x / rib_wall_rx).powi(2) + (y / rib_wall_ry).powi(2)).sqrt();

        if (r_rib_xy - 1.0).abs() < 0.085 && x.abs() > 0.13 {
            // Ribs slope inferiorly as they sweep from posterior (+pi/2) to anterior (-pi/2)
            let sweep = (std::f32::consts::FRAC_PI_2 - theta) / std::f32::consts::PI; // 0 at spine -> 1 at sternum
            let z_rib_shifted = z + 0.24 * sweep;
            let rib_spacing = 1.85 / 8.0;
            let rib_idx = ((z_rib_shifted + 0.92) / rib_spacing).round();
            if (0.0..8.0).contains(&rib_idx) {
                let z_rib_center = -0.92 + rib_idx * rib_spacing;
                let dz_rib = z_rib_shifted - z_rib_center;
                let dr_rib = (r_rib_xy - 1.0) * 0.72;
                let rib_cross = ((dr_rib / 0.030).powi(2) + (dz_rib / 0.038).powi(2)).sqrt();
                if rib_cross < 1.0 {
                    if sweep > 0.82 {
                        // Anterior costal cartilage joining sternum
                        hu = 155.0 + micro;
                    } else if rib_cross > 0.62 {
                        hu = 1150.0 + micro * 2.0; // Cortical rib bone
                    } else {
                        hu = 240.0 + micro * 2.0; // Rib marrow
                    }
                }
            }
        }

        // Anterior Sternum (Manubrium & Body)
        if z > -0.58 && z < 0.66 {
            let stern_w = if z > 0.36 { 0.11 } else { 0.068 };
            let stern_y = -0.555 * chest_taper;
            let d_stern = ((x / stern_w).powi(2) + ((y - stern_y) / 0.028).powi(2)).sqrt();
            if d_stern < 1.0 {
                hu = if d_stern > 0.68 {
                    1040.0 + micro * 2.0
                } else {
                    260.0 + micro * 2.0
                };
            }
        }

        hu
    }
}
