use super::*;
use crate::manifest::{Entry, plain_name, verify};

/// The signed bytes have plain line ends, whatever Git made of the file.
fn list() -> Vec<u8> {
    include_str!("../tests/list.txt")
        .replace("\r\n", "\n")
        .into_bytes()
}

fn vector(name: &str) -> &'static str {
    include_str!("../tests/vectors.txt")
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
        .unwrap()
}

fn bytes(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).unwrap())
        .collect()
}

#[test]
fn versions_are_compared_as_numbers() {
    let v = |t| Version::parse(t).unwrap();
    assert!(v("0.1.10") > v("0.1.9") && v("0.2.0") > v("0.1.99") && v("1.0.0") > v("0.99.99"));
    assert_eq!(v("0.1.0").to_string(), "0.1.0");
    for bad in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "01.2.3",
        "1.2.3-rc1",
        "1.2.3+a",
        "1.2.x",
        " 1.2.3",
        "1..3",
        "1.2.-3",
        "1.2.9999999999",
    ] {
        assert_eq!(Version::parse(bad), None, "{bad}");
    }
}

fn answer(tag: &str, draft: bool, pre: bool, target: &str) -> String {
    let package = format!("LeanDicom-{tag}-{target}");
    format!(
        r#"{{"url":"x","tag_name":"{tag}","draft":{draft},"prerelease":{pre},"author":{{"login":"a","id":1}},
        "body":"New \"things\"\r\n\u001b[1m\u00fc \ud83d\ude00","assets":[
        {{"name":"{package}.zip","size":1234,"browser_download_url":"https://evil.example/x"}},
        {{"name":"{package}.update.txt","size":10}},{{"name":"{package}.update.txt.sig","size":129}}]}}"#
    )
}

#[test]
fn only_a_newer_stable_release_for_this_system_is_offered() {
    let now = Version(0, 1, 9);
    let of = |t: String| offer(t.as_bytes(), now);
    let good = of(answer("v0.1.10", false, false, TARGET))
        .unwrap()
        .unwrap();
    assert_eq!(
        (good.version, good.size, good.installable),
        (Version(0, 1, 10), 1234, true)
    );
    assert_eq!(good.news, "New \"things\"\n[1mü 😀");
    assert_eq!(
        good.page(),
        "https://github.com/teo46ai/LeanDicom/releases/tag/v0.1.10"
    );
    assert_eq!(of(answer("v0.1.9", false, false, TARGET)), Ok(None));
    assert_eq!(of(answer("v0.1.8", false, false, TARGET)), Ok(None));
    let other = of(answer("v0.1.10", false, false, "windows-aarch64"))
        .unwrap()
        .unwrap();
    assert!(!other.installable);
    for bad in [
        answer("v0.1.10", true, false, TARGET),
        answer("v0.1.10", false, true, TARGET),
        answer("v0.1.10-rc1", false, false, TARGET),
        answer("0.1.10", false, false, TARGET),
        "[]".into(),
        "{}".into(),
        "<html>".into(),
        answer("v0.1.10", false, false, TARGET).replace("]}", "]"),
    ] {
        assert!(matches!(of(bad.clone()), Err(Error::Form(_))), "{bad}");
    }
    assert!(offer(&[0xFF, 0xFE], now).is_err());
}

#[test]
fn json_is_bounded_and_strict() {
    let deep = |n| format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert!(json::parse(&deep(10)).is_some() && json::parse(&deep(100_000)).is_none());
    for bad in [
        "",
        "{",
        "[1,]",
        "{\"a\"}",
        "\"\\x\"",
        "\"\\ud83d\"",
        "\"a\nb\"",
        "tru",
        "1 2",
        "\"\\u12\"",
    ] {
        assert!(json::parse(bad).is_none(), "{bad}");
    }
    assert!(json::parse(" { \"a\" : [ 1 , null , true ] } ").is_some());
}

