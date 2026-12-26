//! Pure, bounded state machine for 09H MIP/MinIP slab interaction (Revision 2).
//!
//! Scope invariants:
//! - Models a single series session with fixed-size stack state (`O(1)` memory, no heap growth).
//! - Owns per-mode (`Mip`, `MinIp`) window/level, preset, thickness suggestion, preferred
//!   thickness intent, and axis-clamped effective slab thickness.
//! - Correlates external `NonCt` auto-contrast replies via single-use [`AutoContrastRequestId`]
//!   tokens bound to `(session_id, mode, sequence)`.
//! - Delegates active slice index, 3D geometry/focus, pixel buffers, LUT application, 2D view
//!   transforms, auto-contrast histogram computation, and 3D workspace control to the host shell.

use std::error::Error;
use std::fmt;

/// Default initial slab thickness in millimeters before clamping to axis bounds.
pub const DEFAULT_THICKNESS_MM: f64 = 20.0;

/// Absolute lower bound floor for millimeter slab thickness (`0.1 mm`).
pub const MIN_ABSOLUTE_THICKNESS_MM: f64 = 0.1;

/// Step multiplier used in lower bound `min(max_mm, max(0.1, 0.999 * step_mm))`.
pub const STEP_BOUND_FACTOR: f64 = 0.999;

/// Canonical quick-select millimeter thickness buttons (`3, 5, 10, 15, 20, 30 mm`).
pub const QUICK_THICKNESS_PRESETS_MM: [f64; 6] = [3.0, 5.0, 10.0, 15.0, 20.0, 30.0];

/// Normalized mouse wheel units per standard notch (`+120.0` = one notch upward).
pub const WHEEL_UNITS_PER_NOTCH: f64 = 120.0;

/// Exponential zoom coefficient per `+120.0` wheel notch when `Ctrl` is held.
pub const WHEEL_ZOOM_EXPONENT_PER_NOTCH: f64 = 0.18;

/// Discrete keyboard zoom multiplier for `+` / `=` (`1.2`) and `-` (`1.0 / 1.2`).
pub const KEY_ZOOM_STEP_FACTOR: f64 = 1.2;

/// Logical downward pixels per `+1` slice step in locked left-button drag.
pub const SLICE_DRAG_PX_PER_STEP: f64 = 4.0;

/// Logical downward pixels per `+1` slice step in locked `Ctrl` + left-button drag.
pub const SLICE_DRAG_FINE_PX_PER_STEP: f64 = 12.0;

/// Relative delta multiplier for free-rotation left drag when `Ctrl` is held.
pub const FREE_ROTATE_FINE_SCALE: f64 = 0.25;

/// Proportional width gain factor (`0.005 * start_width`) for right-button W/L drag.
pub const WL_DRAG_WIDTH_GAIN_RATIO: f64 = 0.005;

/// Minimum base gain floor (`1e-9`) before multiplying by user W/L sensitivity.
pub const WL_DRAG_MIN_BASE_GAIN: f64 = 1e-9;

/// Recommended positive width floor (`1e-3`) during right-button W/L drag.
/// If a series begins with `initial_width < 1e-3`, `min(start_width, 1e-3)` preserves positivity
/// without forcing an upward jump when dragging left.
pub const WL_DRAG_MIN_WIDTH_FLOOR: f64 = 1e-3;

/// Default initial window level (HU) for `MinIp` on `VerifiedHuCt` series.
pub const VERIFIED_CT_MINIP_DEFAULT_LEVEL: f64 = -600.0;

/// Default initial window width (HU) for `MinIp` on `VerifiedHuCt` series.
pub const VERIFIED_CT_MINIP_DEFAULT_WIDTH: f64 = 1500.0;

const THICKNESS_EQUALITY_EPS_MM: f64 = 1e-12;

/// External series classification provided by the host (no HU inference is performed here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)] // CT kind names, kept from the reviewed candidate
pub enum SeriesKind {
    VerifiedHuCt,
    UnverifiedCt,
    NonCt,
}

/// Supported slab projection modes (3D volume rendering is outside slab scope).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlabMode {
    Mip,
    MinIp,
}

/// Primary anatomical slab orientation axis. Initial orientation is `Axial`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnatomicalAxis {
    Axial,
    Coronal,
    Sagittal,
}

/// Reference product entry preference for the `MIP` workflow button prior to capability check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReferenceEntryTarget {
    ThreeD,
    SlabMip,
}

/// Explicit reason why a `ThreeD` preference fell back to slab `Mip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackReason {
    ThreeDUnavailable,
}

/// Actual entry action given host 3D capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryResolution {
    OpenSlabMip,
    OpenThreeD,
    FallbackToSlabMip(FallbackReason),
}

/// Pair of reference entry preference and capability-resolved opening action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryDecision {
    pub reference_target: ReferenceEntryTarget,
    pub resolution: EntryResolution,
}

/// Resolves opening target and 3D capability fallback without mutating state.
#[must_use]
pub const fn resolve_entry(series_kind: SeriesKind, three_d_available: bool) -> EntryDecision {
    let reference_target = match series_kind {
        SeriesKind::VerifiedHuCt | SeriesKind::NonCt => ReferenceEntryTarget::ThreeD,
        SeriesKind::UnverifiedCt => ReferenceEntryTarget::SlabMip,
    };
    let resolution = match (reference_target, three_d_available) {
        (ReferenceEntryTarget::SlabMip, _) => EntryResolution::OpenSlabMip,
        (ReferenceEntryTarget::ThreeD, true) => EntryResolution::OpenThreeD,
        (ReferenceEntryTarget::ThreeD, false) => {
            EntryResolution::FallbackToSlabMip(FallbackReason::ThreeDUnavailable)
        }
    };
    EntryDecision {
        reference_target,
        resolution,
    }
}

/// Single-use correlation token binding an external `NonCt` auto-contrast request
/// to a host-supplied `session_id`, target [`SlabMode`], and monotonic `sequence` (`>= 1`).
///
/// Fields are private so tokens can only originate from [`ExternalCommand::RequestAutoContrast`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoContrastRequestId {
    session_id: u64,
    mode: SlabMode,
    sequence: u64,
}

impl AutoContrastRequestId {
    #[must_use]
    pub const fn session_id(self) -> u64 {
        self.session_id
    }

    #[must_use]
    pub const fn mode(self) -> SlabMode {
        self.mode
    }

    #[must_use]
    pub const fn sequence(self) -> u64 {
        self.sequence
    }
}

/// Validated window center (`level`) and strictly positive `width` (both finite).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowLevel {
    level: f64,
    width: f64,
}

impl WindowLevel {
    /// Creates a validated window/level pair.
    ///
    /// # Errors
    /// Returns [`SlabError::InvalidWindow`] if `level` or `width` is non-finite or `width <= 0.0`.
    pub fn new(level: f64, width: f64) -> Result<Self, SlabError> {
        if !level.is_finite() || !width.is_finite() || width <= 0.0 {
            return Err(SlabError::InvalidWindow);
        }
        Ok(Self {
            level: canonical_zero(level),
            width,
        })
    }

    #[must_use]
    pub const fn level(self) -> f64 {
        self.level
    }

    #[must_use]
    pub const fn width(self) -> f64 {
        self.width
    }
}

/// Validated thickness limits in millimeters along the current orientation normal.
///
/// Invariant: `0.0 < step_mm`, `0.0 < min_mm <= max_mm`, all finite, where
/// `min_mm = min(max_mm, max(0.1, 0.999 * step_mm))`.
#[allow(clippy::struct_field_names)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThicknessBounds {
    step_mm: f64,
    min_mm: f64,
    max_mm: f64,
}

impl ThicknessBounds {
    /// Validates `step_mm > 0.0` and `max_mm > 0.0` (both finite) and derives `min_mm`.
    ///
    /// # Errors
    /// Returns [`SlabError::InvalidThicknessBounds`] if `step_mm` or `max_mm` is non-finite or `<= 0.0`.
    pub fn new(step_mm: f64, max_mm: f64) -> Result<Self, SlabError> {
        if !step_mm.is_finite() || step_mm <= 0.0 || !max_mm.is_finite() || max_mm <= 0.0 {
            return Err(SlabError::InvalidThicknessBounds);
        }
        let step_floor = (STEP_BOUND_FACTOR * step_mm).max(MIN_ABSOLUTE_THICKNESS_MM);
        if !step_floor.is_finite() {
            return Err(SlabError::InvalidThicknessBounds);
        }
        let min_mm = max_mm.min(step_floor);
        Ok(Self {
            step_mm,
            min_mm,
            max_mm,
        })
    }

