//! From packages/daemon/test/ui-feedback-1972.test.ts.
//!
//! A person's comments on their own views over the daemon (#1972, protocol 2.143): the three
//! `ui.feedback.*` methods through the real transports and guard, behind the incubating flag
//! `agent-ui`, with what a revision says it addresses. Synthetic credentials only.

use std::rc::Rc;

use orrery_auth::credentials::CredentialStore;
use orrery_auth::operations::AuditKind;
use orrery_auth::principal::Permission;
use orrery_base::{Json, Result, json};
use orrery_js::json::{parse_slice, stringify, to_value};
use orrery_model::UI_VIEW_LIMITS;
use orrery_protocol::generated::agent_ui::*;
use orrery_protocol::{DISCOVERY_ADDED_AFTER_2_36, PROTOCOL_VERSION, UiFeedbackResult, UiViewFeedbackItem};
use orrery_store::UI_VIEW_JOURNAL_DIR;
use orrery_testkit::{TempWorkspace, assert_includes, until};
use orrery_ui::caller::{UiAuthority, UiCaller};
use orrery_ui::feedback::ui_spec_node_ids;
use orrery_ui::view_service::{UiViewSaveOptions, UiViewService};
use pretty_assertions::assert_eq;

use crate::client::post;
use crate::support::*;
use crate::ui_views_1967::{assert_changed_fields, assert_operation, journal_file};

const NEVER_FEEDBACK: &str = "vev_01HZZZZZZZZZZZZZZZZZZZZZZZ";

fn feedback_methods() -> Vec<&'static str> {
    [UI_FEEDBACK_READ_METHODS, UI_FEEDBACK_WRITE_METHODS].concat()
}

impl Daemon {
    /// `ui.feedback.add`: the comment and the view.
    async fn add(&self, token: &str, params: Json) -> Json {
        read(
            &UI_FEEDBACK_RESULT_SCHEMA,
            &self.good(token, "ui.feedback.add", params).await,
        )
    }

    async fn resolve(&self, token: &str, view_id: &str, feedback_id: &str) -> Json {
        let params = json!({ "viewId": view_id, "feedbackId": feedback_id });
        read(
            &UI_FEEDBACK_RESULT_SCHEMA,
            &self.good(token, "ui.feedback.resolve", params).await,
        )
    }

    async fn comments(&self, token: &str, view_id: &str, open: Option<bool>) -> Json {
        let mut params = json!({ "viewId": view_id });
        if let Some(open) = open {
            params["open"] = json!(open);
        }
        read(
            &UI_FEEDBACK_LIST_RESULT_SCHEMA,
            &self.good(token, "ui.feedback.list", params).await,
        )
    }
}

fn id_of(added: &Json) -> String {
    added["feedback"]["id"].as_str().unwrap().to_owned()
}

/// `expect.objectContaining` each, of a list of comments.
#[track_caller]
fn assert_comments(listed: &Json, expected: Json) {
    assert_includes(&listed["feedback"], expected);
}

// describe("the feedback methods")

#[test]
fn are_declared_at_2_143_one_read_under_ui_read_two_audited_writes_under_ui_manage() {
    assert_eq!(PROTOCOL_VERSION.major, 2);
    const { assert!(PROTOCOL_VERSION.minor >= 143) };
    assert_operation("ui.feedback.list", Permission::UiRead, None);
    for method in UI_FEEDBACK_WRITE_METHODS {
        assert_operation(method, Permission::UiManage, Some(AuditKind::Mutation));
    }
    // A proposer's grants reach the read and neither write.
    assert!(granted("ui.read").contains(&"ui.feedback.list"));
    for method in UI_FEEDBACK_WRITE_METHODS {
        assert!(granted("ui.manage").contains(method));
        for grant in UI_PROPOSER_GRANTS {
            assert!(!granted(grant).contains(method));
        }
    }
    for method in feedback_methods() {
        assert!(DISCOVERY_ADDED_AFTER_2_36.contains(&method), "{method}");
    }
    let quotas = UI_VIEW_QUOTAS;
    assert_eq!(
        (quotas.feedback_chars, quotas.feedback, quotas.addresses),
        (
            UI_VIEW_LIMITS.feedback_chars,
            UI_VIEW_LIMITS.feedback,
            UI_VIEW_LIMITS.addresses
        )
    );
}

#[test]
fn are_not_listed_or_answered_with_the_flag_off_and_make_no_ui_views_directory() {
    without_the_flag(async {
        let store = TempWorkspace::new();
        let options = SetupOptions {
            store_dir: store.path().to_str(),
            ..SetupOptions::default()
        };
        let (daemon, tokens) = setup(options).await;
        let methods = daemon.methods_of(&tokens.owner).await;
        for method in feedback_methods() {
            assert!(!methods.iter().any(|listed| listed == method), "{method}");
            // A credential that holds the grants by name meets a method that does not exist.
            let params = json!({ "viewId": NEVER_VIEW, "revision": 1, "text": "x" });
            let answer = daemon.call(&tokens.other, method, params).await;
            assert_eq!(code(&answer), "PROTOCOL_METHOD", "{method}");
        }
        assert!(!store.join(UI_VIEW_JOURNAL_DIR).exists());
        daemon.close().await;
    });
}

