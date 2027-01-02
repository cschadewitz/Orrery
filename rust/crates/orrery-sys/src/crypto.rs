//! The small part of `node:crypto` that nearly every file uses.

use std::mem::MaybeUninit;

use sha2::{Digest, Sha256};

/// `randomBytes(n)`.
///
/// Node throws when the system cannot give random bytes. Nothing useful can go on without them, so this
/// stops the process.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    // Filled straight from the system, so no placeholder key exists even for a moment.
    let mut bytes = [MaybeUninit::uninit(); N];
    match getrandom::fill_uninit(&mut bytes) {
        Ok(filled) => *filled.first_chunk().expect("as many bytes as were asked for"),
        Err(error) => no_random_bytes(error),
    }
}

/// `randomFillSync(buffer)`.
pub fn fill_random(buffer: &mut [u8]) {
    if let Err(error) = getrandom::fill(buffer) {
        no_random_bytes(error);
    }
}

fn no_random_bytes(error: getrandom::Error) -> ! {
    panic!("the operating system gave no random bytes: {error}")
}

/// `Math.random()`: a number from 0 up to 1, for spreading out waits and choices.
pub fn random() -> f64 {
    // 53 bits, as many as a double holds.
    (u64::from_le_bytes(random_bytes()) >> 11) as f64 / (1_u64 << 53) as f64
}

/// `randomUUID()`: a version 4 UUID in lower case.
pub fn random_uuid() -> String {
    let mut bytes = random_bytes::<16>();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// `createHash("sha256").update(data).digest("hex")`.
pub fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    hex::encode(sha256(data))
}

/// `createHash("sha256").update(data).digest()`.
pub fn sha256(data: impl AsRef<[u8]>) -> [u8; 32] {
    Sha256::digest(data.as_ref()).into()
}

/// Hexadecimal digits, of either case, with the hyphens of a UUID.
pub fn is_uuid_shaped(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// A random UUID, in either case: `/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i`.
pub fn is_uuid_v4(text: &str) -> bool {
    let bytes = text.as_bytes();
    is_uuid_shaped(text) && bytes[14] == b'4' && matches!(bytes[19], b'8' | b'9' | b'a' | b'b' | b'A' | b'B')
}

/// What Zod's `uuid()` accepts: versions 1 to 8 with their variant, and the UUIDs of only zeros or ones.
pub fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    is_uuid_shaped(text)
        && ((matches!(bytes[14], b'1'..=b'8') && matches!(bytes[19], b'8' | b'9' | b'a' | b'b' | b'A' | b'B'))
            || text == "00000000-0000-0000-0000-000000000000"
            || text == "ffffffff-ffff-ffff-ffff-ffffffffffff")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uuid_has_nodes_shape() {
        for _ in 0..64 {
            let uuid = random_uuid();
            let bytes = uuid.as_bytes();
            assert_eq!(bytes.len(), 36);
            for (index, byte) in bytes.iter().enumerate() {
                match index {
                    8 | 13 | 18 | 23 => assert_eq!(*byte, b'-'),
                    14 => assert_eq!(*byte, b'4'),
                    19 => assert!(b"89ab".contains(byte)),
                    _ => assert!(b"0123456789abcdef".contains(byte)),
                }
            }
        }
        assert_ne!(random_uuid(), random_uuid());
    }

    #[test]
    fn sha256_is_the_known_one() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn uuids_are_the_ones_zod_accepts() {
        for accepted in [
            "3f2504e0-4f89-11d3-9a0c-0305e82c3301",
            "3F2504E0-4F89-81D3-BA0C-0305E82C3301",
            "00000000-0000-0000-0000-000000000000",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
        ] {
            assert!(is_uuid(accepted), "{accepted}");
        }
        for refused in [
            "",
            "3f2504e0-4f89-01d3-9a0c-0305e82c3301",
            "3f2504e0-4f89-91d3-9a0c-0305e82c3301",
            "3f2504e0-4f89-11d3-7a0c-0305e82c3301",
            "3f2504e0-4f89-11d3-9a0c-0305e82c330",
            "3f2504e0-4f89-11d3-9a0c-0305e82c330g",
            "3f2504e004f89-11d3-9a0c-0305e82c3301",
            "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF",
        ] {
            assert!(!is_uuid(refused), "{refused}");
        }
    }
}