#[test]
fn a_list_counts_only_with_the_signature_of_a_known_key() {
    let list = &list()[..];
    let key: [u8; 64] = manifest::hex(vector("key")).unwrap();
    let signature = vector("signature");
    let line = format!("{signature}\r\n");
    let m = verify(list, line.as_bytes(), &[key]).unwrap();
    assert_eq!(
        (m.version, m.size, m.files.len()),
        (Version(0, 1, 10), 321, 2)
    );
    // The second key of a change of keys.
    assert!(verify(list, signature.as_bytes(), &[[7; 64], key]).is_ok());
    let refused = |raw: &[u8], s: &[u8], k: &[keys::PublicKey]| {
        assert_eq!(verify(raw, s, k), Err(Error::Signature));
    };
    refused(list, signature.as_bytes(), &[]);
    refused(list, signature.as_bytes(), &[[7; 64]]);
    refused(list, b"", &[key]);
    refused(list, &signature.as_bytes()[..127], &[key]);
    refused(list, signature.replace('a', "b").as_bytes(), &[key]);
    for i in 0..list.len() {
        let mut raw = list.to_vec();
        raw[i] ^= 1;
        refused(&raw, signature.as_bytes(), &[key]);
    }
    // Every line end is part of the signed bytes.
    refused(
        &String::from_utf8_lossy(list)
            .replace('\n', "\r\n")
            .into_bytes(),
        signature.as_bytes(),
        &[key],
    );
}

#[test]
fn the_keys_of_this_build_can_be_read() {
    assert!(keys::parse(include_str!("update_keys.txt")).is_some());
    assert_eq!(keys::parse("# a\n\n").unwrap().len(), 0);
    let two = format!("{0} # old\n{0}\n", vector("key"));
    assert_eq!(keys::parse(&two).unwrap().len(), 2);
    assert!(keys::parse("1234").is_none());
}

#[test]
fn names_that_leave_the_folder_or_change_on_windows_are_refused() {
    for good in [
        "LeanDicom.exe",
        "LICENSE",
        "VCRUNTIME140.dll",
        "THIRD_PARTY_NOTICES.md",
    ] {
        assert!(plain_name(good), "{good}");
    }
    for bad in [
        "", ".", "..", "../a", "a/b", "a\\b", "C:a", "a:b", "a.", "a ", ".hidden", "CON",
        "nul.txt", "COM1.exe", "lpt9", "ü", "a\0",
    ] {
        assert!(!plain_name(bad), "{bad}");
    }
}

fn entry(name: &str, size: u64) -> Entry {
    Entry {
        name: name.into(),
        size,
        sha256: [0; 32],
    }
}

#[test]
fn an_archive_gives_exactly_the_listed_files() {
    let zip = bytes(vector("zip"));
    let program: String = (0..400u32)
        .map(|i| format!("{i} {:x} {}\n", i * i, "x".repeat(i as usize % 7)))
        .collect();
    let files = [
        entry("LICENSE", 3),
        entry("LeanDicom.exe", program.len() as u64),
        entry("NOTICE", 6),
        entry("ZERO", 3000),
    ];
    let run = |zip: &[u8], files: &[Entry]| {
        let mut got = Vec::new();
        zip::unpack(zip, files, &mut |e, c| {
            got.push((e.name.clone(), c.to_vec()));
            Ok(())
        })
        .map(|()| got)
    };
    let got = run(&zip, &files).unwrap();
    assert_eq!(got[0].1, b"abc");
    assert!(got[1].1 == program.as_bytes() && got[2].1 == b"stored" && got[3].1 == [0; 3000]);
    // One file too many, one too few, another name, another size in either direction.
    assert!(run(&zip, &files[..3]).is_err());
    let with = |i: usize, e: Entry| {
        let mut f = files.to_vec();
        f[i] = e;
        run(&zip, &f)
    };
    assert!(with(0, entry("LICENCE", 3)).is_err());
    assert!(with(0, entry("LICENSE", 2)).is_err() && with(0, entry("LICENSE", 4)).is_err());
    assert!(with(3, entry("ZERO", 2999)).is_err() && with(3, entry("ZERO", 5000)).is_err());
    // Cut or damaged anywhere: an error or the same files, never a panic.
    for n in 0..zip.len() {
        assert!(run(&zip[..n], &files).is_err());
        let mut bad = zip.clone();
        bad[n] ^= 0x41;
        let _ = run(&bad, &files);
    }
}