#[test]
fn are_listed_with_the_flag_on_and_absent_where_nobody_is_a_principal() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let methods = daemon.methods_of(&tokens.owner).await;
        for method in feedback_methods() {
            assert!(methods.iter().any(|listed| listed == method), "{method}");
        }
        daemon.close().await;
        let open = unauthenticated().await;
        let methods = methods_of(&open, None).await;
        for method in feedback_methods() {
            assert!(!methods.iter().any(|listed| listed == method), "{method}");
        }
        open.close().await.unwrap();
    });
}

// describe("a comment")

#[test]
fn on_revision_2s_table_is_open_survives_a_restart_shows_on_revision_3_and_is_addressed_when_3_names_it() {
    with_the_flag(async {
        let store = TempWorkspace::new();
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let options = || SetupOptions {
            store_dir: store.path().to_str(),
            credentials: Some(credentials.clone()),
            ..SetupOptions::default()
        };
        let (first, tokens) = setup(options()).await;
        let owner = tokens.owner.as_str();
        let view_id = first.saved(owner, example()).await;
        let revise = |expected: i64, title: &str| json!({ "viewId": view_id, "expectedRevision": expected, "spec": titled(title) });
        first.save(owner, revise(1, "Second")).await;

        let text = "Too wide.\nDrop the workflow column.";
        let params = json!({ "viewId": view_id, "revision": 2, "nodeId": "active-table", "text": text });
        let added = first.add(owner, params).await;
        let comment = &added["feedback"];
        let feedback_id = id_of(&added);
        assert!(
            orrery_js::regexp!(r"^vev_[0-9A-HJKMNP-TV-Z]{26}$").test(&feedback_id),
            "{feedback_id}"
        );
        assert!(comment["at"].is_string());
        assert_eq!(
            *comment,
            json!({
                "id": feedback_id,
                "revision": 2,
                "nodeId": "active-table",
                "text": text,
                // Recorded from the credential the call came through: the person, never an agent.
                "author": { "kind": "person", "principal": "casey", "credentialId": credential_of(owner) },
                "at": comment["at"],
            })
        );
        assert_includes(
            &added["view"],
            json!({ "id": view_id, "openFeedback": 1, "latestRevision": 2, "currentRevision": 1 }),
        );
        // A comment does not keep a draft or move what the person sees.
        assert_eq!(added["view"]["status"], "draft");
        assert_eq!(
            first.comments(owner, &view_id, Some(true)).await["feedback"],
            json!([comment])
        );
        assert_includes(
            &first.list(owner, json!({})).await[0],
            json!({ "id": view_id, "openFeedback": 1 }),
        );
        first.close().await;

        // After a restart it is still there, still open.
        let (second, tokens) = setup(options()).await;
        let proposer = tokens.proposer.as_str();
        assert_eq!(
            second.comments(owner, &view_id, None).await["feedback"],
            json!([comment])
        );
        assert_includes(&second.list(owner, json!({})).await[0], json!({ "openFeedback": 1 }));

        // Revision 3 keeps the node id and does not name the comment: the anchor still holds.
        second.save(owner, revise(2, "Third")).await;
        let on_three = second.comments(owner, &view_id, Some(true)).await;
        assert_includes(&on_three["view"], json!({ "latestRevision": 3, "openFeedback": 1 }));
        assert_eq!(on_three["feedback"], json!([comment]));
        let third_spec = &second.get(owner, &view_id, Some(3)).await["revision"]["spec"];
        assert!(ui_spec_node_ids(&stringify(third_spec)).contains(on_three["feedback"][0]["nodeId"].as_str().unwrap()));

        // Revision 4, saved by the person's agent on a proposer credential, names it: addressed, and
        // still open. The agent read the comment first: `ui.read` is enough for that.
        assert_eq!(
            second.comments(proposer, &view_id, Some(true)).await["feedback"],
            json!([comment])
        );
        let params = with(
            &revise(3, "Fourth"),
            json!({ "note": "Drops the workflow column.", "addresses": [feedback_id] }),
        );
        let fourth = second.save(proposer, params).await;
        assert_includes(
            &fourth["view"],
            json!({ "latestRevision": 4, "currentRevision": 1, "openFeedback": 1 }),
        );
        let marked = with(comment, json!({ "addressedIn": 4 }));
        let addressed = second.comments(owner, &view_id, Some(true)).await;
        assert_eq!(addressed["feedback"], json!([marked]));
        let history = second.get(owner, &view_id, None).await["history"].take();
        let addresses: Vec<Option<&Json>> = history
            .as_array()
            .unwrap()
            .iter()
            .map(|revision| revision.get("addresses"))
            .collect();
        assert_eq!(addresses, [None, None, None, Some(&json!([feedback_id]))]);
        assert_eq!(
            history[3]["author"],
            json!({
                "kind": "agent",
                "principal": "casey",
                "credentialId": credential_of(proposer),
                "via": { "route": "credential" },
            })
        );
        // Naming a comment is all the agent can do about it: it cannot resolve what it says it fixed.
        let params = json!({ "viewId": view_id, "feedbackId": feedback_id });
        assert_eq!(
            code(&second.call(proposer, "ui.feedback.resolve", params).await),
            "AUTH_FORBIDDEN"
        );
        assert_eq!(
            second.comments(owner, &view_id, Some(true)).await["feedback"],
            json!([marked])
        );

        // The person resolves it: no longer open, and the count drops.
        let resolved = second.resolve(owner, &view_id, &feedback_id).await;
        let done = &resolved["feedback"];
        assert!(done["resolvedAt"].is_string());
        assert_eq!(*done, with(&marked, json!({ "resolvedAt": done["resolvedAt"] })));
        assert_eq!(resolved["view"]["openFeedback"], json!(0));
        for (open, left) in [
            (Some(true), json!([])),
            (Some(false), json!([done])),
            (None, json!([done])),
        ] {
            assert_eq!(
                second.comments(owner, &view_id, open).await["feedback"],
                left,
                "{open:?}"
            );
        }
        second.close().await;

        let (third, _) = setup(options()).await;
        assert_eq!(third.comments(owner, &view_id, None).await["feedback"], json!([done]));
        assert_includes(&third.list(owner, json!({})).await[0], json!({ "openFeedback": 0 }));
        third.close().await;
    });
}

