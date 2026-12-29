use lean_deflate::{Gzip, crc32, deflate, gunzip, inflate};

fn random(n: usize, few: u8) -> Vec<u8> {
    let mut s = 88172645463325252u64;
    (0..n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 40) as u8 % few.max(1)
        })
        .collect()
}

#[test]
fn everything_comes_back() {
    let mut row = vec![0u8; 512];
    row[100..300].fill(1);
    for data in [
        Vec::new(),
        vec![7],
        vec![0; 100_000],
        row.repeat(300),
        random(70_000, 255),
        random(70_000, 3),
        (0..=255u8).cycle().take(40_000).collect(),
    ] {
        let z = deflate(&data);
        assert_eq!(inflate(&z, data.len()).as_deref(), Some(&data[..]));
        let mut g = Gzip::new(Vec::new()).unwrap();
        for part in data.chunks(9999) {
            g.push(part).unwrap();
        }
        let file = g.finish().unwrap();
        assert_eq!(gunzip(&file, data.len()).as_deref(), Some(&data[..]));
        if !data.is_empty() {
            assert!(gunzip(&file, data.len() - 1).is_none());
        }
        // A changed or cut file is not accepted.
        for at in (0..file.len()).step_by(1 + file.len() / 40) {
            let mut bad = file.clone();
            bad[at] ^= 0x55;
            if !(3..10).contains(&at) {
                assert_ne!(gunzip(&bad, data.len()).as_deref(), Some(&data[..]), "{at}");
            }
            assert!(gunzip(&file[..at], data.len()).is_none());
        }
    }
    assert!(deflate(&row.repeat(300)).len() < 3000);
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
}
