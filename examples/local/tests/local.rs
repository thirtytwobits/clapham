//! The example as real processes: the host, its command line, and an MCP client through
//! the bridge.

use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Command, Output, Stdio},
};

use clapham::{Cancellation, RecordSink};
use clapham_cli::{Backend, Invocation, McpBackend};
use serde_json::{Value, json};

const EXE: &str = env!("CARGO_BIN_EXE_clapham-local");

fn endpoint() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("clapham-local-endpoint.json")
}

fn cli(arguments: &[&str]) -> Output {
    Command::new(EXE)
        .args(arguments)
        .env("CLAPHAM_LOCAL_ENDPOINT", endpoint())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[tokio::test]
async fn the_host_serves_its_command_line_and_an_mcp_client_under_separate_grants() {
    let unavailable = cli(&["lists", "get", "tasks"]);
    assert_eq!(unavailable.status.code(), Some(69));
    assert_eq!(json_of(&unavailable.stderr)["code"], "local_unavailable");

    // The host prints its endpoint file once it accepts attachments, and serves until
    // its standard input closes.
    let mut host = Command::new(EXE)
        .arg("serve")
        .env("CLAPHAM_LOCAL_ENDPOINT", endpoint())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(host.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(PathBuf::from(ready.trim_end()), endpoint());

    let listed = cli(&["lists", "get", "tasks"]);
    assert_eq!(listed.status.code(), Some(0));
    assert_eq!(json_of(&listed.stdout)["data"]["items"][0]["ticked"], false);

    let ticked = cli(&["items", "tick", "tasks", "a"]);
    assert_eq!(ticked.status.code(), Some(0));
    assert_eq!(
        json_of(&ticked.stdout),
        json!({"data":{"id":"a","text":"Read","ticked":true},"kind":"items.tick","v":1})
    );

    let missing = cli(&["lists", "get", "absent"]);
    assert_eq!(missing.status.code(), Some(66));
    assert_eq!(
        json_of(&missing.stderr),
        json!({
            "code":"list_not_found","category":"not_found",
            "message":"The list does not exist.","retryable":false,"evidence":"completed"
        })
    );

    // An MCP client launches the bridge. Its grant carries no `items:tick`.
    let mut bridge = tokio::process::Command::new(EXE)
        .arg("mcp")
        .env("CLAPHAM_LOCAL_ENDPOINT", endpoint())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let client = McpBackend::stdio(bridge.stdout.take().unwrap(), bridge.stdin.take().unwrap())
        .await
        .unwrap();
    let mut contributed: Vec<String> = client
        .catalogue()
        .await
        .unwrap()
        .into_iter()
        .map(|operation| operation.name.to_string())
        .filter(|name| !name.starts_with("clapham."))
        .collect();
    contributed.sort();
    assert_eq!(contributed, ["lists.get"]);
    let call = |name: &str, input: Value| {
        client.call(
            Invocation::new(name, input),
            RecordSink::default(),
            Cancellation::new(),
        )
    };
    let seen = call("lists.get", json!({"id":"tasks"})).await.unwrap();
    assert_eq!(seen.result.unwrap()["items"][0]["ticked"], true);
    let refused = call("items.tick", json!({"list":"tasks","item":"b"}))
        .await
        .unwrap_err();
    let refused = serde_json::to_value(&refused).unwrap();
    assert_eq!(refused["code"], "insufficient_scope");
    assert_eq!(refused["evidence"], "not_dispatched");

    // Closing the client ends the bridge's input; the host closes the attachment and the
    // bridge exits.
    client.close().await;
    drop(client);
    assert!(bridge.wait().await.unwrap().success());

    drop(host.stdin.take());
    assert!(host.wait().unwrap().success());
    assert!(!endpoint().exists());
}
