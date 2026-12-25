//! The responses the dashboard's routes answer with. In TypeScript a route writes to Node's
//! `ServerResponse`; here it returns one of these.

use std::convert::Infallible;
use std::pin::Pin;

use bytes::Bytes;
use http::header::{HeaderName, HeaderValue};
use http::{HeaderMap, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;

/// A response's body. It never leaves the daemon's one thread, so it need not be `Send`.
pub type HttpBody = Pin<Box<dyn hyper::body::Body<Data = Bytes, Error = Infallible>>>;

pub type HttpResponse = Response<HttpBody>;

/// A whole body, in memory. An empty one for `HEAD` and 204.
pub fn whole(bytes: impl Into<Bytes>) -> HttpBody {
    Box::pin(Full::new(bytes.into()))
}

/// Set `name`. A value no header can hold (a control character) leaves the header out, where Node
/// would throw: every value here is this daemon's own text.
pub fn set_header(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(value) = HeaderValue::from_bytes(value.as_bytes()) {
        headers.insert(HeaderName::from_static(name), value);
    }
}

/// `set_header`, beside a value the header already has: a second `Set-Cookie`.
pub fn add_header(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(value) = HeaderValue::from_bytes(value.as_bytes()) {
        headers.append(HeaderName::from_static(name), value);
    }
}

/// A response with `status` and no header yet.
pub fn response(status: u16, body: HttpBody) -> HttpResponse {
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    response
}

/// `req.resume()`: read the rest of a request's body and drop it, so its connection can carry the
/// next request.
pub fn resume(body: Incoming) {
    orrery_base::spawn(async move {
        let mut body = body;
        while let Some(Ok(_)) = body.frame().await {}
    });
}
