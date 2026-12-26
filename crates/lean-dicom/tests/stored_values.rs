//! Signed/unsigned stored value resolution: task tables + 65,536 inputs × all BitsStored × two
//! signs, with an INDEPENDENT reference formula.
mod support;

use lean_dicom::*;
use support::*;

/// Independent reference: i64 modular arithmetic. Not the same code as `stored_value` (no
/// mask/shift; it reduces into the range with `rem_euclid`).
fn reference(raw: u16, bits: u32, signed: bool) -> i64 {
    let m = 1i64 << bits;
    let u = i64::from(raw).rem_euclid(m);
    if signed {
        (u + m / 2).rem_euclid(m) - m / 2
    } else {
        u
    }
}

#[test]
fn task_tables() {
    let t12u = [
        (0x0000, 0),
        (0x0001, 1),
        (0x07FF, 2047),
        (0x0800, 2048),
        (0x0FFF, 4095),
        (0xFFFF, 4095),
        (0xF123, 291),
    ];
    for (raw, want) in t12u {
        assert_eq!(stored_value(raw, 12, false), want, "12u {raw:#06x}");
    }
    let t12s = [
        (0x0000, 0),
        (0x0001, 1),
        (0x07FF, 2047),
        (0x0800, -2048),
        (0x0FFF, -1),
        (0xFFFF, -1),
        (0xF800, -2048),
        (0xF123, 291),
    ];
    for (raw, want) in t12s {
        assert_eq!(stored_value(raw, 12, true), want, "12s {raw:#06x}");
    }
    for (raw, want) in [(0x0000, 0), (0x7FFF, 32767), (0x8000, -32768), (0xFFFF, -1)] {
        assert_eq!(stored_value(raw, 16, true), want, "16s {raw:#06x}");
    }
    for (raw, want) in [
        (0x0000, 0),
        (0x7FFF, 32767),
        (0x8000, 32768),
        (0xFFFF, 65535),
    ] {
        assert_eq!(stored_value(raw, 16, false), want, "16u {raw:#06x}");
    }
    for (raw, want) in [(0x00, 0), (0x7F, 127), (0x80, -128), (0xFF, -1)] {
        assert_eq!(stored_value(raw, 8, true), want, "8s {raw:#04x}");
    }
    for (raw, want) in [(0x00, 0), (0x7F, 127), (0x80, 128), (0xFF, 255)] {
        assert_eq!(stored_value(raw, 8, false), want, "8u {raw:#04x}");
    }
}

#[test]
fn exhaustive_against_independent_reference() {
    let mut checked = 0u64;
    for bits in 1u8..=16 {
        for signed in [false, true] {
            for raw in 0..=u16::MAX {
                let got = i64::from(stored_value(raw, bits, signed));
                assert_eq!(
                    got,
                    reference(raw, u32::from(bits), signed),
                    "bits={bits} signed={signed} raw={raw:#06x}"
                );
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 16 * 2 * 65536);
}

#[test]
fn decoded_frames_match_reference_for_all_codes() {
    // 256x256 frame: all 65,536 raw 16-bit codes; every (BitsStored, sign) pair.
    let raw: Vec<u8> = (0..=u16::MAX).flat_map(u16::to_le_bytes).collect();
    for bits in [1u16, 7, 8, 9, 12, 15, 16] {
        for rep in [0u16, 1] {
            let mut s = Synth::ct();
            s.shape(256, 256, 16, bits, rep).pixel_ow(raw.clone());
            let (_, f) = decode(&s.build()).unwrap();
            for code in 0..=u16::MAX {
                let want = reference(code, u32::from(bits), rep == 1);
                assert_eq!(
                    i64::from(f.pixels.get(usize::from(code)).unwrap()),
                    want,
                    "bits={bits} rep={rep} raw={code:#06x}"
                );
            }
        }
    }
    // 8-bit frame: BitsStored 1..=8.
    let raw8: Vec<u8> = (0..=255u8).collect();
    for bits in 1u16..=8 {
        for rep in [0u16, 1] {
            let mut s = Synth::ct();
            s.shape(16, 16, 8, bits, rep).pixel_ob(raw8.clone());
            let (_, f) = decode(&s.build()).unwrap();
            for code in 0..=255u8 {
                let want = reference(u16::from(code), u32::from(bits), rep == 1);
                assert_eq!(
                    i64::from(f.pixels.get(usize::from(code)).unwrap()),
                    want,
                    "8bit bits={bits} rep={rep} raw={code:#04x}"
                );
            }
        }
    }
}

#[test]
fn bits_stored_16_does_not_overflow_shifts() {
    assert_eq!(stored_value(0xFFFF, 16, false), 65535);
    assert_eq!(stored_value(0x8000, 16, true), -32768);
    assert_eq!(stored_value(0x0001, 1, true), -1);
    assert_eq!(stored_value(0x0001, 1, false), 1);
}
