//! What an update needs from Windows: HTTPS (WinHTTP with the system proxy and certificate store),
//! SHA-256 and ECDSA P-256 (CNG), and the free space of a disk. Feature `update`.
//!
//! Requests carry no cookie, no authentication and no token. Redirects are followed by hand, only
//! over HTTPS and only to the hosts GitHub serves releases from.

use std::fmt;
use std::io;
use std::path::Path;

use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

const AGENT: &HSTRING = windows::core::h!("LeanDicom");
/// Name resolution, connecting, sending, waiting for data: milliseconds each.
const TIMEOUT_MS: i32 = 15_000;
const REDIRECTS: usize = 5;
const PART: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// No connection, a time limit or a broken transfer (the Windows error number).
    Connection(u32),
    /// Certificate or TLS problem.
    Secure,
    Status(u32),
    /// GitHub limits requests without an account per address.
    RateLimited,
    TooLarge,
    /// A redirect to a place that does not belong to GitHub's releases.
    Redirect,
    Write,
    Cancelled,
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connection(n) => write!(f, "no connection to GitHub (Windows error {n})"),
            Self::Secure => f.write_str("the secure connection to GitHub could not be verified"),
            Self::Status(n) => write!(f, "GitHub answered with status {n}"),
            Self::RateLimited => {
                f.write_str("GitHub accepts no more requests from this address for now; try later")
            }
            Self::TooLarge => f.write_str("the answer is larger than expected"),
            Self::Redirect => f.write_str("the download was redirected to an unknown place"),
            Self::Write => f.write_str("the download could not be written"),
            Self::Cancelled => f.write_str("cancelled"),
        }
    }
}

type Result<T> = std::result::Result<T, NetError>;

fn failed() -> NetError {
    // SAFETY: reads the error value of this thread.
    match unsafe { GetLastError() }.0 {
        n if n == ERROR_WINHTTP_SECURE_FAILURE => NetError::Secure,
        n => NetError::Connection(n),
    }
}

