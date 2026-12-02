//! Deterministic connection, cancellation and byte-boundary coverage.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use clapham::{
    ApplicationInfo, Bounds, Call, ComposeOptions, Contribution, OAuthContext, Operation, Outcome,
    compose, compose_with_options,
};
use clapham_conformance::{ListsGate, ListsHandle};
use clapham_mcp_server::{CATALOGUE_EXTENSION, RESOLVE_EXTENSION, Server};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

struct Wire {
    input: WriteHalf<DuplexStream>,
    output: BufReader<ReadHalf<DuplexStream>>,
    task: tokio::task::JoinHandle<()>,
}
impl Wire {
    fn new(server: Server) -> Self {
        let (client, transport) = tokio::io::duplex(1024);
        let (read, write) = tokio::io::split(transport);
        let task = tokio::spawn(async move {
            server
                .serve_io(read, write)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        let (read, input) = tokio::io::split(client);
        Self {
            input,
            output: BufReader::new(read),
            task,
        }
    }
    async fn send(&mut self, id: u64, method: &str, mut params: Value) {
        let meta = params
            .as_object_mut()
            .unwrap()
            .entry("_meta")
            .or_insert(json!({}));
        meta["io.modelcontextprotocol/protocolVersion"] = json!("2026-07-28");
        meta["io.modelcontextprotocol/clientCapabilities"] = json!({});
        self.raw(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
    }
    async fn raw(&mut self, message: Value) {
        self.input
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn response(&mut self) -> Value {
        let mut line = String::new();
        assert_ne!(
            self.output.read_line(&mut line).await.unwrap(),
            0,
            "connection closed"
        );
        serde_json::from_str(&line).unwrap()
    }
    async fn result(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(id, method, params).await;
        let response = self.response().await;
        assert_eq!(response["id"], id);
        assert!(response.get("error").is_none(), "{response}");
        response["result"].clone()
    }
    async fn close(mut self) {
        self.input.shutdown().await.unwrap();
        drop(self.input);
        drop(self.output);
        self.task.await.unwrap();
    }
}

fn auth() -> OAuthContext {
    oauth_context(
        "launcher",
        &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
    )
}
fn fixture() -> (ListsHandle, Server) {
    let handle = ListsHandle::new();
    handle.create_list("tasks", "Tasks").unwrap();
    let set = compose_with_options(
        handle.contributions(),
        Bounds::default(),
        ComposeOptions {
            gate: Arc::new(ListsGate),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    (
        handle,
        Server::new(set, auth())
            .unwrap()
            .resources(clapham_conformance::LIST_RESOURCES.iter().copied())
            .unwrap(),
    )
}
fn descriptor(name: &str) -> Operation {
    serde_json::from_value(json!({"name":name,"description":"Probe a protocol boundary.","input":{"type":"object","additionalProperties":false},"effect":"query","locality":"workspace","idempotent":true,"open_world":false})).unwrap()
}

#[tokio::test]
async fn selection_limits_tools_resources_and_direct_calls_without_exposing_describe() {
    let (_, server) = fixture();
    let mut wire = Wire::new(server.select(["lists.get"]).unwrap());
    let tools = wire.result(1, "tools/list", json!({})).await;
    assert_eq!(tools["tools"].as_array().unwrap().len(), 1);
    assert_eq!(tools["tools"][0]["name"], "lists.get");
    let denied = wire
        .result(
            2,
            "tools/call",
            json!({"name":"lists.create","arguments":{"list":{"id":"extra","name":"Extra"}}}),
        )
        .await;
    assert_eq!(denied["structuredContent"]["code"], "unknown_operation");
    let hidden = wire
        .result(3, "tools/call", json!({"name":"clapham.describe"}))
        .await;
    assert_eq!(hidden["structuredContent"]["code"], "unknown_operation");
    let got = wire
        .result(
            4,
            "tools/call",
            json!({"name":"lists.get","arguments":{"id":"tasks"}}),
        )
        .await;
    assert_eq!(got["structuredContent"]["id"], "tasks");
    let missing = wire.result(5, "resources/list", json!({})).await;
    assert_eq!(missing["resources"], json!([]));
    wire.close().await;
}

#[tokio::test]
async fn the_catalogue_extension_lists_the_selection_without_exposing_describe() {
    let names = |result: &Value| {
        result["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|operation| operation["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let (_, server) = fixture();
    let mut wire = Wire::new(server);
    let tools = wire.result(1, "tools/list", json!({})).await;
    let catalogue = wire.result(2, CATALOGUE_EXTENSION, json!({})).await;
    assert!(catalogue.get("nextCursor").is_none());
    let listed: Vec<_> = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names(&catalogue), listed);
    wire.close().await;
    let (_, server) = fixture();
    let mut wire = Wire::new(server.select(["lists.get"]).unwrap());
    let catalogue = wire.result(1, CATALOGUE_EXTENSION, json!({})).await;
    assert_eq!(names(&catalogue), ["lists.get"]);
    assert_eq!(catalogue["operations"][0]["positional"], json!(["id"]));
    wire.close().await;
}

#[tokio::test]
async fn cancelled_held_call_releases_execution_and_transport_slots() {
    let handle = ListsHandle::new();
    handle.create_list("tasks", "Tasks").unwrap();
    let set = compose(
        handle.contributions(),
        Bounds {
            in_flight: 1,
            waiting: 0,
            ..Bounds::default()
        },
    )
    .unwrap();
    let server = Server::new(set, auth()).unwrap();
    let mut held = handle.hold("lists.get").unwrap();
    let mut wire = Wire::new(server);
    wire.send(
        1,
        "tools/call",
        json!({"name":"lists.get","arguments":{"id":"tasks"}}),
    )
    .await;
    assert!(held.entered().await);
    wire.raw(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1,"reason":"test"}})).await;
    // MCP cancellation suppresses the first reply. A second request can run
    // only once both the transport and execution slots have been released.
    let next = wire
        .result(
            2,
            "tools/call",
            json!({"name":"lists.get","arguments":{"id":"tasks"}}),
        )
        .await;
    assert_eq!(next["structuredContent"]["id"], "tasks");
    assert!(!held.release(), "cancelled handler future was dropped");
    wire.close().await;
}

#[tokio::test]
async fn constant_resource_and_missing_resource_have_json_contents() {
    let (_, server) = fixture();
    let mut wire = Wire::new(server);
    let all = wire
        .result(1, "resources/read", json!({"uri":"lists://"}))
        .await;
    assert_eq!(
        serde_json::from_str::<Value>(all["contents"][0]["text"].as_str().unwrap())
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let missing = wire
        .result(2, "resources/read", json!({"uri":"lists://missing"}))
        .await;
    let refusal: Value =
        serde_json::from_str(missing["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(refusal["code"], "list_not_found");
    wire.send(3, "resources/read", json!({"uri":"lists://bad%ZZ"}))
        .await;
    assert!(wire.response().await["error"].is_object());
    wire.close().await;
}

#[tokio::test]
async fn unmatched_resource_uri_is_invalid_params_with_its_uri() {
    let (_, server) = fixture();
    let mut wire = Wire::new(server);
    for (id, uri) in [(1, "items://tasks"), (2, "lists://tasks/items")] {
        wire.send(id, "resources/read", json!({"uri":uri})).await;
        let error = &wire.response().await["error"];
        assert_eq!(error["code"], -32602, "{error}");
        assert_eq!(error["message"], "resource not found");
        assert_eq!(error["data"], json!({"uri":uri}));
    }
    wire.close().await;
}

#[tokio::test]
async fn pagination_is_bounded_and_cursors_are_checked() {
    let mut contribution = Contribution::new("probe");
    for index in 0..12 {
        let mut op = descriptor(&format!("probe.get{index:02}"));
        op.description = "x".repeat(3000);
        contribution =
            contribution.operation(op, |_: Call| async { Ok(Outcome::new(json!(null))) });
    }
    let bounds = Bounds {
        message_bytes: 8192,
        schema_bytes: 8192,
        ..Bounds::default()
    };
    let set = compose([contribution], bounds).unwrap();
    let mut wire = Wire::new(Server::new(set, auth()).unwrap());
    let mut cursor = None;
    let mut names = Vec::new();
    let mut pages = 0;
    loop {
        pages += 1;
        let page = wire
            .result(pages, "tools/list", json!({"cursor":cursor}))
            .await;
        assert!(page.to_string().len() < 8192);
        names.extend(
            page["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_owned()),
        );
        cursor = page.get("nextCursor").cloned();
        if cursor.is_none() {
            break;
        }
    }
    assert!(pages > 1);
    assert_eq!(names.len(), 14);
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted, names);
    wire.send(90, "tools/list", json!({"cursor":"invalid"}))
        .await;
    assert_eq!(wire.response().await["error"]["code"], -32602);
    wire.close().await;
}

#[tokio::test]
async fn frame_limits_include_encoded_result_and_oversized_input_recovers() {
    let op = descriptor("probe.large");
    let contribution = Contribution::new("probe").operation(op, |_: Call| async {
        Ok(Outcome::new(json!({"text":"x".repeat(8192)})))
    });
    let set = compose(
        [contribution],
        Bounds {
            message_bytes: 8192,
            schema_bytes: 8192,
            ..Bounds::default()
        },
    )
    .unwrap();
    let mut wire = Wire::new(Server::new(set, auth()).unwrap());
    // Bounded decoding discards an entire oversized line, then resumes at the next.
    wire.input
        .write_all(format!("{}\n", "x".repeat(16384)).as_bytes())
        .await
        .unwrap();
    let result = wire
        .result(1, "tools/call", json!({"name":"probe.large"}))
        .await;
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"]["code"], "result_too_large");
    assert_eq!(result["structuredContent"]["evidence"], "uncertain");
    wire.close().await;
}

#[tokio::test]
async fn content_null_and_boolean_output_schema_retain_their_meaning() {
    let mut op = descriptor("probe.content");
    op.title = Some("Contents".into());
    op.output = Some(true.into());
    let contribution = Contribution::new("probe").operation(op, |_: Call| async {
        Ok(Outcome {
            result: Some(Value::Null),
            content: Some(vec![
                json!({"type":"text","text":"Text"}),
                json!({"type":"image","data":"AAAA","mimeType":"image/png"}),
                json!({"type":"resource_link","uri":"https://example.invalid/audio","name":"https://example.invalid/audio","mimeType":"audio/wav"}),
            ]),
            is_error: true,
            evidence: clapham::Evidence::Completed,
        })
    });
    let set = compose([contribution], Bounds::default()).unwrap();
    let mut wire = Wire::new(Server::new(set, auth()).unwrap());
    let catalogue = wire.result(1, "tools/list", json!({})).await;
    let tool = catalogue["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "probe.content")
        .unwrap();
    assert_eq!(tool["title"], "Contents");
    assert_eq!(tool["outputSchema"], json!({}));
    let result = wire
        .result(2, "tools/call", json!({"name":"probe.content"}))
        .await;
    assert_eq!(result.get("structuredContent"), Some(&Value::Null));
    assert_eq!(result["isError"], true);
    assert_eq!(result["content"][1]["data"], "AAAA");
    assert_eq!(result["content"][2]["type"], "resource_link");
    wire.close().await;
}

#[tokio::test]
async fn oversized_refusal_closes_instead_of_changing_its_code() {
    let mut op = descriptor("probe.refusal");
    op.refusals
        .insert("original_code".into(), clapham::Category::Conflict);
    let contribution = Contribution::new("probe").operation(op, |_: Call| async {
        Err(clapham::Refusal::new(
            "original_code",
            clapham::Category::Conflict,
            "x".repeat(8192),
        ))
    });
    let set = compose(
        [contribution],
        Bounds {
            message_bytes: 8192,
            schema_bytes: 8192,
            ..Bounds::default()
        },
    )
    .unwrap();
    let mut wire = Wire::new(Server::new(set, auth()).unwrap());
    wire.send(1, "tools/call", json!({"name":"probe.refusal"}))
        .await;
    let mut line = String::new();
    assert_eq!(wire.output.read_line(&mut line).await.unwrap(), 0);
    wire.close().await;
}

#[test]
fn unsupported_resource_templates_refuse_before_serving() {
    for uri in ["lists://{+id}", "lists://{id}{name}", "lists://{id}.json"] {
        let mut op = descriptor("probe.resource");
        op.input =
            json!({"type":"object","properties":{"id":{"type":"string"},"name":{"type":"string"}}})
                .as_object()
                .unwrap()
                .clone();
        let contribution = Contribution::new("probe")
            .operation(op, |_: Call| async { Ok(Outcome::new(Value::Null)) });
        let set = compose([contribution], Bounds::default()).unwrap();
        assert_eq!(
            Server::new(set, auth())
                .unwrap()
                .resources([("probe.resource", uri)])
                .unwrap_err()
                .code,
            "mcp_configuration"
        );
    }
}

#[tokio::test]
async fn query_resource_templates_read_with_and_without_parameters() {
    let mut op = descriptor("probe.item");
    op.input = json!({
        "type":"object",
        "properties":{
            "list_id":{"type":"string"},
            "id":{"type":"string"},
            "store":{"type":"object","additionalProperties":{"type":"string"}}
        },
        "required":["list_id","id"],
        "additionalProperties":false
    })
    .as_object()
    .unwrap()
    .clone();
    let contribution = Contribution::new("probe").operation(op.clone(), |call: Call| async move {
        Ok(Outcome::new(call.input))
    });
    let set = compose([contribution], Bounds::default()).unwrap();
    let template = "probe://{list_id}/{id}{?store*}";
    let mut wire = Wire::new(
        Server::new(set, auth())
            .unwrap()
            .resources([("probe.item", template)])
            .unwrap(),
    );
    let listed = wire.result(1, "resources/templates/list", json!({})).await;
    assert_eq!(listed["resourceTemplates"][0]["uriTemplate"], template);
    for (id, uri, expected) in [
        (
            2,
            "probe://tasks/a?shelf=top&bin=b%2F2",
            json!({"list_id":"tasks","id":"a","store":{"shelf":"top","bin":"b/2"}}),
        ),
        (3, "probe://tasks/a", json!({"list_id":"tasks","id":"a"})),
    ] {
        let read = wire.result(id, "resources/read", json!({"uri":uri})).await;
        assert_eq!(read["contents"][0]["uri"], uri);
        let text = read["contents"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), expected);
    }
    for (id, uri) in [
        (4, "probe://tasks/a?shelf"),
        (5, "probe://tasks/a?shelf=a+b"),
    ] {
        wire.send(id, "resources/read", json!({"uri":uri})).await;
        assert!(wire.response().await["error"].is_object(), "{uri}");
    }
    wire.close().await;
    for template in [
        "probe://{list_id}{?id}",
        "probe://{list_id}/{id}{?store}",
        "probe://{list_id}/{id}{?absent}",
    ] {
        let contribution = Contribution::new("probe").operation(op.clone(), |_: Call| async {
            Ok(Outcome::new(Value::Null))
        });
        let set = compose([contribution], Bounds::default()).unwrap();
        assert_eq!(
            Server::new(set, auth())
                .unwrap()
                .resources([("probe.item", template)])
                .unwrap_err()
                .code,
            "mcp_configuration",
            "{template}"
        );
    }
}

#[tokio::test]
async fn describe_admission_is_required_for_discovery_but_does_not_disable_calls() {
    for (decision, code) in [
        (clapham::Admission::Deny, "not_admitted"),
        (clapham::Admission::Pending, "admission_pending"),
    ] {
        let handle = ListsHandle::new();
        handle.create_list("tasks", "Tasks").unwrap();
        let set = compose_with_options(
            handle.contributions(),
            Bounds::default(),
            ComposeOptions {
                gate: Arc::new(move |_: &OAuthContext, op: &Operation| {
                    if op.name.as_str() == "clapham.describe" {
                        decision
                    } else {
                        clapham::Admission::Allow
                    }
                }),
                ..ComposeOptions::default()
            },
        )
        .unwrap();
        let mut wire = Wire::new(
            Server::new(set, auth())
                .unwrap()
                .resources(clapham_conformance::LIST_RESOURCES.iter().copied())
                .unwrap()
                .select(["lists.get"])
                .unwrap(),
        );
        for (index, method) in [
            "server/discover",
            "tools/list",
            "resources/list",
            "resources/templates/list",
            "resources/read",
        ]
        .into_iter()
        .enumerate()
        {
            wire.send(
                index as u64,
                method,
                if method == "resources/read" {
                    json!({"uri":"lists://tasks"})
                } else {
                    json!({})
                },
            )
            .await;
            let response = wire.response().await;
            assert_eq!(
                response["error"]["data"]["code"], code,
                "{method}: {response}"
            );
        }
        let result = wire
            .result(
                10,
                "tools/call",
                json!({"name":"lists.get","arguments":{"id":"tasks"}}),
            )
            .await;
        assert_eq!(result["structuredContent"]["name"], "Tasks");
        wire.close().await;
    }
}

#[tokio::test]
async fn oversized_resource_result_returns_refusal_and_keeps_connection_usable() {
    let op = descriptor("probe.large");
    let contribution = Contribution::new("probe").operation(op, |_: Call| async {
        Ok(Outcome::new(json!({"text":"x".repeat(8192)})))
    });
    let set = compose(
        [contribution],
        Bounds {
            message_bytes: 8192,
            schema_bytes: 8192,
            ..Bounds::default()
        },
    )
    .unwrap();
    let mut wire = Wire::new(
        Server::new(set, auth())
            .unwrap()
            .resources([("probe.large", "probe://large")])
            .unwrap(),
    );
    let result = wire
        .result(1, "resources/read", json!({"uri":"probe://large"}))
        .await;
    let refusal: Value =
        serde_json::from_str(result["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(refusal["code"], "result_too_large");
    assert_eq!(refusal["category"], "usage");
    assert_eq!(refusal["evidence"], "uncertain");
    let next = wire
        .result(2, "tools/call", json!({"name":"clapham.version"}))
        .await;
    assert_eq!(next["isError"], false);
    wire.close().await;
}

#[tokio::test]
async fn resource_error_outcomes_retain_content_and_error_flag() {
    let op = descriptor("probe.error");
    let contribution = Contribution::new("probe").operation(op, |_: Call| async {
        Ok(Outcome {
            result: Some(json!({"reason":"unavailable"})),
            content: Some(vec![json!({"type":"text","text":"Details"})]),
            is_error: true,
            evidence: clapham::Evidence::Completed,
        })
    });
    let set = compose([contribution], Bounds::default()).unwrap();
    let mut wire = Wire::new(
        Server::new(set, auth())
            .unwrap()
            .resources([("probe.error", "probe://error")])
            .unwrap(),
    );
    let result = wire
        .result(1, "resources/read", json!({"uri":"probe://error"}))
        .await;
    let outcome: Value =
        serde_json::from_str(result["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(outcome["is_error"], true);
    assert_eq!(outcome["result"]["reason"], "unavailable");
    assert_eq!(outcome["content"][0]["text"], "Details");
    wire.close().await;
}

#[tokio::test]
async fn cancelled_request_id_cannot_be_reused_on_the_connection() {
    let (handle, server) = fixture();
    let mut held = handle.hold("lists.get").unwrap();
    let mut wire = Wire::new(server);
    wire.send(
        1,
        "tools/call",
        json!({"name":"lists.get","arguments":{"id":"tasks"}}),
    )
    .await;
    assert!(held.entered().await);
    wire.raw(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}))
        .await;
    wire.send(1, "tools/call", json!({"name":"clapham.version"}))
        .await;
    let mut line = String::new();
    assert_eq!(wire.output.read_line(&mut line).await.unwrap(), 0);
    assert!(!held.release());
    wire.close().await;
}

#[test]
fn equivalent_resource_template_shapes_refuse_before_serving() {
    let mut contribution = Contribution::new("probe");
    for (name, variable) in [("probe.first", "id"), ("probe.second", "name")] {
        let mut op = descriptor(name);
        op.input = json!({"type":"object","properties":{variable:{"type":"string"}}})
            .as_object()
            .unwrap()
            .clone();
        contribution =
            contribution.operation(op, |_: Call| async { Ok(Outcome::new(Value::Null)) });
    }
    let set = compose([contribution], Bounds::default()).unwrap();
    assert_eq!(
        Server::new(set, auth())
            .unwrap()
            .resources([
                ("probe.first", "probe://{id}"),
                ("probe.second", "probe://{name}")
            ])
            .unwrap_err()
            .code,
        "mcp_configuration"
    );
}

#[tokio::test]
async fn resource_discovery_does_not_describe_unrelated_tools() {
    use std::sync::Mutex;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let handle = ListsHandle::new();
    handle.create_list("tasks", "Tasks").unwrap();
    let set = compose_with_options(
        handle.contributions(),
        Bounds::default(),
        ComposeOptions {
            gate: Arc::new(move |_: &OAuthContext, op: &Operation| {
                seen.lock().unwrap().push(op.name.to_string());
                clapham::Admission::Allow
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    let mut wire = Wire::new(
        Server::new(set, auth())
            .unwrap()
            .resources(clapham_conformance::LIST_RESOURCES.iter().copied())
            .unwrap(),
    );
    wire.result(1, "resources/read", json!({"uri":"lists://tasks"}))
        .await;
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .all(|name| ["clapham.describe", "lists.list", "lists.get"].contains(&name.as_str()))
    );
    wire.close().await;
}

fn oauth_context(subject: impl Into<String>, scopes: &[&str]) -> clapham::OAuthContext {
    clapham::OAuthContext::from_verified(
        "https://identity.example.com",
        "https://lists.example.com",
        subject,
        scopes.iter().copied(),
    )
}

/// Probe operations with long descriptions, so a small message bound forces several pages,
/// under a gate that records each operation it is asked about and denies those in `denied`.
fn counted(
    names: &[String],
    bounds: Bounds,
    denied: Arc<Mutex<Vec<String>>>,
) -> (clapham::ComposedSet, Arc<Mutex<Vec<String>>>) {
    let mut contribution = Contribution::new("probe");
    for name in names {
        let mut op = descriptor(name);
        op.description = "x".repeat(3000);
        contribution =
            contribution.operation(op, |_: Call| async { Ok(Outcome::new(json!(null))) });
    }
    let checked = Arc::new(Mutex::new(Vec::new()));
    let seen = checked.clone();
    let set = compose_with_options(
        [contribution],
        bounds,
        ComposeOptions {
            gate: Arc::new(move |_: &OAuthContext, op: &Operation| {
                if op.name.as_str() != "clapham.describe" {
                    seen.lock().unwrap().push(op.name.to_string());
                }
                if denied.lock().unwrap().contains(&op.name.to_string()) {
                    clapham::Admission::Deny
                } else {
                    clapham::Admission::Allow
                }
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    (set, checked)
}

fn small() -> Bounds {
    Bounds {
        message_bytes: 8192,
        schema_bytes: 8192,
        ..Bounds::default()
    }
}

fn probes(count: usize) -> Vec<String> {
    (0..count)
        .map(|index| format!("probe.get{index:02}"))
        .collect()
}

/// Every page of `method`, from a first request with `params`.
async fn pages(wire: &mut Wire, method: &str, params: Value, key: &str) -> (Vec<Value>, usize) {
    let mut items = Vec::new();
    let mut cursor: Option<Value> = None;
    let mut pages = 0;
    loop {
        pages += 1;
        let request = match &cursor {
            None => params.clone(),
            Some(cursor) => json!({"cursor":cursor}),
        };
        let page = wire.result(pages as u64, method, request).await;
        items.extend(page[key].as_array().unwrap().iter().cloned());
        cursor = page.get("nextCursor").cloned();
        if cursor.is_none() {
            return (items, pages);
        }
    }
}

#[tokio::test]
async fn discovery_declares_capabilities_without_describing_every_operation() {
    let (set, checked) = counted(&probes(50), Bounds::default(), Default::default());
    let mut wire = Wire::new(Server::new(set, auth()).unwrap());
    let discovered = wire.result(1, "server/discover", json!({})).await;
    let extensions = &discovered["capabilities"]["extensions"];
    assert!(
        extensions.get(CATALOGUE_EXTENSION).is_some(),
        "{discovered}"
    );
    assert!(extensions.get(RESOLVE_EXTENSION).is_some(), "{discovered}");
    assert!(discovered["capabilities"].get("tools").is_some());
    assert!(
        checked.lock().unwrap().len() <= 1,
        "{:?}",
        checked.lock().unwrap()
    );
    // A connection that only discovered ends without initialising; drop it.
    drop(wire);
}

#[tokio::test]
async fn discovery_reports_the_application_identity_or_clapham() {
    let application = ApplicationInfo {
        name: "lists".into(),
        version: "2.0.0".into(),
    };
    for (application, name, version) in [
        (Some(application), "lists", "2.0.0"),
        (None, "clapham", env!("CARGO_PKG_VERSION")),
    ] {
        let set = compose_with_options(
            [],
            Bounds::default(),
            ComposeOptions {
                application,
                ..ComposeOptions::default()
            },
        )
        .unwrap();
        let mut wire = Wire::new(Server::new(set, auth()).unwrap());
        let discovered = wire.result(1, "server/discover", json!({})).await;
        let info = &discovered["_meta"]["io.modelcontextprotocol/serverInfo"];
        assert_eq!(
            (info["name"].as_str(), info["version"].as_str()),
            (Some(name), Some(version)),
            "{discovered}"
        );
        // A connection that only discovered ends without initialising; drop it.
        drop(wire);
    }
}

#[tokio::test]
async fn a_paged_catalogue_consults_the_gate_once_per_operation() {
    for (method, key) in [(CATALOGUE_EXTENSION, "operations"), ("tools/list", "tools")] {
        let (set, checked) = counted(&probes(12), small(), Default::default());
        let mut wire = Wire::new(Server::new(set, auth()).unwrap());
        let (items, pages) = pages(&mut wire, method, json!({}), key).await;
        assert!(pages > 2, "{method}: {pages} pages");
        assert_eq!(items.len(), 14, "{method}");
        let mut seen = checked.lock().unwrap().clone();
        let total = seen.len();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), total, "{method}: {:?}", checked.lock().unwrap());
        wire.close().await;
    }
}

#[tokio::test]
async fn a_gate_change_between_pages_repeats_no_operation_and_skips_no_admitted_one() {
    let denied = Arc::new(Mutex::new(Vec::new()));
    let (set, _) = counted(&probes(12), small(), denied.clone());
    let mut wire = Wire::new(Server::new(set, auth()).unwrap());
    let first = wire.result(1, CATALOGUE_EXTENSION, json!({})).await;
    let mut names: Vec<String> = first["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|op| op["name"].as_str().unwrap().to_owned())
        .collect();
    // Deny an operation that the first page did not reach.
    denied.lock().unwrap().push("probe.get11".into());
    let mut cursor = first["nextCursor"].clone();
    let mut id = 2;
    while !cursor.is_null() {
        let page = wire
            .result(id, CATALOGUE_EXTENSION, json!({"cursor":cursor}))
            .await;
        names.extend(
            page["operations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|op| op["name"].as_str().unwrap().to_owned()),
        );
        cursor = page.get("nextCursor").cloned().unwrap_or(Value::Null);
        id += 1;
    }
    let mut expected: Vec<String> = ["clapham.describe", "clapham.version"]
        .into_iter()
        .map(str::to_owned)
        .chain(probes(11))
        .collect();
    expected.sort();
    assert_eq!(names, expected);
    wire.close().await;
}

#[tokio::test]
async fn a_cursor_from_another_selection_is_stale() {
    let (set, _) = counted(&probes(12), small(), Default::default());
    let mut wire = Wire::new(Server::new(set.clone(), auth()).unwrap());
    let first = wire.result(1, CATALOGUE_EXTENSION, json!({})).await;
    let cursor = first["nextCursor"].clone();
    assert!(cursor.is_string());
    wire.close().await;
    let mut other = Wire::new(
        Server::new(set, auth())
            .unwrap()
            .select(["probe.get00", "probe.get11"])
            .unwrap(),
    );
    other
        .send(2, CATALOGUE_EXTENSION, json!({"cursor":cursor}))
        .await;
    assert_eq!(other.response().await["error"]["code"], -32602);
    other.close().await;
}

#[tokio::test]
async fn resolve_returns_the_deepest_admitted_node_and_pages_its_children() {
    let denied = Arc::new(Mutex::new(vec!["probe.get05".to_owned()]));
    let (set, checked) = counted(&probes(12), small(), denied);
    let mut wire = Wire::new(Server::new(set, auth()).unwrap());
    let leaf = wire
        .result(
            1,
            RESOLVE_EXTENSION,
            json!({"path":["probe","get03","value","--flag"]}),
        )
        .await;
    assert_eq!(leaf["depth"], 2);
    assert_eq!(leaf["operation"]["name"], "probe.get03");
    assert_eq!(leaf["children"], json!([]));
    let hidden = wire
        .result(2, RESOLVE_EXTENSION, json!({"path":["probe","get05"]}))
        .await;
    assert_eq!(hidden["depth"], 1);
    assert!(hidden.get("operation").is_none());
    checked.lock().unwrap().clear();
    let (children, pages) = pages(
        &mut wire,
        RESOLVE_EXTENSION,
        json!({"path":["probe"]}),
        "children",
    )
    .await;
    assert!(pages > 1);
    let segments: Vec<_> = children
        .iter()
        .map(|child| child["segment"].as_str().unwrap().to_owned())
        .collect();
    let expected: Vec<String> = (0..12)
        .filter(|index| *index != 5)
        .map(|index| format!("get{index:02}"))
        .collect();
    assert_eq!(segments, expected);
    assert_eq!(children[0]["operation"], true);
    assert_eq!(children[0]["description"], "x".repeat(3000));
    let mut seen = checked.lock().unwrap().clone();
    let total = seen.len();
    seen.sort();
    seen.dedup();
    // Locating the node checks its first admitted operation, which is also its first child;
    // every other operation is checked once across the pages.
    assert_eq!(total, seen.len() + 1, "{:?}", checked.lock().unwrap());
    let root = wire.result(20, RESOLVE_EXTENSION, json!({"path":[]})).await;
    assert_eq!(root["depth"], 0);
    let roots: Vec<_> = root["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|child| child["segment"].as_str().unwrap())
        .collect();
    assert_eq!(roots, ["clapham", "probe"]);
    wire.close().await;
}

#[tokio::test]
async fn a_denied_describe_refuses_resolve_as_it_refuses_the_catalogue() {
    let allowed = Arc::new(AtomicBool::new(false));
    let state = allowed.clone();
    let set = compose_with_options(
        [
            Contribution::new("probe").operation(descriptor("probe.get"), |_: Call| async {
                Ok(Outcome::new(json!(null)))
            }),
        ],
        Bounds::default(),
        ComposeOptions {
            gate: Arc::new(move |_: &OAuthContext, op: &Operation| {
                if op.name.as_str() == "clapham.describe" && !state.load(Ordering::SeqCst) {
                    clapham::Admission::Deny
                } else {
                    clapham::Admission::Allow
                }
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    let mut wire = Wire::new(Server::new(set, auth()).unwrap());
    wire.send(1, RESOLVE_EXTENSION, json!({"path":["probe"]}))
        .await;
    assert_eq!(
        wire.response().await["error"]["data"]["code"],
        "not_admitted"
    );
    allowed.store(true, Ordering::SeqCst);
    let resolved = wire
        .result(2, RESOLVE_EXTENSION, json!({"path":["probe"]}))
        .await;
    assert_eq!(resolved["depth"], 1);
    wire.close().await;
}
