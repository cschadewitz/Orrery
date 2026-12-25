//! The small part of `node:crypto` that nearly every file uses.

use sha2::{Digest, Sha256};

/// `randomBytes(n)`.
///
/// Node throws when the system cannot give random bytes. Nothing useful can go on without them, so this
/// stops the process.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    fill_random(&mut bytes);
    bytes
}

/// `randomFillSync(buffer)`.
pub fn fill_random(buffer: &mut [u8]) {
    if let Err(error) = getrandom::fill(buffer) {
        panic!("the operating system gave no random bytes: {error}");
    }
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
}
