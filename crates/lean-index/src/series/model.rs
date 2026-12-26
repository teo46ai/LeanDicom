//! Derived model. The raw `StudyIndex` is unchanged; here there are only stable references to it,
//! evidence records, and suitability decisions. Pixels and text descriptions are not stored;
//! decisions are held in small `Copy` enums.

use lean_geometry::GeometryError;

use crate::model::{StackClass, VolumeInfo};

/// Stable identity of a `StackCandidate` within `StudyIndex`: a run-order (study, series,
/// candidate) traversal index. Always the same for the same raw index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CandidateId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GroupId(pub u32);

/// Return to the source instance: `candidate.instances[index]` (excluding excluded copies).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InstanceRef {
    pub candidate: CandidateId,
    pub index: u32,
}

/// Types from the three concepts' "presentation group". None of them (alone) is a physical volume;
/// `FragmentedStack` can be a volume candidate only with proven geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GroupKind {
    /// Combined candidate of technically compatible parts with the same series UID.
    FragmentedStack,
    TemporalGroup,
    EchoGroup,
    DiffusionGroup,
    /// Short axial blocks at different angles within the same series.
    AngulatedBlocks,
    /// Planes rotating around a common center (general class; no MRCP claim).
    RadialFan,
}

/// Evidence level. There is NO percentage confidence value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EvidenceLevel {
    /// From an explicit DICOM tag.
    Explicit,
    /// Passed `lean-geometry` strict validation.
    GeometryValidated,
    /// Derived from a consistent repetition structure.
    Inferred,
    Ambiguous,
    Rejected,
}

/// Grouping reasons (compact, no string per instance).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Evidence {
    SameSeriesUid,
    ExplicitTemporalIdentifier,
    ExplicitAcquisitionNumber,
    ExplicitEchoNumber,
    EchoTimesDiffer,
    EchoTimeMissing,
    CompatibleEchoMetadata,
    AcquisitionTimeClusters,
    TriggerTimeValues,
    InstanceNumberChunks,
    MatchingSpatialGrid,
    UniquePhysicalPositions,
    AcquisitionBlocks,
    StrictGeometryValidated,
    GeometryRejected,
    DiffusionBValue,
    GradientDirectionNotAvailable,
    AdcImage,
    CommonRadialCenter,
    AngularCoverage,
    AngulatedAxialBlocks,
    IncompletePhase,
    MissingFrameOfReference,
    FrameOfReferenceMismatch,
    OrientationConflict,
    RepeatedPosition,
    AmbiguousMetadata,
    ContiguousAlongNormal,
    OverlappingRanges,
    TechnicalImage,
}

/// Reason it is (not yet) a single physical volume.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VolumeBlock {
    MultipleTemporalPhases,
    MultipleEchoes,
    /// Some members lack EchoTime: a single homogeneous volume decision cannot be made.
    EchoTimeIncomplete,
    MultipleBValues,
    RadialFan,
    MixedAngulatedBlocks,
    TechnicalImage,
    FrameOfReferenceMissing,
    IdentityConflict,
    UnresolvedDuplicate,
    RepeatedPositions,
    SingleImage,
    NoGeometry,
    IncompleteGeometry,
    UnsupportedPixels,
    MixedOrientation,
    IrregularSpacing,
    Geometry(GeometryError),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Eligibility {
    /// `lean-geometry::analyze_stack` passed. Pixel verification NOT performed.
    PhysicalVolumeCandidate,
    NotPhysicalVolume(VolumeBlock),
}

impl Eligibility {
    pub fn is_volume(self) -> bool {
        matches!(self, Self::PhysicalVolumeCandidate)
    }
}

/// Key of the member within the group (NO clinical name).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MemberKey {
    None,
    TemporalPosition(i64),
    AcquisitionNumber(i64),
    TriggerTime(f64),
    AcquisitionTimeCluster,
    InstanceNumberChunk,
    EchoNumber(i64),
    EchoTime(f64),
    BValue(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    /// 1-based order (Phase/Echo/Block/Part number; not an anatomical or clinical name).
    pub ordinal: u32,
    pub key: MemberKey,
    pub candidate: CandidateId,
    /// `None`: all instances of the candidate (in candidate order). `Some`: indexes within the
    /// candidate, in the member's order.
    pub subset: Option<Vec<u32>>,
    /// Whether this member alone passed strict geometry validation.
    pub volume_eligible: bool,
}

/// Matched position grid. `slots[position][member]`; a missing slice is `None` (NOT generated).
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub complete: bool,
    pub slots: Vec<Vec<Option<InstanceRef>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PresentationGroup {
    pub id: GroupId,
    pub kind: GroupKind,
    pub level: EvidenceLevel,
    pub evidence: Vec<Evidence>,
    pub eligibility: Eligibility,
    pub members: Vec<Member>,
    /// Navigation order (source instance references).
    pub sequence: Vec<InstanceRef>,
    pub grid: Option<Grid>,
    /// Only if `FragmentedStack` is a volume candidate; `order` and `sequence` are indexes.
    pub volume: Option<VolumeInfo>,
    /// Only `RadialFan`: plane angle in degrees, `[0, 180)`, in `sequence` order.
    pub angles_deg: Vec<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RelationshipKind {
    PossibleSpatialContinuation,
    MatchingGeometry,
    TemporalRelationship,
    EchoRelationship,
    DiffusionRelationship,
    /// Same reference system and orientation, position ranges overlap: simultaneous navigation is
    /// possible.
    PresentationCompatibility,
    ConflictingRelationship,
}

/// Relationship between two candidates with different SeriesInstanceUIDs. The sources are not
/// merged.
#[derive(Debug, Clone, PartialEq)]
pub struct Relationship {
    pub kind: RelationshipKind,
    pub a: CandidateId,
    pub b: CandidateId,
    pub level: EvidenceLevel,
    pub evidence: Vec<Evidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridReject {
    OrientationMismatch,
    DimensionMismatch,
    SpacingMismatch,
    RepeatedPosition,
    OriginMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadialReject {
    TooFewOrTooMany,
    NotUpright,
    DimensionOrSpacing,
    CenterTooFar,
    RepeatedPlane,
    InsufficientCoverage,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnalysisWarning {
    Cancelled,
    /// The source index was missing or cancelled: results are TEMPORARY.
    IndexIncomplete,
    BucketTooLarge {
        candidates: u32,
    },
    PairBudgetExceeded,
    RelationshipLimit,
    MissingFrameOfReference {
        candidate: CandidateId,
    },
    GridRejected {
        kind: GroupKind,
        reason: GridReject,
    },
    RadialRejected {
        candidate: CandidateId,
        reason: RadialReject,
    },
    /// Several conflicting split comments are valid; none of them is selected.
    AmbiguousPartition {
        candidate: CandidateId,
        interpretations: u32,
    },
    GroupLimit,
}

/// Derived state per candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateAnalysis {
    pub id: CandidateId,
    pub class: StackClass,
    pub technical: bool,
    pub volume: Eligibility,
    pub evidence: Vec<Evidence>,
    /// Groups that (partly) contain this candidate, ascending.
    pub groups: Vec<GroupId>,
}

/// Position within `StudyIndex`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Locator {
    pub study: u32,
    pub series: u32,
    pub candidate: u32,
    pub len: u32,
}

/// Reference to the physical volume candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeRef {
    Candidate(CandidateId),
    /// Merged `FragmentedStack` group.
    Group(GroupId),
    /// The physically suitable member of the split candidate, by inference.
    Member {
        group: GroupId,
        ordinal: u32,
    },
}
