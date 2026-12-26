#![forbid(unsafe_code)]
//! Updates of the portable Windows package from the GitHub releases of the project.
//!
//! - `check` asks the public API for the latest release and compares versions. It sends nothing but
//!   the request itself.
//! - `Install::prepare` downloads the signed file list (`manifest`), checks its signature with a key
//!   built into the program (`keys`), then the package, and unpacks it next to the program.
//! - `Prepared::apply` puts the files in place, starts the new version and waits for its first
//!   picture; without it the old files come back (`swap`).
//!
//! Nothing here starts by itself: the viewer decides when.

mod json;
pub mod keys;
pub mod manifest;
pub mod swap;
pub mod zip;

use std::fmt;

pub use lean_platform_windows::update as platform;
use platform::NetError;

pub const PRODUCT: &str = "LeanDicom";
pub const TARGET: &str = "windows-x86_64";
/// The only source; also the page shown to the user.
pub const REPOSITORY: &str = "https://github.com/teo46ai/LeanDicom";
const API: &str = "https://api.github.com/repos/teo46ai/LeanDicom/releases/latest";
const API_LIMIT: u64 = 1024 * 1024;
const NEWS_CHARS: usize = 1200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Net(NetError),
    /// Nothing has been published yet.
    NoRelease,
    /// The answer or a file does not have the expected form (fixed reason).
    Form(&'static str),
    /// The signature is missing or not made with a key of this program.
    Signature,
    /// Size or digest differ from the signed list.
    Mismatch(&'static str),
    /// The program folder cannot be written; nothing was changed.
    ReadOnly,
    /// Another window is already installing.
    Busy,
    NoSpace,
    /// A file operation failed (fixed step name).
    File(&'static str),
    /// The new version did not start; the old one is back.
    NotStarted,
    Cancelled,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Net(e) => write!(f, "{e}"),
            Self::NoRelease => f.write_str("no release has been published yet"),
            Self::Form(r) => write!(f, "the release has an unexpected form ({r})"),
            Self::Signature => f.write_str("the signature of the update is missing or not valid"),
            Self::Mismatch(r) => write!(f, "the download does not match the signed list ({r})"),
            Self::ReadOnly => f.write_str("the program folder cannot be written"),
            Self::Busy => f.write_str("another LeanDicom window is already installing an update"),
            Self::NoSpace => f.write_str("there is not enough free space next to the program"),
            Self::File(r) => write!(f, "a file could not be changed ({r})"),
            Self::NotStarted => {
                f.write_str("the new version did not start; the previous version was put back")
            }
            Self::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl From<NetError> for Error {
    fn from(e: NetError) -> Self {
        match e {
            NetError::Cancelled => Self::Cancelled,
            e => Self::Net(e),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Major, minor, patch. Pre-release and build parts are not versions this program installs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|p| {
            let digits = !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit());
            (digits && (p == "0" || !p.starts_with('0'))).then(|| p.parse().ok())?
        });
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Where requests go: GitHub, or the test server of a `local-test` build.
#[derive(Debug, Clone)]
pub struct Source {
    api: String,
    downloads: String,
}

impl Source {
    pub fn github() -> Self {
        Self {
            api: API.into(),
            downloads: format!("{REPOSITORY}/releases/download"),
        }
    }

    /// `http://127.0.0.1:port` with the paths `/latest` and `/download/TAG/FILE`.
    #[cfg(feature = "local-test")]
    pub fn local(base: &str) -> Self {
        Self {
            api: format!("{base}/latest"),
            downloads: format!("{base}/download"),
        }
    }

    pub(crate) fn file(&self, version: Version, name: &str) -> String {
        format!("{}/v{version}/{name}", self.downloads)
    }
}

/// A newer stable release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: Version,
    /// Size of the package as GitHub states it; the signed list decides.
    pub size: u64,
    /// The beginning of the release text without control characters.
    pub news: String,
    /// Whether the release has a package and a signed list for this system.
    pub installable: bool,
}

impl Offer {
    pub fn page(&self) -> String {
        format!("{REPOSITORY}/releases/tag/v{}", self.version)
    }
}

pub fn package_name(version: Version) -> String {
    format!("{PRODUCT}-v{version}-{TARGET}.zip")
}

/// The signed list; the signature has `.sig` behind this name.
pub fn manifest_name(version: Version) -> String {
    format!("{PRODUCT}-v{version}-{TARGET}.update.txt")
}

/// The latest stable release, if it is newer than `current`.
pub fn check(
    source: &Source,
    current: Version,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Offer>> {
    let body = match platform::get_bytes(&source.api, API_LIMIT, cancelled) {
        Err(NetError::Status(404)) => return Err(Error::NoRelease),
        r => r?,
    };
    offer(&body, current)
}

/// Reads the answer of the API.
pub fn offer(body: &[u8], current: Version) -> Result<Option<Offer>> {
    let text = std::str::from_utf8(body).map_err(|_| Error::Form("utf-8"))?;
    let doc = json::parse(text).ok_or(Error::Form("json"))?;
    let flag = |name| doc.get(name).and_then(json::Value::bool);
    if flag("draft") != Some(false) || flag("prerelease") != Some(false) {
        return Err(Error::Form("not a stable release"));
    }
    let version = doc
        .get("tag_name")
        .and_then(json::Value::text)
        .and_then(|t| t.strip_prefix('v'))
        .and_then(Version::parse)
        .ok_or(Error::Form("tag"))?;
    if version <= current {
        return Ok(None);
    }
    let assets = doc.get("assets").map_or(&[][..], json::Value::list);
    let size = |name: &str| {
        assets
            .iter()
            .find(|a| a.get("name").and_then(json::Value::text) == Some(name))
            .and_then(|a| a.get("size")?.whole())
    };
    let list = manifest_name(version);
    let package = size(&package_name(version));
    let news = doc.get("body").and_then(json::Value::text).unwrap_or("");
    Ok(Some(Offer {
        version,
        size: package.unwrap_or(0),
        news: news
            .chars()
            .filter(|c| *c == '\n' || !c.is_control())
            .take(NEWS_CHARS)
            .collect(),
        installable: package.is_some()
            && size(&list).is_some()
            && size(&format!("{list}.sig")).is_some(),
    }))
}

#[cfg(test)]
mod tests;
