//! The adapter's framing: a big-endian `u32` payload length, one byte for the kind, the payload.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt};

/// A JSON message with an `op`.
pub const JSON: u8 = 0;
/// Raw bytes: Claude Code's stdout to the adapter, its stdin from it.
pub const BYTES: u8 = 1;

const HEADER_BYTES: usize = 5;
/// No message comes near this; a length beyond it is not a frame.
const MAX_PAYLOAD_BYTES: usize = 1 << 30;

pub fn frame(kind: u8, payload: &[u8]) -> io::Result<Vec<u8>> {
    let length = u32::try_from(payload.len())
        .ok()
        .filter(|_| payload.len() <= MAX_PAYLOAD_BYTES)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a message too large for the Claude adapter",
            )
        })?;
    let mut out = Vec::with_capacity(HEADER_BYTES + payload.len());
    out.extend_from_slice(&length.to_be_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    Ok(out)
}

/// The next frame, or `None` at the end of the stream.
pub async fn read_frame(input: &mut (impl AsyncRead + Unpin)) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut header = [0u8; HEADER_BYTES];
    match input.read_exact(&mut header).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let [a, b, c, d, kind] = header;
    let length = u32::from_be_bytes([a, b, c, d]) as usize;
    if length > MAX_PAYLOAD_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a Claude adapter frame"));
    }
    let mut payload = vec![0u8; length];
    input.read_exact(&mut payload).await?;
    Ok(Some((kind, payload)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_come_back_as_they_were_written_and_the_end_is_the_end() {
        let mut stream = frame(JSON, b"{}").unwrap();
        stream.extend(frame(BYTES, b"").unwrap());
        let mut input = stream.as_slice();
        assert_eq!(read_frame(&mut input).await.unwrap(), Some((JSON, b"{}".to_vec())));
        assert_eq!(read_frame(&mut input).await.unwrap(), Some((BYTES, Vec::new())));
        assert_eq!(read_frame(&mut input).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_length_no_message_has_is_refused_before_it_is_read() {
        let mut input: &[u8] = &[0xff, 0xff, 0xff, 0xff, JSON, 1];
        assert_eq!(
            read_frame(&mut input).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
