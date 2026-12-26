//! Real GPU tests. Explicit command: `cargo test -p lean-gpu --features gpu --release -- --ignored
//! --nocapture`. Each backend is a separate test. Expected bytes are generated independently with
//! `to_le_bytes`.
#![cfg(feature = "gpu")]
#[path = "../../lean-render/tests/common/mod.rs"]
mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Rig, Spec};
use lean_gpu::*;
use lean_index::{IndexEngine, ScanOptions, ScanRequest};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority as P};

const T: Duration = Duration::from_secs(30);

type Cache = GpuCache<WgpuTransport>;

fn transport(backend: Backend) -> WgpuTransport {
    let t = connect(backend, &ConnectOptions::default())
        .unwrap_or_else(|e| panic!("{backend:?} could not be opened: {e}"));
    assert!(!t.report().software);
    t
}

fn open(backend: Backend, m: &Arc<ResourceManager>) -> Cache {
    GpuCache::new(transport(backend), m.clone(), CacheConfig::default())
}

#[derive(Default)]
struct Diff {
    pixels: u64,
    bytes: u64,
    total_pixels: u64,
}

impl Diff {
    /// Compares row by row; counters are reset per row, and the total is kept separately.
    fn add(&mut self, got: &[u8], want: &[u8], width: usize, bpp: usize) {
        assert_eq!(got.len(), want.len());
        for (row, (g, w)) in got
            .chunks(width * bpp)
            .zip(want.chunks(width * bpp))
            .enumerate()
        {
            let bytes = g.iter().zip(w).filter(|(a, b)| a != b).count();
            let pixels = g
                .chunks(bpp)
                .zip(w.chunks(bpp))
                .filter(|(a, b)| a != b)
                .count();
            if bytes != 0 {
                println!("  row {row}: {pixels} pixels / {bytes} bytes differ");
            }
            self.bytes += bytes as u64;
            self.pixels += pixels as u64;
        }
        self.total_pixels += (want.len() / bpp) as u64;
    }
}

/// Upload → complete → read back.
fn roundtrip(c: &Cache, diff: &mut Diff, w: u32, h: u32, px: SyntheticPixels) {
    let (want, bpp): (Vec<u8>, usize) = match &px {
        SyntheticPixels::U8(v) => (v.iter().flat_map(|x| x.to_le_bytes()).collect(), 1),
        SyntheticPixels::I8(v) => (v.iter().flat_map(|x| x.to_le_bytes()).collect(), 1),
        SyntheticPixels::U16(v) => (v.iter().flat_map(|x| x.to_le_bytes()).collect(), 2),
        SyntheticPixels::I16(v) => (v.iter().flat_map(|x| x.to_le_bytes()).collect(), 2),
    };
    let frame = SyntheticFrame::new(w, h, px).unwrap();
    let (g, hit) = c.acquire_synthetic(&frame, P::Interactive).unwrap();
    assert!(!hit);
    c.wait(&g, T, &|| false).unwrap();
    diff.add(&c.readback(&g, T).unwrap(), &want, w as usize, bpp);
}

fn all_codes_and_edge_widths(c: &Cache, diff: &mut Diff) {
    use SyntheticPixels::{I8, I16, U8, U16};
    // 16 bit: the complete set of 65536 codes. 8 bit: the complete set of 256 codes. The 12
    // BitsStored extremes are in the DICOM stream.
    roundtrip(c, diff, 256, 256, U16((0..=u16::MAX).collect()));
    roundtrip(c, diff, 256, 256, I16((i16::MIN..=i16::MAX).collect()));
    roundtrip(c, diff, 16, 16, U8((0..=u8::MAX).collect()));
    roundtrip(c, diff, 16, 16, I8((i8::MIN..=i8::MAX).collect()));
    for w in [1u32, 7, 127, 128, 129, 255, 256, 257, 511, 512, 513] {
        for h in [1u32, 3, 17] {
            let n = (w * h) as usize;
            // Asymmetric pattern that varies by size, plus the extremes.
            let mut a: Vec<u16> = (0..n)
                .map(|k| ((k as u32 * 40503 + w * 7 + h) % 65521) as u16)
                .collect();
            a[0] = 0x8000;
            a[n - 1] = 0x7FFF;
            let d: Vec<u8> = a.iter().map(|&v| (v >> 3) as u8).collect();
            roundtrip(c, diff, w, h, I16(a.iter().map(|&v| v as i16).collect()));
            roundtrip(c, diff, w, h, I8(d.iter().map(|&v| v as i8).collect()));
            roundtrip(c, diff, w, h, U8(d));
            roundtrip(c, diff, w, h, U16(a));
        }
    }
}