#[test]
fn is_anchored_to_the_view_or_to_a_node_of_the_revision_it_names_and_to_nothing_else() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let owner = tokens.owner.as_str();
        let view_id = daemon.saved(owner, example()).await;
        let params = json!({ "viewId": view_id, "expectedRevision": 1, "spec": note() });
        daemon.save(owner, params).await;
        let on = |more: Json| with(&json!({ "viewId": view_id }), more);

        // No node: the whole view.
        let whole = daemon
            .add(
                owner,
                on(json!({ "revision": 1, "text": "Nothing here says who is on call." })),
            )
            .await;
        assert_eq!(whole["feedback"].get("nodeId"), None);
        // Every node of a revision is a target, the root included.
        let root = daemon
            .add(
                owner,
                on(json!({ "revision": 2, "nodeId": "root", "text": "Say more." })),
            )
            .await;
        assert_includes(&root["feedback"], json!({ "revision": 2, "nodeId": "root" }));
        let nested = daemon
            .add(
                owner,
                on(json!({ "revision": 1, "nodeId": "workflow-bars", "text": "Sort these." })),
            )
            .await;
        assert_includes(&nested["feedback"], json!({ "revision": 1, "nodeId": "workflow-bars" }));

        // A node the named revision does not hold, though another revision does.
        let params = on(json!({ "revision": 2, "nodeId": "active-table", "text": "x" }));
        let error = refused(&daemon.call(owner, "ui.feedback.add", params).await, "node-missing");
        assert_eq!(
            error["details"],
            json!({ "reason": "node-missing", "viewId": view_id, "revision": 2, "nodeId": "active-table" })
        );
        // A binding id, a field name and a kind are not node ids.
        for node_id in ["active", "durationMs", "table", "Root"] {
            let params = on(json!({ "revision": 1, "nodeId": node_id, "text": "x" }));
            refused(&daemon.call(owner, "ui.feedback.add", params).await, "node-missing");
        }
        // A revision the view does not hold.
        let params = on(json!({ "revision": 3, "text": "x" }));
        let error = refused(&daemon.call(owner, "ui.feedback.add", params).await, "revision-missing");
        assert_eq!(
            error["details"],
            json!({ "reason": "revision-missing", "viewId": view_id, "revision": 3 })
        );

        // Nothing refused was written.
        let all = daemon.comments(owner, &view_id, None).await;
        assert_eq!(ids(&all["feedback"]), [id_of(&whole), id_of(&root), id_of(&nested)]);
        assert_includes(&all["view"], json!({ "openFeedback": 3, "seq": 4 }));
        assert_eq!(
            daemon.get(owner, &view_id, None).await["view"]["openFeedback"],
            json!(3)
        );
        daemon.close().await;
    });
}

#[test]
fn is_plain_visible_text_of_at_most_a_thousand_characters_checked_before_anything_is_written() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let owner = tokens.owner.as_str();
        let view_id = daemon.saved(owner, example()).await;
        let most = usize::try_from(UI_VIEW_LIMITS.feedback_chars).unwrap();
        for text in [
            json!(""),
            json!("x".repeat(most + 1)),
            json!(" padded"),
            json!("tab\there"),
            json!("hidden\u{200b}text"),
            json!("\u{202e}gnp.exe"),
            json!("tagged\u{e0049}\u{e0067}"),
            json!("e\u{301}"),
            json!(["line"; 9].join("\n")),
            json!(7),
            json!(null),
            json!(["a"]),
        ] {
            let params = json!({ "viewId": view_id, "revision": 1, "text": text });
            let answer = daemon.call(owner, "ui.feedback.add", params).await;
            assert_eq!(code(&answer), "PROTOCOL_MESSAGE", "{text}");
        }
        // Nobody says who wrote a comment, where it stands, or that a tool did.
        for extra in [
            json!({ "author": { "kind": "agent", "principal": "casey" } }),
            json!({ "surface": "tool" }),
            json!({ "owner": "robin" }),
            json!({ "principal": "robin" }),
            json!({ "resolvedAt": "2026-12-10T00:00:00.000Z" }),
            json!({ "addressedIn": 1 }),
        ] {
            let params = json!({ "viewId": view_id, "revision": 1, "text": "Fine." });
            let answer = daemon
                .call(owner, "ui.feedback.add", with(&params, extra.clone()))
                .await;
            assert_eq!(code(&answer), "PROTOCOL_MESSAGE", "{extra}");
        }
        assert_eq!(daemon.comments(owner, &view_id, None).await["feedback"], json!([]));
        let params = json!({ "viewId": view_id, "revision": 1, "text": "\u{e9}".repeat(most) });
        let longest = daemon.add(owner, params).await;
        assert_eq!(longest["feedback"]["text"].as_str().unwrap().chars().count(), most);
        daemon.close().await;
    });
}