    #[must_use]
    pub const fn step_mm(self) -> f64 {
        self.step_mm
    }

    #[must_use]
    pub const fn min_mm(self) -> f64 {
        self.min_mm
    }

    #[must_use]
    pub const fn max_mm(self) -> f64 {
        self.max_mm
    }

    /// Clamps a finite positive millimeter value into `[min_mm, max_mm]`.
    #[must_use]
    pub fn clamp_mm(self, mm: f64) -> f64 {
        mm.clamp(self.min_mm, self.max_mm)
    }
}

/// User slab thickness intent.
///
/// `OneSlice` and `Full` are preserved directly as intents and are never converted into synthetic
/// millimeter constants such as `1.0 mm` or `0.0 mm`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlabThickness {
    OneSlice,
    Millimeters(f64),
    Full,
}

impl SlabThickness {
    pub(crate) fn same_effective(self, other: Self) -> bool {
        match (self, other) {
            (Self::OneSlice, Self::OneSlice) | (Self::Full, Self::Full) => true,
            (Self::Millimeters(a), Self::Millimeters(b)) => {
                (a - b).abs() <= THICKNESS_EQUALITY_EPS_MM
            }
            _ => false,
        }
    }
}

/// Verified-HU CT presets paired with their owning slab mode, L/W, and suggested thickness (mm).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtPreset {
    // MIP presets
    LungNodule,
    Angio,
    Mediastinum,
    Bone,
    // MinIP presets
    Airways,
    Emphysema,
    Thorax,
    BilePancreas,
}

impl CtPreset {
    #[must_use]
    pub const fn mode(self) -> SlabMode {
        match self {
            Self::LungNodule | Self::Angio | Self::Mediastinum | Self::Bone => SlabMode::Mip,
            Self::Airways | Self::Emphysema | Self::Thorax | Self::BilePancreas => SlabMode::MinIp,
        }
    }

    #[must_use]
    pub const fn level(self) -> f64 {
        match self {
            Self::LungNodule | Self::Thorax => -600.0,
            Self::Angio => 200.0,
            Self::Mediastinum => 40.0,
            Self::Bone => 500.0,
            Self::Airways => -700.0,
            Self::Emphysema => -850.0,
            Self::BilePancreas => 50.0,
        }
    }

    #[must_use]
    pub const fn width(self) -> f64 {
        match self {
            Self::LungNodule | Self::Thorax => 1500.0,
            Self::Angio | Self::Emphysema => 700.0,
            Self::Mediastinum => 400.0,
            Self::Bone => 2000.0,
            Self::Airways => 1000.0,
            Self::BilePancreas => 300.0,
        }
    }

    #[must_use]
    pub const fn suggested_thickness_mm(self) -> f64 {
        match self {
            Self::Angio => 15.0,
            // User decision: lung nodule MIP 20 mm (instead of the earlier recommendation of 10
            // mm).
            Self::LungNodule => 20.0,
            Self::Mediastinum | Self::Emphysema | Self::Thorax => 5.0,
            Self::Bone | Self::Airways | Self::BilePancreas => 10.0,
        }
    }

    #[must_use]
    pub const fn window(self) -> WindowLevel {
        WindowLevel {
            level: self.level(),
            width: self.width(),
        }
    }
}

/// Selectable window preset choices exposed to UI controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowPreset {
    SeriesWindow,
    AutoContrast,
    Custom,
    Ct(CtPreset),
}

/// Current window preset/source stored per slab mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivePreset {
    /// Verified-HU CT initial `MinIp` default (`L = -600, W = 1500`) prior to user preset selection.
    DefaultCtMinIp,
    SeriesWindow,
    AutoContrast,
    Custom,
    Ct(CtPreset),
}

const VERIFIED_CT_MIP_PRESETS: [WindowPreset; 6] = [
    WindowPreset::Ct(CtPreset::LungNodule),
    WindowPreset::Ct(CtPreset::Angio),
    WindowPreset::Ct(CtPreset::Mediastinum),
    WindowPreset::Ct(CtPreset::Bone),
    WindowPreset::SeriesWindow,
    WindowPreset::Custom,
];

const VERIFIED_CT_MINIP_PRESETS: [WindowPreset; 6] = [
    WindowPreset::Ct(CtPreset::Airways),
    WindowPreset::Ct(CtPreset::Emphysema),
    WindowPreset::Ct(CtPreset::Thorax),
    WindowPreset::Ct(CtPreset::BilePancreas),
    WindowPreset::SeriesWindow,
    WindowPreset::Custom,
];

const UNVERIFIED_CT_PRESETS: [WindowPreset; 2] = [WindowPreset::SeriesWindow, WindowPreset::Custom];

const NON_CT_PRESETS: [WindowPreset; 3] = [
    WindowPreset::SeriesWindow,
    WindowPreset::AutoContrast,
    WindowPreset::Custom,
];

/// Returns the static list of selectable presets for `(series_kind, mode)`.
#[must_use]
pub const fn available_presets_for(
    series_kind: SeriesKind,
    mode: SlabMode,
) -> &'static [WindowPreset] {
    match (series_kind, mode) {
        (SeriesKind::VerifiedHuCt, SlabMode::Mip) => &VERIFIED_CT_MIP_PRESETS,
        (SeriesKind::VerifiedHuCt, SlabMode::MinIp) => &VERIFIED_CT_MINIP_PRESETS,
        (SeriesKind::UnverifiedCt, _) => &UNVERIFIED_CT_PRESETS,
        (SeriesKind::NonCt, _) => &NON_CT_PRESETS,
    }
}

/// Held modifier and Space-pan keys tracked by the session and cleared on focus loss.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InputModifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub space: bool,
}

/// Normalized pointer buttons used by slab drag gestures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Middle,
    Right,
}

/// Active pointer gesture kind exposed in read-only snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureKind {
    SliceScroll,
    FreeRotate,
    Pan,
    WindowLevel,
}

/// Discrete keyboard keys routed to the slab page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlabKey {
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    PageUp,
    PageDown,
    Home,
    End,
    Plus,
    Equals,
    Minus,
    Escape,
    W,
    /// Disabled 2D shortcuts on the slab page (`F`, `R`, `I`, numeric presets, PNG export).
    F,
    R,
    I,
    NumericPreset(u8),
    PngExport,
    Other,
}

/// Single-path input events consumed by [`SlabState::apply`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlabEvent {
    SetMode(SlabMode),
    RequestThreeD,
    SelectPreset(WindowPreset),
    SetCustomWindow {
        level: f64,
        width: f64,
    },
    /// Delivers the host-computed auto-contrast W/L bound to a specific pending [`AutoContrastRequestId`].
    ResolveAutoContrast {
        request_id: AutoContrastRequestId,
        level: f64,
        width: f64,
    },
    /// Notifies [`SlabState`] that the outer host changed active slice, physical focus, or camera
    /// pose externally, invalidating any pending auto-contrast request on outdated projection data.
    ExternalProjectionChanged,
    ApplySuggestedThickness,
    /// The W/L and the recommended thickness of a CT preset in one logical operation (a single
    /// projection request). On error the state does not change.
    ApplyPresetAndThickness(CtPreset),
    SetThickness(SlabThickness),
    SetOrientation {
        axis: AnatomicalAxis,
        step_mm: f64,
        max_mm: f64,
    },
    SetFreeRotation(bool),
    ModifiersChanged(InputModifiers),
    /// Normalized wheel units (`+120.0` = 1 notch up, `-120.0` = 1 notch down).
    Wheel {
        units: f64,
    },
    PointerDown {
        button: PointerButton,
    },
    /// Logical pixel movement (`dx_px` right `+`, `dy_px` down `+`).
    PointerMove {
        dx_px: f64,
        dy_px: f64,
    },
    PointerUp {
        button: PointerButton,
    },
    DoubleClickLeft,
    KeyPress(SlabKey),
    FocusLost,
}

/// Conceptual 09G multi-slice slab depth (`OneSlice` is intentionally excluded here).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EngineDepth {
    Millimeters(f64),
    Full,
}

/// Projection specification differentiating single-plane sampling from multi-slice slab depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProjectionTarget {
    /// Single slice plane (`1 kesit`) handled by the outer reslice layer without fake mm depth.
    SingleSlice { mode: SlabMode },
    /// Multi-slice MIP/MinIP slab projection mapped to 09G `Mode` and `Depth`.
    Slab { mode: SlabMode, depth: EngineDepth },
}

