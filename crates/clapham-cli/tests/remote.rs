//! A command line over a service's catalogue reads only the node its arguments name.

use std::io;
use std::sync::{Arc, Mutex};

use clapham::{
    Bounds, Cancellation, Category, Operation, Outcome, RecordSink, Refusal, Resolution,
};
use clapham_cli::{Backend, BackendFuture, Cli, CliError, Invocation, RemoteCli};
use futures_executor::block_on;
use serde_json::{Value, json};

fn operation(name: &str, title: &str, input: Value) -> Operation {
    serde_json::from_value(json!({
        "name": name, "title": title, "description": format!("Run {name}."),
        "input": input, "effect": "query", "locality": "workspace",
        "idempotent": true, "open_world": false, "positional": ["value"]
    }))
    .unwrap()
}

fn text() -> Value {
    json!({"type":"object","properties":{"value":{"type":"string","description":"The text."}}})
}

fn catalogue() -> Vec<Operation> {
    let mut describe = operation(
        "clapham.describe",
        "Describe operations",
        json!({"type":"object","properties":{"value":{"type":"string"}}}),
    );
    describe.positional.clear();
    vec![
        describe,
        operation("lists.document.edit", "Edit a document", text()),
        operation("lists.document.read", "Read a document", text()),
        operation("lists.read", "Read a list", text()),
        // Composition would refuse this schema; only its own invocation compiles it.
        operation(
            "lists.broken",
            "Use a schema that does not compile",
            json!({"type":"object","properties":{"value":{"type":42}}}),
        ),
        operation("items.read", "Read an item", text()),
    ]
}

/// A service that answers from a fixed catalogue and records each request it receives.
#[derive(Debug, Clone)]
struct Scripted {
    catalogue: Vec<Operation>,
    requests: Arc<Mutex<Vec<String>>>,
    calls: Arc<Mutex<Vec<Invocation>>>,
}

impl Scripted {
    fn new(catalogue: Vec<Operation>) -> Self {
        Self {
            catalogue,
            requests: Default::default(),
            calls: Default::default(),
        }
    }
    fn requests(&self) -> Vec<String> {
        std::mem::take(&mut *self.requests.lock().unwrap())
    }
}

impl Backend for Scripted {
    fn catalogue(&self) -> BackendFuture<'_, Vec<Operation>> {
        self.requests.lock().unwrap().push("catalogue".into());
        Box::pin(async { Ok(self.catalogue.clone()) })
    }
    fn resolve(&self, path: Vec<String>) -> BackendFuture<'_, Resolution> {
        self.requests
            .lock()
            .unwrap()
            .push(format!("resolve {}", path.join(" ")));
        Box::pin(async move { Ok(Resolution::from_catalogue(self.catalogue.clone(), &path)) })
    }
    fn call(
        &self,
        invocation: Invocation,
        _: RecordSink,
        _: Cancellation,
    ) -> BackendFuture<'_, Outcome> {
        let input = invocation.input.clone();
        self.calls.lock().unwrap().push(invocation);
        Box::pin(async move { Ok(Outcome::new(json!({"input":input}))) })
    }
}

/// A service that leaves resolution to the trait's default.
#[derive(Debug, Clone)]
struct Listing(Scripted);

impl Backend for Listing {
    fn catalogue(&self) -> BackendFuture<'_, Vec<Operation>> {
        self.0.catalogue()
    }
    fn call(
        &self,
        invocation: Invocation,
        records: RecordSink,
        cancel: Cancellation,
    ) -> BackendFuture<'_, Outcome> {
        self.0.call(invocation, records, cancel)
    }
}

fn connect(backend: impl Backend + 'static) -> RemoteCli {
    block_on(Cli::connect("app", backend, Bounds::default())).unwrap()
}

fn parse(cli: &RemoteCli, args: &[&str]) -> Result<Invocation, CliError> {
    block_on(cli.parse_from(args.iter().copied(), io::empty()))
}

