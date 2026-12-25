//! `hooks-http-url-1942.test.ts` (#1942): where an `http` hook may post. The allow-list is empty by
//! default, https is needed unless the host is loopback, no URL has credentials, and each part of an entry
//! is matched on its own, so a `*` in the host cannot reach the path and one in the path cannot change the
//! host. Checked at validation: the daemon's hooks by the configuration's schema, a workflow's by
//! `hook_load_issues`.

use std::time::{Duration, Instant};

use orrery_base::{Json, json};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::only_features;
use orrery_core::hooks::*;
use orrery_model::{CONFIG_HOOKS_VERSION, HOOK_DEFINITION_SCHEMA, ORRERY_CONFIG_SCHEMA, WORKFLOW_DEFINITION_SCHEMA};

use crate::support::*;

/// Why `url` is refused, where `allowed` is the allow-list.
fn refusal(url: &str, allowed: &[&str]) -> Option<&'static str> {
    let allowed: Vec<String> = allowed.iter().map(|entry| (*entry).to_owned()).collect();
    hook_http_url_refusal(url, Some(&allowed)).map(HookHttpUrlRefusal::as_str)
}

#[test]
fn a_url_is_refused_unless_every_part_of_an_entry_takes_it() {
    let allowed = [
        "https://hooks.example.com/*",
        "https://*.corp.example/orrery",
        "http://127.0.0.1:*/*",
    ];
    for (url, expected) in [
        ("https://hooks.example.com/orrery", None),
        ("https://HOOKS.example.com:443/a/../orrery", None),
        ("https://hooks.example.com", None),
        ("https://a.b.corp.example/orrery", None),
        ("http://127.0.0.1:8080/x", None),
        // Each part on its own: the host cannot be reached through the path, nor the path through the host.
        ("https://evil.example/hooks.example.com/x", Some("not-allowed")),
        ("https://hooks.example.com.evil.example/x", Some("not-allowed")),
        ("https://evil.example/.corp.example/orrery", Some("not-allowed")),
        ("https://a.corp.example/orrery/more", Some("not-allowed")),
        ("https://hooks.example.com:8443/orrery", Some("not-allowed")),
        ("http://hooks.example.com/orrery", Some("scheme")),
        ("https://user:pass@hooks.example.com/orrery", Some("credentials")),
        ("https://hooks.example.com@evil.example/orrery", Some("credentials")),
        ("not a url", Some("invalid")),
    ] {
        assert_eq!(refusal(url, &allowed), expected, "{url}");
    }
    // Nothing is allowed by default.
    let url = "https://hooks.example.com/orrery";
    assert_eq!(refusal(url, &[]), Some("not-allowed"));
    assert_eq!(hook_http_url_refusal(url, None), Some(HookHttpUrlRefusal::NotAllowed));
    assert_eq!(refusal("http://10.0.0.1/x", &["http://10.0.0.1/*"]), Some("scheme"));
}

#[test]
fn only_loopback_hosts_and_peers_count_as_loopback() {
    assert_eq!(refusal("http://localhost:9/x", &["http://localhost:*/*"]), None);
    assert_eq!(refusal("http://[::1]:9/x", &["http://[::1]:*/*"]), None);
    assert_eq!(refusal("http://127.1:9/x", &["http://127.0.0.1:*/*"]), None);
    assert_eq!(
        refusal("http://localhost.evil.example/x", &["http://*/*"]),
        Some("scheme")
    );
    for (address, loopback) in [
        (Some("127.0.0.1"), true),
        (Some("::ffff:127.0.0.1"), true),
        (Some("::1"), true),
        (Some("10.0.0.1"), false),
        (Some("localhost"), false),
        (None, false),
    ] {
        assert_eq!(is_hook_loopback_address(address), loopback, "{address:?}");
    }
}

#[test]
fn an_http_definition_has_no_credentials_no_framing_or_orrery_headers_and_no_line_break() {
    let defined = |http: Json| {
        let http = with(&json!({ "url": "https://h.example/x" }), http);
        HOOK_DEFINITION_SCHEMA.accepts(&json!({ "id": "h", "event": "run.finished", "http": http }))
    };
    for refused in [
        json!({ "url": "https://u:p@h.example/x" }),
        json!({ "headers": { "Host": "x" } }),
        json!({ "headers": { "Content-Length": "1" } }),
        json!({ "headers": { "Orrery-Delivery": "x" } }),
        json!({ "headers": { "X-A": "a\r\nX-B: b" } }),
        json!({ "headers": { "X-A": "1", "x-a": "2" } }),
    ] {
        assert!(!defined(refused.clone()), "{refused}");
    }
    assert!(defined(json!({
        "headers": { "X-Token": { "secret": "tok" } },
        "signingKey": { "secret": "sign" },
    })));
}

mod the_allow_list_is_checked_at_validation {
    use super::*;

