//! Indexing engine errors. They carry no file path or UID.

use std::fmt;
use std::io;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexError {
    /// Option inconsistent; the reason is a fixed text.
    InvalidOptions(&'static str),
    /// No input to scan was given.
    NoInputs,
    /// Thread could not be started.
    ThreadSpawn(io::ErrorKind),
    /// Coordinator thread crashed unexpectedly.
    CoordinatorPanicked,
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidOptions(why) => write!(f, "invalid scan options: {why}"),
            Self::NoInputs => f.write_str("no scan inputs"),
            Self::ThreadSpawn(k) => write!(f, "cannot spawn thread: {k}"),
            Self::CoordinatorPanicked => f.write_str("scan coordinator panicked"),
        }
    }
}

impl std::error::Error for IndexError {}