/// Indicates whether a new projection is unconditionally required or contingent on host slice bounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProjectionDemand {
    None,
    /// Mode, orientation, rotation, or effective thickness changed.
    Required(ProjectionTarget),
    /// Slice navigation occurred; host rebuilds only if its clamped slice index actually moved.
    IfSliceChanged(ProjectionTarget),
}

/// 2D viewport transform intent (never triggers projection recomputation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransformChange {
    /// Logical pixel translation (`dx_px` right `+`, `dy_px` down `+`).
    Pan { dx_px: f64, dy_px: f64 },
    /// Multiplicative zoom factor (`> 0.0`, finite; host preserves cursor anchor on wheel zoom).
    Zoom { factor: f64 },
    /// Fit image to viewport (`DoubleClickLeft`).
    FitToView,
}

/// Relative or boundary slice navigation intent for the host-owned active slice cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceMotion {
    /// Non-zero slice index delta (`-` toward beginning/up, `+` toward end/down).
    Step(i32),
    First,
    Last,
}

/// View plane orientation update for the host-owned 3D geometry engine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OrientationChange {
    /// Snap/align to a primary anatomical axis while preserving physical 3D focus.
    AlignAxis(AnatomicalAxis),
    /// Relative free-rotation drag delta in logical pixels (already scaled by `0.25` with `Ctrl`).
    FreeRotateDelta { dx_px: f64, dy_px: f64 },
}

/// Non-localized notification code for UI presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserNotice {
    /// 3D mode was requested while host 3D capability is unavailable; fell back to slab `Mip`.
    ThreeDUnavailableFallbackToMip,
}

/// Out-of-scope host action requested by the slab session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalCommand {
    OpenThreeD,
    CloseSlab,
    /// Compute 1–99.5% auto-contrast W/L on `NonCt` data and deliver via
    /// [`SlabEvent::ResolveAutoContrast`] carrying this single-use token.
    RequestAutoContrast(AutoContrastRequestId),
    /// `Escape` cancelled an active locked slice-scroll drag; host may revert slice cursor.
    RollbackSlice,
    /// `Escape` cancelled an active pan or free-rotate drag; host may revert view transform/pose.
    RollbackTransform,
}

/// Fixed-size orthogonal effects returned by [`SlabState::apply`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Effects {
    pub panel_changed: bool,
    pub transform: Option<TransformChange>,
    pub window: Option<WindowLevel>,
    pub slice_motion: Option<SliceMotion>,
    pub orientation_change: Option<OrientationChange>,
    pub projection: ProjectionDemand,
    pub notice: Option<UserNotice>,
    pub external: Option<ExternalCommand>,
}

impl Effects {
    /// Empty effect value representing zero state or visual change.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            panel_changed: false,
            transform: None,
            window: None,
            slice_motion: None,
            orientation_change: None,
            projection: ProjectionDemand::None,
            notice: None,
            external: None,
        }
    }

    /// True when no redraw, transform, windowing, projection, notice, or host command is needed.
    #[must_use]
    pub const fn is_noop(&self) -> bool {
        !self.panel_changed
            && self.transform.is_none()
            && self.window.is_none()
            && self.slice_motion.is_none()
            && self.orientation_change.is_none()
            && matches!(self.projection, ProjectionDemand::None)
            && self.notice.is_none()
            && self.external.is_none()
    }

    /// True when only UI controls/cards/badges need redrawing (no pixel W/L, transform, or projection).
    #[must_use]
    pub const fn is_panel_only(&self) -> bool {
        self.panel_changed
            && self.transform.is_none()
            && self.window.is_none()
            && self.slice_motion.is_none()
            && self.orientation_change.is_none()
            && matches!(self.projection, ProjectionDemand::None)
            && self.notice.is_none()
            && self.external.is_none()
    }

    /// True when only the 2D pan/zoom/fit transform changed.
    #[must_use]
    pub const fn is_transform_only(&self) -> bool {
        !self.panel_changed
            && self.transform.is_some()
            && self.window.is_none()
            && self.slice_motion.is_none()
            && self.orientation_change.is_none()
            && matches!(self.projection, ProjectionDemand::None)
            && self.notice.is_none()
            && self.external.is_none()
    }

    /// True when pixel W/L remapping is required.
    #[must_use]
    pub const fn needs_window_update(&self) -> bool {
        self.window.is_some()
    }

    /// True when a new projection (unconditional or on clamped slice change) is requested.
    #[must_use]
    pub const fn needs_projection(&self) -> bool {
        !matches!(self.projection, ProjectionDemand::None)
    }
}

/// Initialization parameters validated by [`SlabState::new`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlabConfig {
    /// Host-supplied unique series session identifier (no global counter is used internally).
    pub session_id: u64,
    pub series_kind: SeriesKind,
    pub initial_level: f64,
    pub initial_width: f64,
    pub step_mm: f64,
    pub max_mm: f64,
    pub wl_sensitivity: f64,
    pub three_d_available: bool,
}

impl SlabConfig {
    /// Creates a configuration with `session_id = 0`, `wl_sensitivity = 1.0`, and `three_d_available = false`.
    #[must_use]
    pub const fn new(
        series_kind: SeriesKind,
        initial_level: f64,
        initial_width: f64,
        step_mm: f64,
        max_mm: f64,
    ) -> Self {
        Self {
            session_id: 0,
            series_kind,
            initial_level,
            initial_width,
            step_mm,
            max_mm,
            wl_sensitivity: 1.0,
            three_d_available: false,
        }
    }

    /// Assigns the external unique session identifier used to scope [`AutoContrastRequestId`] tokens.
    #[must_use]
    pub const fn with_session_id(mut self, session_id: u64) -> Self {
        self.session_id = session_id;
        self
    }

    #[must_use]
    pub const fn with_wl_sensitivity(mut self, wl_sensitivity: f64) -> Self {
        self.wl_sensitivity = wl_sensitivity;
        self
    }

    #[must_use]
    pub const fn with_three_d_available(mut self, three_d_available: bool) -> Self {
        self.three_d_available = three_d_available;
        self
    }
}

/// Read-only per-mode state snapshot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeSnapshot {
    pub window: WindowLevel,
    pub preset: ActivePreset,
    /// True once the user has explicitly selected a preset or custom W/L in this mode
    /// (drives thickness and orientation card visibility in the outer UI).
    pub preset_selected: bool,
    /// Effective thickness clamped to current axis bounds (visible in UI and sent to projection engine).
    pub thickness: SlabThickness,
    /// Stored user thickness preference preserved across temporary thin-axis switches.
    pub preferred_thickness: SlabThickness,
    pub suggested_thickness_mm: Option<f64>,
}

/// Complete read-only snapshot of [`SlabState`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlabSnapshot {
    pub session_id: u64,
    pub series_kind: SeriesKind,
    pub three_d_available: bool,
    pub entry_decision: EntryDecision,
    pub active_mode: SlabMode,
    pub orientation: AnatomicalAxis,
    pub free_rotation: bool,
    pub has_free_rotation_offset: bool,
    pub bounds: ThicknessBounds,
    pub series_window: WindowLevel,
    pub mip: ModeSnapshot,
    pub min_ip: ModeSnapshot,
    pub modifiers: InputModifiers,
    pub wheel_remainder: f64,
    pub active_gesture: Option<GestureKind>,
    pub pending_auto_contrast: Option<AutoContrastRequestId>,
}

impl SlabSnapshot {
    /// Returns the snapshot of the currently active slab mode (`Mip` or `MinIp`).
    #[must_use]
    pub const fn active_mode_state(&self) -> ModeSnapshot {
        match self.active_mode {
            SlabMode::Mip => self.mip,
            SlabMode::MinIp => self.min_ip,
        }
    }

    /// Translates the active mode and effective thickness into a host [`ProjectionTarget`].
    #[must_use]
    pub const fn active_projection_target(&self) -> ProjectionTarget {
        projection_target_for(self.active_mode, self.active_mode_state().thickness)
    }

    /// Returns the allowed window presets for the current series kind and active slab mode.
    #[must_use]
    pub const fn available_presets(&self) -> &'static [WindowPreset] {
        available_presets_for(self.series_kind, self.active_mode)
    }

    /// Estimates `≈ N` source slices along the current axis (`>= 1`, saturating at `u32::MAX`).
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn approx_source_slices(&self) -> u32 {
        let effective_mm = match self.active_mode_state().thickness {
            SlabThickness::OneSlice => return 1,
            SlabThickness::Millimeters(mm) => mm,
            SlabThickness::Full => self.bounds.max_mm(),
        };
        let ratio = (effective_mm / self.bounds.step_mm()).round();
        if !ratio.is_finite() || ratio >= f64::from(u32::MAX) {
            u32::MAX
        } else if ratio < 1.0 {
            1
        } else {
            ratio as u32
        }
    }
}