fn help(cli: &RemoteCli, args: &[&str]) -> String {
    match parse(cli, args) {
        Err(CliError::Help(text)) => text,
        other => panic!("expected help for {args:?}: {other:?}"),
    }
}

fn refusal(result: Result<Invocation, CliError>) -> Refusal {
    match result {
        Err(CliError::Refusal(refusal)) => refusal,
        other => panic!("expected a refusal: {other:?}"),
    }
}

#[test]
fn connecting_reads_nothing_and_an_invocation_resolves_only_its_command() {
    let backend = Scripted::new(catalogue());
    let cli = connect(backend.clone());
    assert_eq!(backend.requests(), Vec::<String>::new());
    let invocation = parse(
        &cli,
        &[
            "app", "--format", "json", "--yes", "lists", "document", "edit", "text",
        ],
    )
    .unwrap();
    assert_eq!(invocation.name, "lists.document.edit");
    assert_eq!(invocation.input, json!({"value":"text"}));
    assert_eq!(invocation.output.format, clapham_cli::Format::Json);
    assert!(invocation.yes);
    assert_eq!(backend.requests(), ["resolve lists document edit text"]);
}

#[test]
fn an_invocation_compiles_only_the_input_schema_of_the_operation_it_runs() {
    let backend = Scripted::new(catalogue());
    let cli = connect(backend);
    let invocation = parse(&cli, &["app", "lists", "read", "tasks"]).unwrap();
    assert_eq!(invocation.name, "lists.read");
    // An unrecognised property type binds as JSON, so the value reaches the schema.
    let refused = refusal(parse(&cli, &["app", "lists", "broken", "\"tasks\""]));
    assert_eq!(refused.code, "cli_configuration");
}

#[test]
fn group_help_lists_the_children_with_their_titles() {
    let backend = Scripted::new(catalogue());
    let cli = connect(backend.clone());
    let text = help(&cli, &["app", "lists", "--help"]);
    for expected in ["broken", "document", "read", "Read a list"] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    assert!(!text.contains("items"), "{text}");
    assert_eq!(backend.requests(), ["resolve lists"]);
    let refused = refusal(parse(&cli, &["app", "lists"]));
    assert_eq!(refused.code, "usage");
    let refused = refusal(parse(&cli, &["app", "lists", "missing"]));
    assert_eq!(refused.code, "usage");
}

#[test]
fn root_help_lists_namespaces_built_in_commands_and_the_describe_alias() {
    let backend = Scripted::new(catalogue());
    let cli = connect(backend.clone());
    let text = help(&cli, &["app", "--help"]);
    for expected in ["clapham", "completions", "describe", "items", "lists"] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    assert_eq!(backend.requests(), ["resolve ", "resolve clapham describe"]);
    // Help ends the command path wherever it appears.
    let text = help(&cli, &["app", "--help", "lists"]);
    assert!(text.contains("items"), "{text}");
}

#[test]
fn describe_runs_the_served_describe_operation() {
    let backend = Scripted::new(catalogue());
    let cli = connect(backend.clone());
    let invocation = parse(&cli, &["app", "describe", "--value", "lists.read"]).unwrap();
    assert_eq!(invocation.name, "clapham.describe");
    assert_eq!(invocation.input, json!({"value":"lists.read"}));
    assert_eq!(
        backend.requests(),
        ["resolve clapham describe", "resolve describe"]
    );
}

#[test]
fn a_served_namespace_named_for_a_built_in_command_refuses_as_configuration() {
    let mut served = catalogue();
    served.push(operation("describe.read", "Read a description", text()));
    let cli = connect(Scripted::new(served));
    for args in [&["app", "describe"][..], &["app", "--help"]] {
        assert_eq!(
            refusal(parse(&cli, args)).code,
            "cli_configuration",
            "{args:?}"
        );
    }
}