/// Synthetic DICOM → index → strict decode → GPU.
fn dicom_to_gpu(rig: &Rig, c: &Cache, diff: &mut Diff) {
    let cases = [
        (8, 8, false),
        (8, 8, true),
        (16, 12, false),
        (16, 12, true),
        (16, 16, false),
        (16, 16, true),
    ];
    for (n, (alloc, stored, signed)) in cases.into_iter().enumerate() {
        let (rows, cols) = (19u16, 131u16);
        let lo: i32 = if signed { -(1 << (stored - 1)) } else { 0 };
        let span: i32 = 1 << stored;
        let mut values: Vec<i32> = (0..i32::from(rows) * i32::from(cols))
            .map(|k| lo + (k * 97) % span)
            .collect();
        values[1] = lo + span - 1;
        let spec = Spec::new(rows, cols, alloc, stored, signed);
        rig.dir.write(&format!("{n}/a.dcm"), &spec.build(&values));
        let index = IndexEngine::new(ScanOptions::default()).unwrap();
        let report = index
            .scan(ScanRequest::directory(rig.dir.0.join(n.to_string()), true))
            .unwrap();
        let candidate = report.index.candidates().next().expect("seri");
        let source = &report.index.sources[candidate.instances[0].source.0 as usize];
        let frame = rig.decode_path(&source.path);
        let (g, _) = c.acquire(&frame, P::Interactive).unwrap();
        c.wait(&g, T, &|| false).unwrap();
        let bpp = usize::from(alloc / 8);
        let want: Vec<u8> = values
            .iter()
            .flat_map(|v| v.to_le_bytes()[..bpp].to_vec())
            .collect();
        diff.add(&c.readback(&g, T).unwrap(), &want, cols.into(), bpp);
    }
}

/// 100 requests for the same frame from two views: one decode, one physical upload (NOT a render).
fn hundred_requests(rig: &Rig, c: &Cache) {
    let spec = Spec::new(64, 65, 16, 16, false);
    let values: Vec<i32> = (0..64 * 65).collect();
    let path = rig.dir.write("hundred.dcm", &spec.build(&values));
    let before = (c.stats(), rig.engine.metrics().physical_decodes);
    let mut views = [View::default(), View::default()];
    for i in 0..100 {
        let frame = rig.decode_path(&path);
        let view = &mut views[i % 2];
        let ticket = view.begin(c, &frame);
        let (g, _) = c.acquire(&frame, P::Interactive).unwrap();
        c.wait(&g, T, &|| false).unwrap();
        assert!(view.present(c, &ticket, &g));
    }
    let after = c.stats();
    let uploads = after.uploads - before.0.uploads;
    let decodes = rig.engine.metrics().physical_decodes - before.1;
    println!(
        "  100 requests: upload {uploads}, decode {decodes}, hit {}",
        after.hits - before.0.hits
    );
    assert_eq!((uploads, decodes), (1, 1));
}

fn run(backend: Backend) {
    let rig = Rig::new("gpu-real");
    let c = open(backend, &rig.manager);
    println!("{backend:?}: {}", c.transport().report().name);
    let (mut low, mut dicom) = (Diff::default(), Diff::default());
    all_codes_and_edge_widths(&c, &mut low);
    dicom_to_gpu(&rig, &c, &mut dicom);
    println!(
        "  lower layer {} pixels: {} pixels / {} bytes differ; DICOM stream {} pixels: {} / {}",
        low.total_pixels, low.pixels, low.bytes, dicom.total_pixels, dicom.pixels, dicom.bytes
    );
    assert_eq!((low.bytes, dicom.bytes), (0, 0));
    hundred_requests(&rig, &c);

    let max = c.transport().report().limits.max_texture_dimension_2d;
    let wide =
        SyntheticFrame::new(max + 1, 1, SyntheticPixels::U8(vec![0; max as usize + 1])).unwrap();
    let r = c.acquire_synthetic(&wide, P::Interactive);
    assert!(matches!(r, Err(GpuError::TooLarge { .. })));

    c.shutdown(T).unwrap();
    let s = c.stats();
    println!(
        "  GPU peak {} last {}, eviction {}",
        s.gpu_peak, s.gpu_reserved, s.evictions
    );
    assert_eq!((s.gpu_reserved, s.in_flight), (0, 0));
    assert_eq!(c.transport().take_stray_error(), None);
}

