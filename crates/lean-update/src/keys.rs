//! The public keys an update may be signed with: P-256, 32 bytes X and 32 bytes Y.
//!
//! `update_keys.txt` holds one key per line in hexadecimal digits; `#` starts a comment. It is
//! written by `tools/update_key.ps1`; the private key stays with the project owner. Two lines are
//! used to change a key: a version that knows both is published before the first one that is signed
//! with the new key alone.

pub type PublicKey = [u8; 64];

const FILE: &str = include_str!("update_keys.txt");

/// `None` for a line that is not a key: a damaged file must not pass for a shorter list.
pub fn parse(text: &str) -> Option<Vec<PublicKey>> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(crate::manifest::hex::<64>)
        .collect()
}

/// The keys of this build. A `local-test` build also takes one from the environment; its private
/// half is made for one test run and thrown away.
pub fn trusted() -> Vec<PublicKey> {
    #[allow(unused_mut, reason = "changed only by local-test")]
    let mut keys = parse(FILE).unwrap_or_default();
    #[cfg(feature = "local-test")]
    keys.extend(
        std::env::var("LEANDICOM_TEST_KEY")
            .iter()
            .filter_map(|t| crate::manifest::hex(t)),
    );
    keys
}