    #[test]
    fn a_daemons_hook_is_refused_unless_the_list_takes_its_url() {
        let config = |allowed: Option<Json>| {
            let mut config = json!({
                "version": CONFIG_HOOKS_VERSION,
                "experimental": { "hooks": true },
                "secrets": { "sign": { "host": "local", "provider": "env", "name": "SIGN" } },
                "hooks": {
                    "list": [{
                        "id": "notify",
                        "event": "run.finished",
                        "http": { "url": "https://hooks.example.com/orrery" },
                    }],
                },
            });
            if let Some(allowed) = allowed {
                config["hooks"]["http"] = json!({ "allowedUrls": allowed });
            }
            config
        };
        for list in [None, Some(json!([])), Some(json!(["https://other.example/*"]))] {
            let issues = issues(&ORRERY_CONFIG_SCHEMA, &config(list));
            let refused = |(path, message): &(String, String)| {
                path == "hooks.list[0].http.url" && message.contains("allowedUrls")
            };
            assert!(issues.iter().any(refused), "{issues:?}");
        }
        let taken = config(Some(json!(["https://hooks.example.com/*"])));
        assert!(ORRERY_CONFIG_SCHEMA.accepts(&taken));
    }

    #[tokio::test]
    async fn a_workflows_or_a_nodes_hook_is_refused_unless_the_daemons_list_takes_its_url() {
        let config = parse_orrery_config(&json!({
            "version": CONFIG_HOOKS_VERSION,
            "experimental": { "hooks": true },
            "hooks": { "http": { "allowedUrls": ["https://hooks.example.com/*"] } },
        }));
        let config = config.unwrap();
        let http = |id: &str, event: &str, url: &str| json!({ "id": id, "event": event, "http": { "url": url } });
        let _on = only_features(&["hooks"]);
        let workflow = WORKFLOW_DEFINITION_SCHEMA.read(&json!({
            "id": "flow",
            "name": "Flow",
            "version": "1",
            "start": "start",
            "capabilities": { "hooks": true },
            "hooks": [
                http("ok", "run.finished", "https://hooks.example.com/a"),
                http("elsewhere", "run.finished", "https://evil.example/a"),
            ],
            "nodes": {
                "start": { "type": "start" },
                "work": {
                    "type": "agent",
                    "agent": { "role": "r" },
                    "prompt": "p",
                    "hooks": [http("plain", "step.finished", "http://hooks.example.com/a")],
                },
                "done": { "type": "end" },
            },
            "edges": [{ "from": "start", "to": "work" }, { "from": "work", "to": "done" }],
        }));
        let workflow = workflow.unwrap();
        let workflows = [&workflow];
        let input = HookLoadInput::new(&config, &workflows, "/tmp");
        let issues = hook_load_issues(&input).await.unwrap();
        let paths: Vec<&str> = issues.iter().map(|issue| issue.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "workflows.flow.hooks[1].http.url",
                "workflows.flow.nodes.work.hooks[0].http.url"
            ]
        );
        assert!(issues[0].message.contains("allowedUrls"), "{}", issues[0].message);
        assert!(issues[1].message.contains("https"), "{}", issues[1].message);
    }
}

mod hook_strings_are_scanned_in_linear_time {
    use super::*;

    #[test]
    fn a_long_pattern_is_not_backtracked_without_bound() {
        let pattern = format!("https://h.example/{}b", "*a".repeat(500));
        let started = Instant::now();
        let url = format!("https://h.example/{}", "a".repeat(2000));
        assert_eq!(refusal(&url, &[&pattern]), Some("not-allowed"));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn an_entry_with_a_fragment_and_a_long_run_of_quotes_or_hashes_is_matched_quickly() {
        let started = Instant::now();
        let quotes = format!("http://{}", "\"".repeat(50_000));
        let hashes = format!("https://example.test/x{}", "#".repeat(50_000));
        assert_eq!(refusal("https://example.test/x", &[&quotes, &hashes]), None);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn an_entrys_fragment_is_ignored_and_an_entry_without_a_scheme_matches_nothing() {
        let url = "https://example.test/a";
        assert_eq!(refusal(url, &["https://example.test/a#frag"]), None);
        assert_eq!(refusal(url, &["example.test/a"]), Some("not-allowed"));
    }

    #[test]
    fn a_word_expands_the_two_directories_and_keeps_an_unclosed_reference() {
        let variables = hook_command_variables("/c", PathFlavour::Posix);
        let expand = |word: &str| expand_hook_word(word, &variables);
        assert_eq!(
            expand("${ORRERY_HOOKS_DIR}/a ${ORRERY_CONFIG_DIR}").unwrap(),
            "/c/hooks/a /c"
        );
        assert_eq!(expand("a ${ORRERY_HOOKS_DIR").unwrap(), "a ${ORRERY_HOOKS_DIR");
        let refused = expand("${HOME}").unwrap_err();
        assert!(refused.message().contains("not a hook command variable"));
        let started = Instant::now();
        let many = format!("${{{{{}", "${{|".repeat(50_000));
        assert!(expand(&many).unwrap().contains("${{|"));
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
