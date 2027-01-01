//! From packages/daemon/test/dashboard-files-2547.test.ts: what the file route refuses on each of the three
//! listeners, and what it reads of a `Range` and makes of a name. Its answers over real sockets, and what ends
//! one that is under way, are in orrery-server's tests/it/dashboard/files.rs.

use std::pin::pin;
use std::task::{Context, Poll, Waker};

use hyper::body::Body as _;
use orrery_auth::principal::PresetName;
use orrery_js::json::stringify;
use orrery_testkit::local_paused;
use pretty_assertions::assert_eq;

use super::*;
use crate::dashboard::files::file_token;
use crate::dashboard::options::DASHBOARD_LISTENERS;
use crate::dashboard::site_testing::*;
use crate::dashboard::testing::Reply;

/// A daemon that has the one file, and the credential of someone who may read it.
async fn site() -> (Rc<Site>, String) {
    let site = Site::new(SiteOptions {
        files: true,
        ..SiteOptions::default()
    });
    site.run(FILED_RUN, "gated", "someone");
    let token = site.issue("viewer", PresetName::Viewer).await.token;
    (site, token)
}

fn address() -> String {
    let artifact_id = FILED.to_owned();
    let token = file_token(&ArtifactFileRef { artifact_id }.into()).unwrap();
    format!("{DASHBOARD_FILES_PATH}{token}")
}

/// What an `<img>` of a page of `listener`'s own origin asks for.
fn picture(listener: DashboardListener, cookie: &str) -> Ask {
    let ask = Ask::new(listener, "GET", address()).cookie(cookie);
    ask.without("origin")
        .without("x-orrery-dashboard")
        .without("content-type")
}

/// The status and the body's bytes, which are no text here.
async fn bytes(site: &Site, ask: Ask) -> (u16, Vec<u8>, http::HeaderMap) {
    let (head, body) = site.open(ask).await.expect("a route").into_parts();
    let mut body = pin!(http_body_util::BodyExt::collect(body));
    let body = std::future::poll_fn(|cx| body.as_mut().poll(cx)).await.unwrap();
    (head.status.as_u16(), body.to_bytes().to_vec(), head.headers)
}

#[track_caller]
fn refused(reply: &Reply, status: u16, code: &str, what: &str) {
    let error = &reply.json()["error"];
    assert_eq!((reply.status, &error["code"]), (status, &json!(code)), "{what}");
    assert_eq!(reply.header("cache-control"), Some("no-store"), "{what}");
}

#[test]
fn sends_a_signed_in_session_the_bytes_on_every_listener() {
    local_paused(async {
        let (site, token) = site().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &token).await;
            let (status, body, headers) = bytes(&site, picture(listener, &cookie)).await;
            assert_eq!((status, &*body), (200, FILED_BYTES), "{listener}");
            for (name, value) in [
                ("content-type", "image/png"),
                ("content-length", &FILED_BYTES.len().to_string()),
                (
                    "content-disposition",
                    "inline; filename=\"plot.png\"; filename*=UTF-8''plot.png",
                ),
                ("content-security-policy", "default-src 'none'; sandbox"),
                ("x-content-type-options", "nosniff"),
                ("cross-origin-resource-policy", "same-origin"),
                ("x-frame-options", "DENY"),
                ("cache-control", "private, no-store"),
            ] {
                assert_eq!(headers[name], value, "{listener}: {name}");
            }
            let mut names = headers.keys();
            assert!(!names.any(|name| name.as_str().starts_with("access-control-")));
        }
    });
}

#[test]
fn has_written_the_first_piece_by_the_time_it_answers_and_nothing_for_a_session_that_ended_before() {
    local_paused(async {
        let (site, token) = site().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &token).await;
            let mut body = pin!(
                site.open(picture(listener, &cookie))
                    .await
                    .expect("a route")
                    .into_body()
            );
            // Looked at before any other task has run: there is no turn in between in which the session could end
            // and its piece still be written.
            let frame = body.as_mut().poll_frame(&mut Context::from_waker(Waker::noop()));
            let Poll::Ready(Some(Ok(frame))) = frame else {
                panic!("{listener}: the first piece was left to a task");
            };
            assert_eq!(&**frame.data_ref().unwrap(), FILED_BYTES, "{listener}");
            site.send(sign_out(listener, &cookie)).await;
            assert_eq!(site.send(picture(listener, &cookie)).await.status, 401, "{listener}");
        }
    });
}