#[test]
fn is_resolved_once_by_its_id_and_a_resolved_or_unknown_one_cannot_be_addressed() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let owner = tokens.owner.as_str();
        let view_id = daemon.saved(owner, example()).await;
        let one = daemon
            .add(owner, json!({ "viewId": view_id, "revision": 1, "text": "One." }))
            .await;
        let two = daemon
            .add(
                owner,
                json!({ "viewId": view_id, "revision": 1, "nodeId": "top", "text": "Two." }),
            )
            .await;
        let (one, two) = (id_of(&one), id_of(&two));

        let resolve = |id: &str| json!({ "viewId": view_id, "feedbackId": id });
        let answer = daemon.call(owner, "ui.feedback.resolve", resolve(NEVER_FEEDBACK)).await;
        assert_eq!(
            refused(&answer, "feedback-missing")["details"],
            json!({ "reason": "feedback-missing", "viewId": view_id, "feedbackId": NEVER_FEEDBACK })
        );
        daemon.resolve(owner, &view_id, &one).await;
        refused(
            &daemon.call(owner, "ui.feedback.resolve", resolve(&one)).await,
            "unchanged",
        );

        // A revision that names a resolved comment, or one the view never held, is refused whole.
        let revise = |expected: i64, title: &str| json!({ "viewId": view_id, "expectedRevision": expected, "spec": titled(title) });
        for addresses in [vec![one.as_str()], vec![&two, &one], vec![NEVER_FEEDBACK]] {
            let params = with(&revise(1, "Second"), json!({ "addresses": addresses }));
            let error = refused(&daemon.call(owner, "ui.views.save", params).await, "feedback-missing");
            assert_includes(
                &error["details"],
                json!({ "viewId": view_id, "feedbackId": addresses.last() }),
            );
        }
        assert_eq!(
            daemon.get(owner, &view_id, None).await["view"]["latestRevision"],
            json!(1)
        );
        assert_comments(
            &daemon.comments(owner, &view_id, Some(true)).await,
            json!([{ "id": two, "nodeId": "top" }]),
        );

        // Each later revision that names an open comment moves its mark; it stays open throughout.
        let naming = json!({ "addresses": [two] });
        daemon.save(owner, with(&revise(1, "Second"), naming.clone())).await;
        daemon.save(owner, revise(2, "Third")).await;
        daemon.save(owner, with(&revise(3, "Fourth"), naming)).await;
        let open = daemon.comments(owner, &view_id, Some(true)).await;
        assert_comments(&open, json!([{ "id": two, "addressedIn": 4 }]));
        assert_eq!(open["feedback"][0].get("resolvedAt"), None);
        assert_eq!(open["view"]["openFeedback"], json!(1));
        daemon.close().await;
    });
}

#[test]
fn goes_with_its_view_a_delete_empties_the_journal_of_its_text() {
    with_the_flag(async {
        let store = TempWorkspace::new();
        let options = SetupOptions {
            store_dir: store.path().to_str(),
            ..SetupOptions::default()
        };
        let (daemon, tokens) = setup(options).await;
        let owner = tokens.owner.as_str();
        let view_id = daemon.saved(owner, example()).await;
        let text = "The on-call name is missing from the header.";
        let params = json!({ "viewId": view_id, "revision": 1, "nodeId": "top", "text": text });
        let feedback_id = id_of(&daemon.add(owner, params).await);
        let file = journal_file(&view_id);
        assert!(store.read(&file).contains(text));
        daemon
            .good(owner, "ui.views.delete", json!({ "viewId": view_id }))
            .await;
        let purged = store.read(&file);
        assert!(!purged.contains(text));
        assert!(!purged.contains("\"nodeId\""));
        for (method, params) in [
            ("ui.feedback.list", json!({ "viewId": view_id })),
            (
                "ui.feedback.add",
                json!({ "viewId": view_id, "revision": 1, "text": "Again." }),
            ),
            (
                "ui.feedback.resolve",
                json!({ "viewId": view_id, "feedbackId": feedback_id }),
            ),
        ] {
            refused(&daemon.call(owner, method, params).await, "missing");
        }
        daemon.close().await;
    });
}

// describe("ownership and grants")

