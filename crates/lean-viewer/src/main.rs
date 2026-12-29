//! The LeanDicom viewer. For education, research, and software development; not for clinical use.
#![forbid(unsafe_code)]
// The double-clicked release build opens no console window. A debug build stays on the console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audit;
mod bench;
mod brand;
mod catalog;
mod cine;
mod cinematic;
mod commands;
mod demo;
mod dims;
mod endo;
mod engine;
mod export;
mod fixture;
mod gpu;
mod grid;
mod icons;
mod info;
mod input;
mod job;
mod label;
mod link;
mod local;
mod measure;
mod memory;
mod mpr;
mod open;
mod pane;
mod prefs;
mod presets;
mod probe;
mod resident;
mod roi_job;
mod saving;
mod scan_report;
mod settings;
mod shell;
mod slab;
mod smoke;
mod theme;
mod toolbar;
mod trace;
mod ui;
mod update;
mod usage;
mod vessel;
mod view;
mod volumetry;
mod winpos;

use std::ffi::OsString;
use std::process::ExitCode;
use std::time::Instant;

use winit::event_loop::EventLoop;

use crate::app::{App, Ev, Options};
use crate::cinematic::check::Run as CinematicRun;
use crate::engine::PixelPath;
use crate::gpu::Present;
use crate::slab::check3d::VolumeRun;

const HELP: &str =
    "LeanDicom [--present auto|dx12|vulkan|warp] [--pixels auto|cpu|gpu] [--size WxH]
          [--smoke report.json] [--capture folder]
          [--demo | folder | --open folder [--no-recursive]]
--demo     opens with the synthetic demo
--open     opens a local folder read-only (cannot be combined with smoke, bench or capture)
--present  adapter used to present to the screen (auto: DX12, Vulkan, WARP)
--experimental-irregular-mpr  EXPERIMENTAL: opens MPR on the CPU with the real slice positions for stacks
           whose slice spacing varies smoothly (cumulative drift); off by default and not saved to preferences.
           MIP, MinIP, 3D and the GPU path stay limited to regular stacks. Not for clinical use.
