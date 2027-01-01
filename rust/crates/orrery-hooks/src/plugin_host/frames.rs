//! The frames between the daemon and the plugin host: a big-endian `u32` payload length, one byte for
//! the kind, the payload.

use std::io::{self, Read};

/// A JSON message with an `op`.
pub const JSON: u8 = 0;
/// A big-endian `u32` that names a stream, then its bytes. No bytes: the end of that stream.
pub const BYTES: u8 = 1;

const HEADER_BYTES: usize = 5;
/// No message comes near this; a length beyond it is not a frame.
const MAX_PAYLOAD_BYTES: usize = 1 << 30;

pub fn frame(kind: u8, parts: &[&[u8]]) -> io::Result<Vec<u8>> {
    let size: usize = parts.iter().map(|part| part.len()).sum();
    let length = u32::try_from(size).ok().filter(|_| size <= MAX_PAYLOAD_BYTES);
    let length =
        length.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a message too large for the plugin host"))?;
    let mut out = Vec::with_capacity(HEADER_BYTES + size);
    out.extend_from_slice(&length.to_be_bytes());
    out.push(kind);
    parts.iter().for_each(|part| out.extend_from_slice(part));
    Ok(out)
}

/// The next frame, or `None` at the end of the stream.
pub fn read_frame(input: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut header = [0u8; HEADER_BYTES];
    match input.read_exact(&mut header) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let [a, b, c, d, kind] = header;
    let length = u32::from_be_bytes([a, b, c, d]) as usize;
    if length > MAX_PAYLOAD_BYTES || kind > BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a plugin host frame"));
    }
    let mut payload = vec![0u8; length];
    input.read_exact(&mut payload)?;
    Ok(Some((kind, payload)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_come_back_as_they_were_written_and_the_end_is_the_end() {
        let mut stream = frame(JSON, &[b"{}"]).unwrap();
        stream.extend(frame(BYTES, &[&[0, 0, 0, 7], b"abc"]).unwrap());
        let mut input = stream.as_slice();
        assert_eq!(read_frame(&mut input).unwrap(), Some((JSON, b"{}".to_vec())));
        assert_eq!(
            read_frame(&mut input).unwrap(),
            Some((BYTES, b"\0\0\0\x07abc".to_vec()))
        );
        assert_eq!(read_frame(&mut input).unwrap(), None);
    }

    #[test]
    fn what_is_no_frame_is_refused_before_it_is_read() {
        for start in [[0xff, 0xff, 0xff, 0xff, JSON], [0, 0, 0, 1, b'x']] {
            let error = read_frame(&mut start.as_slice()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        let mut cut: &[u8] = &[0, 0, 0, 9, JSON, b'{'];
        assert_eq!(read_frame(&mut cut).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}