#[test]
fn another_principal_cannot_add_to_list_resolve_or_address_feedback_on_a_view_they_do_not_own() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let (owner, other) = (tokens.owner.as_str(), tokens.other.as_str());
        let view_id = daemon.saved(owner, example()).await;
        let params = json!({ "viewId": view_id, "revision": 1, "nodeId": "top", "text": "Mine." });
        let feedback_id = id_of(&daemon.add(owner, params).await);

        for (method, params) in [
            ("ui.feedback.list", json!({})),
            ("ui.feedback.list", json!({ "open": true })),
            ("ui.feedback.add", json!({ "revision": 1, "text": "Theirs." })),
            (
                "ui.feedback.add",
                json!({ "revision": 1, "nodeId": "top", "text": "Theirs." }),
            ),
            // Neither a node nor a revision that is not there is told apart from one that is.
            (
                "ui.feedback.add",
                json!({ "revision": 1, "nodeId": "nothing", "text": "Theirs." }),
            ),
            ("ui.feedback.add", json!({ "revision": 9, "text": "Theirs." })),
            ("ui.feedback.resolve", json!({ "feedbackId": feedback_id })),
            ("ui.feedback.resolve", json!({ "feedbackId": NEVER_FEEDBACK })),
        ] {
            let on = |id: &str| with(&json!({ "viewId": id }), params.clone());
            let theirs = daemon.call(other, method, on(&view_id)).await;
            let nobodys = daemon.call(other, method, on(NEVER_VIEW)).await;
            let error = refused(&theirs, "missing");
            // The same answer as for a view that never existed, apart from the id the caller sent.
            assert_eq!(
                stringify(&error).replace(&view_id, NEVER_VIEW),
                stringify(&nobodys["error"]),
                "{method}"
            );
            assert_eq!(error["details"], json!({ "reason": "missing", "viewId": view_id }));
        }
        // A comment's id opens nothing on the second person's own view either.
        let their_view = daemon.saved(other, note()).await;
        let params = json!({ "viewId": their_view, "feedbackId": feedback_id });
        refused(
            &daemon.call(other, "ui.feedback.resolve", params).await,
            "feedback-missing",
        );
        let params = json!({
            "viewId": their_view,
            "expectedRevision": 1,
            "spec": titled("Second"),
            "addresses": [feedback_id],
        });
        refused(&daemon.call(other, "ui.views.save", params).await, "feedback-missing");
        assert_eq!(daemon.comments(other, &their_view, None).await["feedback"], json!([]));

        // Nothing the second person tried changed the first person's view.
        let mine = daemon.comments(owner, &view_id, None).await;
        assert_comments(&mine, json!([{ "id": feedback_id, "text": "Mine." }]));
        assert_eq!(mine["feedback"][0].get("resolvedAt"), None);
        assert_includes(&mine["view"], json!({ "openFeedback": 1, "seq": 1 }));
        daemon.close().await;
    });
}

#[test]
fn refuses_the_writes_without_ui_manage_and_every_method_to_a_bounded_preset_auditing_each_denial() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let (owner, reader) = (tokens.owner.as_str(), tokens.reader.as_str());
        let view_id = daemon.saved(owner, example()).await;
        let params = json!({ "viewId": view_id, "revision": 1, "text": "Mine." });
        let feedback_id = id_of(&daemon.add(owner, params).await);
        let methods = daemon.methods_of(reader).await;
        let lists = |method: &str| methods.iter().any(|listed| listed == method);
        assert!(lists("ui.feedback.list"));
        for method in UI_FEEDBACK_WRITE_METHODS {
            assert!(!lists(method), "{method}");
        }
        for method in UI_FEEDBACK_WRITE_METHODS {
            let before = daemon.audit.records.borrow().len();
            let params = json!({ "viewId": view_id, "revision": 1, "text": "x", "feedbackId": feedback_id });
            let answer = daemon.call(reader, method, params).await;
            assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{method}");
            let since = records(&daemon.audit, before);
            assert_includes(
                since.iter().find(|record| record["event"] == "authz.denied").unwrap(),
                json!({
                    "operation": method,
                    "outcome": "denied",
                    "reason": "missing-permission:ui.manage",
                    "actor": { "principal": "reader" },
                }),
            );
        }
        // Holding ui.read reads their own comments, of which there are none, and nobody else's.
        let named = json!({ "viewId": view_id });
        refused(&daemon.call(reader, "ui.feedback.list", named.clone()).await, "missing");
        for token in [&tokens.viewer, &tokens.client] {
            for method in feedback_methods() {
                let params = json!({ "viewId": view_id, "feedbackId": feedback_id });
                assert_eq!(
                    code(&daemon.call(token, method, params).await),
                    "AUTH_FORBIDDEN",
                    "{method}"
                );
            }
        }
        let request = json!({ "kind": "request", "id": 1, "method": "ui.feedback.list", "params": named });
        let (_, answer) = post(&daemon.handle, None, &stringify(&request)).await;
        assert_eq!(parse_slice(&answer).unwrap()["ok"], json!(false));
        daemon.close().await;
    });
}