/// Validation and interaction errors; whenever returned, [`SlabState`] remains unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlabError {
    InvalidWindow,
    InvalidThicknessBounds,
    InvalidSensitivity,
    InvalidThickness,
    NonFiniteInput,
    NumericOverflow,
    InvalidZoomFactor,
    PresetNotAllowedForSeries,
    PresetModeMismatch,
    AutoContrastNotSupported,
    InactiveAutoContrast,
    NoSuggestedThickness,
}

impl fmt::Display for SlabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::InvalidWindow => "window level and width must be finite with width > 0",
            Self::InvalidThicknessBounds => {
                "thickness bounds step_mm and max_mm must be finite and > 0"
            }
            Self::InvalidSensitivity => "window/level drag sensitivity must be finite and > 0",
            Self::InvalidThickness => "millimeter thickness must be finite and > 0",
            Self::NonFiniteInput => "input delta or wheel units must be finite",
            Self::NumericOverflow => {
                "numeric overflow while computing interaction step or sequence"
            }
            Self::InvalidZoomFactor => "zoom multiplier must be finite and strictly positive",
            Self::PresetNotAllowedForSeries => {
                "preset is not permitted for this series classification"
            }
            Self::PresetModeMismatch => "CT preset does not belong to the active slab mode",
            Self::AutoContrastNotSupported => "auto-contrast is only supported for non-CT series",
            Self::InactiveAutoContrast => {
                "auto-contrast reply does not match an active, pending, unconsumed request"
            }
            Self::NoSuggestedThickness => {
                "no active preset thickness suggestion is available to apply"
            }
        };
        f.write_str(msg)
    }
}

impl Error for SlabError {}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ModeState {
    window: WindowLevel,
    preset: ActivePreset,
    preset_selected: bool,
    thickness: SlabThickness,
    preferred_thickness: SlabThickness,
    suggested_thickness_mm: Option<f64>,
}

