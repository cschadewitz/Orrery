//! Secret references (#336): schema, static checks and value redaction.
//! From packages/core/test/secrets.test.ts.

use std::time::{Duration, Instant};

use orrery_model::secrets::{
    SecretIssue, SecretRealm, SecretReferences, SecretReferencesAgent, canonical_api_destination, literal_env,
    pinned_env_names, redact_secret_text, redact_secret_values, secret_refs, secret_source, shares_pinned_source,
    validate_secret_references,
};
use orrery_model::{Env, HostSpec, SecretRef, SecretsConfig};
use serde_json::{Value, json};

fn read<T: serde::de::DeserializeOwned>(value: Value) -> T {
    orrery_js::json::from_value(value).unwrap()
}

fn hosts() -> Vec<HostSpec> {
    read(json!([
        {"id": "local", "type": "local"},
        {"id": "build-box", "type": "ssh", "host": "build.example", "sshArgs": [], "sshBinary": "ssh",
         "remoteShell": "bash", "connectTimeoutMs": 10000},
    ]))
}

fn with_secrets(more: Value) -> SecretsConfig {
    let mut secrets = json!({
        "github-token": {"host": "local", "provider": "env", "name": "GITHUB_TOKEN"},
        "db-password": {"host": "build-box", "provider": "file", "path": "/etc/orrery/db-password"},
    });
    for (id, def) in more.as_object().unwrap() {
        secrets[id] = def.clone();
    }
    read(secrets)
}

struct Agent {
    host: &'static str,
    env: Value,
    servers: Vec<Value>,
}

fn issues(secrets: &SecretsConfig, agents: Vec<Agent>, catalog: Vec<(&str, Value)>) -> Vec<String> {
    let agents: Vec<(&str, Env, Vec<Env>)> = agents
        .into_iter()
        .map(|agent| {
            let servers = agent.servers.into_iter().map(read).collect();
            (agent.host, read(agent.env), servers)
        })
        .collect();
    let servers: Vec<Vec<&Env>> = agents.iter().map(|(_, _, servers)| servers.iter().collect()).collect();
    let agents: Vec<SecretReferencesAgent<'_>> = agents
        .iter()
        .zip(&servers)
        .map(|((host_id, env, _), mcp_servers)| SecretReferencesAgent {
            host_id,
            env,
            mcp_servers,
        })
        .collect();
    let catalog: Vec<(&str, Env)> = catalog.into_iter().map(|(id, env)| (id, read(env))).collect();
    let catalog: Vec<(&str, &Env)> = catalog.iter().map(|(id, env)| (*id, env)).collect();
    validate_secret_references(&SecretReferences {
        secrets: Some(secrets),
        hosts: &hosts(),
        agents: &agents,
        capability_servers: &catalog,
    })
    .into_iter()
    .map(|SecretIssue { path, message }| format!("{path}: {message}"))
    .collect()
}

#[test]
fn names_where_an_env_and_a_file_secret_are_read() {
    let secrets = with_secrets(json!({}));
    let source = |id: &str| orrery_js::json::to_value(&secret_source(&secrets[id]));
    assert_eq!(
        source("github-token"),
        json!({"provider": "env", "name": "GITHUB_TOKEN"})
    );
    assert_eq!(
        source("db-password"),
        json!({"provider": "file", "path": "/etc/orrery/db-password"})
    );
}

#[test]
fn names_an_undefined_secret_an_unconfigured_host_and_a_reference_bound_to_another_host() {
    let secrets = with_secrets(json!({"orphan": {"host": "gone", "provider": "env", "name": "X"}}));
    let agent = Agent {
        host: "local",
        env: json!({"A": {"secret": "nope"}, "B": {"secret": "db-password"}}),
        servers: vec![json!({"T": {"secret": "db-password"}})],
    };
    assert_eq!(
        issues(&secrets, vec![agent], vec![("db", json!({"P": {"secret": "missing"}}))]),
        [
            "secrets.orphan.host: secret 'orphan' is bound to host 'gone', which is not configured",
            "agents[0].env.A: no secret 'nope' is defined in secrets",
            "agents[0].env.B: secret 'db-password' is bound to host 'build-box', but this agent runs on 'local'. A \
             secret is only ever read on its own host",
            "agents[0].mcpServers[0].env.T: secret 'db-password' is bound to host 'build-box', but this agent runs on \
             'local'. A secret is only ever read on its own host",
            "capabilities.mcpServers.db.env.P: no secret 'missing' is defined in secrets",
        ]
    );
}