#[test]
fn lets_a_proposer_read_the_comments_and_nominate_and_refuses_it_every_word_and_every_resolution() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let (owner, proposer) = (tokens.owner.as_str(), tokens.proposer.as_str());
        let view_id = daemon.saved(owner, example()).await;
        let params = json!({ "viewId": view_id, "revision": 1, "nodeId": "active-table", "text": "Too wide." });
        let feedback_id = id_of(&daemon.add(owner, params).await);

        // What it is told it may call: the read, and neither write.
        let methods = daemon.methods_of(proposer).await;
        let lists = |method: &str| methods.iter().any(|listed| listed == method);
        assert!(lists("ui.feedback.list") && lists("ui.views.save"));
        for method in UI_FEEDBACK_WRITE_METHODS {
            assert!(!lists(method), "{method}");
        }

        // It reads the person's comments on the person's view: the same principal's.
        assert_comments(
            &daemon.comments(proposer, &view_id, None).await,
            json!([{ "id": feedback_id, "text": "Too wide.", "author": { "kind": "person" } }]),
        );

        // It may not write one or resolve one, on that view, its own draft, or a view that never
        // existed: the same refusal, before the view is looked for, and each is audited.
        let draft = daemon.saved(proposer, titled("Proposed")).await;
        let before = daemon.comments(owner, &view_id, None).await;
        for (method, params) in [
            ("ui.feedback.add", json!({ "revision": 1, "text": "Looks done to me." })),
            (
                "ui.feedback.add",
                json!({ "revision": 1, "nodeId": "active-table", "text": "Resolved." }),
            ),
            ("ui.feedback.resolve", json!({ "feedbackId": feedback_id })),
            ("ui.feedback.resolve", json!({ "feedbackId": NEVER_FEEDBACK })),
        ] {
            for id in [view_id.as_str(), draft.as_str(), NEVER_VIEW] {
                let from = daemon.audit.records.borrow().len();
                let answer = daemon
                    .call(proposer, method, with(&json!({ "viewId": id }), params.clone()))
                    .await;
                assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{method} {id}");
                assert!(!stringify(&answer["error"]).contains(id));
                assert_includes(
                    &records(&daemon.audit, from),
                    json!([{
                        "event": "authz.denied",
                        "operation": method,
                        "reason": "missing-permission:ui.manage",
                        "actor": { "principal": "casey", "credential": credential_of(proposer) },
                    }]),
                );
            }
        }
        // No request field makes its call the person's.
        for extra in [
            json!({ "author": { "kind": "person", "principal": "casey" } }),
            json!({ "surface": "app" }),
            json!({ "via": "person" }),
        ] {
            let params = json!({ "viewId": view_id, "revision": 1, "text": "Mine." });
            let answer = daemon.call(proposer, "ui.feedback.add", with(&params, extra)).await;
            assert!(
                ["AUTH_FORBIDDEN", "PROTOCOL_MESSAGE"].contains(&code(&answer)),
                "{answer:#}"
            );
        }
        let after = daemon.comments(owner, &view_id, None).await;
        assert_eq!(after, with(&before, json!({ "asOf": after["asOf"] })));
        assert_eq!(daemon.comments(owner, &draft, None).await["feedback"], json!([]));

        // It nominates: the revision it saves names the comment, which is marked and stays open.
        let params = json!({
            "viewId": view_id,
            "expectedRevision": 1,
            "spec": titled("Narrower"),
            "addresses": [feedback_id],
        });
        let saved = daemon.save(proposer, params).await;
        assert_includes(
            &saved["view"],
            json!({ "latestRevision": 2, "currentRevision": 1, "openFeedback": 1 }),
        );
        assert_includes(
            &daemon.get(owner, &view_id, Some(2)).await["revision"],
            json!({
                "author": { "kind": "agent", "principal": "casey", "credentialId": credential_of(proposer) },
                "addresses": [feedback_id],
            }),
        );
        let open = daemon.comments(owner, &view_id, Some(true)).await;
        assert_comments(&open, json!([{ "id": feedback_id, "addressedIn": 2 }]));
        assert_eq!(open["feedback"][0].get("resolvedAt"), None);
        // Only the person's own call resolves it.
        daemon.resolve(owner, &view_id, &feedback_id).await;
        daemon.close().await;
    });
}

async fn new_view(views: &UiViewService, person: &UiCaller) -> String {
    let params = params(&UI_VIEWS_SAVE_PARAMS_SCHEMA, json!({ "spec": example() }));
    let saved = views.save(params, Some(person), UiViewSaveOptions::default()).await;
    saved.unwrap().view.id
}

async fn add(views: &UiViewService, view_id: &str, text: &str, caller: Option<&UiCaller>) -> Result<UiFeedbackResult> {
    let comment = json!({ "viewId": view_id, "revision": 1, "text": text });
    views
        .feedback_add(params(&UI_FEEDBACK_ADD_PARAMS_SCHEMA, comment), caller)
        .await
}

async fn resolve(
    views: &UiViewService,
    view_id: &str,
    feedback_id: &str,
    caller: Option<&UiCaller>,
) -> Result<UiFeedbackResult> {
    let named = json!({ "viewId": view_id, "feedbackId": feedback_id });
    views
        .feedback_resolve(params(&UI_FEEDBACK_RESOLVE_PARAMS_SCHEMA, named), caller)
        .await
}

async fn comments(views: &UiViewService, named: Json) -> Vec<UiViewFeedbackItem> {
    let named = params(&UI_FEEDBACK_LIST_PARAMS_SCHEMA, named);
    let listed = views.feedback_list(named, Some(&as_person("casey").actor)).await;
    listed.unwrap().feedback
}