/// Safe public `upload`: inconsistent input is a controlled error, not a panic.
fn invalid_public_upload(backend: Backend) {
    let t = transport(backend);
    let l = Layout::new(8, 8, TransferFormat::R16Uint).unwrap();
    for px in [
        PixelView::U16(&[1; 3]),
        PixelView::U16(&[1; 65]),
        PixelView::U8(&[1; 64]),
        PixelView::I16(&[1; 64]),
    ] {
        assert_eq!(t.upload(&l, px).map(|_| ()), Err(GpuError::Mismatch));
    }
    assert!(t.upload(&l, PixelView::U16(&[1; 64])).is_ok());
    assert_eq!(t.take_stray_error(), None);
}

/// Eviction under a small budget; the RAM reservation returns to zero.
fn small_budget(backend: Backend) {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let c = GpuCache::new(
        transport(backend),
        m.clone(),
        CacheConfig {
            gpu_budget: 3 * 512 * 1024,
            max_in_flight: 2,
            max_entries: 8,
            ..CacheConfig::default()
        },
    );
    let mut diff = Diff::default();
    for id in 0..20u16 {
        let px = (0..512 * 512u32)
            .map(|k| (k as u16).wrapping_add(id * 977))
            .collect();
        roundtrip(&c, &mut diff, 512, 512, SyntheticPixels::U16(px));
    }
    let s = c.stats();
    println!(
        "{backend:?}: eviction {}, peak {}, reservation {}, byte difference {}",
        s.evictions, s.gpu_peak, s.gpu_reserved, diff.bytes
    );
    assert_eq!(
        (s.evictions, s.gpu_peak, diff.bytes),
        (17, 3 * 512 * 1024, 0)
    );
    c.shutdown(T).unwrap();
    assert_eq!(m.snapshot().reserved, ByteCount::ZERO);
}

/// On a real device, concurrent uploads: the same key once, different keys with correct content.
fn concurrent_uploads(backend: Backend) {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let c = GpuCache::new(
        transport(backend),
        m.clone(),
        CacheConfig {
            max_in_flight: 16,
            ..CacheConfig::default()
        },
    );
    let shared = SyntheticFrame::new(256, 256, SyntheticPixels::U16(vec![7; 65536])).unwrap();
    std::thread::scope(|scope| {
        for t in 0..8u16 {
            let (c, shared) = (&c, &shared);
            scope.spawn(move || {
                let mut diff = Diff::default();
                for i in 0..10u16 {
                    let px = (0..300 * 200u32)
                        .map(|k| (k as u16).wrapping_add(t * 101 + i))
                        .collect();
                    roundtrip(c, &mut diff, 300, 200, SyntheticPixels::U16(px));
                    loop {
                        match c.acquire_synthetic(shared, P::Interactive) {
                            Ok((g, _)) => break c.wait(&g, T, &|| false).unwrap(),
                            Err(GpuError::InProgress) => std::thread::yield_now(),
                            Err(e) => panic!("{e}"),
                        }
                    }
                }
                assert_eq!(diff.bytes, 0);
            });
        }
    });
    let s = c.stats();
    println!(
        "{backend:?}: concurrent upload {}, hit {}",
        s.uploads, s.hits
    );
    assert_eq!(s.uploads, 81);
    assert_eq!(c.transport().take_stray_error(), None);
    c.shutdown(T).unwrap();
    assert_eq!(m.snapshot().reserved, ByteCount::ZERO);
}

/// When work is pending, the cache is dropped: the application returns without leaking the
/// reservation.
fn drop_with_pending_work(backend: Backend) {
    let m = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    for _ in 0..5 {
        let c = open(backend, &m);
        let px = SyntheticPixels::U16(vec![5; 2048 * 2048]);
        let frame = SyntheticFrame::new(2048, 2048, px).unwrap();
        drop(c.acquire_synthetic(&frame, P::Interactive).unwrap());
        drop(c);
    }
    let left = m.snapshot().reserved;
    println!("{backend:?}: reservation {left:?} after 5 drops with pending work");
    assert_eq!(left, ByteCount::ZERO);
}

macro_rules! both {
    ($($name:ident: $dx12:ident, $vulkan:ident;)*) => {$(
        #[test]
        #[ignore = "requires a real GPU"]
        fn $dx12() {
            $name(Backend::Dx12);
        }
        #[test]
        #[ignore = "requires a real GPU"]
        fn $vulkan() {
            $name(Backend::Vulkan);
        }
    )*};
}

both! {
    run: dx12_roundtrip, vulkan_roundtrip;
    invalid_public_upload: dx12_invalid_upload, vulkan_invalid_upload;
    small_budget: dx12_small_budget, vulkan_small_budget;
    concurrent_uploads: dx12_concurrent, vulkan_concurrent;
    drop_with_pending_work: dx12_drop_pending, vulkan_drop_pending;
}
