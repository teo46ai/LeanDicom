//! Experimental: the session's volume source. The regular [`Volume`] is the usual path;
//! [`IrregularVolume`] is only for the experimental variable-spacing CPU MPR. Consumers that need a
//! regular volume (MIP, MinIP, 3D, GPU, volume cache) get it only through [`Source::regular`] and
//! see `None` for an irregular source.

use std::sync::Arc;

use lean_volume::{IrregularVolume, Volume};

use crate::plane::{Geo, IrregularGeo, Space};

#[derive(Clone)]
pub enum Source {
    Regular(Arc<Volume>),
    Irregular(Arc<IrregularVolume>),
}

impl From<Arc<Volume>> for Source {
    fn from(v: Arc<Volume>) -> Self {
        Self::Regular(v)
    }
}

impl From<Arc<IrregularVolume>> for Source {
    fn from(v: Arc<IrregularVolume>) -> Self {
        Self::Irregular(v)
    }
}

impl Source {
    pub fn grid(&self) -> Space<'_> {
        match self {
            Self::Regular(v) => Space::Regular(Geo(v.geometry())),
            Self::Irregular(v) => Space::Irregular(IrregularGeo(v.geometry())),
        }
    }
    /// Regular volume only; `None` for an irregular source (explicit call boundary).
    pub fn regular(&self) -> Option<&Arc<Volume>> {
        match self {
            Self::Regular(v) => Some(v),
            Self::Irregular(_) => None,
        }
    }
    pub fn is_irregular(&self) -> bool {
        matches!(self, Self::Irregular(_))
    }
}
