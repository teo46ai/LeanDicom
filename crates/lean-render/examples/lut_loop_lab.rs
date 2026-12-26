//! //! Experiment lab: alternatives for the LUT apply loop (safe Rust only). Not production code;
//! the winner goes into `src/pipeline.rs`, and the losers are documented only here and in
//! docs/RENDER_BENCHMARK_06B.md.
//!   cargo run -p lean-render --release --locked --example lut_loop_lab
use std::hint::black_box;
use std::time::Instant;

/// /// V0: current production loop (get + error branch).
fn v0<S: Copy + Into<i32>, T: Copy>(src: &[S], dst: &mut [T], t: &[T], lo: i32) -> bool {
    for (v, o) in src.iter().zip(dst.iter_mut()) {
        match t.get((i64::from((*v).into()) - i64::from(lo)) as usize) {
            Some(x) => *o = *x,
            None => return false,
        }
    }
    true
}

/// /// V1: fixed-length table array; all entries are valid (16 bit): no bounds check and no error
/// branch.
fn v1_16<S: Copy + Into<i32>, T: Copy>(src: &[S], dst: &mut [T], t: &[T; 65536], lo: i32) {
    for (v, o) in src.iter().zip(dst.iter_mut()) {
        *o = t[((*v).into() - lo) as u16 as usize];
    }
}

/// /// V2: V1 + independent access in groups of 8 and a remainder slice.
fn v2_16<S: Copy + Into<i32>, T: Copy>(src: &[S], dst: &mut [T], t: &[T; 65536], lo: i32) {
    let n = src.len().min(dst.len());
    let (sc, sr) = src[..n].as_chunks::<8>();
    let (dc, _) = dst[..n].as_chunks_mut::<8>();
    let done = n - sr.len();
    for (s, d) in sc.iter().zip(dc.iter_mut()) {
        let i: [usize; 8] = std::array::from_fn(|k| (s[k].into() - lo) as u16 as usize);
        for k in 0..8 {
            d[k] = t[i[k]];
        }
    }
    for (v, o) in sr.iter().zip(dst[done..n].iter_mut()) {
        *o = t[((*v).into() - lo) as u16 as usize];
    }
}

/// /// V3: fixed array for a (2^bits) table + mask + delayed range check at the end of the block.
fn v3<S: Copy + Into<i32>, T: Copy, const N: usize>(
    src: &[S],
    dst: &mut [T],
    t: &[T; N],
    lo: i32,
) -> bool {
    let mask = N - 1;
    let mut bad = 0usize;
    for (v, o) in src.iter().zip(dst.iter_mut()) {
        let i = ((*v).into() - lo) as u32 as usize;
        bad |= i & !mask;
        *o = t[i & mask];
    }
    bad == 0
}

fn bench(label: &str, n: usize, mut f: impl FnMut()) {
    let mut v = Vec::new();
    for r in 0..3 * 30 + 6 {
        let t = Instant::now();
        f();
        if r % 36 >= 2 || r >= 6 {
            v.push(t.elapsed().as_secs_f64() * 1e6);
        }
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "| {label} | {:.1} | {:.1} | {:.0} |",
        v[v.len() / 2],
        v[v.len() * 95 / 100],
        n as f64 / v[v.len() / 2]
    );
}

/// /// Threaded implementation split into row blocks, scoped (experiment).
fn par<S: Copy + Into<i32> + Sync, T: Copy + Send + Sync>(
    src: &[S],
    dst: &mut [T],
    t: &[T],
    lo: i32,
    threads: usize,
) {
    let chunk = src.len().div_ceil(threads);
    std::thread::scope(|sc| {
        for (s, d) in src.chunks(chunk).zip(dst.chunks_mut(chunk)) {
            sc.spawn(move || {
                assert!(v0(s, d, t, lo));
            });
        }
    });
}