#[test]
fn names_an_undefined_secret_whose_id_is_a_member_every_javascript_object_has() {
    for id in ["constructor", "toString", "hasOwnProperty"] {
        let agent = Agent {
            host: "local",
            env: json!({"A": {"secret": id}}),
            servers: vec![],
        };
        assert_eq!(
            issues(
                &with_secrets(json!({})),
                vec![agent],
                vec![("db", json!({"P": {"secret": id}}))]
            ),
            [
                format!("agents[0].env.A: no secret '{id}' is defined in secrets"),
                format!("capabilities.mcpServers.db.env.P: no secret '{id}' is defined in secrets"),
            ]
        );
    }
}

#[test]
fn accepts_such_an_id_once_it_is_configured() {
    for id in ["constructor", "toString", "hasOwnProperty"] {
        let secrets = with_secrets(json!({id: {"host": "local", "provider": "env", "name": "X"}}));
        let agent = Agent {
            host: "local",
            env: json!({"A": {"secret": id}}),
            servers: vec![],
        };
        assert_eq!(
            issues(&secrets, vec![agent], vec![("db", json!({"P": {"secret": id}}))]),
            Vec::<String>::new()
        );
    }
}

#[test]
fn accepts_a_reference_on_the_agents_own_host_including_in_a_catalog_server() {
    let agent = Agent {
        host: "build-box",
        env: json!({"T": {"secret": "db-password"}}),
        servers: vec![],
    };
    let catalog = vec![("gh", json!({"T": {"secret": "github-token"}}))];
    assert_eq!(
        issues(&with_secrets(json!({})), vec![agent], catalog),
        Vec::<String>::new()
    );
}

#[test]
fn checks_what_a_pinned_secret_may_be() {
    let api = "https://api.example";
    let secrets = with_secrets(json!({
        "remote": {"host": "build-box", "provider": "env", "name": "A", "destination": api},
        "loose": {"host": "local", "provider": "env", "name": "B", "purpose": "review-judge"},
        "feed": {"host": "local", "provider": "env", "name": "C", "purpose": "feedback-source",
                 "destination": "https://api.example/"},
        "issues": {"host": "local", "provider": "env", "name": "D", "purpose": "tracker-source",
                   "destination": "https://api.example/"},
        "stored": {"host": "local", "provider": "file", "path": "/k", "destination": api},
        "twice": {"host": "local", "provider": "env", "name": "github_token", "destination": api},
    }));
    let agent = Agent {
        host: "local",
        env: json!({"T": {"secret": "twice"}}),
        servers: vec![],
    };
    let shared = "is read from the same source as a secret pinned to another destination. A pinned value has one id and \
                  one destination";
    assert_eq!(
        issues(&secrets, vec![agent], vec![]),
        [
            "secrets.remote.host: secret 'remote' is pinned to a destination, so it must be bound to a local host: \
             Orrery's own connection reads it on the daemon's machine"
                .to_owned(),
            "secrets.loose.purpose: secret 'loose' names a purpose but no destination: only a value pinned to a \
             destination has one"
                .to_owned(),
            "secrets.feed.destination: secret 'feed' is a feedback trigger token, so its destination must be an API \
             endpoint written in canonical form, such as 'https://api.github.com' (https, no trailing slash, query or \
             credentials)"
                .to_owned(),
            "secrets.issues.destination: secret 'issues' is a tracker token, so its destination must be an API \
             endpoint written in canonical form, such as 'https://api.github.com' (https, no trailing slash, query or \
             credentials)"
                .to_owned(),
            "secrets.stored.provider: secret 'stored' is pinned to a destination, which needs provider 'env': a file \
             path cannot yet be bound to the file a read opens"
                .to_owned(),
            format!("secrets.github-token: secret 'github-token' {shared}"),
            format!("secrets.twice: secret 'twice' {shared}"),
            "agents[0].env.T: secret 'twice' is pinned to destination 'https://api.example', which only Orrery's own \
             connection to it may use. An agent or MCP server cannot refer to it"
                .to_owned(),
        ]
    );
    assert_eq!(pinned_env_names(Some(&secrets)), ["A", "C", "D", "github_token"]);
    assert_eq!(pinned_env_names(None), Vec::<String>::new());
}

