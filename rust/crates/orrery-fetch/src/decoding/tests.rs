use std::cell::Cell;
use std::io::Write;
use std::rc::Rc;

use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};
use orrery_base::{AbortController, OrreryError};
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::*;
use crate::testing::{answer, local, serve};
use crate::{Fetch, HttpFetch, Request};

/// A body that comes in pieces of one size, and how much of it was taken.
struct Pieces {
    left: Bytes,
    size: usize,
    taken: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl BodySource for Pieces {
    async fn read(&mut self) -> Result<Option<Bytes>> {
        let piece = self.left.split_to(self.size.min(self.left.len()));
        self.taken.set(self.taken.get() + piece.len());
        Ok((!piece.is_empty()).then_some(piece))
    }
}

fn pieces(bytes: impl Into<Bytes>, size: usize) -> (Body, Rc<Cell<usize>>) {
    let taken = Rc::<Cell<usize>>::default();
    let source = Pieces {
        left: bytes.into(),
        size,
        taken: taken.clone(),
    };
    (Body::stream(source), taken)
}

fn from_hex(hex: &str) -> Vec<u8> {
    let digits: Vec<u8> = hex.chars().map(|digit| digit.to_digit(16).unwrap() as u8).collect();
    digits.chunks(2).map(|pair| pair[0] << 4 | pair[1]).collect()
}

async fn read(body: Result<Body>) -> Answer {
    let read = async { body?.bytes().await };
    match read.await {
        Ok(bytes) => {
            let start: String = bytes.iter().take(32).copied().map(char::from).collect();
            Answer::json(&json!({ "length": bytes.len(), "start": start }))
        }
        Err(error) => Answer::error(None, error.message(), None),
    }
}

#[tokio::test]
async fn decodes_what_node_decodes_however_it_is_cut() {
    let vectors = orrery_vectors::load("fetch/decoding.fetch");
    for size in [1, 7, 100_000] {
        let mut answers = Vec::new();
        for case in vectors.cases() {
            let input: Value = case.input();
            let (body, _) = pieces(from_hex(input["body"].as_str().unwrap()), size);
            let encoding = input["encoding"].as_str().unwrap();
            answers.push(read(decoded(encoding, body, &AbortSignal::never())).await);
        }
        let mut answers = answers.into_iter();
        vectors.check(|_| answers.next().unwrap());
    }
}

#[tokio::test]
async fn names_a_coding_that_was_not_asked_for() {
    for coding in ["br", "zstd", "gzip, br"] {
        let refused = decoded(coding, Body::from("x"), &AbortSignal::never()).unwrap_err();
        let name = coding.trim_start_matches("gzip, ");
        assert_eq!(
            refused.message(),
            format!("the answer is compressed with {name}, which was not asked for")
        );
    }
}

/// 64 MiB of zeros, compressed twice: some hundred bytes.
fn bomb() -> Vec<u8> {
    let mut inner = GzEncoder::new(Vec::new(), Compression::best());
    for _ in 0..64 {
        inner.write_all(&vec![0; 1024 * 1024]).unwrap();
    }
    let mut outer = ZlibEncoder::new(Vec::new(), Compression::best());
    outer.write_all(&inner.finish().unwrap()).unwrap();
    outer.finish().unwrap()
}

#[tokio::test]
async fn a_body_that_grows_comes_in_small_pieces_and_only_when_asked_for() {
    let coded = bomb();
    assert!(coded.len() < 1000, "{}", coded.len());
    let (body, taken) = pieces(coded.clone(), 16);
    let controller = AbortController::new();
    let mut body = decoded("gzip, deflate", body, &controller.signal()).unwrap();
    assert_eq!(taken.get(), 0);
    for _ in 0..10 {
        assert!(body.read().await.unwrap().unwrap().len() <= PIECE);
    }
    assert!(taken.get() < coded.len() / 2, "{} of {}", taken.get(), coded.len());
    controller.abort(OrreryError::plain("stop"));
    assert_eq!(body.read().await.unwrap_err().message(), "stop");

    let (body, _) = pieces(coded, 1000);
    let mut body = decoded("gzip, deflate", body, &AbortSignal::never()).unwrap();
    let mut length = 0;
    while let Some(piece) = body.read().await.unwrap() {
        length += piece.len();
    }
    assert_eq!(length, 64 * 1024 * 1024);
}

#[tokio::test]
async fn an_answer_is_decoded_and_keeps_its_headers() {
    local(async {
        let mut coded = GzEncoder::new(Vec::new(), Compression::fast());
        coded.write_all("{\"é\":1}".as_bytes()).unwrap();
        let coded = coded.finish().unwrap();
        let server = serve(vec![answer(200, "content-encoding: gzip\r\n", &coded)]).await;
        let answer = HttpFetch::new().fetch(Request::get(server.url)).await.unwrap();
        assert_eq!(answer.headers.get("content-encoding").as_deref(), Some("gzip"));
        assert_eq!(answer.headers.get("content-length"), Some(coded.len().to_string()));
        assert_eq!(answer.json().await.unwrap(), json!({ "é": 1 }));
    })
    .await;
}
