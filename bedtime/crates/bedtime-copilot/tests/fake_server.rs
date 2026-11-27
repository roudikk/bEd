//! The conversation bEd has with a Copilot server, against the fake one the
//! automation tests use (`tests/automation/fakes/copilot_server.py`): start,
//! sign-in status, a document, a suggestion, accepting it, signing in.
//! Skipped where there's no Python.
use bedtime_code::{editor::TextBuffer, lsp::Position};
use bedtime_copilot::{
    protocol::{self, Auth, SignIn},
    rpc::{Connection, Incoming},
    server,
    suggest::{Shown, Spot},
};
use bevy::prelude::Entity;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

fn fake() -> Option<PathBuf> {
    let python = if cfg!(windows) { "python" } else { "python3" };
    std::process::Command::new(python).arg("--version").output().ok()?;
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/automation/fakes/copilot_server.py");
    script.is_file().then_some(script)
}

/// Wait for the answer to `id`, answering what the server asks meanwhile.
fn answer(connection: &mut Connection, id: u64) -> Value {
    for _ in 0..1000 {
        match connection.try_recv() {
            Some(Incoming::Response { id: answered, result }) if answered == id => {
                return result.expect("an answer, not an error");
            }
            Some(Incoming::Request { id, method, params }) => {
                connection.respond(id, protocol::answer_request(&method, &params));
            }
            Some(Incoming::Closed(reason)) => panic!("the server stopped: {reason}"),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    panic!("no answer to {id}");
}

#[test]
fn a_suggestion_from_start_to_accepting_it() {
    let Some(script) = fake() else {
        eprintln!("skipped: no Python");
        return;
    };
    let command = server::command(&script, &server::node(std::env::var_os("PATH").as_deref()));
    let mut connection = Connection::spawn(command, || {}).unwrap();

    let id = connection.request("initialize", protocol::initialize(std::process::id(), None, ""));
    let initialized = answer(&mut connection, id);
    assert_eq!(initialized["serverInfo"]["name"], "fake-copilot");
    connection.notify("initialized", json!({}));
    connection.notify("workspace/didChangeConfiguration", protocol::configuration());
    let id = connection.request("checkStatus", json!({}));
    assert_eq!(
        protocol::auth(&answer(&mut connection, id)),
        Auth::SignedIn { user: "octocat".into() }
    );

    let uri = "file:///C:/work/main.rs";
    let text = "fn main() {\n    let total\n}\n";
    connection.notify("textDocument/didOpen", protocol::did_open(uri, "rust", 1, text));
    let caret = "fn main() {\n    let total".len();
    let id = connection.request(
        "textDocument/inlineCompletion",
        protocol::inline_completion(uri, 1, Position { line: 1, character: 13 }, false, 4, true),
    );
    let items = protocol::inline_items(&answer(&mut connection, id));
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].insert_text, "    let total = a + b;");

    let buffer = TextBuffer::from(text);
    let spot = Spot {
        document: Entity::from_raw_u32(1).unwrap(),
        revision: 1,
        caret,
    };
    let shown = Shown::new(spot, items, &buffer, 1).unwrap();
    let (item, ghost, replaces) = shown.current().clone();
    assert_eq!((ghost.as_str(), replaces), (" = a + b;", 0));

    // Shown, then accepted: the item's command tells the server.
    connection.notify("textDocument/didShowCompletion", protocol::did_show(&item));
    let id = connection.request("workspace/executeCommand", protocol::execute(item.command.as_ref().unwrap()));
    assert_eq!(answer(&mut connection, id), Value::Null);

    // Signing in, as a newer server does it.
    let id = connection.request("signIn", json!({}));
    let SignIn::DeviceFlow { user_code, command: Some(command), .. } = protocol::sign_in(&answer(&mut connection, id))
    else {
        panic!("a device flow");
    };
    assert_eq!(user_code, "FAKE-1234");
    let id = connection.request("workspace/executeCommand", protocol::execute(&command));
    assert_eq!(
        protocol::auth(&answer(&mut connection, id)),
        Auth::SignedIn { user: "octocat".into() }
    );
}