#[test]
fn refuses_no_cookie_a_made_up_one_a_signed_out_one_and_a_credential_in_its_place() {
    local_paused(async {
        let (site, token) = site().await;
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &token).await;
            let none = site.send(picture(listener, "").without("cookie")).await;
            refused(&none, 401, "AUTH_REQUIRED", &format!("{listener}, none"));
            let name = cookie.split_once('=').unwrap().0;
            let forged = format!("{name}={}", "A".repeat(43));
            let forged = site.send(picture(listener, &forged)).await;
            refused(&forged, 401, "AUTH_INVALID", &format!("{listener}, forged"));
            site.send(sign_out(listener, &cookie)).await;
            assert_eq!(site.send(picture(listener, &cookie)).await.status, 401, "{listener}");
            // A credential in the place of a session is none, here as on every dashboard route.
            let bearer = picture(listener, "").without("cookie");
            let bearer = bearer.with("authorization", format!("Bearer {token}"));
            assert_eq!(site.send(bearer).await.status, 401, "{listener}");
        }
    });
}

#[test]
fn refuses_another_site_a_sibling_host_and_a_client_that_does_not_say_on_every_listener() {
    local_paused(async {
        let (site, token) = site().await;
        let evil = "https://evil.example";
        for listener in DASHBOARD_LISTENERS {
            let cookie = site.sign_in(listener, &token).await;
            let of = |headers: &[(&str, &str)]| {
                let ask = picture(listener, &cookie);
                headers.iter().fold(ask, |ask, (name, value)| ask.with(name, *value))
            };
            for (what, ask) in [
                (
                    "another site's <img>",
                    of(&[("sec-fetch-site", "cross-site"), ("sec-fetch-dest", "image")]),
                ),
                (
                    "a sibling's <video>",
                    of(&[("sec-fetch-site", "same-site"), ("sec-fetch-dest", "video")]),
                ),
                (
                    "a link on another site",
                    of(&[("sec-fetch-site", "cross-site"), ("sec-fetch-mode", "navigate")]),
                ),
                (
                    "another site's fetch",
                    of(&[
                        ("sec-fetch-site", "cross-site"),
                        ("origin", evil),
                        ("x-orrery-dashboard", "1"),
                    ]),
                ),
                ("another origin that says it is this one", of(&[("origin", evil)])),
                ("an opaque origin", of(&[("origin", "null")])),
                ("a client that does not say", of(&[]).without("sec-fetch-site")),
            ] {
                let reply = site.send(ask).await;
                refused(&reply, 403, "AUTH_FORBIDDEN", &format!("{listener}, {what}"));
            }
            let own = format!("https://{}", lan_host());
            let own = match listener {
                Main => MAIN_ORIGIN,
                TailnetIngress => INGRESS_ORIGIN,
                Lan => &own,
            };
            for (what, ask) in [
                (
                    "the page's <img>",
                    of(&[("sec-fetch-mode", "no-cors"), ("sec-fetch-dest", "image")]),
                ),
                ("the page's fetch", of(&[("origin", own), ("x-orrery-dashboard", "1")])),
                (
                    "an older browser's fetch",
                    of(&[("x-orrery-dashboard", "1")]).without("sec-fetch-site"),
                ),
                (
                    "the address, opened by a person",
                    of(&[("sec-fetch-site", "none"), ("sec-fetch-mode", "navigate")]),
                ),
            ] {
                assert_eq!(bytes(&site, ask).await.0, 200, "{listener}, {what}");
            }
        }
        let cookie = site.sign_in(TailnetIngress, &token).await;
        let other = picture(TailnetIngress, &cookie).with("x-forwarded-host", "other.example.ts.net");
        assert_eq!(site.send(other).await.status, 403);
    });
}

#[test]
fn a_name_cannot_end_its_parameter_or_the_header() {
    // Half of a character, as a name of a file may hold it.
    let half = string::from_units(&[0xd800]);
    let said = content_disposition("attachment", &format!("x\"\r\n\\%41;é{half}'()*!"));
    assert_eq!(
        said,
        "attachment; filename=\"x_____41;__'()*!\"; filename*=UTF-8''x%22__%5C%2541%3B%C3%A9_%27%28%29%2A%21"
    );
    assert_eq!(
        content_disposition("inline", "plot.png"),
        "inline; filename=\"plot.png\"; filename*=UTF-8''plot.png"
    );
}