#[test]
fn completions_read_the_whole_catalogue() {
    let backend = Scripted::new(catalogue());
    let cli = connect(backend.clone());
    let script = help(&cli, &["app", "completions", "bash"]);
    assert!(script.contains("document"), "{script}");
    assert_eq!(backend.requests(), ["catalogue"]);
    let script = block_on(cli.completions(clapham_cli::Shell::Zsh)).unwrap();
    assert!(script.contains("items"));
}

#[test]
fn a_root_namespace_resolves_its_commands_from_the_top_level() {
    let backend = Scripted::new(catalogue());
    let cli = connect(backend.clone()).with_root("lists").unwrap();
    let invocation = parse(&cli, &["app", "document", "edit", "text"]).unwrap();
    assert_eq!(invocation.name, "lists.document.edit");
    assert_eq!(invocation.input, json!({"value":"text"}));
    assert_eq!(
        backend.requests(),
        ["resolve lists document edit text", "resolve document"]
    );
    for (args, expected) in [
        (&["app", "lists", "read", "text"][..], "lists.read"),
        (&["app", "items", "read", "text"], "items.read"),
        (
            &["app", "describe", "--value", "lists.read"],
            "clapham.describe",
        ),
    ] {
        assert_eq!(parse(&cli, args).unwrap().name, expected, "{args:?}");
    }
    let text = help(&cli, &["app", "--help"]);
    for expected in ["broken", "document", "items", "describe"] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    let text = help(&cli, &["app", "document", "--help"]);
    assert!(text.contains("Edit a document"), "{text}");
    let command = block_on(cli.command()).unwrap();
    assert!(command.find_subcommand("lists").unwrap().is_hide_set());
    let script = block_on(cli.completions(clapham_cli::Shell::Bash)).unwrap();
    assert!(script.contains("document"), "{script}");
    assert!(!script.contains("lists"), "{script}");
}

#[test]
fn a_root_namespace_command_named_for_another_top_level_command_refuses_when_read() {
    for (name, args) in [
        ("lists.items.read", &["app", "items", "read", "text"][..]),
        ("lists.describe", &["app", "describe"]),
        ("lists.lists.read", &["app", "lists", "read", "text"]),
    ] {
        let mut served = catalogue();
        served.push(operation(name, "Collide", text()));
        let cli = connect(Scripted::new(served)).with_root("lists").unwrap();
        for args in [args, &["app", "--help"]] {
            assert_eq!(
                refusal(parse(&cli, args)).code,
                "cli_configuration",
                "{name} {args:?}"
            );
        }
        let refused = block_on(cli.completions(clapham_cli::Shell::Bash)).unwrap_err();
        assert_eq!(refused.code, "cli_configuration", "{name}");
    }
    let refused = connect(Scripted::new(catalogue()))
        .with_root("lists.document")
        .unwrap_err();
    assert_eq!(refused.code, "cli_configuration");
}

/// The catalogue without the `clapham` namespace, with `extra` added.
fn without_clapham(extra: &[&str]) -> Vec<Operation> {
    let mut served: Vec<_> = catalogue()
        .into_iter()
        .filter(|operation| operation.name.namespace() != Some("clapham"))
        .collect();
    for name in extra {
        let mut added = catalogue().remove(0);
        if name.ends_with(".describe") {
            added.name = name.parse().unwrap();
            added.description = format!("Run {name}.");
        } else {
            added = operation(name, "Read a description", text());
        }
        served.push(added);
    }
    served
}

#[test]
fn describe_is_an_ordinary_command_while_the_service_does_not_serve_clapham_describe() {
    let cli = connect(Scripted::new(without_clapham(&["lists.describe"])))
        .with_root("lists")
        .unwrap();
    let text = help(&cli, &["app", "--help"]);
    assert!(text.contains("describe"), "{text}");
    assert!(!text.contains("clapham"), "{text}");
    assert_eq!(
        parse(&cli, &["app", "describe"]).unwrap().name,
        "lists.describe"
    );
    let cli = connect(Scripted::new(without_clapham(&["describe.read"])));
    assert_eq!(
        parse(&cli, &["app", "describe", "read", "text"])
            .unwrap()
            .name,
        "describe.read"
    );
    assert!(help(&cli, &["app", "--help"]).contains("describe"));
    let cli = connect(Scripted::new(without_clapham(&[
        "lists.describe",
        "describe.read",
    ])))
    .with_root("lists")
    .unwrap();
    for args in [&["app", "describe"][..], &["app", "--help"]] {
        assert_eq!(
            refusal(parse(&cli, args)).code,
            "cli_configuration",
            "{args:?}"
        );
    }
}