--pixels   windowing path (with software presentation auto = cpu; gpu is rejected)
--smoke    short automatic check; a window opens, the report is written, and the window closes
--local-smoke r.json [--fixture name]  local path check with a synthetic folder it generates itself
--grid-smoke r.json    multi-pane acceptance checks (own synthetic folder)
--irregular-mpr-smoke r.json [--mpr-shots folder]  experimental MPR with varying slice spacing (own fixture)
--tabs-smoke r.json [--mpr-shots folder]  multi-patient drop and tabs (own fixture)
--sheet-smoke r.json [--mpr-shots folder]  tiled slices, acquisition information, plane tree (own fixture)
--clip-smoke r.json [--mpr-shots folder]  clip player and switching clips on the same frame (own fixture)
--tissue-smoke r.json [--mpr-shots folder]  soft tissue: surface, first prototype curve and layered view (own fixture)
--study-smoke r.json [--mpr-shots folder]  different studies of one patient, side by side, Yes/No (own fixture)
--save-smoke r.json [--mpr-shots folder]  PNG export: main window, MPR, MIP, 3D; screen/1024/2048/4096 (own fixture)
--grid-show name          sets up the layout and leaves it open (1x2, 2x2, 3x3, max)
--grid-bench side r.json  measurement by layout (512 or 2048)
--rle-smoke r.json      uncompressed / RLE comparison
--jpegll-smoke r.json   the same with JPEG Lossless SV1 (.70) instead of RLE and an extra .57 series (`jpeg-lossless` build only)
--jpegll-bench side r.json | --jpegll-show name   the same, measurement / visible scene
--jpeg50-smoke r.json   .50: thumbnail/screen/ROI against the native twin, label, W/L, corrupt frame, MPR rejection (`jpeg-baseline` build only)
--jpeg50-show label|error   the same fixture, visible scene (for screenshots)
--cine-smoke r.json [--cine-shots FOLDER]   multi-frame clips and cine (2×2 different frames, Space, speed, measurement, error, 640×420)
--cine-bench r.json     cine measurement (512²×120 clip; 12 and 30 fps targets)
--color-smoke r.json [--color-shots FOLDER]   color images (card at 1:1, gray/color 2×2, W/L isolation, color cine)
--color-bench r.json    color cine measurement (512² RGB × 60 frames; 30 fps target)
--codec-smoke r.json    compressed color: RLE and JPEG Baseline against the Native twin, on the presented screen (`jpeg-color` build)
--codec-bench r.json    512² and 1024×768 color clips of 120 frames, Native, RLE and JPEG: first frame, jumps, playback, memory
--stream-smoke FOLDER r.json   JPEG-LS and JPEG 2000 series of a synthetic folder against their Native twins, on the presented screen
--stream-volume FOLDER r.json  the same for MPR, MIP, MinIP and 3D of its first series
--enhanced-smoke FOLDER r.json  the samples of tools/14c/enhanced.py: groups, phases, places
--stream-bench FOLDER r.json   the measurements of --codec-bench for every series of the folder
--measure-smoke r.json  measurement, ROI, marker and ownership checks
--measure-bench r.json  ROI calculation time and memory measurement (512/2048/4096)
--measure-show name   synthetic measurement scene (length, angle, cobb, roi, shared, 3x3, dense, ellipse, polygon, ink)
--nav-smoke r.json    sync, reference line and patient point checks
--nav-show name       synthetic multi-plane scene (lines, group, region, point, 3x3)
--gpu-budget MiB      GPU pixel cache budget (default 192)
--volume-show         opens the 3D volume window on the synthetic torso
--cinematic-show      opens the Cinematic Render window on the synthetic chest CT (the product's own rendering)
--cinematic-smoke r.json [--volume-shots folder] [--volume-size SIDExSLICES]  window check
--cinematic-bench r.json [--volume-size SIDExSLICES]  start-up, 100 camera moves, convergence
--vessel-show          opens the Vessel Analysis window on the synthetic vessel volume (product window)
--vessel-smoke r.json [--volume-shots folder]  window check: selection, path, CPR, contour, export
--vessel-bench r.json [--volume-size SIDExSLICES]  path, cross-section, CPR and chart times
--volumetry-show       opens the Volumetry window on a synthetic abdomen (product window)
--volumetry-smoke r.json [--volume-shots folder]  window check: tools, results, history, files
--volumetry-shots folder  the same check; pictures of every scene and report.json go into the folder
--volumetry-bench r.json [--volume-size SIDExSLICES]  navigation, brush, smart brush, surface and memory
--endoscopy-show       opens the Virtual Endoscopy window on the synthetic chest CT (product window)
--endoscopy-smoke r.json [--volume-shots folder]  window check: point, route, branch point, fly-through, export
--endoscopy-bench r.json [--volume-size SIDExSLICES]  first image, route and navigation times
--cinematic-study new_folder [chest|skeleton|muscle|torso] [side] [samples] [Look|raw]  comparison frames
--bench-same          --grid-bench: the other panes show the same slice
--make-fixture name new_folder        writes a synthetic fixture (never into an existing folder)
           names: matrix, conflict, mpr, p57, p50, mf, color, codec, audit, geometry, spacing, volumetry, irregular-mpr, long100, long1000, short100, short1000
--compat-audit INPUT NEW_OUTPUT [--mode inventory|sample|full] [--recursive]   local compatibility scan
        (opens no window; --compat-audit on its own prints the detailed usage)
--scan-report folder new_report.txt  cards and slice decode digests without a window (new file only; writes no paths or UIDs)
--bench trace.csv    workload with a stage trace
--scenario list      slice,wl,static,upload,idle (default: slice,wl,static)
--present-mode mode  fifo (default) | immediate; --bench experiment only
--prefs-dir dir      reads and writes preferences in this directory (default: %LOCALAPPDATA%\\LeanDicom-RS;
                     in test runs the default is in memory)
--no-prefs           ignores saved preferences for this session; Save does not write to disk
--settings-smoke folder --prefs-dir dir --grid-smoke r.json   Settings and preferences check (folder: screens and phase report; r.json: process report, exit 1 if missing)";

/// The `--jpegll-*` flags are meaningful only in the `jpeg-lossless` build; `false` for `--rle-*`.
fn jpeg_flag(flag: &str) -> Result<bool, String> {
    let jpeg = flag.starts_with("--jpegll");
    if jpeg && !cfg!(feature = "jpeg-lossless") {
        return Err(format!("{flag}: built without the `jpeg-lossless` feature"));
    }
    Ok(jpeg)
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Options, String> {
    let mut o = Options {
        present: Present::Auto,
        pixels: PixelPath::Auto,
        size: (1280.0, 820.0),
        mpr_size: (1280.0, 800.0),
        mpr_show: false,
        slab_show: false,
        cinematic_run: None,
        vessel_run: None,
        volumetry_run: None,
        endo_run: None,
        volume_run: None,
        volume_size: (256, 180),
        volume_surface: None,
        bone_look: lean_volume::bone::Look::Full,
        skeleton: false,
        slab_engine: Default::default(),
        slab_smoke: None,
        slab_shots: None,
        slab_latency: None,
        slab_life: None,
        slab_life_only: None,
        mpr_smoke: None,
        mpr_life: None,
        mpr_latency: None,
        mpr_budget: None,
        mpr_series: (512, 100),
        mpr_prescroll: 0,
        mpr_layout: None,
        memory_mib: None,
        mpr_life_dir: None,
        mpr_cycles: 10,
        mpr_shots: None,
        smoke: None,
        capture: None,
        bench: None,
        scenario: "slice,wl,static".into(),
        immediate: false,
        test_events: false,
        demo: false,
        open: None,
        // `--open` and a drop scan subfolders by default (C++ `QDirIterator::Subdirectories`).
        recursive: true,
        irregular_mpr: false,
        irregular_smoke: false,
        tabs_smoke: false,
        study_smoke: false,
        sheet_smoke: false,
        clip_smoke: false,
        tissue_smoke: false,
        save_smoke: false,
        daily_smoke: false,
        local_smoke: None,
        grid_smoke: None,
        grid_bench: None,
        grid_show: None,
        nav: false,
        measure: false,
        ui_shots: None,
        measure_bench: false,
        rle: false,
        jpeg_ll: false,
        jpeg50: false,
        cine: false,
        cine_bench: false,
        color: false,
        color_bench: false,
        codec: false,
        codec_bench: false,
        stream: None,
        enhanced: false,
        gpu_budget_mib: None,
        bench_same: false,
        fixture: "matrix".into(),
        prefs_dir: None,
        remember_window: false,
        first_notice: false,
        window_report: None,
        after_update: None,
        update_failed: false,
    };
    // Persistent preferences are read only in manual use; test and measurement runs do not touch
    // the user's real preferences (a separate directory can be given with `--prefs-dir`).
    let mut harness = false;
    let mut no_prefs = false;
    let mut sized = false;
    let mut prefs_dir = None;
    let mut settings_phase: Option<String> = None;
    while let Some(flag) = args.next() {
        // A single value that is not an option is a folder or a DICOM file (C++: a drop onto the
        // EXE from Explorer, "Open with").
        if o.open.is_none() && !flag.is_empty() && !flag.to_string_lossy().starts_with('-') {
            o.open = Some(flag.into());
            continue;
        }
        // Values other than the folder path are text; the path is carried unchanged even if it is
        // not Unicode.
        let flag = flag.to_string_lossy().into_owned();
        if flag == "--prefs-dir" {
            prefs_dir = Some(std::path::PathBuf::from(
                args.next().ok_or("--prefs-dir: the directory is missing")?,
            ));
            continue;
        }
        if flag == "--no-prefs" {
            no_prefs = true;
            continue;
        }
        // 12H.2: diagnostics of an ordinary run; changes nothing else.
        if flag == "--window-report" {
            o.window_report = Some(std::path::PathBuf::from(
                args.next().ok_or("--window-report: missing file")?,
            ));
            continue;
        }
        // Written by the updater, never by a person; anything after them would be ignored anyway.
        if flag == lean_update::swap::AFTER_UPDATE {
            let token = args.next().and_then(|t| t.into_string().ok());
            o.after_update = Some(token.ok_or("--after-update: missing token")?);
            continue;
        }
        if flag == lean_update::swap::UPDATE_FAILED {
            o.update_failed = true;
            continue;
        }
        sized |= flag == "--size";
        harness |= ![
            "--open",
            "--demo",
            "--recursive",
            "--no-recursive",
            "--experimental-irregular-mpr",
            "--present",
            "--present-mode",
            "--size",
            "--mpr-show",
            "--slab-show",
            "--cinematic-show",
            "--vessel-show",
            "--volumetry-show",
            "--endoscopy-show",
            "--volume-show",
            "--memory-mib",
            "--gpu-budget",
            "--pixels",
        ]
        .contains(&flag.as_str());
        if flag == "--open" {
            o.open = Some(args.next().ok_or("--open: missing folder")?.into());
            continue;
        }
        let mut value = || {
            args.next()
                .ok_or(format!("{flag}: missing value"))?
                .into_string()
                .map_err(|_| format!("{flag}: the value is not Unicode"))
        };
        match flag.as_str() {
            "--demo" => o.demo = true,
            "--mpr-show" => o.mpr_show = true,
            "--slab-show" => o.slab_show = true,
            "--cinematic-show" => o.cinematic_run = Some(CinematicRun::Show),
            "--vessel-show" => o.vessel_run = Some(vessel::check::Run::Show),
            "--volumetry-show" => o.volumetry_run = Some(volumetry::check::Run::Show),
            "--endoscopy-show" => o.endo_run = Some(endo::check::Run::Show),
            "--endoscopy-smoke" => {
                o.endo_run = Some(endo::check::Run::Smoke);
                o.slab_smoke = Some(value()?.into());
            }
            "--endoscopy-bench" => {
                o.endo_run = Some(endo::check::Run::Bench);
                o.slab_smoke = Some(value()?.into());
            }
            "--vessel-smoke" => {
                o.vessel_run = Some(vessel::check::Run::Smoke);
                o.slab_smoke = Some(value()?.into());
            }
            "--vessel-bench" => {
                o.vessel_run = Some(vessel::check::Run::Bench);
                o.slab_smoke = Some(value()?.into());
            }
            "--volumetry-smoke" => {
                o.volumetry_run = Some(volumetry::check::Run::Smoke);
                o.slab_smoke = Some(value()?.into());
            }
            "--volumetry-shots" => {
                let folder = std::path::PathBuf::from(value()?);
                o.volumetry_run = Some(volumetry::check::Run::Smoke);
                o.slab_smoke = Some(folder.join("report.json"));
                o.slab_shots = Some(folder);
            }
            "--volumetry-bench" => {
                o.volumetry_run = Some(volumetry::check::Run::Bench);
                o.slab_smoke = Some(value()?.into());
            }
            "--cinematic-smoke" => {
                o.cinematic_run = Some(CinematicRun::Smoke);
                o.slab_smoke = Some(value()?.into());
            }
            "--cinematic-bench" => {
                o.cinematic_run = Some(CinematicRun::Bench);
                o.slab_smoke = Some(value()?.into());
            }
            "--volume-show" => o.volume_run = Some(VolumeRun::Show),
            "--volume-smoke" => {
                o.volume_run = Some(VolumeRun::Smoke);
                o.slab_smoke = Some(value()?.into());
            }
            "--volume-bench" => {
                o.volume_run = Some(VolumeRun::Bench);
                o.slab_smoke = Some(value()?.into());
            }
            "--volume-views" => {
                o.volume_run = Some(VolumeRun::Views);
                o.slab_smoke = Some(value()?.into());
            }
            "--volume-cycles" => {
                o.volume_run = Some(VolumeRun::Cycles);
                o.slab_smoke = Some(value()?.into());
            }
            "--volume-bench-ray" => {
                o.volume_run = Some(VolumeRun::BenchRay);
                o.slab_smoke = Some(value()?.into());
            }
            "--volume-bench-dvr" => {
                o.volume_run = Some(VolumeRun::BenchVolume);
                o.slab_smoke = Some(value()?.into());
            }
            "--volume-shots" => o.slab_shots = Some(value()?.into()),
            "--volume-surface" => {
                use lean_volume::dvr::Surface;
                o.volume_surface = Some(match value()?.as_str() {
                    "skin" => Surface::Skin,
                    "bone" => Surface::Bone,
                    "airway" => Surface::Airway,
                    "soft" => Surface::Soft,
                    _ => return Err("--volume-surface: skin|bone|airway|soft".into()),
                });
            }
            "--bone-look" => {
                use lean_volume::bone::Look;
                o.bone_look = match value()?.as_str() {
                    "classic" => Look::Classic,
                    "geometry" => Look::Geometry,
                    "material" => Look::Material,
                    "cpp" => Look::Cpp,
                    "full" => Look::Full,
                    _ => return Err("--bone-look: classic|geometry|material|cpp|full".into()),
                };
            }
            "--volume-phantom" => match value()?.as_str() {
                // `iskelet` and `govde` are the names of earlier versions; scripts still pass them.
                "skeleton" | "iskelet" => o.skeleton = true,
                "torso" | "govde" => o.skeleton = false,
                _ => return Err("--volume-phantom: torso|skeleton".into()),
            },
            "--volume-size" => {
                let v = value()?;
                let (side, slices) = v.split_once('x').ok_or("--volume-size: SIDExSLICES")?;
                o.volume_size = (
                    side.parse().map_err(|_| "--volume-size: not a number")?,
                    slices.parse().map_err(|_| "--volume-size: not a number")?,
                );
            }
            "--slab-engine" => {
                use lean_volume::engine::Policy;
                o.slab_engine = match value()?.as_str() {
                    "auto" => Policy::Auto,
                    "cpu" => Policy::CpuOnly,
                    "gpu" => Policy::AcceleratorOnly,
                    other => return Err(format!("unknown engine: {other}")),
                };
            }
            "--slab-smoke" => o.slab_smoke = Some(value()?.into()),
            "--slab-shots" => o.slab_shots = Some(value()?.into()),
            "--slab-latency" => o.slab_latency = Some(value()?.into()),
            "--slab-life" => o.slab_life = Some(value()?.into()),
            "--slab-life-only" => o.slab_life_only = Some(value()?.as_str().into()),
            "--mpr-smoke" => o.mpr_smoke = Some(value()?.into()),
            "--tabs-smoke" => {
                o.mpr_smoke = Some(value()?.into());
                o.tabs_smoke = true;
            }
            "--study-smoke" => {
                o.mpr_smoke = Some(value()?.into());
                o.study_smoke = true;
            }
            "--sheet-smoke" => {
                o.mpr_smoke = Some(value()?.into());
                o.sheet_smoke = true;
            }
            "--clip-smoke" => {
                o.mpr_smoke = Some(value()?.into());
                o.clip_smoke = true;
            }
            "--tissue-smoke" => {
                o.mpr_smoke = Some(value()?.into());
                o.tissue_smoke = true;
            }
            "--daily-smoke" => {
                o.mpr_smoke = Some(value()?.into());
                o.daily_smoke = true;
            }
            "--save-smoke" => {
                o.mpr_smoke = Some(value()?.into());
                o.save_smoke = true;
            }
            "--irregular-mpr-smoke" => {
                o.mpr_smoke = Some(value()?.into());
                o.irregular_smoke = true;
            }
            "--mpr-life" => o.mpr_life = Some(value()?),
            "--mpr-latency" => o.mpr_latency = Some(value()?.into()),
            "--mpr-budget" => o.mpr_budget = Some(value()?.into()),
            "--mpr-layout" => o.mpr_layout = Some(value()?.into()),
            "--mpr-prescroll" => {
                o.mpr_prescroll = value()?
                    .parse()
                    .map_err(|_| "--mpr-prescroll needs a number")?
            }
            "--memory-mib" => {
                o.memory_mib = Some(
                    value()?
                        .parse()
                        .map_err(|_| "--memory-mib needs a number")?,
                )
            }
            "--mpr-series" => {
                let v = value()?;
                let (side, slices) = v.split_once('x').ok_or("--mpr-series: SIDExSLICES")?;
                o.mpr_series = (
                    side.parse().map_err(|_| "--mpr-series: not a number")?,
                    slices.parse().map_err(|_| "--mpr-series: not a number")?,
                );
            }
            "--mpr-life-dir" => o.mpr_life_dir = Some(value()?.into()),
            "--mpr-cycles" => {
                o.mpr_cycles = value()?
                    .parse()
                    .map_err(|_| "--mpr-cycles needs a number")?
            }
            "--mpr-shots" => o.mpr_shots = Some(value()?.into()),
            "--mpr-size" => {
                let v = value()?;
                let (w, h) = v
                    .split_once('x')
                    .ok_or("--mpr-size: WxH (example 1280x800)")?;
                o.mpr_size = (
                    w.parse().map_err(|_| "--mpr-size: not a number")?,
                    h.parse().map_err(|_| "--mpr-size: not a number")?,
                );
            }
            "--local-smoke" => o.local_smoke = Some(value()?.into()),
            "--fixture" => o.fixture = value()?,
            "--grid-smoke" => o.grid_smoke = Some(value()?.into()),
            "--grid-show" => {
                let name = value()?;
                if !["1x2", "2x2", "3x3", "max"].contains(&name.as_str()) {
                    return Err(format!(
                        "--grid-show: must be 1x2, 2x2, 3x3 or max, `{name}`"
                    ));
                }
                o.grid_show = Some(name);
                o.grid_smoke.get_or_insert_with(Default::default);
            }
            "--rle-smoke" | "--jpegll-smoke" => {
                o.rle = true;
                o.jpeg_ll = jpeg_flag(&flag)?;
                o.grid_smoke = Some(value()?.into());
            }
            "--rle-bench" | "--jpegll-bench" => {
                o.jpeg_ll = jpeg_flag(&flag)?;
                let side = value()?;
                o.grid_bench = Some(match side.as_str() {
                    "512" => 512,
                    "2048" => 2048,
                    _ => {
                        return Err(format!(
                            "--rle-bench: the side must be 512 or 2048, `{side}`"
                        ));
                    }
                });
                o.rle = true;
                o.grid_smoke = Some(
                    args.next()
                        .ok_or("--rle-bench: the report path is missing")?
                        .into(),
                );
            }
            "--cine-smoke" => {
                o.cine = true;
                o.grid_smoke = Some(value()?.into());
            }
            "--cine-shots" => {
                o.ui_shots = Some(value()?.into());
            }
            "--color-smoke" => {
                o.color = true;
                o.grid_smoke = Some(value()?.into());
            }
            "--color-shots" => {
                o.ui_shots = Some(value()?.into());
            }
            "--color-bench" => {
                o.color = true;
                o.color_bench = true;
                o.grid_smoke = Some(value()?.into());
            }
            "--codec-smoke" | "--codec-bench" => {
                if !cfg!(feature = "jpeg-color") {
                    return Err(format!("{flag}: built without the `jpeg-color` feature"));
                }
                o.codec = true;
                o.codec_bench = flag == "--codec-bench";
                o.grid_smoke = Some(value()?.into());
            }
            "--enhanced-smoke" => {
                o.enhanced = true;
                o.stream = Some(value()?.into());
                o.grid_smoke = Some(value()?.into());
            }
            "--stream-smoke" | "--stream-bench" | "--stream-volume" => {
                o.stream = Some(value()?.into());
                let report = Some(value()?.into());
                if flag == "--stream-volume" {
                    o.mpr_smoke = report;
                } else {
                    o.codec_bench = flag == "--stream-bench";
                    o.codec = o.codec_bench;
                    o.grid_smoke = report;
                }
            }
            "--cine-bench" => {
                o.cine = true;
                o.cine_bench = true;
                o.grid_smoke = Some(value()?.into());
            }
            "--jpeg50-smoke" | "--jpeg50-show" => {
                if !cfg!(feature = "jpeg-baseline") {
                    return Err(format!("{flag}: built without the `jpeg-baseline` feature"));
                }
                o.jpeg50 = true;
                if flag == "--jpeg50-show" {
                    // The scene keys inside the program are the names of earlier versions
                    // (`etiket`, `hata`); both spellings are accepted on the command line.
                    let name = match value()?.as_str() {
                        "label" | "etiket" => "etiket",
                        "error" | "hata" => "hata",
                        other => {
                            return Err(format!(
                                "--jpeg50-show: must be label or error, `{other}`"
                            ));
                        }
                    };
                    o.grid_show = Some(name.to_string());
                    o.grid_smoke.get_or_insert_with(Default::default);
                } else {
                    o.grid_smoke = Some(value()?.into());
                }
            }
            "--rle-show" | "--jpegll-show" => {
                o.jpeg_ll = jpeg_flag(&flag)?;
                // `hata` is the scene key of earlier versions; `error` is the documented name.
                let name = match value()? {
                    n if n == "error" => "hata".to_string(),
                    n => n,
                };
                if !["2x2", "3x3", "roi", "hata"].contains(&name.as_str()) {
                    return Err(format!(
                        "--rle-show: must be 2x2, 3x3, roi or error, `{name}`"
                    ));
                }
                o.rle = true;
                o.grid_show = Some(name);
                o.grid_smoke.get_or_insert_with(Default::default);
            }
            "--nav-smoke" => {
                o.nav = true;
                o.grid_smoke = Some(value()?.into());
            }
            "--nav-show" => {
                let name = value()?;
                if !["lines", "group", "region", "point", "3x3"].contains(&name.as_str()) {
                    return Err(format!(
                        "--nav-show: must be lines, group, region, point or 3x3, `{name}`"
                    ));
                }
                o.nav = true;
                o.grid_show = Some(name);
                o.grid_smoke.get_or_insert_with(Default::default);
            }
            "--settings-smoke" => {
                o.measure = true;
                o.ui_shots = Some(value()?.into());
                o.grid_smoke.get_or_insert_with(Default::default);
                settings_phase.get_or_insert_with(|| "write".to_string());
            }
            "--settings-phase" => {
                let v = value()?;
                if !["write", "read", "broken", "open", "old", "pages"].contains(&v.as_str()) {
                    return Err(format!(
                        "--settings-phase: write, read, broken, open, old or pages, `{v}`"
                    ));
                }
                settings_phase = Some(v);
            }
            "--ui-shots" => {
                o.measure = true;
                o.ui_shots = Some(value()?.into());
                o.grid_show = Some("ui".into());
                o.grid_smoke.get_or_insert_with(Default::default);
            }
            "--measure-smoke" => {
                o.measure = true;
                o.grid_smoke = Some(value()?.into());
            }
            "--measure-shots" => {
                o.ui_shots = Some(value()?.into());
            }
            "--measure-bench" => {
                o.measure = true;
                o.measure_bench = true;
                o.grid_smoke = Some(value()?.into());
            }
            "--measure-show" => {
                let name = value()?;
                if ![
                    "length", "angle", "cobb", "roi", "shared", "3x3", "dense", "ellipse",
                    "polygon", "ink",
                ]
                .contains(&name.as_str())
                {
                    return Err(format!(
                        "--measure-show: must be length, angle, cobb, roi, shared, 3x3, dense, \
                         ellipse, polygon or ink, `{name}`"
                    ));
                }
                o.measure = true;
                o.grid_show = Some(name);
                o.grid_smoke.get_or_insert_with(Default::default);
            }
            "--grid-bench" => {
                let side = value()?;
                o.grid_bench = Some(
                    side.parse()
                        .ok()
                        .filter(|s| [512, 2048].contains(s))
                        .ok_or(format!(
                            "--grid-bench: the side must be 512 or 2048, `{side}`"
                        ))?,
                );
                o.grid_smoke = Some(value()?.into());
            }
            "--recursive" => o.recursive = true,
            "--no-recursive" => o.recursive = false,
            "--experimental-irregular-mpr" => o.irregular_mpr = true,
            "--gpu-budget" => {
                let mib = value()?;
                o.gpu_budget_mib = Some(
                    mib.parse()
                        .ok()
                        .filter(|m| (32..=1024).contains(m))
                        .ok_or(format!("--gpu-budget: must be 32…1024 MiB, `{mib}`"))?,
                );
            }
            "--bench-same" => o.bench_same = true,
            "--present" => {
                o.present = match value()?.as_str() {
                    "auto" => Present::Auto,
                    "dx12" => Present::Dx12,
                    "vulkan" => Present::Vulkan,
                    "warp" => Present::Warp,
                    v => return Err(format!("--present: unknown value `{v}`")),
                }
            }
            "--pixels" => {
                o.pixels = match value()?.as_str() {
                    "auto" => PixelPath::Auto,
                    "cpu" => PixelPath::Cpu,
                    "gpu" => PixelPath::Gpu,
                    v => return Err(format!("--pixels: unknown value `{v}`")),
                }
            }
            "--size" => {
                let v = value()?;
                o.size = v
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                    .filter(|(w, h)| *w >= 320.0 && *h >= 240.0)
                    .ok_or(format!(
                        "--size: `{v}` (example 1366x768, at least 320x240)"
                    ))?;
            }
            "--test-events" => o.test_events = true,
            "--smoke" => o.smoke = Some(value()?.into()),
            "--bench" => o.bench = Some(value()?.into()),
            "--scenario" => {
                o.scenario = value()?;
                if let Some(bad) = o
                    .scenario
                    .split(',')
                    .find(|s| !["slice", "wl", "static", "upload", "idle"].contains(s))
                {
                    return Err(format!("--scenario: unknown `{bad}`"));
                }
            }
            "--present-mode" => {
                o.immediate = match value()?.as_str() {
                    "fifo" => false,
                    "immediate" => true,
                    v => return Err(format!("--present-mode: unknown value `{v}`")),
                }
            }
            "--capture" => o.capture = Some(value()?.into()),
            _ => return Err(format!("unknown option `{flag}`")),
        }
    }
    let records = o.smoke.is_some() || o.bench.is_some() || o.capture.is_some();
    if o.open.is_some() && (records || o.demo || o.test_events) {
        return Err(
            "--open cannot be combined with --demo, --smoke, --bench, --capture or --test-events"
                .into(),
        );
    }
    if o.grid_smoke.is_some()
        && (records || o.demo || o.open.is_some() || o.test_events || o.local_smoke.is_some())
    {
        return Err(
            "--grid-smoke/--grid-bench are used only with --present, --pixels and --size".into(),
        );
    }
    if o.local_smoke.is_some() && (records || o.demo || o.open.is_some() || o.test_events) {
        return Err("--local-smoke cannot be combined with another mode".into());
    }
    o.demo |= records;
    if o.present == Present::Warp && o.pixels == PixelPath::Gpu {
        return Err(
            "--present warp and --pixels gpu cannot be combined: WARP is a software adapter; use \
             --pixels cpu or auto"
                .into(),
        );
    }
    if o.bench.is_some() && o.smoke.is_some() {
        return Err("--bench and --smoke cannot be combined".into());
    }
    if o.immediate && o.bench.is_none() {
        return Err("--present-mode immediate only in the --bench experiment".into());
    }
    if o.capture.is_some() && o.smoke.is_none() {
        return Err("--capture is used only with --smoke".into());
    }
    if let Some(phase) = settings_phase {
        if o.ui_shots.is_none() || prefs_dir.is_none() {
            return Err("--settings-smoke folder and --prefs-dir dir are needed together".into());
        }
        o.grid_show = Some(format!("settings:{phase}"));
    }
    o.remember_window = !harness && !sized;
    // 13B: the usage text belongs to a person's own start, not to a test or a measurement.
    o.first_notice = !harness;
    o.prefs_dir = match (no_prefs, prefs_dir) {
        (true, Some(_)) => return Err("--no-prefs and --prefs-dir cannot be combined".into()),
        (true, None) => None,
        (false, Some(d)) => Some(d),
        (false, None) if !harness => prefs::default_dir(),
        (false, None) => None,
    };
    Ok(o)
}

/// Writes a synthetic fixture permanently to a NEW folder.
fn make_fixture(args: &[OsString]) -> ExitCode {
    let [name, target] = args else {
        eprintln!("--make-fixture name new_folder");
        return ExitCode::from(2);
    };
    let target = std::path::PathBuf::from(target);
    let result = fixture::by_name(&name.to_string_lossy())
        .ok_or_else(|| "unknown fixture".to_string())
        .and_then(|d| d.map_err(|e| e.to_string()))
        .and_then(|d| copy_new(d.path(), &target).map_err(|e| e.to_string()));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("the fixture could not be written: {e}");
            ExitCode::FAILURE
        }
    }
}