/// A WinHTTP handle that is closed once.
struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(raw: *mut core::ffi::c_void) -> Result<Self> {
        if raw.is_null() {
            Err(failed())
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from WinHTTP, is not null and is closed only here.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

#[derive(Debug, PartialEq)]
struct Url {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}

fn split(url: &str) -> Option<Url> {
    let (secure, rest) = match url.strip_prefix("https://") {
        Some(rest) => (true, rest),
        #[cfg(feature = "local-http")]
        None => (false, url.strip_prefix("http://")?),
        #[cfg(not(feature = "local-http"))]
        None => return None,
    };
    let (host, path) = rest.split_at(rest.find('/')?);
    let printable = |t: &str| t.bytes().all(|b| (0x21..0x7F).contains(&b));
    if !printable(path) || path.len() > 8192 {
        return None;
    }
    if !secure {
        // Only the test server on this computer.
        let port = host.strip_prefix("127.0.0.1:")?.parse().ok()?;
        return Some(Url {
            secure,
            host: "127.0.0.1".into(),
            port,
            path: path.into(),
        });
    }
    let host = host.to_ascii_lowercase();
    let known = matches!(host.as_str(), "api.github.com" | "github.com")
        || host
            .strip_suffix(".githubusercontent.com")
            .is_some_and(|h| {
                h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !h.is_empty()
            });
    known.then(|| Url {
        secure,
        host,
        port: 443,
        path: path.into(),
    })
}

/// Reads `url` completely, at most `limit` bytes, and hands the parts to `put`. Blocks; `cancelled`
/// is asked between the parts, so a cancellation takes at most one time limit to be seen.
pub fn get(
    url: &str,
    limit: u64,
    cancelled: &dyn Fn() -> bool,
    put: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> Result<()> {
    // SAFETY: the strings live for the call.
    let session = Handle::new(unsafe {
        WinHttpOpen(
            AGENT,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    })?;
    // SAFETY: the session handle is valid.
    unsafe { WinHttpSetTimeouts(session.0, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS, TIMEOUT_MS) }
        .map_err(|_| failed())?;
    let mut url = split(url).ok_or(NetError::Redirect)?;
    for _ in 0..=REDIRECTS {
        if cancelled() {
            return Err(NetError::Cancelled);
        }
        match request(&session, &url, limit, cancelled, put)? {
            None => return Ok(()),
            Some(next) => {
                let from = url.secure;
                url = split(&next).ok_or(NetError::Redirect)?;
                if from && !url.secure {
                    return Err(NetError::Redirect);
                }
            }
        }
    }
    Err(NetError::Redirect)
}

/// The same into memory.
pub fn get_bytes(url: &str, limit: u64, cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    get(url, limit, cancelled, &mut |part| {
        out.extend_from_slice(part);
        Ok(())
    })?;
    Ok(out)
}

/// One request; `Some` is the target of a redirect.
fn request(
    session: &Handle,
    url: &Url,
    limit: u64,
    cancelled: &dyn Fn() -> bool,
    put: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> Result<Option<String>> {
    let (host, path) = (HSTRING::from(&url.host), HSTRING::from(&url.path));
    let flags = if url.secure {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    // SAFETY: valid session handle; the strings live for the calls.
    let connection = Handle::new(unsafe { WinHttpConnect(session.0, &host, url.port, 0) })?;
    // SAFETY: as above.
    let request = Handle::new(unsafe {
        WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &path,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    })?;
    let off = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
    // SAFETY: the option takes a 32-bit value.
    unsafe {
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&off.to_ne_bytes()),
        )
    }
    .map_err(|_| failed())?;
    let accept: Vec<u16> = if url.host == "api.github.com" {
        "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28"
    } else {
        "Accept: application/octet-stream"
    }
    .encode_utf16()
    .collect();
    // SAFETY: valid request handle; no body.
    unsafe { WinHttpSendRequest(request.0, Some(&accept), None, 0, 0, 0) }.map_err(|_| failed())?;
    // SAFETY: valid request handle; the second argument must be null.
    unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) }.map_err(|_| failed())?;
    match number(&request, WINHTTP_QUERY_STATUS_CODE).ok_or(NetError::Connection(0))? {
        200 => {}
        301 | 302 | 303 | 307 | 308 => {
            return header(&request, WINHTTP_QUERY_LOCATION)
                .ok_or(NetError::Redirect)
                .map(Some);
        }
        403 | 429 => return Err(NetError::RateLimited),
        n => return Err(NetError::Status(n)),
    }
    if number(&request, WINHTTP_QUERY_CONTENT_LENGTH).is_some_and(|n| u64::from(n) > limit) {
        return Err(NetError::TooLarge);
    }
    let mut part = vec![0u8; PART];
    let mut total = 0u64;
    loop {
        if cancelled() {
            return Err(NetError::Cancelled);
        }
        let mut n = 0u32;
        // SAFETY: the buffer holds PART bytes and lives for the call.
        unsafe { WinHttpReadData(request.0, part.as_mut_ptr().cast(), PART as u32, &mut n) }
            .map_err(|_| failed())?;
        if n == 0 {
            // Also when the connection ended before Content-Length: the caller compares the size
            // with the one it was promised.
            return Ok(None);
        }
        total += u64::from(n);
        if total > limit {
            return Err(NetError::TooLarge);
        }
        put(&part[..n as usize]).map_err(|_| NetError::Write)?;
    }
}

fn header(request: &Handle, what: u32) -> Option<String> {
    let mut text = vec![0u16; 8192];
    let mut bytes = (text.len() * 2) as u32;
    // SAFETY: `bytes` is the size of the buffer; WinHTTP writes at most that much and its length.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            what,
            PCWSTR::null(),
            Some(text.as_mut_ptr().cast()),
            &mut bytes,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    String::from_utf16(text.get(..bytes as usize / 2)?).ok()
}

fn number(request: &Handle, what: u32) -> Option<u32> {
    header(request, what)?.parse().ok()
}

/// SHA-256 of `data`.
pub fn sha256(data: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    // The binding passes the length as 32 bits, so larger data is refused.
    u32::try_from(data.len()).ok()?;
    // SAFETY: the pseudo handle needs no closing; input and output are slices of known length.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }
        .is_ok()
        .then_some(out)
}

/// Checks an ECDSA P-256 signature (R and S, 32 bytes each) over a SHA-256 digest. `key`: X and Y.
pub fn verify_p256(key: &[u8; 64], digest: &[u8; 32], signature: &[u8; 64]) -> bool {
    // BCRYPT_ECCKEY_BLOB: magic, key length, X, Y.
    let mut blob = Vec::with_capacity(72);
    blob.extend(BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes());
    blob.extend(32u32.to_le_bytes());
    blob.extend(key);
    let mut handle = BCRYPT_KEY_HANDLE::default();
    // SAFETY: the blob has the size its header states; the key handle is destroyed below.
    unsafe {
        if BCryptImportKeyPair(
            BCRYPT_ECDSA_P256_ALG_HANDLE,
            None,
            BCRYPT_ECCPUBLIC_BLOB,
            &mut handle,
            &blob,
            0,
        )
        .is_err()
        {
            return false;
        }
        let good = BCryptVerifySignature(handle, None, digest, signature, BCRYPT_FLAGS(0)).is_ok();
        let _ = BCryptDestroyKey(handle);
        good
    }
}

/// Opens a page of the project on github.com in the browser of the user; nothing else.
pub fn open_page(url: &str) -> bool {
    if !split(url).is_some_and(|u| u.secure && u.host == "github.com") {
        return false;
    }
    let url = HSTRING::from(url);
    // SAFETY: the strings live for the call; the result is only a status number.
    let r = unsafe { ShellExecuteW(None, w!("open"), &url, None, None, SW_SHOWNORMAL) };
    r.0 as usize > 32
}

/// Bytes the user can still write to the disk of `dir`.
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let dir: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: the path is null-terminated; `free` lives for the call.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(dir.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_hosts_of_the_releases_are_asked() {
        for good in [
            "https://api.github.com/repos/a/b",
            "https://github.com/a/b/releases/download/v1/x.zip",
            "https://release-assets.githubusercontent.com/x?sig=1&b=2",
        ] {
            assert!(split(good).is_some(), "{good}");
        }
        for bad in [
            "http://github.com/a",
            "https://github.com",
            "https://github.com.example.org/a",
            "https://github.com:444/a",
            "https://user@github.com/a",
            "https://evil.org/.githubusercontent.com",
            "https://a.b.githubusercontent.com/x",
            "https://.githubusercontent.com/x",
            "https://github.com/a b",
            "https://github.com/a\r\nHost: x",
            "http://127.0.0.2:80/a",
            "ftp://github.com/a",
            "/relative",
        ] {
            assert!(split(bad).is_none(), "{bad}");
        }
        assert_eq!(
            split("http://127.0.0.1:80/a").is_some(),
            cfg!(feature = "local-http")
        );
    }

    #[test]
    fn sha256_and_p256_agree_with_published_vectors() {
        fn hex<const N: usize>(t: &str) -> [u8; N] {
            std::array::from_fn(|i| u8::from_str_radix(&t[i * 2..i * 2 + 2], 16).unwrap())
        }
        // FIPS 180-4, "abc".
        let abc = hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256(b"abc"), Some(abc));
        // RFC 6979 A.2.5: P-256, SHA-256, message "sample".
        let key: [u8; 64] = hex(concat!(
            "60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6",
            "7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299"
        ));
        let sig: [u8; 64] = hex(concat!(
            "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716",
            "f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8"
        ));
        let digest = sha256(b"sample").unwrap();
        assert!(verify_p256(&key, &digest, &sig));
        for i in [0, 31, 32, 63] {
            let (mut k, mut s) = (key, sig);
            k[i] ^= 1;
            s[i] ^= 1;
            assert!(!verify_p256(&k, &digest, &sig) && !verify_p256(&key, &digest, &s));
        }
        assert!(!verify_p256(&key, &abc, &sig));
        assert!(!verify_p256(&[0; 64], &digest, &[0; 64]));
    }
}