#[test]
fn a_prepared_call_resolves_its_operation_and_an_unserved_one_is_never_sent() {
    let backend = Scripted::new(catalogue());
    let cli = connect(backend.clone());
    let outcome = block_on(cli.call(
        Invocation::new("lists.document.edit", json!({"value":"text"})),
        RecordSink::default(),
        Cancellation::new(),
    ))
    .unwrap();
    assert_eq!(outcome.result, Some(json!({"input":{"value":"text"}})));
    for name in ["lists.missing", "lists.document", "lists"] {
        let refused = block_on(cli.call(
            Invocation::new(name, json!({})),
            RecordSink::default(),
            Cancellation::new(),
        ))
        .unwrap_err();
        assert_eq!(
            (refused.code.as_str(), refused.category),
            ("unknown_operation", Category::NotFound),
            "{name}"
        );
    }
    assert_eq!(backend.calls.lock().unwrap().len(), 1);
    let refused = block_on(cli.call(
        Invocation::new("lists.read", json!({"value":7})),
        RecordSink::default(),
        Cancellation::new(),
    ))
    .unwrap_err();
    assert_eq!(refused.code, "invalid_input");
    assert_eq!(backend.calls.lock().unwrap().len(), 1);
}

#[test]
fn the_default_resolution_reads_the_whole_catalogue_with_the_same_result() {
    let scripted = Scripted::new(catalogue());
    let listing = connect(Listing(scripted.clone()));
    let resolving = connect(scripted.clone());
    for args in [
        &["app", "lists", "document", "read", "text"][..],
        &["app", "--help"],
        &["app", "lists", "--help"],
        &["app", "describe"],
    ] {
        assert_eq!(parse(&listing, args), parse(&resolving, args), "{args:?}");
    }
    let requests = scripted.requests();
    assert!(
        requests
            .iter()
            .filter(|request| request.as_str() == "catalogue")
            .count()
            >= 4,
        "{requests:?}"
    );
}

#[test]
fn a_resolution_refusal_is_written_to_stderr_with_its_exit_code() {
    #[derive(Debug)]
    struct Unavailable;
    impl Backend for Unavailable {
        fn catalogue(&self) -> BackendFuture<'_, Vec<Operation>> {
            Box::pin(async {
                Err(Refusal::not_dispatched(
                    "mcp_transport",
                    Category::Unavailable,
                    "the service closed",
                ))
            })
        }
        fn call(
            &self,
            _: Invocation,
            _: RecordSink,
            _: Cancellation,
        ) -> BackendFuture<'_, Outcome> {
            unreachable!("nothing resolves, so nothing is called")
        }
    }
    let cli = connect(Unavailable);
    let mut stderr = Vec::new();
    let code = block_on(cli.execute_from(
        ["app", "lists", "read"],
        io::empty(),
        Vec::new(),
        &mut stderr,
        false,
        Cancellation::new(),
    ));
    assert_eq!(code, Category::Unavailable.exit_code());
    let written: Refusal = serde_json::from_slice(&stderr).unwrap();
    assert_eq!(written.code, "mcp_transport");
}

#[test]
fn renderers_must_name_an_operation() {
    let cli = connect(Scripted::new(catalogue()));
    assert!(
        cli.clone()
            .with_renderer("lists.read", |_, _, _| String::new())
            .is_ok()
    );
    assert_eq!(
        cli.with_renderer("not a name", |_, _, _| String::new())
            .unwrap_err()
            .code,
        "cli_configuration"
    );
}