#[test]
fn refuses_again_in_the_service_no_comment_is_written_or_resolved_without_owner_authority() {
    orrery_testkit::local(async {
        let views = service();
        let person = as_person("casey");
        let mut actor = person.actor.clone();
        actor.credential_id = Some("cred_agent".to_owned());
        let proposer = UiCaller {
            actor,
            authority: UiAuthority::Proposer,
            via: None,
        };
        let view_id = new_view(&views, &person).await;
        let feedback_id = add(&views, &view_id, "Mine.", Some(&person)).await.unwrap().feedback.id;
        let seq = || async {
            let named = params(&UI_VIEWS_GET_PARAMS_SCHEMA, json!({ "viewId": view_id }));
            views.get(named, Some(&person.actor)).await.unwrap().view.seq
        };
        let before = seq().await;
        for id in [view_id.as_str(), NEVER_VIEW] {
            rejects(
                add(&views, id, "An agent's.", Some(&proposer)).await,
                "AUTH_FORBIDDEN",
                json!({}),
            );
            rejects(
                resolve(&views, id, &feedback_id, Some(&proposer)).await,
                "AUTH_FORBIDDEN",
                json!({}),
            );
        }
        // Nothing was appended, and every comment the journal holds is a person's.
        assert_eq!(seq().await, before);
        let named = params(&UI_FEEDBACK_LIST_PARAMS_SCHEMA, json!({ "viewId": view_id }));
        let listed = to_value(&views.feedback_list(named, Some(&proposer.actor)).await.unwrap());
        assert_comments(&listed, json!([{ "id": feedback_id }]));
        assert_eq!(
            listed["feedback"][0]["author"],
            json!({ "kind": "person", "principal": "casey" })
        );
        assert_eq!(listed["feedback"][0].get("resolvedAt"), None);
    });
}

#[test]
fn audits_add_and_resolve_as_mutations_naming_the_view_and_the_comment_and_never_the_words() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let owner = tokens.owner.as_str();
        let view_id = daemon.saved(owner, example()).await;
        let text = "A private remark about the failed table.";
        let params = json!({ "viewId": view_id, "revision": 1, "nodeId": "failed-table", "text": text });
        let feedback_id = id_of(&daemon.add(owner, params).await);
        daemon.comments(owner, &view_id, None).await;
        daemon.resolve(owner, &view_id, &feedback_id).await;
        let all = records(&daemon.audit, 0);
        let operations: Vec<&Json> = all.iter().filter(|record| record["event"] == "operation").collect();
        // The read is not a mutation and leaves no operation record.
        let called: Vec<&Json> = operations.iter().map(|record| &record["operation"]).collect();
        assert_eq!(
            to_value(&called),
            json!(["ui.views.save", "ui.feedback.add", "ui.feedback.resolve"])
        );
        assert_includes(
            operations[1],
            json!({ "outcome": "succeeded", "actor": { "principal": "casey" }, "target": { "viewId": view_id } }),
        );
        assert_eq!(
            operations[2]["target"],
            json!({ "viewId": view_id, "feedbackId": feedback_id })
        );
        let log = stringify(&all);
        for words in [text, "private remark", "failed-table"] {
            assert!(!log.contains(words), "{words}");
        }
        daemon.close().await;
    });
}

// describe("a read-only daemon")

#[test]
fn lists_the_comments_and_takes_none() {
    with_the_flag(async {
        let store = TempWorkspace::new();
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let options = |read_only| SetupOptions {
            read_only,
            store_dir: store.path().to_str(),
            credentials: Some(credentials.clone()),
        };
        let (writer, tokens) = setup(options(false)).await;
        let owner = tokens.owner.as_str();
        let view_id = writer.saved(owner, example()).await;
        let params = json!({ "viewId": view_id, "revision": 1, "nodeId": "top", "text": "Kept." });
        let added = writer.add(owner, params).await;
        let (reader, _) = setup(options(true)).await;
        let methods = reader.methods_of(owner).await;
        let lists = |method: &str| methods.iter().any(|listed| listed == method);
        assert!(lists("ui.feedback.list"));
        for method in UI_FEEDBACK_WRITE_METHODS {
            assert!(!lists(method), "{method}");
        }
        assert_eq!(
            reader.comments(owner, &view_id, None).await["feedback"],
            json!([added["feedback"]])
        );
        assert_includes(&reader.list(owner, json!({})).await[0], json!({ "openFeedback": 1 }));
        let file = journal_file(&view_id);
        let before = store.read(&file);
        for method in UI_FEEDBACK_WRITE_METHODS {
            let params = json!({
                "viewId": view_id,
                "revision": 1,
                "text": "x",
                "feedbackId": added["feedback"]["id"],
            });
            let answer = reader.call(owner, method, params).await;
            assert_eq!(code(&answer), "PROTOCOL_METHOD", "{method}");
        }
        assert_eq!(store.read(&file), before);
        reader.close().await;
        writer.close().await;
    });
}

// describe("ui.changed")

#[test]
fn tells_the_owner_and_nobody_else_that_a_comment_was_added_or_resolved() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let owner = daemon.subscribe(&tokens.owner, json!({})).await;
        let other = daemon.subscribe(&tokens.other, json!({})).await;
        let reader = daemon.subscribe(&tokens.reader, json!({})).await;
        let view_id = daemon.saved(&tokens.owner, example()).await;
        let params = json!({ "viewId": view_id, "revision": 1, "text": "Private words." });
        let added = daemon.add(&tokens.owner, params).await;
        let resolved = daemon.resolve(&tokens.owner, &view_id, &id_of(&added)).await;
        // One `ui.changed` for the save, the comment and the resolve.
        until(|| owner.changed().len() == 3).await;
        let changed = to_value(&owner.changed());
        assert_eq!(to_value(&each(&changed, "seq")), json!([0, 1, 2]));
        assert_eq!(added["view"]["seq"], json!(1));
        assert_eq!(resolved["view"]["seq"], json!(2));
        // The view and where its journal is: never the comment, its anchor or its text.
        for params in owner.changed() {
            assert_changed_fields(&params);
        }
        quiet().await;
        assert_eq!(other.changed(), [] as [Json; 0]);
        assert_eq!(reader.changed(), [] as [Json; 0]);
        daemon.close().await;
    });
}

