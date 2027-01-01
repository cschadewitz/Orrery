//! Secret references, against the TypeScript's answers (rust/vectors/model/secrets.rec.mjs).

use orrery_js::json::{self, Value};
use orrery_model::config::parse_orrery_config;
use orrery_model::redact;
use orrery_model::secrets::{
    SecretIssue, SecretRealm, SecretReferences, SecretReferencesAgent, canonical_api_destination, literal_env,
    pinned_env_names, redact_secret_text, redact_secret_values, secret_purpose, secret_refs, secret_source,
    secret_source_key, shares_pinned_source, validate_secret_references,
};
use orrery_model::{ENV_SCHEMA, Env, HostSpec, SECRETS_CONFIG_SCHEMA, SecretsConfig};
use orrery_schema::ZodError;
use orrery_vectors::{Answer, Case, load};
use serde::de::DeserializeOwned;
use serde_json::json;

fn input(case: &Case) -> Value {
    json::parse(&case.input).unwrap()
}

fn read<T: DeserializeOwned>(value: &Value) -> T {
    json::from_value(value.clone()).unwrap()
}

fn answer(value: &Value) -> Answer {
    Answer::Output(json::stringify(value))
}

fn issues(error: &ZodError) -> Value {
    let issues = error.issues.iter();
    json!({ "issues": issues.map(|issue| json!([issue.path, issue.message])).collect::<Vec<_>>() })
}

#[test]
fn definitions() {
    load("model/secrets.definitions").check_values(|case| {
        let mut said = json!({ "sources": [] });
        match SECRETS_CONFIG_SCHEMA.read::<SecretsConfig>(&input(case)) {
            Ok(secrets) => {
                said["read"] = json::to_value(&secrets);
                let sources = secrets.iter();
                said["sources"] = sources
                    .map(|(id, def)| json!([id, secret_source(def), secret_purpose(def)]))
                    .collect();
            }
            Err(error) => said["issues"] = issues(&error)["issues"].take(),
        }
        answer(&said)
    });
}

#[test]
fn environments() {
    load("model/secrets.env").check_values(|case| {
        answer(&match ENV_SCHEMA.read::<Env>(&input(case)) {
            Ok(env) => json!({
                "read": env,
                "refs": secret_refs(&env).collect::<Vec<_>>(),
                "literal": literal_env(&env).into_iter().collect::<Vec<_>>(),
            }),
            Err(error) => issues(&error),
        })
    });
}

/// Hosts all in ASCII with a label that starts as punycode does and is not. Node 24 takes them as they are
/// written; Node 22 refused them, and so does the `url` crate, which every URL of the port is read with. No such
/// name can be registered, so what differs is that a configuration naming one is refused when it is read.
const BROKEN_PUNYCODE: [&str; 2] = ["https://xn--a.example", "https://xn--"];

#[test]
fn canonical_destinations() {
    let mut broken = 0;
    load("model/secrets.destination").check(|case| {
        let value: String = read(&input(case));
        let named = canonical_api_destination(&value);
        if BROKEN_PUNYCODE.contains(&value.as_str()) {
            broken += 1;
            assert_eq!(named, None);
            return case.answer.clone();
        }
        answer(&json!(named))
    });
    assert_eq!(broken, BROKEN_PUNYCODE.len());
}

#[test]
fn what_counts_as_the_same_source() {
    load("model/secrets.sources").check(|case| {
        let input = input(case);
        let secrets: SecretsConfig = read(&input["secrets"]);
        let configured: Vec<HostSpec> = read(&input["hosts"]);
        let realm = SecretRealm::Hosts(&configured);
        let shares = |id: &str, realm| shares_pinned_source(Some(&secrets), id, realm);
        let each = secrets.iter().map(|(id, def)| {
            json!([
                id,
                secret_purpose(def),
                secret_source_key(def, SecretRealm::One),
                secret_source_key(def, realm),
                shares(id, SecretRealm::One),
                shares(id, realm),
            ])
        });
        let hosts = ["local", "here", "box", "gone", "constructor", ""];
        let nobody = ["nobody", "constructor", "toString"];
        answer(&json!({
            "realms": hosts.iter().map(|id| realm.of(id)).collect::<Vec<_>>(),
            "pinned": pinned_env_names(Some(&secrets)),
            "secrets": each.collect::<Vec<_>>(),
            "nobody": nobody.iter().map(|id| shares(id, SecretRealm::One)).collect::<Vec<_>>(),
        }))
    });
}

#[test]
fn the_static_checks_of_references() {
    load("model/secrets.references").check(|case| {
        let input = input(case);
        let secrets: Option<SecretsConfig> = input.get("secrets").map(read);
        let hosts: Vec<HostSpec> = read(&input["hosts"]);
        let agents = input["agents"].as_array().unwrap().iter();
        let agents: Vec<(String, Env, Vec<Env>)> = agents
            .map(|agent| {
                let servers = agent["mcpServers"].as_array().unwrap().iter();
                let servers = servers.map(|server| read(&server["env"])).collect();
                (read(&agent["hostId"]), read(&agent["env"]), servers)
            })
            .collect();
        let servers: Vec<Vec<&Env>> = agents.iter().map(|(_, _, servers)| servers.iter().collect()).collect();
        let agents = agents.iter().zip(&servers);
        let agents: Vec<SecretReferencesAgent<'_>> = agents
            .map(|((host_id, env, _), mcp_servers)| SecretReferencesAgent {
                host_id,
                env,
                mcp_servers,
            })
            .collect();
        let catalog = input.get("catalog").and_then(Value::as_object).into_iter().flatten();
        let catalog: Vec<(&str, Env)> = catalog.map(|(id, env)| (id.as_str(), read(env))).collect();
        let catalog: Vec<(&str, &Env)> = catalog.iter().map(|(id, env)| (*id, env)).collect();
        let issues = validate_secret_references(&SecretReferences {
            secrets: secrets.as_ref(),
            hosts: &hosts,
            agents: &agents,
            capability_servers: &catalog,
        });
        let issues = issues.iter();
        answer(
            &issues
                .map(|SecretIssue { path, message }| format!("{path}: {message}"))
                .collect(),
        )
    });
}

#[test]
fn a_configuration_with_secrets() {
    load("model/secrets.config").check_values(|case| {
        answer(&match parse_orrery_config(&input(case)) {
            Ok(config) => json!({
                "secrets": config.secrets,
                "env": config.agents.iter().map(|agent| &agent.env).collect::<Vec<_>>(),
            }),
            Err(error) => issues(error.downcast_ref::<ZodError>().unwrap()),
        })
    });
}

#[test]
fn redaction() {
    load("model/secrets.redact").check(|case| {
        let input = input(case);
        let secrets: Vec<String> = read(&input["secrets"]);
        let redacted = redact_secret_values(&input["value"], &secrets);
        if let (Some(text), Some(said)) = (input["value"].as_str(), redacted.as_str()) {
            assert_eq!(redact_secret_text(text, &secrets), said);
            assert_eq!(redact::redact_secret_text(text, &secrets), said);
        }
        // The same function is ported twice.
        assert_eq!(redact::redact_secret_values(&input["value"], &secrets), redacted);
        answer(&redacted)
    });
}
