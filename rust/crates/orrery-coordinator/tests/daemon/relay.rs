//! coordinator-relay-1903.test.ts, "the relay over the wire": an app offers itself on the socket as the
//! relay to its bundled daemon, and is listed as a linked daemon while the socket is open. The relays
//! themselves are in `tests/remote`.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use orrery_auth::principal::PresetName;
use orrery_base::{Json, json, spawn};
use orrery_coordinator::linked_daemons::{LinkedDaemonsConfig, LinkedDaemonsOptions};
use orrery_protocol::generated::COORDINATOR_RELAY_CALL;
use orrery_protocol::relay_id_for;
use orrery_sys::crypto::random_uuid;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::daemon::{Daemon, Parts, Socket, refused};
use crate::fixture::Fixture;
use crate::linked_daemons::{Coordinator, own_row, rows, workspace};
use crate::preset::{PRINCIPAL, reads_for_operators, remote_on};

/// The app's side of `socket`: it forwards each relayed call to `bundled` with its coordinator credential,
/// until the socket is dropped. Answers the methods it was asked for, as they come.
fn serve_relay(socket: &Rc<Socket>, bundled: Rc<Daemon>, token: String) -> Rc<RefCell<Vec<String>>> {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let (relayed, socket) = (calls.clone(), Rc::downgrade(socket));
    spawn(async move {
        let mut seen = 0;
        while let Some(heard) = heard_after(&socket, seen) {
            seen += heard.len();
            for call in heard {
                let method = call["method"].as_str().unwrap().to_owned();
                relayed.borrow_mut().push(method.clone());
                let answer = bundled.call(&token, &method, call["params"].clone()).await;
                let mut result = json!({ "relay": call["relay"], "call": call["call"] });
                match answer {
                    Ok(answer) => (result["outcome"], result["result"]) = (json!("ok"), answer),
                    Err(error) => (result["outcome"], result["error"]) = (json!("error"), json!(error)),
                }
                let Some(socket) = socket.upgrade() else { return };
                socket.call("coordinator.relay.result", result).await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    calls
}

/// The calls relayed to it after the first `seen`; `None` once the socket is gone.
fn heard_after(socket: &Weak<Socket>, seen: usize) -> Option<Vec<Json>> {
    let socket = socket.upgrade()?;
    Some(socket.heard(COORDINATOR_RELAY_CALL).split_off(seen))
}

#[test]
fn is_offered_on_the_socket_listed_to_its_owner_and_gone_when_the_connection_closes() {
    local(async {
        let _on = remote_on();
        let none = Rc::new(LinkedDaemonsConfig::default);
        let d = Coordinator::linking(LinkedDaemonsOptions::new("/nonexistent", none, workspace())).await;
        let bundled = Daemon::start(Parts {
            with: Some(Box::new(reads_for_operators)),
            ..Parts::over(Fixture::empty())
        })
        .await;
        let token = bundled.issue(PRINCIPAL, PresetName::Coordinator).await.token;
        let target = bundled.target.clone();
        let methods = d.daemon().methods(&d.owner).await;
        for method in ["coordinator.relay.offer", "coordinator.relay.result"] {
            assert!(methods.iter().any(|name| name == method), "{method}");
        }
        let offer = json!({ "target": target, "name": "Laptop" });
        // The socket's own: `/rpc` says why not.
        let answer = d.call("coordinator.relay.offer", offer.clone()).await;
        assert_eq!(refused(&answer).0, "NOT_SUPPORTED");

        let app = Rc::new(d.daemon().socket(&d.owner).await);
        let calls = serve_relay(&app, Rc::new(bundled), token);
        let named = json!({ "target": target, "name": "Laptop!" });
        let answer = app.call("coordinator.relay.offer", named).await;
        assert_eq!(refused(&answer).0, "PROTOCOL_MESSAGE");
        let id = relay_id_for(&target.workspace_id);
        assert_eq!(
            app.call("coordinator.relay.offer", offer).await.unwrap(),
            json!({ "relay": { "daemon": id, "principalId": PRINCIPAL } })
        );
        let never = json!({ "relay": id, "call": random_uuid(), "outcome": "ok", "result": {} });
        assert_eq!(
            app.call("coordinator.relay.result", never).await.unwrap(),
            json!({ "accepted": false })
        );

        assert_eq!(rows(&d.daemons().await), [own_row(), (id, json!("relay"), true)]);
        assert_eq!(*calls.borrow(), ["hello", "operator.discover"]);

        drop(app);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(rows(&d.daemons().await), [own_row()]);
    });
}
