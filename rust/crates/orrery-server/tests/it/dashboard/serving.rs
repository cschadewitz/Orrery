//! `packages/daemon/test/dashboard-serve-2010.test.ts`: a daemon serving the dashboard as
//! `serve --dashboard` mounts it.

use http::Method;
use orrery_base::json;
use pretty_assertions::assert_eq;

use super::{Browser, SESSION, SHELL, flag_on, with_dashboard};
use crate::support::run;

#[test]
fn a_browser_reaches_the_page_signs_in_and_reads_as_its_credential() {
    run(async {
        let _flag = flag_on();
        let h = with_dashboard().await;
        let page = Browser::new(&h.daemon).send(Method::GET, "/dashboard/", "").await;
        assert_eq!((page.status.as_u16(), &page.body[..]), (200, SHELL.as_bytes()));
        assert_eq!(page.headers["cache-control"], "no-store");

        let browser = Browser::signed_in(&h.daemon, &h.tokens.alice).await;
        let session = browser.send(Method::GET, SESSION, "").await;
        assert_eq!(session.status, 200);
        let runs = browser.rpc("dashboard.runs", json!({})).await;
        assert_eq!(runs["ok"], json!(true), "{runs}");
        let rows = runs["result"]["data"]["runs"]["value"]["items"].as_array().unwrap();
        let ids: Vec<_> = rows.iter().map(|row| row["runId"].as_str().unwrap()).collect();
        assert_eq!(ids, [h.runs.alice.as_str()]);
        h.close().await;
    });
}