fn parallel_lab() {
    println!(
        "\n| parallel experiment (Gray8, 16 bit, ready table) | p50 µs | p95 µs | MP/s \
         |\n|---|---:|---:|---:|"
    );
    for side in [512usize, 1024, 2048, 4096] {
        let n = side * side;
        let src: Vec<u16> = (0..n).map(|i| (i as u64 * 7919 % 65536) as u16).collect();
        let t8: Vec<u8> = (0..65536).map(|i| (i >> 8) as u8).collect();
        let mut d = vec![0u8; n];
        bench(&format!("{side}² 1 thread"), n, || {
            black_box(v0(black_box(&src), &mut d, &t8, 0));
            black_box(&d);
        });
        for th in [2usize, 4, 8] {
            bench(&format!("{side}² {th} threads (thread::scope)"), n, || {
                par(black_box(&src), &mut d, &t8, 0, th);
                black_box(&d);
            });
        }
    }
    // Two concurrent viewers (same process): total wall time
    let side = 4096usize;
    let n = side * side;
    let src: Vec<u16> = (0..n).map(|i| (i as u64 * 7919 % 65536) as u16).collect();
    let t8: Vec<u8> = (0..65536).map(|i| (i >> 8) as u8).collect();
    let (mut d1, mut d2) = (vec![0u8; n], vec![0u8; n]);
    for th in [1usize, 4] {
        bench(
            &format!("{side}² TWO concurrent viewers, each with {th} threads (two renders total)"),
            2 * n,
            || {
                std::thread::scope(|sc| {
                    sc.spawn(|| par(&src, &mut d1, &t8, 0, th));
                    sc.spawn(|| par(&src, &mut d2, &t8, 0, th));
                });
                black_box((&d1, &d2));
            },
        );
    }
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("parallel") {
        parallel_lab();
        return;
    }
    println!("| variant | p50 µs | p95 µs | MP/s |\n|---|---:|---:|---:|");
    for side in [512usize, 4096] {
        let n = side * side;
        let src_u: Vec<u16> = (0..n).map(|i| (i as u64 * 7919 % 65536) as u16).collect();
        let src_s: Vec<i16> = src_u.iter().map(|&v| v as i16).collect();
        let t8: Vec<u8> = (0..65536).map(|i| (i >> 8) as u8).collect();
        let t16: Vec<u16> = (0..65536u32).map(|i| (65535 - i) as u16).collect();
        let t8a: &[u8; 65536] = t8.as_slice().try_into().unwrap();
        let t16a: &[u16; 65536] = t16.as_slice().try_into().unwrap();
        let (mut d8, mut d16) = (vec![0u8; n], vec![0u16; n]);
        // correctness (outside timing): all variants match V0
        let mut r0 = vec![0u8; n];
        assert!(v0(&src_u, &mut r0, &t8, 0));
        v1_16(&src_u, &mut d8, t8a, 0);
        assert_eq!(d8, r0);
        v2_16(&src_u, &mut d8, t8a, 0);
        assert_eq!(d8, r0);
        let mut r0s = vec![0u8; n];
        assert!(v0(&src_s, &mut r0s, &t8, -32768));
        v2_16(&src_s, &mut d8, t8a, -32768);
        assert_eq!(d8, r0s);
        v1_16(&src_s, &mut d8, t8a, -32768);
        assert_eq!(d8, r0s);
        println!("| **{side}² Gray8, 16-bit unsigned** | | | |");
        bench("V0 current (get + error branch)", n, || {
            black_box(v0(black_box(&src_u), &mut d8, &t8, 0));
            black_box(&d8);
        });
        bench(
            "x3(lut_loop_lab.rs:188,lut_loop_lab.rs:201) V1 fixed array, branch-free",
            n,
            || {
                v1_16(black_box(&src_u), &mut d8, t8a, 0);
                black_box(&d8);
            },
        );
        bench(
            "V2 fixed array + independent access in groups of 8",
            n,
            || {
                v2_16(black_box(&src_u), &mut d8, t8a, 0);
                black_box(&d8);
            },
        );
        println!("| **{side}² Gray16, 16-bit unsigned** | | | |");
        bench("V0 existing", n, || {
            black_box(v0(black_box(&src_u), &mut d16, &t16, 0));
            black_box(&d16);
        });
        bench(
            "x3(lut_loop_lab.rs:188,lut_loop_lab.rs:201) V1 fixed array, branch-free",
            n,
            || {
                v1_16(black_box(&src_u), &mut d16, t16a, 0);
                black_box(&d16);
            },
        );
        bench("V2 fixed array + 8-way", n, || {
            v2_16(black_box(&src_u), &mut d16, t16a, 0);
            black_box(&d16);
        });
        println!("| **{side}² Gray8, 16-bit signed** | | | |");
        bench("V0 existing", n, || {
            black_box(v0(black_box(&src_s), &mut d8, &t8, -32768));
            black_box(&d8);
        });
        bench(
            "x3(lut_loop_lab.rs:188,lut_loop_lab.rs:201) V1 fixed array, branch-free",
            n,
            || {
                v1_16(black_box(&src_s), &mut d8, t8a, -32768);
                black_box(&d8);
            },
        );
        // 12 bit: fixed array with 4096 entries, mask + delayed check
        let src12: Vec<u16> = src_u.iter().map(|&v| v & 4095).collect();
        let t12: Vec<u8> = (0..4096).map(|i| (i >> 4) as u8).collect();
        let t12a: &[u8; 4096] = t12.as_slice().try_into().unwrap();
        let mut r12 = vec![0u8; n];
        assert!(v0(&src12, &mut r12, &t12, 0));
        assert!(v3(&src12, &mut d8, t12a, 0));
        assert_eq!(d8, r12);
        println!("| **{side}² Gray8, 12 bit** | | | |");
        bench("V0 existing", n, || {
            black_box(v0(black_box(&src12), &mut d8, &t12, 0));
            black_box(&d8);
        });
        bench("V3 fixed array + mask + delayed check", n, || {
            black_box(v3(black_box(&src12), &mut d8, t12a, 0));
            black_box(&d8);
        });
    }
}
