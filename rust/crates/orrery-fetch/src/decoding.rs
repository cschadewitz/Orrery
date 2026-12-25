//! Bodies that came compressed (`content-encoding`), decoded piece by piece as they are read: a caller
//! that stops at its limit never has more than one piece of what would have followed.

use std::io::{self, BufRead, Chain, ErrorKind, Read};

use async_trait::async_trait;
use bytes::{Buf, Bytes};
use flate2::bufread::{DeflateDecoder, GzDecoder, ZlibDecoder};
use orrery_base::{AbortSignal, Result};
use tokio::task::yield_now;

use crate::{Body, BodySource, FetchError};

/// What Node's `fetch` accepts over `http:`. Over `https:` it takes `br` too, which would cost this program
/// a decoder of its size again for an answer no server owes it.
pub const ACCEPTED: &str = "gzip, deflate";
const MAX_CODINGS: usize = 5;
/// How much is decoded at once.
const PIECE: usize = 16 * 1024;

/// `body` without its codings, `encoding` being the header. One that is unknown leaves the body as it came,
/// whatever the others are.
pub fn decoded(encoding: &str, body: Body, signal: &AbortSignal) -> Result<Body> {
    let encoding = encoding.to_ascii_lowercase();
    if encoding.is_empty() {
        return Ok(body);
    }
    let codings: Vec<&str> = encoding.split(',').map(str::trim).collect();
    if codings.len() > MAX_CODINGS {
        return Err(FetchError::failed("too many content-encodings in response").into());
    }
    let mut decoders = Vec::new();
    // The last one was applied last.
    for coding in codings.iter().rev() {
        decoders.push(match *coding {
            "gzip" | "x-gzip" => Decoder::Magic {
                coded: Coded::default(),
                seen: Vec::new(),
                first: true,
            },
            "deflate" => Decoder::Deflate(Coded::default()),
            "br" => return Err(FetchError::new("the answer is compressed with br, which was not asked for").into()),
            "zstd" => {
                return Err(FetchError::new("the answer is compressed with zstd, which was not asked for").into());
            }
            _ => return Ok(body),
        });
    }
    Ok(decoders.into_iter().fold(body, |body, decoder| {
        Body::stream(Decoding {
            body,
            decoder,
            signal: signal.clone(),
        })
    }))
}

struct Decoding {
    body: Body,
    decoder: Decoder,
    signal: AbortSignal,
}

#[async_trait(?Send)]
impl BodySource for Decoding {
    async fn read(&mut self) -> Result<Option<Bytes>> {
        // Much may come of little, without a wait in which an abort or a timeout would be noticed.
        yield_now().await;
        self.signal.check()?;
        let mut piece = vec![0; PIECE];
        loop {
            match self.decoder.read(&mut piece) {
                Ok(0) => return Ok(None),
                Ok(length) => {
                    piece.truncate(length);
                    return Ok(Some(piece.into()));
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    let input = self.decoder.input();
                    match self.body.read().await? {
                        Some(bytes) => input.bytes = bytes,
                        None => input.ended = true,
                    }
                }
                // Node, like browsers and curl, takes what there is of a stream that was cut short.
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(None),
                Err(error) => return Err(FetchError::terminated(error).into()),
            }
        }
    }
}

/// What has come and is not decoded yet.
#[derive(Default)]
struct Coded {
    bytes: Bytes,
    ended: bool,
}

impl BufRead for Coded {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.bytes.is_empty() && !self.ended {
            return Err(ErrorKind::WouldBlock.into());
        }
        Ok(&self.bytes)
    }

    fn consume(&mut self, length: usize) {
        self.bytes.advance(length);
    }
}

impl Read for Coded {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let length = self.fill_buf()?.read(into)?;
        self.consume(length);
        Ok(length)
    }
}

/// What a gzip file begins with.
const MAGIC: &[u8] = b"\x1f\x8b";

enum Decoder {
    /// A file is about to begin. The decoder would take one that is too short for its header as cut off,
    /// whatever is in it.
    Magic {
        coded: Coded,
        seen: Vec<u8>,
        first: bool,
    },
    Gzip(GzDecoder<Chain<&'static [u8], Coded>>),
    /// The standard's `deflate` has zlib's header, which many servers leave out. The first byte tells.
    Deflate(Coded),
    Zlib(ZlibDecoder<Coded>),
    Raw(DeflateDecoder<Coded>),
}

impl Decoder {
    fn input(&mut self) -> &mut Coded {
        match self {
            Decoder::Magic { coded, .. } | Decoder::Deflate(coded) => coded,
            Decoder::Gzip(decoder) => decoder.get_mut().get_mut().1,
            Decoder::Zlib(decoder) => decoder.get_mut(),
            Decoder::Raw(decoder) => decoder.get_mut(),
        }
    }

    /// The next bytes; 0 at the end, `WouldBlock` where more has to come first.
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            match self {
                Decoder::Magic { coded, seen, first } => {
                    if seen.len() < MAGIC.len() {
                        match coded.fill_buf()?.first() {
                            None => return Ok(0),
                            // Another file may follow the first; zeros only fill up.
                            Some(0) if !*first && seen.is_empty() => return Ok(0),
                            Some(byte) => seen.push(*byte),
                        }
                        coded.consume(1);
                    } else if seen == MAGIC {
                        *self = Decoder::Gzip(GzDecoder::new(Read::chain(MAGIC, std::mem::take(coded))));
                    } else {
                        return Err(io::Error::new(ErrorKind::InvalidData, "incorrect header check"));
                    }
                }
                Decoder::Gzip(decoder) => {
                    let length = decoder.read(into)?;
                    if length > 0 {
                        return Ok(length);
                    }
                    let coded = std::mem::take(decoder.get_mut().get_mut().1);
                    *self = Decoder::Magic {
                        coded,
                        seen: Vec::new(),
                        first: false,
                    };
                }
                Decoder::Deflate(coded) => {
                    let Some(first) = coded.fill_buf()?.first() else {
                        return Ok(0);
                    };
                    let zlib = first & 0x0f == 0x08;
                    let coded = std::mem::take(coded);
                    *self = if zlib {
                        Decoder::Zlib(ZlibDecoder::new(coded))
                    } else {
                        Decoder::Raw(DeflateDecoder::new(coded))
                    };
                }
                Decoder::Zlib(decoder) => return decoder.read(into),
                Decoder::Raw(decoder) => return decoder.read(into),
            }
        }
    }
}

#[cfg(test)]
mod tests;