#[test]
fn reads_one_range_of_bytes_and_takes_anything_else_for_the_whole_file() {
    use ByteRange::{Part, Unsatisfiable, Whole};
    let part = |start, end| Part { start, end };
    for (range, size, expected) in [
        ("bytes=0-0", 10, part(0, 1)),
        ("bytes=2-4", 10, part(2, 5)),
        ("bytes=2-", 10, part(2, 10)),
        ("bytes=-3", 10, part(7, 10)),
        ("bytes=-30", 10, part(0, 10)),
        ("bytes=2-99", 10, part(2, 10)),
        (" BYTES=2-4 ", 10, part(2, 5)),
        // More than any file has, in more digits than a number here.
        ("bytes=2-99999999999999999999999999", 10, part(2, 10)),
        ("bytes=-99999999999999999999999999", 10, part(0, 10)),
        ("bytes=99999999999999999999999999-", 10, Unsatisfiable),
        ("bytes=10-", 10, Unsatisfiable),
        ("bytes=10-12", 10, Unsatisfiable),
        ("bytes=-0", 10, Unsatisfiable),
        ("bytes=0-", 0, Unsatisfiable),
        ("bytes=-1", 0, Unsatisfiable),
        ("bytes=4-2", 10, Whole),
        ("bytes=40-20", 10, Whole),
        ("bytes=-", 10, Whole),
        ("bytes=0-1,5-6", 10, Whole),
        ("bytes=0 - 1", 10, Whole),
        ("items=0-1", 10, Whole),
        ("bytes=+1-2", 10, Whole),
        ("", 10, Whole),
    ] {
        assert_eq!(byte_range(Some(range), size), expected, "{range:?} of {size}");
    }
    assert_eq!(byte_range(None, 10), Whole);
}

#[test]
fn a_token_stands_for_one_artifact_or_one_returned_file_and_has_one_spelling() {
    let artifact: DashboardFileRef = ArtifactFileRef {
        artifact_id: "art_1".to_owned(),
    }
    .into();
    let media: DashboardFileRef = MediaFileRef {
        run_id: "run_1".to_owned(),
        media_id: "med_1".to_owned(),
    }
    .into();
    for (reference, written) in [
        (&artifact, r#"{"kind":"artifact","artifactId":"art_1"}"#),
        (&media, r#"{"kind":"media","runId":"run_1","mediaId":"med_1"}"#),
    ] {
        let token = file_token(reference).unwrap();
        assert_eq!(token, buffer::to_base64url(written.as_bytes()));
        assert_eq!(file_of_token(&token).as_ref(), Some(reference));
        assert_eq!(file_of_token(&format!("{token}=")), None);
    }
    for written in [
        r#"{"artifactId":"art_1","kind":"artifact"}"#,
        r#"{"kind":"artifact", "artifactId":"art_1"}"#,
        r#"{"kind":"artifact","artifactId":"art_1","path":"/etc/hostname"}"#,
        r#"{"kind":"workspace","runId":"run_1","path":"README.md"}"#,
        r#"{"kind":"artifact"}"#,
        "null",
        "{",
    ] {
        let token = buffer::to_base64url(written.as_bytes());
        assert_eq!(file_of_token(&token), None, "{written}");
    }
    // Ids too long for an address have none.
    let long = ArtifactFileRef {
        artifact_id: "a".repeat(4000),
    };
    assert_eq!(file_token(&long.into()), None);
    assert!(stringify(&json!(media)).contains("med_1"));
}

/// One piece waits for the connection, and the next is asked for when the connection wants more.
#[test]
fn a_body_in_pieces_holds_one_and_ends_with_its_sink_or_its_reader() {
    local_paused(async {
        let mut cx = Context::from_waker(Waker::noop());
        let (sink, body) = body_in_pieces();
        let mut body = Box::pin(body);
        let mut next = || match body.as_mut().poll_frame(&mut cx) {
            Poll::Ready(Some(Ok(frame))) => Poll::Ready(Some(frame.into_data().unwrap().to_vec())),
            Poll::Ready(_) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        };
        let wants_more = || {
            let mut drained = pin!(sink.drained());
            drained.as_mut().poll(&mut Context::from_waker(Waker::noop()))
        };
        sink.write("one");
        assert_eq!(wants_more(), Poll::Pending);
        assert_eq!(next(), Poll::Ready(Some(b"one".to_vec())));
        // Taken, and not yet passed on.
        assert_eq!(wants_more(), Poll::Pending);
        assert_eq!(next(), Poll::Pending);
        assert_eq!(wants_more(), Poll::Ready(true));
        sink.write("two");
        assert_eq!(wants_more(), Poll::Pending);
        drop(sink);
        // What was written is still passed on, and nothing after it.
        assert_eq!(next(), Poll::Ready(Some(b"two".to_vec())));
        assert_eq!(next(), Poll::Ready(None));

        let (sink, body) = body_in_pieces();
        drop(body);
        assert!(!sink.drained().await);
    });
}