fn copy_new(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_new(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The double-clicked release build has no console; if no window can be opened at all, the reason
/// stays in the file `baslatma-hatasi.txt` in the preferences folder (the file name is kept from
/// earlier versions).
fn start_note(why: &str) {
    if let Some(dir) = prefs::default_dir()
        && std::fs::create_dir_all(&dir).is_ok()
    {
        let _ = std::fs::write(
            dir.join("baslatma-hatasi.txt"),
            format!("LeanDicom could not start: {why}\r\n"),
        );
    }
}

fn main() -> ExitCode {
    let start = Instant::now();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if args.first().is_some_and(|a| a == "--make-fixture") {
        return make_fixture(&args[1..]);
    }
    #[cfg(feature = "projection")]
    if args.first().is_some_and(|a| a == "--cinematic-study") {
        return cinematic::study::main(&args[1..]);
    }
    if args.first().is_some_and(|a| a == "--scan-report") {
        return scan_report::write(&args[1..]);
    }
    if args.first().is_some_and(|a| a == "--compat-audit") {
        return audit::main(&args[1..]);
    }
    let options = match parse(args.into_iter()) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n{HELP}");
            return ExitCode::from(2);
        }
    };
    let report_path = options.smoke.clone();
    let event_loop = match EventLoop::<Ev>::with_user_event().build() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("the event loop could not be created: {e}");
            start_note(&format!("the window system could not be started: {e}"));
            return ExitCode::FAILURE;
        }
    };
    // 12H.2: nothing here reads raw device input. Left on, every movement of the mouse wakes the
    // event loop once more, also while Windows moves the window by its title bar.
    event_loop.listen_device_events(winit::event_loop::DeviceEvents::Never);
    let mut app = App::new(options, event_loop.create_proxy(), start);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("event loop: {e}");
        start_note(&format!("the window system stopped: {e}"));
        return ExitCode::FAILURE;
    }
    app.remember_window();
    if let Some(prepared) = app.take_update() {
        app.shutdown();
        drop(app);
        return if update::finish(prepared) {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if let Some(path) = app.options.window_report.clone()
        && let Err(e) = std::fs::write(&path, app.window_report())
    {
        eprintln!("the window report could not be written: {e}");
    }
    let (adapter, counters) = app.presenter.as_ref().map_or_else(
        || ("null".to_string(), "null".to_string()),
        |p| {
            let i = &p.info;
            let c = p.counters;
            (
                format!(
                    "{{\"name\": {:?}, \"backend\": {:?}, \"type\": {:?}, \"driver\": {:?}, \"software\": {}, \"surface_format\": \"{:?}\"}}",
                    i.name, i.backend, i.device_type, i.driver, i.software, p.config.format
                ),
                format!(
                    "{{\"present_calls\": {}, \"cpu_uploads\": {}, \"cpu_upload_bytes\": {}, \"gpu_frames\": {}, \"ui_texture_bytes\": {}}}",
                    c.presents, c.cpu_uploads, c.cpu_upload_bytes, c.gpu_frames, c.ui_texture_bytes
                ),
            )
        },
    );
    let adapter_name = app.presenter.as_ref().map_or_else(String::new, |p| {
        format!("{} {}", p.info.backend, p.info.name)
    });
    let bench = app.options.bench.clone();
    if (app.grid_check.is_some() || report_path.is_some())
        && let Some(why) = app.probe.stalled()
    {
        eprintln!("{why}");
    }
    app.shutdown();
    let leaked = app.reserved();
    if let Some(path) = bench {
        app.trace.mark("leaked_bytes", leaked, 0);
        app.trace.mark("peak_reserved", app.peak_reserved, 0);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, app.trace.csv()) {
            eprintln!("the trace could not be written: {e}");
            return ExitCode::FAILURE;
        }
        println!("{adapter}\n{counters}");
        return if app.failures.is_empty() && leaked == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if let Some(check) = app.grid_check.take() {
        // Starting a check and the report target are separate. An empty path means "no second
        // report was requested" (--ui-shots, --settings-smoke, --*-show); if an explicitly given
        // path cannot be written, it is an error.
        let target = app
            .options
            .grid_smoke
            .clone()
            .filter(|p| !p.as_os_str().is_empty());
        if target.is_none() && check.interactive(&app) {
            return if leaked == 0 {
                ExitCode::SUCCESS
            } else {
                eprintln!("{leaked} bytes of reservation were left at shutdown");
                ExitCode::FAILURE
            };
        }
        let (report, mut pass) = check.report(&app, &adapter_name, leaked);
        for e in check.io_errors() {
            eprintln!("the output could not be written: {e}");
        }
        if let Some(path) = target {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(e) = std::fs::write(&path, report) {
                eprintln!("the report could not be written (--*-smoke target): {e}");
                pass = false;
            }
        }
        if let Err(e) = check.finalize(&app, leaked, pass) {
            eprintln!("the report could not be written (image folder): {e}");
            pass = false;
        }
        if !pass {
            eprintln!(
                "check failed: {leaked} bytes at shutdown; details in the checks field of \
                       the report"
            );
        }
        return if pass {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if let (Some(check), Some(path)) = (app.slab_check.take(), app.options.slab_smoke.clone()) {
        let (report, pass) = check.json(&app, &adapter_name, leaked);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, report) {
            eprintln!("the report could not be written: {e}");
            return ExitCode::FAILURE;
        }
        return if pass {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if let (Some(check), Some(path)) = (app.mpr_check.take(), app.options.mpr_smoke.clone()) {
        let (report, pass) = check.report(&app, &adapter_name, leaked);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, report) {
            eprintln!("the report could not be written: {e}");
            return ExitCode::FAILURE;
        }
        return if pass {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if let (Some(check), Some(path)) = (app.local.take(), app.options.local_smoke.clone()) {
        let (report, pass) = check.report(&app, &adapter_name, leaked);
        if let Err(e) = std::fs::write(&path, report) {
            eprintln!("the report could not be written: {e}");
            return ExitCode::FAILURE;
        }
        return if pass {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let Some(mut smoke) = app.smoke.take() else {
        return ExitCode::SUCCESS;
    };
    let (report, pass) = smoke.report(&app, &adapter, &counters, leaked);
    if let Some(path) = report_path {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, &report) {
            eprintln!("the report could not be written: {e}");
            return ExitCode::FAILURE;
        }
    }
    println!("{report}");
    if pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_title_carries_the_clinical_warning_without_a_stage_label() {
        assert_eq!(app::TITLE, "LeanDicom · Not for clinical use");
        assert!(!app::TITLE.contains("08G"));
    }

    fn p(a: &[&str]) -> Result<Options, String> {
        parse(a.iter().map(OsString::from))
    }

    #[test]
    fn invalid_combinations_are_rejected_with_reason() {
        assert!(p(&["--present", "warp", "--pixels", "gpu"]).is_err_and(|e| e.contains("WARP")));
        assert!(p(&["--present", "metal"]).is_err());
        assert!(p(&["--size", "10x10"]).is_err());
        assert!(p(&["--capture", "x"]).is_err());
        assert!(p(&["--present", "warp", "--pixels", "auto"]).is_ok());
    }

    /// Experimental MPR with varying spacing only with the explicit option; off by default.
    #[test]
    fn irregular_mpr_is_off_unless_asked() {
        assert!(!p(&["--open", "x"]).unwrap().irregular_mpr);
        let o = p(&["--open", "x", "--experimental-irregular-mpr"]).unwrap();
        assert!(o.irregular_mpr && o.open.is_some());
    }

    #[test]
    fn a_bare_path_opens_like_the_open_flag() {
        assert_eq!(p(&["C:/a b"]).unwrap().open, Some("C:/a b".into()));
        assert!(p(&["C:/a", "C:/b"]).is_err());
        assert!(p(&["--bilinmez"]).is_err());
        assert!(p(&["C:/a"]).unwrap().remember_window);
        assert!(!p(&["C:/a", "--size", "800x600"]).unwrap().remember_window);
        // 13B: the usage text is for an ordinary start; a harness run never waits behind it.
        assert!(p(&["C:/a"]).unwrap().first_notice && p(&["--demo"]).unwrap().first_notice);
        assert!(!p(&["--smoke", "r.json"]).unwrap().first_notice);
    }

    #[test]
    fn local_folder_never_combines_with_recording_modes() {
        for mode in ["--smoke", "--bench", "--capture"] {
            assert!(p(&["--open", "x", mode, "y"]).is_err(), "{mode}");
        }
        assert!(p(&["--open", "x", "--demo"]).is_err());
        assert!(p(&["--open", "x", "--test-events"]).is_err());
        let o = p(&["--open", "klasör %1 ile", "--recursive"]).expect("valid");
        assert_eq!(o.open, Some("klasör %1 ile".into()));
        assert!(o.recursive && !o.demo);
        assert!(p(&["--smoke", "r.json"]).expect("check").demo);
        assert!(p(&[]).expect("empty").open.is_none());
    }
}