// describe("bounds")

#[test]
fn holds_a_view_to_two_hundred_comments_the_oldest_resolved_one_makes_room_and_all_open_refuses() {
    orrery_testkit::local(async {
        let views = service();
        let casey = as_person("casey");
        let person = Some(&casey);
        let view_id = new_view(&views, &casey).await;
        let most = usize::try_from(UI_VIEW_LIMITS.feedback).unwrap();
        let mut ids = Vec::new();
        for n in 0..most {
            let added = add(&views, &view_id, &format!("Comment {n}."), person).await.unwrap();
            ids.push(added.feedback.id);
        }
        rejects(
            add(&views, &view_id, "One too many.", person).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "quota", "quota": "feedback", "limit": most, "viewId": view_id }),
        );
        let named = || json!({ "viewId": view_id });
        assert_eq!(comments(&views, named()).await.len(), most);

        // Resolving one makes room: the next comment takes the place of the resolved one.
        resolve(&views, &view_id, &ids[7], person).await.unwrap();
        let next = add(&views, &view_id, "Now it fits.", person).await.unwrap();
        assert_eq!(next.view.open_feedback, Some(UI_VIEW_LIMITS.feedback));
        let all = comments(&views, named()).await;
        assert_eq!(all.len(), most);
        assert!(all.iter().all(|item| item.id != ids[7]));
        assert_eq!(all.last(), Some(&next.feedback));
        // The dropped comment is gone for good: it can be neither resolved again nor addressed.
        rejects(
            resolve(&views, &view_id, &ids[7], person).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "feedback-missing", "feedbackId": ids[7] }),
        );
    });
}

#[test]
fn lets_a_revision_address_at_most_fifty_comments_each_an_open_one_of_this_view() {
    orrery_testkit::local(async {
        let views = service();
        let person = as_person("casey");
        let view_id = new_view(&views, &person).await;
        let mut ids = Vec::new();
        for n in 0..UI_VIEW_LIMITS.addresses {
            let added = add(&views, &view_id, &format!("Comment {n}."), Some(&person)).await;
            ids.push(added.unwrap().feedback.id);
        }
        let revision = json!({
            "viewId": view_id,
            "expectedRevision": 1,
            "spec": titled("Second"),
            "addresses": ids,
        });
        let proposer = as_proposer("casey");
        let revision = params(&UI_VIEWS_SAVE_PARAMS_SCHEMA, revision);
        let saved = views
            .save(revision, Some(&proposer), UiViewSaveOptions::default())
            .await
            .unwrap();
        assert_includes(
            &saved.view,
            json!({ "latestRevision": 2, "currentRevision": 1, "openFeedback": UI_VIEW_LIMITS.addresses }),
        );
        let open = comments(&views, json!({ "viewId": view_id, "open": true })).await;
        assert!(open.iter().all(|item| item.addressed_in == Some(2)));
        let second = params(&UI_VIEWS_GET_PARAMS_SCHEMA, json!({ "viewId": view_id, "revision": 2 }));
        let got = views.get(second, Some(&person.actor)).await.unwrap();
        assert_eq!(got.revision.addresses, Some(ids));
    });
}

#[test]
fn needs_an_authenticated_caller_as_every_view_method_does() {
    orrery_testkit::local(async {
        let views = service();
        let view_id = new_view(&views, &as_person("casey")).await;
        let named = params(&UI_FEEDBACK_LIST_PARAMS_SCHEMA, json!({ "viewId": view_id }));
        rejects(views.feedback_list(named, None).await, "NOT_SUPPORTED", json!({}));
        rejects(add(&views, &view_id, "x", None).await, "NOT_SUPPORTED", json!({}));
        rejects(
            resolve(&views, &view_id, NEVER_FEEDBACK, None).await,
            "NOT_SUPPORTED",
            json!({}),
        );
    });
}

// describe("uiSpecNodeIds")

#[test]
fn answers_every_node_id_of_a_stored_spec_and_nothing_else_whatever_the_text_is() {
    let node_ids = |text: &str| sorted(ui_spec_node_ids(text).into_iter().collect());
    let all = [
        "root",
        "top",
        "waiting-stat",
        "slots-stat",
        "week-status",
        "in-flight",
        "active-table",
        "split",
        "by-workflow",
        "workflow-bars",
        "agents-section",
        "agent-list",
        "failed-section",
        "failed-note",
        "failed-table",
    ];
    assert_eq!(
        node_ids(&stringify(&example())),
        sorted(all.map(str::to_owned).to_vec())
    );
    assert_eq!(node_ids(&stringify(&note())), ["root"]);
    for text in [
        "",
        "not json",
        "null",
        "[]",
        "7",
        r#"{"root":[]}"#,
        r#"{"root":{"id":7,"children":"x"}}"#,
    ] {
        assert_eq!(ui_spec_node_ids(text).len(), 0, "{text}");
    }
    // A string id under `children` is a node; one anywhere else is not.
    assert_eq!(
        node_ids(r#"{"root":{"id":"a","columns":[{"id":"col"}],"children":[{"id":"b"},null,3]}}"#),
        ["a", "b"]
    );
}