impl ModeState {
    const fn to_snapshot(self) -> ModeSnapshot {
        ModeSnapshot {
            window: self.window,
            preset: self.preset,
            preset_selected: self.preset_selected,
            thickness: self.thickness,
            preferred_thickness: self.preferred_thickness,
            suggested_thickness_mm: self.suggested_thickness_mm,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct WindowDragAnchor {
    start_window: WindowLevel,
    start_preset: ActivePreset,
    start_preset_selected: bool,
    start_suggestion: Option<f64>,
    gain: f64,
    min_width: f64,
    total_dx_px: f64,
    total_dy_px: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ActiveDrag {
    SliceScroll { remainder_dy_px: f64 },
    FreeRotate { start_has_offset: bool },
    Pan { button: PointerButton },
    WindowLevel(WindowDragAnchor),
}

impl ActiveDrag {
    const fn kind(&self) -> GestureKind {
        match self {
            Self::SliceScroll { .. } => GestureKind::SliceScroll,
            Self::FreeRotate { .. } => GestureKind::FreeRotate,
            Self::Pan { .. } => GestureKind::Pan,
            Self::WindowLevel(_) => GestureKind::WindowLevel,
        }
    }

    const fn button(&self) -> PointerButton {
        match self {
            Self::SliceScroll { .. } | Self::FreeRotate { .. } => PointerButton::Left,
            Self::Pan { button } => *button,
            Self::WindowLevel(_) => PointerButton::Right,
        }
    }
}

/// Isolated, bounded MIP/MinIP interaction state machine for a single series session.
#[derive(Debug, Clone, PartialEq)]
pub struct SlabState {
    session_id: u64,
    series_kind: SeriesKind,
    three_d_available: bool,
    entry_decision: EntryDecision,
    wl_sensitivity: f64,
    series_window: WindowLevel,
    active_mode: SlabMode,
    orientation: AnatomicalAxis,
    free_rotation: bool,
    has_free_rotation_offset: bool,
    bounds: ThicknessBounds,
    mip: ModeState,
    min_ip: ModeState,
    modifiers: InputModifiers,
    wheel_remainder: f64,
    active_drag: Option<ActiveDrag>,
    auto_contrast_seq: u64,
    pending_auto_contrast: Option<AutoContrastRequestId>,
}

impl SlabState {
    /// Creates a validated slab session initialized on `Axial` orientation and `Mip` slab state.
    ///
    /// # Errors
    /// Returns [`SlabError`] if initial window, thickness bounds, or sensitivity is non-finite or non-positive.
    pub fn new(config: SlabConfig) -> Result<Self, SlabError> {
        let series_window = WindowLevel::new(config.initial_level, config.initial_width)?;
        let bounds = ThicknessBounds::new(config.step_mm, config.max_mm)?;
        if !config.wl_sensitivity.is_finite() || config.wl_sensitivity <= 0.0 {
            return Err(SlabError::InvalidSensitivity);
        }

        let initial_preferred = SlabThickness::Millimeters(DEFAULT_THICKNESS_MM);
        let initial_effective = SlabThickness::Millimeters(bounds.clamp_mm(DEFAULT_THICKNESS_MM));

        let mip = ModeState {
            window: series_window,
            preset: ActivePreset::SeriesWindow,
            preset_selected: false,
            thickness: initial_effective,
            preferred_thickness: initial_preferred,
            suggested_thickness_mm: None,
        };

        let (min_ip_window, min_ip_preset) = match config.series_kind {
            SeriesKind::VerifiedHuCt => (
                WindowLevel {
                    level: VERIFIED_CT_MINIP_DEFAULT_LEVEL,
                    width: VERIFIED_CT_MINIP_DEFAULT_WIDTH,
                },
                ActivePreset::DefaultCtMinIp,
            ),
            SeriesKind::UnverifiedCt | SeriesKind::NonCt => {
                (series_window, ActivePreset::SeriesWindow)
            }
        };

        let min_ip = ModeState {
            window: min_ip_window,
            preset: min_ip_preset,
            preset_selected: false,
            thickness: initial_effective,
            preferred_thickness: initial_preferred,
            suggested_thickness_mm: None,
        };

        let entry_decision = resolve_entry(config.series_kind, config.three_d_available);

        Ok(Self {
            session_id: config.session_id,
            series_kind: config.series_kind,
            three_d_available: config.three_d_available,
            entry_decision,
            wl_sensitivity: config.wl_sensitivity,
            series_window,
            active_mode: SlabMode::Mip,
            orientation: AnatomicalAxis::Axial,
            free_rotation: false,
            has_free_rotation_offset: false,
            bounds,
            mip,
            min_ip,
            modifiers: InputModifiers::default(),
            wheel_remainder: 0.0,
            active_drag: None,
            auto_contrast_seq: 0,
            pending_auto_contrast: None,
        })
    }

    /// Returns the opening target and capability-resolved action for this series.
    #[must_use]
    pub const fn entry_decision(&self) -> EntryDecision {
        self.entry_decision
    }

    /// Returns a complete fixed-size read-only snapshot of current state.
    #[must_use]
    pub const fn snapshot(&self) -> SlabSnapshot {
        SlabSnapshot {
            session_id: self.session_id,
            series_kind: self.series_kind,
            three_d_available: self.three_d_available,
            entry_decision: self.entry_decision,
            active_mode: self.active_mode,
            orientation: self.orientation,
            free_rotation: self.free_rotation,
            has_free_rotation_offset: self.has_free_rotation_offset,
            bounds: self.bounds,
            series_window: self.series_window,
            mip: self.mip.to_snapshot(),
            min_ip: self.min_ip.to_snapshot(),
            modifiers: self.modifiers,
            wheel_remainder: self.wheel_remainder,
            active_gesture: match &self.active_drag {
                Some(drag) => Some(drag.kind()),
                None => None,
            },
            pending_auto_contrast: self.pending_auto_contrast,
        }
    }

    /// Applies one normalized event atomically.
    ///
    /// # Errors
    /// Returns [`SlabError`] for invalid, non-finite, overflowing, stale, or disallowed inputs;
    /// `self` is guaranteed completely unchanged whenever an error is returned.
    pub fn apply(&mut self, event: SlabEvent) -> Result<Effects, SlabError> {
        match event {
            SlabEvent::SetMode(mode) => Ok(self.apply_set_mode(mode)),
            SlabEvent::RequestThreeD => Ok(self.apply_request_three_d()),
            SlabEvent::SelectPreset(preset) => self.apply_select_preset(preset),
            SlabEvent::SetCustomWindow { level, width } => {
                self.apply_set_custom_window(level, width)
            }
            SlabEvent::ResolveAutoContrast {
                request_id,
                level,
                width,
            } => self.apply_resolve_auto_contrast(request_id, level, width),
            SlabEvent::ExternalProjectionChanged => Ok(self.apply_external_projection_changed()),
            SlabEvent::ApplySuggestedThickness => self.apply_suggested_thickness(),
            SlabEvent::ApplyPresetAndThickness(ct) => self.apply_preset_and_thickness(ct),
            SlabEvent::SetThickness(thickness) => self.apply_set_thickness(thickness),
            SlabEvent::SetOrientation {
                axis,
                step_mm,
                max_mm,
            } => self.apply_set_orientation(axis, step_mm, max_mm),
            SlabEvent::SetFreeRotation(enabled) => Ok(self.apply_set_free_rotation(enabled)),
            SlabEvent::ModifiersChanged(modifiers) => Ok(self.apply_modifiers_changed(modifiers)),
            SlabEvent::Wheel { units } => self.apply_wheel(units),
            SlabEvent::PointerDown { button } => self.apply_pointer_down(button),
            SlabEvent::PointerMove { dx_px, dy_px } => self.apply_pointer_move(dx_px, dy_px),
            SlabEvent::PointerUp { button } => Ok(self.apply_pointer_up(button)),
            SlabEvent::DoubleClickLeft => Ok(self.apply_double_click_left()),
            SlabEvent::KeyPress(key) => Ok(self.apply_key_press(key)),
            SlabEvent::FocusLost => Ok(self.apply_focus_lost()),
        }
    }

    const fn active_mode_ref(&self) -> &ModeState {
        match self.active_mode {
            SlabMode::Mip => &self.mip,
            SlabMode::MinIp => &self.min_ip,
        }
    }

    fn active_mode_mut(&mut self) -> &mut ModeState {
        match self.active_mode {
            SlabMode::Mip => &mut self.mip,
            SlabMode::MinIp => &mut self.min_ip,
        }
    }

    const fn current_projection_target(&self) -> ProjectionTarget {
        projection_target_for(self.active_mode, self.active_mode_ref().thickness)
    }

    fn clear_active_window_drag(&mut self) {
        if matches!(self.active_drag, Some(ActiveDrag::WindowLevel(_))) {
            self.active_drag = None;
        }
    }

    fn apply_external_projection_changed(&mut self) -> Effects {
        self.pending_auto_contrast = None;
        Effects::none()
    }

    fn apply_set_mode(&mut self, target_mode: SlabMode) -> Effects {
        if self.active_mode == target_mode {
            return Effects::none();
        }
        let prev_window = self.active_mode_ref().window;
        self.wheel_remainder = 0.0;
        self.active_drag = None;
        self.pending_auto_contrast = None;
        self.active_mode = target_mode;

        let new_window = self.active_mode_ref().window;
        Effects {
            panel_changed: true,
            window: (new_window != prev_window).then_some(new_window),
            projection: ProjectionDemand::Required(self.current_projection_target()),
            ..Effects::none()
        }
    }

    fn apply_request_three_d(&mut self) -> Effects {
        // Clear transient gesture/modifier/wheel state and drop in-flight auto-contrast tokens
        // when leaving for 3D while preserving both slab mode configurations intact.
        self.active_drag = None;
        self.modifiers = InputModifiers::default();
        self.wheel_remainder = 0.0;
        self.pending_auto_contrast = None;

        if self.three_d_available {
            return Effects {
                external: Some(ExternalCommand::OpenThreeD),
                ..Effects::none()
            };
        }

        let mut effects = self.apply_set_mode(SlabMode::Mip);
        effects.notice = Some(UserNotice::ThreeDUnavailableFallbackToMip);
        effects
    }

    fn apply_select_preset(&mut self, preset: WindowPreset) -> Result<Effects, SlabError> {
        match preset {
            WindowPreset::Ct(ct) => {
                if self.series_kind != SeriesKind::VerifiedHuCt {
                    return Err(SlabError::PresetNotAllowedForSeries);
                }
                if ct.mode() != self.active_mode {
                    return Err(SlabError::PresetModeMismatch);
                }
                self.clear_active_window_drag();
                self.pending_auto_contrast = None;
                let target_window = ct.window();
                let target_preset = ActivePreset::Ct(ct);
                let target_suggestion = Some(ct.suggested_thickness_mm());

                let mode_state = self.active_mode_mut();
                let window_changed = mode_state.window != target_window;
                let meta_changed = mode_state.preset != target_preset
                    || !mode_state.preset_selected
                    || mode_state.suggested_thickness_mm != target_suggestion;

                mode_state.window = target_window;
                mode_state.preset = target_preset;
                mode_state.preset_selected = true;
                mode_state.suggested_thickness_mm = target_suggestion;

                Ok(Effects {
                    panel_changed: window_changed || meta_changed,
                    window: window_changed.then_some(target_window),
                    ..Effects::none()
                })
            }
            WindowPreset::SeriesWindow => {
                self.clear_active_window_drag();
                self.pending_auto_contrast = None;
                let target_window = self.series_window;
                let mode_state = self.active_mode_mut();
                let window_changed = mode_state.window != target_window;
                let meta_changed = mode_state.preset != ActivePreset::SeriesWindow
                    || !mode_state.preset_selected
                    || mode_state.suggested_thickness_mm.is_some();

                mode_state.window = target_window;
                mode_state.preset = ActivePreset::SeriesWindow;
                mode_state.preset_selected = true;
                mode_state.suggested_thickness_mm = None;

                Ok(Effects {
                    panel_changed: window_changed || meta_changed,
                    window: window_changed.then_some(target_window),
                    ..Effects::none()
                })
            }
            WindowPreset::AutoContrast => {
                if self.series_kind != SeriesKind::NonCt {
                    return Err(SlabError::PresetNotAllowedForSeries);
                }
                let next_seq = self
                    .auto_contrast_seq
                    .checked_add(1)
                    .ok_or(SlabError::NumericOverflow)?;
                self.auto_contrast_seq = next_seq;
                self.clear_active_window_drag();

                let request_id = AutoContrastRequestId {
                    session_id: self.session_id,
                    mode: self.active_mode,
                    sequence: next_seq,
                };
                self.pending_auto_contrast = Some(request_id);

                let mode_state = self.active_mode_mut();
                let meta_changed = mode_state.preset != ActivePreset::AutoContrast
                    || !mode_state.preset_selected
                    || mode_state.suggested_thickness_mm.is_some();

                mode_state.preset = ActivePreset::AutoContrast;
                mode_state.preset_selected = true;
                mode_state.suggested_thickness_mm = None;

                Ok(Effects {
                    panel_changed: meta_changed,
                    external: Some(ExternalCommand::RequestAutoContrast(request_id)),
                    ..Effects::none()
                })
            }
            WindowPreset::Custom => {
                self.clear_active_window_drag();
                self.pending_auto_contrast = None;
                let mode_state = self.active_mode_mut();
                let meta_changed = mode_state.preset != ActivePreset::Custom
                    || !mode_state.preset_selected
                    || mode_state.suggested_thickness_mm.is_some();

                mode_state.preset = ActivePreset::Custom;
                mode_state.preset_selected = true;
                mode_state.suggested_thickness_mm = None;

                Ok(Effects {
                    panel_changed: meta_changed,
                    ..Effects::none()
                })
            }
        }
    }

    fn apply_set_custom_window(&mut self, level: f64, width: f64) -> Result<Effects, SlabError> {
        let target_window = WindowLevel::new(level, width)?;
        self.clear_active_window_drag();
        self.pending_auto_contrast = None;
        let mode_state = self.active_mode_mut();
        let window_changed = mode_state.window != target_window;
        let meta_changed = mode_state.preset != ActivePreset::Custom
            || !mode_state.preset_selected
            || mode_state.suggested_thickness_mm.is_some();

        mode_state.window = target_window;
        mode_state.preset = ActivePreset::Custom;
        mode_state.preset_selected = true;
        mode_state.suggested_thickness_mm = None;

        Ok(Effects {
            panel_changed: window_changed || meta_changed,
            window: window_changed.then_some(target_window),
            ..Effects::none()
        })
    }

    fn apply_resolve_auto_contrast(
        &mut self,
        request_id: AutoContrastRequestId,
        level: f64,
        width: f64,
    ) -> Result<Effects, SlabError> {
        if self.series_kind != SeriesKind::NonCt {
            return Err(SlabError::AutoContrastNotSupported);
        }
        let target_window = WindowLevel::new(level, width)?;
        if self.pending_auto_contrast != Some(request_id)
            || request_id.session_id != self.session_id
            || request_id.mode != self.active_mode
            || self.active_mode_ref().preset != ActivePreset::AutoContrast
        {
            return Err(SlabError::InactiveAutoContrast);
        }

        // Single-use consumption: accepted token cannot be replayed.
        // A right button may be down without having moved yet (a pending request implies no
        // real W/L motion): the drag then starts from the accepted result, not the replaced one.
        let anchor = match self.active_drag {
            Some(ActiveDrag::WindowLevel(_)) => {
                let mut accepted = *self.active_mode_ref();
                accepted.window = target_window;
                Some(window_anchor(&accepted, self.wl_sensitivity)?)
            }
            _ => None,
        };

        self.pending_auto_contrast = None;
        if let Some(anchor) = anchor {
            self.active_drag = Some(ActiveDrag::WindowLevel(anchor));
        }
        let mode_state = self.active_mode_mut();
        let window_changed = mode_state.window != target_window;
        mode_state.window = target_window;

        Ok(Effects {
            panel_changed: window_changed,
            window: window_changed.then_some(target_window),
            ..Effects::none()
        })
    }

    fn apply_preset_and_thickness(&mut self, ct: CtPreset) -> Result<Effects, SlabError> {
        if self.series_kind != SeriesKind::VerifiedHuCt {
            return Err(SlabError::PresetNotAllowedForSeries);
        }
        if ct.mode() != self.active_mode {
            return Err(SlabError::PresetModeMismatch);
        }
        // Validate first: if the thickness cannot be resolved, the preset is not applied either.
        let (preferred, effective) =
            resolve_mm_preference_and_effective(ct.suggested_thickness_mm(), self.bounds)?;
        let window = self.apply_select_preset(WindowPreset::Ct(ct))?;
        let thickness = self.commit_thickness_choice(preferred, effective);
        Ok(Effects {
            panel_changed: window.panel_changed || thickness.panel_changed,
            window: window.window,
            projection: thickness.projection,
            ..Effects::none()
        })
    }

    fn apply_suggested_thickness(&mut self) -> Result<Effects, SlabError> {
        let Some(suggested_mm) = self.active_mode_ref().suggested_thickness_mm else {
            return Err(SlabError::NoSuggestedThickness);
        };
        let (new_preferred, new_effective) =
            resolve_mm_preference_and_effective(suggested_mm, self.bounds)?;
        Ok(self.commit_thickness_choice(new_preferred, new_effective))
    }

    fn apply_set_thickness(&mut self, requested: SlabThickness) -> Result<Effects, SlabError> {
        let (new_preferred, new_effective) = match requested {
            SlabThickness::OneSlice => (SlabThickness::OneSlice, SlabThickness::OneSlice),
            SlabThickness::Full => (SlabThickness::Full, SlabThickness::Full),
            SlabThickness::Millimeters(mm) => resolve_mm_preference_and_effective(mm, self.bounds)?,
        };
        Ok(self.commit_thickness_choice(new_preferred, new_effective))
    }

    fn commit_thickness_choice(
        &mut self,
        new_preferred: SlabThickness,
        new_effective: SlabThickness,
    ) -> Effects {
        let prev_effective = self.active_mode_ref().thickness;
        let prev_preferred = self.active_mode_ref().preferred_thickness;
        let effective_changed = !prev_effective.same_effective(new_effective);
        let preferred_changed = !prev_preferred.same_effective(new_preferred);

        if !effective_changed && !preferred_changed {
            return Effects::none();
        }

        let mode_state = self.active_mode_mut();
        mode_state.preferred_thickness = new_preferred;
        mode_state.thickness = new_effective;

        if effective_changed {
            self.pending_auto_contrast = None;
        }

        Effects {
            panel_changed: true,
            projection: if effective_changed {
                ProjectionDemand::Required(self.current_projection_target())
            } else {
                ProjectionDemand::None
            },
            ..Effects::none()
        }
    }

    fn apply_set_orientation(
        &mut self,
        axis: AnatomicalAxis,
        step_mm: f64,
        max_mm: f64,
    ) -> Result<Effects, SlabError> {
        let new_bounds = ThicknessBounds::new(step_mm, max_mm)?;

        let axis_or_pose_changed = axis != self.orientation || self.has_free_rotation_offset;
        let bounds_changed = new_bounds != self.bounds;

        if !axis_or_pose_changed && !bounds_changed {
            return Ok(Effects::none());
        }

        let prev_active_thickness = self.active_mode_ref().thickness;
        let prev_max_mm = self.bounds.max_mm();

        // Recompute effective thickness of both modes from their stored preferences without
        // overwriting either mode's preferred_thickness.
        self.mip.thickness = reclamp_intent(self.mip.preferred_thickness, new_bounds);
        self.min_ip.thickness = reclamp_intent(self.min_ip.preferred_thickness, new_bounds);
        self.bounds = new_bounds;

        if axis_or_pose_changed {
            self.orientation = axis;
            self.has_free_rotation_offset = false;
            self.wheel_remainder = 0.0;
            if matches!(
                self.active_drag,
                Some(ActiveDrag::SliceScroll { .. } | ActiveDrag::FreeRotate { .. })
            ) {
                self.active_drag = None;
            }
        }

        let active_thickness = self.active_mode_ref().thickness;
        let effective_depth_changed = !prev_active_thickness.same_effective(active_thickness)
            || (matches!(active_thickness, SlabThickness::Full)
                && (new_bounds.max_mm() - prev_max_mm).abs() > THICKNESS_EQUALITY_EPS_MM);

        let needs_projection = axis_or_pose_changed || effective_depth_changed;
        if needs_projection {
            self.pending_auto_contrast = None;
        }

        Ok(Effects {
            panel_changed: true,
            orientation_change: axis_or_pose_changed.then_some(OrientationChange::AlignAxis(axis)),
            projection: if needs_projection {
                ProjectionDemand::Required(self.current_projection_target())
            } else {
                ProjectionDemand::None
            },
            ..Effects::none()
        })
    }

    fn apply_set_free_rotation(&mut self, enabled: bool) -> Effects {
        if self.free_rotation == enabled {
            return Effects::none();
        }
        self.free_rotation = enabled;
        if matches!(
            self.active_drag,
            Some(ActiveDrag::SliceScroll { .. } | ActiveDrag::FreeRotate { .. })
        ) {
            self.active_drag = None;
        }
        Effects {
            panel_changed: true,
            ..Effects::none()
        }
    }

    fn apply_modifiers_changed(&mut self, modifiers: InputModifiers) -> Effects {
        let ctrl_changed = self.modifiers.ctrl != modifiers.ctrl;
        self.modifiers = modifiers;

        // When Ctrl toggles mid-drag during locked slice scrolling, reset sub-step pixel
        // remainder to avoid speed-transition jumps.
        if ctrl_changed
            && let Some(ActiveDrag::SliceScroll { remainder_dy_px }) = &mut self.active_drag
        {
            *remainder_dy_px = 0.0;
        }
        Effects::none()
    }

    #[allow(clippy::cast_possible_truncation)]
    fn apply_wheel(&mut self, units: f64) -> Result<Effects, SlabError> {
        if !units.is_finite() {
            return Err(SlabError::NonFiniteInput);
        }
        if units == 0.0 {
            return Ok(Effects::none());
        }

        if self.modifiers.ctrl {
            let exponent = WHEEL_ZOOM_EXPONENT_PER_NOTCH * (units / WHEEL_UNITS_PER_NOTCH);
            let factor = exponent.exp();
            if !factor.is_finite() || factor <= 0.0 {
                return Err(SlabError::InvalidZoomFactor);
            }
            if (factor - 1.0).abs() == 0.0 {
                return Ok(Effects::none());
            }
            return Ok(Effects {
                transform: Some(TransformChange::Zoom { factor }),
                ..Effects::none()
            });
        }

        // Plain wheel (and Shift+wheel, since Shift has no multiplier in slab mode):
        // accumulate algebraic remainder; +120 units -> -1 slice.
        let acc = self.wheel_remainder + units;
        if !acc.is_finite() {
            return Err(SlabError::NumericOverflow);
        }
        let notches_f = (acc / WHEEL_UNITS_PER_NOTCH).trunc();
        // Because slice_delta = -notches, notches == i32::MIN would overflow on negation.
        if !notches_f.is_finite()
            || notches_f <= f64::from(i32::MIN)
            || notches_f > f64::from(i32::MAX)
        {
            return Err(SlabError::NumericOverflow);
        }

        let notches = notches_f as i32;
        let new_remainder = canonical_zero(acc - f64::from(notches) * WHEEL_UNITS_PER_NOTCH);
        self.wheel_remainder = new_remainder;

        let Some(slice_delta) = notches.checked_neg() else {
            return Err(SlabError::NumericOverflow);
        };
        if slice_delta == 0 {
            return Ok(Effects::none());
        }

        self.pending_auto_contrast = None;
        Ok(Effects {
            slice_motion: Some(SliceMotion::Step(slice_delta)),
            projection: ProjectionDemand::IfSliceChanged(self.current_projection_target()),
            ..Effects::none()
        })
    }

    fn apply_pointer_down(&mut self, button: PointerButton) -> Result<Effects, SlabError> {
        if self.active_drag.is_some() {
            return Ok(Effects::none());
        }

        let drag = match button {
            PointerButton::Middle => ActiveDrag::Pan {
                button: PointerButton::Middle,
            },
            PointerButton::Left => {
                if self.modifiers.space {
                    ActiveDrag::Pan {
                        button: PointerButton::Left,
                    }
                } else if self.free_rotation {
                    ActiveDrag::FreeRotate {
                        start_has_offset: self.has_free_rotation_offset,
                    }
                } else {
                    ActiveDrag::SliceScroll {
                        remainder_dy_px: 0.0,
                    }
                }
            }
            PointerButton::Right => {
                ActiveDrag::WindowLevel(window_anchor(self.active_mode_ref(), self.wl_sensitivity)?)
            }
        };

        self.active_drag = Some(drag);
        Ok(Effects::none())
    }

    #[allow(clippy::similar_names)]
    fn apply_pointer_move(&mut self, dx_px: f64, dy_px: f64) -> Result<Effects, SlabError> {
        if !dx_px.is_finite() || !dy_px.is_finite() {
            return Err(SlabError::NonFiniteInput);
        }
        let Some(drag) = self.active_drag else {
            return Ok(Effects::none());
        };
        if dx_px == 0.0 && dy_px == 0.0 {
            return Ok(Effects::none());
        }

        match drag {
            ActiveDrag::SliceScroll { remainder_dy_px } => {
                self.move_slice_scroll(remainder_dy_px, dy_px)
            }
            ActiveDrag::FreeRotate { .. } => self.move_free_rotate(dx_px, dy_px),
            ActiveDrag::Pan { .. } => Ok(Effects {
                transform: Some(TransformChange::Pan {
                    dx_px: canonical_zero(dx_px),
                    dy_px: canonical_zero(dy_px),
                }),
                ..Effects::none()
            }),
            ActiveDrag::WindowLevel(anchor) => self.move_window_level(anchor, dx_px, dy_px),
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    fn move_slice_scroll(
        &mut self,
        remainder_dy_px: f64,
        dy_px: f64,
    ) -> Result<Effects, SlabError> {
        let step_px = if self.modifiers.ctrl {
            SLICE_DRAG_FINE_PX_PER_STEP
        } else {
            SLICE_DRAG_PX_PER_STEP
        };
        let acc = remainder_dy_px + dy_px;
        if !acc.is_finite() {
            return Err(SlabError::NumericOverflow);
        }
        let steps_f = (acc / step_px).trunc();
        if !steps_f.is_finite() || steps_f < f64::from(i32::MIN) || steps_f > f64::from(i32::MAX) {
            return Err(SlabError::NumericOverflow);
        }
        let steps = steps_f as i32;
        let next_remainder = canonical_zero(acc - f64::from(steps) * step_px);
        self.active_drag = Some(ActiveDrag::SliceScroll {
            remainder_dy_px: next_remainder,
        });

        if steps == 0 {
            return Ok(Effects::none());
        }
        self.pending_auto_contrast = None;
        Ok(Effects {
            slice_motion: Some(SliceMotion::Step(steps)),
            projection: ProjectionDemand::IfSliceChanged(self.current_projection_target()),
            ..Effects::none()
        })
    }

    #[allow(clippy::similar_names)]
    fn move_free_rotate(&mut self, dx_px: f64, dy_px: f64) -> Result<Effects, SlabError> {
        let scale = if self.modifiers.ctrl {
            FREE_ROTATE_FINE_SCALE
        } else {
            1.0
        };
        let scaled_dx = canonical_zero(dx_px * scale);
        let scaled_dy = canonical_zero(dy_px * scale);
        if !scaled_dx.is_finite() || !scaled_dy.is_finite() {
            return Err(SlabError::NumericOverflow);
        }
        if scaled_dx == 0.0 && scaled_dy == 0.0 {
            return Ok(Effects::none());
        }
        self.has_free_rotation_offset = true;
        self.pending_auto_contrast = None;
        Ok(Effects {
            orientation_change: Some(OrientationChange::FreeRotateDelta {
                dx_px: scaled_dx,
                dy_px: scaled_dy,
            }),
            projection: ProjectionDemand::Required(self.current_projection_target()),
            ..Effects::none()
        })
    }

    #[allow(clippy::similar_names)]
    fn move_window_level(
        &mut self,
        anchor: WindowDragAnchor,
        dx_px: f64,
        dy_px: f64,
    ) -> Result<Effects, SlabError> {
        let next_total_dx = anchor.total_dx_px + dx_px;
        let next_total_dy = anchor.total_dy_px + dy_px;
        if !next_total_dx.is_finite() || !next_total_dy.is_finite() {
            return Err(SlabError::NumericOverflow);
        }
        let raw_width = anchor.start_window.width() + next_total_dx * anchor.gain;
        // Upward screen motion (dy_px < 0) increases window level.
        let next_level = anchor.start_window.level() - next_total_dy * anchor.gain;
        if !raw_width.is_finite() || !next_level.is_finite() {
            return Err(SlabError::NumericOverflow);
        }
        let next_width = raw_width.max(anchor.min_width);
        let target_window = WindowLevel::new(next_level, next_width)?;

        self.active_drag = Some(ActiveDrag::WindowLevel(WindowDragAnchor {
            total_dx_px: canonical_zero(next_total_dx),
            total_dy_px: canonical_zero(next_total_dy),
            ..anchor
        }));
        self.pending_auto_contrast = None;

        let mode_state = self.active_mode_mut();
        let window_changed = mode_state.window != target_window;
        let meta_changed = mode_state.preset != ActivePreset::Custom
            || !mode_state.preset_selected
            || mode_state.suggested_thickness_mm.is_some();

        mode_state.window = target_window;
        mode_state.preset = ActivePreset::Custom;
        mode_state.preset_selected = true;
        mode_state.suggested_thickness_mm = None;

        Ok(Effects {
            panel_changed: window_changed || meta_changed,
            window: window_changed.then_some(target_window),
            ..Effects::none()
        })
    }

    fn apply_pointer_up(&mut self, button: PointerButton) -> Effects {
        if let Some(active) = self.active_drag
            && active.button() == button
        {
            self.active_drag = None;
        }
        Effects::none()
    }

    fn apply_double_click_left(&mut self) -> Effects {
        if let Some(active) = self.active_drag
            && active.button() == PointerButton::Left
        {
            self.active_drag = None;
        }
        Effects {
            transform: Some(TransformChange::FitToView),
            ..Effects::none()
        }
    }

    fn apply_key_press(&mut self, key: SlabKey) -> Effects {
        match key {
            SlabKey::ArrowUp | SlabKey::ArrowLeft => {
                self.slice_motion_effects(SliceMotion::Step(-1))
            }
            SlabKey::ArrowDown | SlabKey::ArrowRight => {
                self.slice_motion_effects(SliceMotion::Step(1))
            }
            SlabKey::PageUp => self.slice_motion_effects(SliceMotion::Step(-10)),
            SlabKey::PageDown => self.slice_motion_effects(SliceMotion::Step(10)),
            SlabKey::Home => self.slice_motion_effects(SliceMotion::First),
            SlabKey::End => self.slice_motion_effects(SliceMotion::Last),
            SlabKey::Plus | SlabKey::Equals => Effects {
                transform: Some(TransformChange::Zoom {
                    factor: KEY_ZOOM_STEP_FACTOR,
                }),
                ..Effects::none()
            },
            SlabKey::Minus => Effects {
                transform: Some(TransformChange::Zoom {
                    factor: 1.0 / KEY_ZOOM_STEP_FACTOR,
                }),
                ..Effects::none()
            },
            SlabKey::W => {
                if self.modifiers.ctrl && !self.modifiers.alt {
                    self.active_drag = None;
                    self.wheel_remainder = 0.0;
                    self.pending_auto_contrast = None;
                    Effects {
                        external: Some(ExternalCommand::CloseSlab),
                        ..Effects::none()
                    }
                } else {
                    Effects::none()
                }
            }
            SlabKey::Escape => self.apply_escape(),
            SlabKey::F
            | SlabKey::R
            | SlabKey::I
            | SlabKey::NumericPreset(_)
            | SlabKey::PngExport
            | SlabKey::Other => Effects::none(),
        }
    }

    fn slice_motion_effects(&mut self, motion: SliceMotion) -> Effects {
        self.pending_auto_contrast = None;
        Effects {
            slice_motion: Some(motion),
            projection: ProjectionDemand::IfSliceChanged(self.current_projection_target()),
            ..Effects::none()
        }
    }

    fn apply_escape(&mut self) -> Effects {
        let Some(drag) = self.active_drag.take() else {
            return Effects::none();
        };

        match drag {
            ActiveDrag::WindowLevel(anchor) => {
                let mode_state = self.active_mode_mut();
                let window_changed = mode_state.window != anchor.start_window;
                let meta_changed = mode_state.preset != anchor.start_preset
                    || mode_state.preset_selected != anchor.start_preset_selected
                    || mode_state.suggested_thickness_mm != anchor.start_suggestion;

                mode_state.window = anchor.start_window;
                mode_state.preset = anchor.start_preset;
                mode_state.preset_selected = anchor.start_preset_selected;
                mode_state.suggested_thickness_mm = anchor.start_suggestion;

                Effects {
                    panel_changed: window_changed || meta_changed,
                    window: window_changed.then_some(anchor.start_window),
                    ..Effects::none()
                }
            }
            ActiveDrag::SliceScroll { .. } => {
                self.pending_auto_contrast = None;
                Effects {
                    external: Some(ExternalCommand::RollbackSlice),
                    ..Effects::none()
                }
            }
            ActiveDrag::FreeRotate { start_has_offset } => {
                self.has_free_rotation_offset = start_has_offset;
                self.pending_auto_contrast = None;
                Effects {
                    external: Some(ExternalCommand::RollbackTransform),
                    ..Effects::none()
                }
            }
            ActiveDrag::Pan { .. } => Effects {
                external: Some(ExternalCommand::RollbackTransform),
                ..Effects::none()
            },
        }
    }

    fn apply_focus_lost(&mut self) -> Effects {
        self.active_drag = None;
        self.modifiers = InputModifiers::default();
        self.wheel_remainder = 0.0;
        Effects::none()
    }
}

impl SlabState {
    /// The host's screen still shows `visible` while the state holds a newer window (an accepted
    /// automatic contrast not presented yet): a drag that has not moved starts from what is seen.
    pub fn anchor_window_drag(&mut self, visible: WindowLevel) {
        let Some(ActiveDrag::WindowLevel(old)) = self.active_drag else {
            return;
        };
        if old.total_dx_px != 0.0 || old.total_dy_px != 0.0 || old.start_window == visible {
            return;
        }
        let mut base = *self.active_mode_ref();
        base.window = visible;
        if let Ok(anchor) = window_anchor(&base, self.wl_sensitivity) {
            self.active_drag = Some(ActiveDrag::WindowLevel(WindowDragAnchor {
                start_preset: old.start_preset,
                start_preset_selected: old.start_preset_selected,
                start_suggestion: old.start_suggestion,
                ..anchor
            }));
        }
    }

    /// The view normal moved by free rotation: navigation step and range follow it. Both modes'
    /// effective thickness is recomputed from their unchanged preference.
    pub fn set_projection_bounds(&mut self, step_mm: f64, max_mm: f64) -> Result<(), SlabError> {
        let bounds = ThicknessBounds::new(step_mm, max_mm)?;
        if bounds != self.bounds {
            self.mip.thickness = reclamp_intent(self.mip.preferred_thickness, bounds);
            self.min_ip.thickness = reclamp_intent(self.min_ip.preferred_thickness, bounds);
            self.bounds = bounds;
        }
        Ok(())
    }

    /// The projection the request named has nothing to measure: the request ends, no window changes.
    pub fn abandon_auto_contrast(&mut self, request_id: AutoContrastRequestId) {
        if self.pending_auto_contrast == Some(request_id) {
            self.pending_auto_contrast = None;
        }
    }
}

/// Baseline of a right-button W/L drag: values restored by Escape and the per-pixel gain.
fn window_anchor(mode: &ModeState, sensitivity: f64) -> Result<WindowDragAnchor, SlabError> {
    let base = (mode.window.width() * WL_DRAG_WIDTH_GAIN_RATIO).max(WL_DRAG_MIN_BASE_GAIN);
    let gain = base * sensitivity;
    if !gain.is_finite() || gain <= 0.0 {
        return Err(SlabError::NumericOverflow);
    }
    Ok(WindowDragAnchor {
        start_window: mode.window,
        start_preset: mode.preset,
        start_preset_selected: mode.preset_selected,
        start_suggestion: mode.suggested_thickness_mm,
        gain,
        min_width: mode.window.width().min(WL_DRAG_MIN_WIDTH_FLOOR),
        total_dx_px: 0.0,
        total_dy_px: 0.0,
    })
}

const fn canonical_zero(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

/// Validates a millimeter input, rounds to nearest `0.1 mm`, and returns
/// `(preferred_thickness, axis_clamped_effective_thickness)`.
fn resolve_mm_preference_and_effective(
    mm: f64,
    bounds: ThicknessBounds,
) -> Result<(SlabThickness, SlabThickness), SlabError> {
    if !mm.is_finite() || mm <= 0.0 {
        return Err(SlabError::InvalidThickness);
    }
    let scaled = mm * 10.0;
    if !scaled.is_finite() {
        return Err(SlabError::NumericOverflow);
    }
    let rounded = scaled.round() / 10.0;
    let min_positive_pref = MIN_ABSOLUTE_THICKNESS_MM.min(bounds.min_mm());
    let preferred_mm = rounded.max(min_positive_pref);
    let effective_mm = bounds.clamp_mm(rounded);
    Ok((
        SlabThickness::Millimeters(preferred_mm),
        SlabThickness::Millimeters(effective_mm),
    ))
}

fn reclamp_intent(thickness: SlabThickness, bounds: ThicknessBounds) -> SlabThickness {
    match thickness {
        SlabThickness::OneSlice => SlabThickness::OneSlice,
        SlabThickness::Full => SlabThickness::Full,
        SlabThickness::Millimeters(mm) => SlabThickness::Millimeters(bounds.clamp_mm(mm)),
    }
}

const fn projection_target_for(mode: SlabMode, thickness: SlabThickness) -> ProjectionTarget {
    match thickness {
        SlabThickness::OneSlice => ProjectionTarget::SingleSlice { mode },
        SlabThickness::Millimeters(mm) => ProjectionTarget::Slab {
            mode,
            depth: EngineDepth::Millimeters(mm),
        },
        SlabThickness::Full => ProjectionTarget::Slab {
            mode,
            depth: EngineDepth::Full,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_contrast_sequence_overflow_at_u64_max_is_controlled() {
        let mut state = SlabState::new(
            SlabConfig::new(SeriesKind::NonCt, 100.0, 300.0, 1.0, 80.0).with_session_id(7),
        )
        .expect("valid NonCt session");

        // Reach u64::MAX - 1 so one more request succeeds at u64::MAX, and the next overflows cleanly.
        state.auto_contrast_seq = u64::MAX - 1;
        let max_fx = state
            .apply(SlabEvent::SelectPreset(WindowPreset::AutoContrast))
            .expect("sequence u64::MAX succeeds");
        let Some(ExternalCommand::RequestAutoContrast(max_id)) = max_fx.external else {
            panic!("expected RequestAutoContrast at u64::MAX");
        };
        assert_eq!(max_id.sequence(), u64::MAX);

        let before_overflow = state.clone();
        let err = state.apply(SlabEvent::SelectPreset(WindowPreset::AutoContrast));
        assert_eq!(err, Err(SlabError::NumericOverflow));
        assert_eq!(state, before_overflow);
    }
}
