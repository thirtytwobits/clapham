//! One node of a Clapham server's catalogue, read under the resolve extension.
#![cfg(feature = "stdio")]
use clapham::{Child, Resolution};
use clapham_mcp_client::*;
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use tokio_util::sync::CancellationToken;

const RESOLVE: &str = "io.github.thirtytwobits.clapham/catalogue/resolve";

/// The test plays the server at the other end of a stdio pipe.
struct Remote {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    write: WriteHalf<DuplexStream>,
}

impl Remote {
    async fn connect(extensions: Value) -> (McpConnection, Self) {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (read, write) = tokio::io::split(client);
        let connecting = tokio::spawn(McpConnection::stdio(
            read,
            write,
            CancellationToken::new(),
            McpConfig::new("remote", "scope"),
        ));
        let (read, write) = tokio::io::split(server);
        let mut remote = Self {
            lines: BufReader::new(read).lines(),
            write,
        };
        let discover = remote.receive().await;
        assert_eq!(discover["method"], "server/discover");
        remote
            .reply(
                &discover,
                json!({"resultType":"complete","supportedVersions":["2026-07-28"],
                    "capabilities":{"tools":{},"extensions":extensions},"ttlMs":0,"cacheScope":"private"}),
            )
            .await;
        (connecting.await.unwrap().unwrap(), remote)
    }
    async fn receive(&mut self) -> Value {
        let line = self.lines.next_line().await.unwrap().expect("client open");
        serde_json::from_str(&line).unwrap()
    }
    async fn reply(&mut self, request: &Value, result: Value) {
        let message = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
        self.write
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }
}

fn operation(name: &str) -> Value {
    json!({"name":name,"description":"Read a list.","input":{"type":"object"},
        "effect":"query","locality":"workspace","idempotent":true,"open_world":false})
}

fn child(segment: &str) -> Value {
    json!({"segment":segment,"operation":true,"group":false,"description":"Read a list."})
}

#[tokio::test]
async fn resolve_follows_child_pages_and_sends_the_path_only_first() {
    let (connection, mut remote) = Remote::connect(json!({RESOLVE:{}})).await;
    assert!(connection.resolves());
    let path = vec!["lists".to_owned(), "read".to_owned(), "tasks".to_owned()];
    let resolving = tokio::spawn({
        let connection = connection.clone();
        let path = path.clone();
        async move { connection.resolve(&path).await }
    });
    let first = remote.receive().await;
    assert_eq!(first["method"], RESOLVE);
    assert_eq!(first["params"]["path"], json!(path));
    remote
        .reply(
            &first,
            json!({"depth":2,"operation":operation("lists.read"),"children":[child("a")],"nextCursor":"next"}),
        )
        .await;
    let second = remote.receive().await;
    assert_eq!(second["params"]["cursor"], "next");
    assert!(second["params"].get("path").is_none(), "{second}");
    remote
        .reply(&second, json!({"children":[child("b")]}))
        .await;
    let resolution: Resolution = resolving.await.unwrap().unwrap();
    assert_eq!(resolution.depth, 2);
    assert_eq!(
        resolution
            .operation
            .map(|operation| operation.name.to_string()),
        Some("lists.read".into())
    );
    let segments: Vec<_> = resolution
        .children
        .iter()
        .map(|child: &Child| child.segment.as_str())
        .collect();
    assert_eq!(segments, ["a", "b"]);
}

#[tokio::test]
async fn a_descriptor_that_is_not_the_resolved_node_is_a_protocol_error() {
    let (connection, mut remote) = Remote::connect(json!({RESOLVE:{}})).await;
    let resolving = tokio::spawn({
        let connection = connection.clone();
        async move { connection.resolve(&["lists".into(), "read".into()]).await }
    });
    let request = remote.receive().await;
    remote
        .reply(
            &request,
            json!({"depth":2,"operation":operation("lists.write"),"children":[]}),
        )
        .await;
    assert_eq!(resolving.await.unwrap().unwrap_err(), McpError::Protocol);
}

#[tokio::test]
async fn without_the_extension_resolve_sends_nothing_and_fails_as_method_not_found() {
    let (connection, mut remote) = Remote::connect(json!({})).await;
    assert!(!connection.resolves());
    assert_eq!(
        connection.resolve(&["lists".into()]).await.unwrap_err(),
        McpError::Invocation(-32601)
    );
    drop(connection);
    // The connection closes without having sent a request.
    assert!(remote.lines.next_line().await.unwrap().is_none());
}
