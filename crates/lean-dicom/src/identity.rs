//! Identity and sensitive text types. `Debug` output does not show the raw value; the value is
//! accessed only deliberately with `as_str()`.

use core::fmt;

macro_rules! sensitive {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Clone, PartialEq, Eq, Hash)]
        pub struct $name(Box<str>);

        impl $name {
            pub fn new(s: impl Into<Box<str>>) -> Self {
                Self(s.into())
            }
            /// Raw value. It must not be written to the log or to error reports automatically.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!(stringify!($name), "(<hidden, {} bytes>)"), self.0.len())
            }
        }
    };
}

sensitive!(
    /// DICOM UID. It is treated as confidential because it can be linked to a patient or study.
    Uid
);
sensitive!(
    /// Free text or date/time (SeriesDescription, StudyDate, ...).
    FreeText
);

/// Identity fields. Missing fields are `None`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    pub study_instance_uid: Option<Uid>,
    pub series_instance_uid: Option<Uid>,
    pub sop_instance_uid: Option<Uid>,
    pub sop_class_uid: Option<Uid>,
    pub frame_of_reference_uid: Option<Uid>,
}
