//! The model against the answers recorded from the TypeScript (rust/vectors/delegation/remotes-model.rec.mjs).

use orrery_base::JsonObject;
use orrery_delegation::remotes_model::CredentialCheck;
use orrery_js::json::stringify;
use orrery_protocol::RemotesBindingParams;
use orrery_sys::crypto;
use orrery_vectors::{Answer, load, recorded_here};
use serde::Deserialize;

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    remotes: Vec<RemoteDaemonSpec>,
    #[serde(default)]
    agents: Vec<Json>,
    #[serde(default)]
    pools: Vec<Json>,
    /// What is beside the configuration, by path. `null` is a directory.
    #[serde(default)]
    files: JsonObject,
    #[serde(default)]
    flags: Vec<String>,
    #[serde(default)]
    params: Json,
    admitted: Option<bool>,
    enrolled_by: Option<String>,
    /// When `change` is written.
    at: Option<String>,
    #[serde(default)]
    change: JsonObject,
}

fn write(work: &TempWorkspace, files: &JsonObject) {
    for (name, content) in files {
        if content.is_null() {
            std::fs::create_dir_all(work.join(name)).unwrap();
            continue;
        }
        let text = content.get("text").unwrap_or(content);
        let mode = content
            .get("mode")
            .map_or(0o600, |mode| from_value(mode.clone()).unwrap());
        write_private(work, name, text.as_str().unwrap(), mode);
    }
}

/// A refusal, with the directory left out.
fn refused(error: &OrreryError, work: &TempWorkspace) -> Json {
    json!({
        "code": error.is_orrery().then(|| error.code().as_str()),
        "message": error.message().replace(&work.path().display().to_string(), "{dir}"),
        "details": error.details(),
    })
}

/// A binding is kept as the text it is the hash of, because it holds the directory's path.
#[track_caller]
fn assert_reviewed(name: &str, actual: Json, mut expected: Json, work: &TempWorkspace) {
    if let Some(hashed) = expected.get("binding").and_then(Json::as_str) {
        // The hashed text is JSON, where a Windows path has `\\` in it.
        let dir = stringify(&work.path().display().to_string());
        let hashed = hashed.replace("{dir}", &dir[1..dir.len() - 1]);
        expected["binding"] = json!(format!("sha256:{}", crypto::sha256_hex(hashed)));
    }
    assert_eq!(actual, expected, "{name}");
}

#[test]
fn lists_and_binds_a_remote_as_the_typescript_does() {
    if !recorded_here("delegation/remotes-model") {
        return;
    }
    let recorded = load("delegation/remotes-model.reviewed");
    for case in recorded.cases() {
        let input = case.input::<Input>();
        let expected = case.answer.output::<Json>();
        let flags: Vec<&str> = input.flags.iter().map(String::as_str).collect();
        let _on = only_features(&flags);
        let work = TempWorkspace::new();
        write(&work, &input.files);
        let config = config(input.remotes, &input.agents, json!(input.pools));
        let (source, _) = source(work.path(), &config, None);
        let model = RemotesModel::new(source);
        assert_eq!(to_value(&model.list()), expected["list"], "{}", case.name);
        for (at, remote) in config.borrow().remotes.iter().enumerate() {
            let params = RemotesBindingParams { id: remote.id.clone() };
            let answered = |result: Result<Json>| result.unwrap_or_else(|error| refused(&error, &work));
            let binding = answered(model.binding(&params).map(|read| to_value(&read)));
            assert_reviewed(&case.name, binding, expected["bindings"][at].clone(), &work);
            let binding = answered(model.tailnet_binding(&params).map(|read| to_value(&read)));
            assert_reviewed(&case.name, binding, expected["tailnetBindings"][at].clone(), &work);
        }
    }
}

// No credential is issued by an enrollment on Windows: durable_enrollment().
#[cfg(unix)]
#[test]
fn refuses_an_enrollment_as_the_typescript_does() {
    load("delegation/remotes-model.refused").check(|case| {
        local(async {
            let input = case.input::<Input>();
            let flags: Vec<&str> = input.flags.iter().map(String::as_str).collect();
            let _on = only_features(&flags);
            let work = Rc::new(TempWorkspace::new());
            write(&work, &input.files);
            let config = config(input.remotes, &input.agents, json!(input.pools));
            let (mut source, _) = source(work.path(), &config, None);
            let admitted = input.admitted.unwrap_or(true);
            source.admitted = Rc::new(move || admitted);
            let (beside, at, change) = (work.clone(), input.at, input.change);
            source.on_credential_check = Some(Rc::new(move |stage| {
                let stage = match stage {
                    CredentialCheck::Verified => "verified",
                    CredentialCheck::Locked => "locked",
                };
                if at.as_deref() == Some(stage) {
                    write(&beside, &change);
                }
            }));
            let model = RemotesModel::new(source);
            // Not through the schema, which refuses some of these first.
            let mut params: RemotesEnrollParams = from_value(input.params).unwrap();
            if params.expect.as_deref() == Some("as reviewed") {
                let id = params.id.clone();
                params.expect = Some(model.tailnet_binding(&RemotesBindingParams { id }).unwrap().binding);
            }
            let error = model.enroll(params, input.enrolled_by).await.unwrap_err();
            Answer::json(&refused(&error, &work))
        })
    });
}