#[test]
fn a_pinned_file_is_the_same_source_however_its_path_is_spelled() {
    let secrets: SecretsConfig = read(json!({
        "pinned": {"host": "build-box", "provider": "file", "path": "C:\\Keys\\api", "destination": "https://a.example"},
        "same": {"host": "build-box", "provider": "file", "path": "c:/keys/./old/..//API"},
        "elsewhere": {"host": "local", "provider": "file", "path": "C:\\Keys\\api"},
    }));
    let hosts = hosts();
    let shares = |id: &str, realm: SecretRealm<'_>| shares_pinned_source(Some(&secrets), id, realm);
    assert!(shares("pinned", SecretRealm::Hosts(&hosts)));
    assert!(shares("same", SecretRealm::Hosts(&hosts)));
    assert!(!shares("elsewhere", SecretRealm::Hosts(&hosts)));
    // Without the hosts, more sources count as the same, never fewer.
    assert!(shares("elsewhere", SecretRealm::One));
    assert!(!shares("toString", SecretRealm::One));
    assert!(!shares_pinned_source(None, "pinned", SecretRealm::One));
}

#[test]
fn splits_an_env_map_into_references_and_literals() {
    let env: Env = read(json!({"A": "1", "B": {"secret": "b"}}));
    let secret = SecretRef { secret: "b".into() };
    assert_eq!(secret_refs(&env).collect::<Vec<_>>(), [("B", &secret)]);
    assert_eq!(
        literal_env(&env).into_iter().collect::<Vec<_>>(),
        [("A".to_owned(), "1".to_owned())]
    );
}

#[test]
fn replaces_every_occurrence_in_strings_and_keys_longest_value_first() {
    let secrets = ["abc".to_owned(), "abc123".to_owned(), String::new()];
    let given = json!({"message": "token abc123 and abc", "nested": [{"abc123": "x"}], "n": 5, "none": null});
    assert_eq!(
        redact_secret_values(&given, &secrets),
        json!({"message": "token [REDACTED] and [REDACTED]", "nested": [{"[REDACTED]": "x"}], "n": 5, "none": null})
    );
    assert_eq!(redact_secret_text("same", &[]), "same");
}

#[test]
fn replaces_the_encodings_a_transport_may_carry_a_value_in() {
    let secrets = ["s?>~é".to_owned()];
    // base64, unpadded base64 and base64url of the value's UTF-8.
    assert_eq!(
        redact_secret_text("a cz8+fsOp b cz8-fsOp c", &secrets),
        "a [REDACTED] b [REDACTED] c"
    );
    assert_eq!(
        redact_secret_text("x YWI= y YWI z", &["ab".to_owned()]),
        "x [REDACTED] y [REDACTED] z"
    );
}

#[test]
fn names_an_endpoint_in_one_form_and_refuses_what_is_not_one() {
    let named = |value: &str| canonical_api_destination(value);
    assert_eq!(
        named("https://API.github.com/").as_deref(),
        Some("https://api.github.com")
    );
    assert_eq!(
        named("https://ghe.example:443/api/v3//").as_deref(),
        Some("https://ghe.example/api/v3")
    );
    assert_eq!(named("http://127.0.0.1:8080").as_deref(), Some("http://127.0.0.1:8080"));
    // Dot segments are resolved, so a pin spelled with them is not canonical and is refused as a pin.
    assert_eq!(
        named("https://x.example/a/../b").as_deref(),
        Some("https://x.example/b")
    );
    for value in [
        "http://api.github.com",
        "https://u:p@x.example",
        "https://x.example?a=1",
        "not a url",
    ] {
        assert_eq!(named(value), None, "{value}");
    }
}

#[test]
fn strips_a_long_run_of_trailing_slashes_in_linear_time() {
    let started = Instant::now();
    let slashes = "/".repeat(200_000);
    assert_eq!(
        canonical_api_destination(&format!("https://api.github.com{slashes}x")),
        None
    );
    assert_eq!(
        canonical_api_destination(&format!("https://api.github.com{slashes}")).as_deref(),
        Some("https://api.github.com")
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}
