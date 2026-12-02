//! Command generation, input binding and dispatch boundaries.

use std::io::{self, Read};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use clapham::{
    Bounds, Call, Cancellation, ComposeOptions, Contribution, Evidence, ExecutionMode, Operation,
    Outcome, RecordSink, compose_with_options,
};
use clapham_cli::{Cli, CliError};
use futures_executor::block_on;
use serde_json::{Value, json};

fn descriptor(input: Value) -> Operation {
    serde_json::from_value(json!({
        "name":"lists.document.edit", "title":"Edit a document", "description":"Apply the supplied document fields.",
        "input":input, "effect":"mutation", "locality":"workspace", "idempotent":false, "open_world":false
    })).unwrap()
}

fn fixture(operation: Operation, mode: ExecutionMode, bounds: Bounds) -> (Cli, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let set = compose_with_options(
        [
            Contribution::new("lists").operation(operation, move |call: Call| {
                count.fetch_add(1, Ordering::SeqCst);
                async move { Ok(Outcome::new(json!({"input":call.input,"auth":call.auth}))) }
            }),
        ],
        bounds,
        ComposeOptions {
            execution: mode,
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    (
        Cli::new(
            "test",
            set,
            oauth_context(
                "account",
                &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            ),
        )
        .unwrap(),
        calls,
    )
}

fn run(cli: &Cli, args: &[&str]) -> Result<Value, CliError> {
    block_on(cli.run_from(
        args,
        io::empty(),
        RecordSink::default(),
        Cancellation::new(),
    ))
    .map(|outcome| outcome.result.unwrap())
}

struct Unread;
impl Read for Unread {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("stdin must not be read")
    }
}

#[test]
fn binds_scalar_types_enums_and_json_properties_without_coercion() {
    let (cli, calls) = fixture(
        descriptor(json!({
            "type":"object", "properties":{
                "text":{"type":"string"}, "integer":{"type":"integer"}, "number":{"type":"number"},
                "enabled":{"type":"boolean"}, "mode":{"type":"string","enum":["brief","full"]},
                "values":{"type":"array","items":{"type":"integer"}}, "object":{"type":"object"}
            }, "required":["text","integer","number","enabled","mode","values","object"], "additionalProperties":false
        })),
        ExecutionMode::InProcess,
        Bounds::default(),
    );
    let outcome = run(
        &cli,
        &[
            "test",
            "lists",
            "document",
            "edit",
            "--text",
            "12",
            "--integer",
            "-7",
            "--number",
            "1.5",
            "--enabled",
            "false",
            "--mode",
            "full",
            "--values-json",
            "[1,2]",
            "--object-json",
            "{}",
        ],
    )
    .unwrap();
    assert_eq!(
        outcome["input"],
        json!({"text":"12","integer":-7,"number":1.5,"enabled":false,"mode":"full","values":[1,2],"object":{}})
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn scalar_conversion_and_missing_arguments_refuse_as_usage() {
    for (schema, value) in [
        (json!({"type":"integer"}), "no"),
        (json!({"type":"integer"}), "1.5"),
        (json!({"type":"number"}), "true"),
        (json!({"type":"number"}), "NaN"),
        (json!({"type":"boolean"}), "1"),
    ] {
        let (cli, calls) = fixture(
            descriptor(json!({"type":"object","properties":{"value":schema},"required":["value"]})),
            ExecutionMode::InProcess,
            Bounds::default(),
        );
        for args in [
            vec!["test", "lists", "document", "edit", "--value", value],
            vec!["test", "lists", "document", "edit"],
        ] {
            let error = run(&cli, &args).unwrap_err();
            assert_eq!(error.exit_code(), 2, "{error}");
            let CliError::Refusal(refusal) = error else {
                panic!("expected refusal")
            };
            assert_eq!(refusal.code, "usage");
            assert_eq!(refusal.evidence, Evidence::NotDispatched);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn positionals_keep_descriptor_order_instead_of_schema_key_order() {
    let mut operation = descriptor(
        json!({"type":"object", "properties":{"a":{"type":"integer"},"z":{"type":"string"}},"required":["z","a"]}),
    );
    operation.positional = vec!["z".into(), "a".into()];
    let (cli, _) = fixture(operation, ExecutionMode::InProcess, Bounds::default());
    let parsed = cli
        .parse_from(
            ["test", "lists", "document", "edit", "last-key", "42"],
            Unread,
        )
        .unwrap();
    assert_eq!(parsed.input, json!({"z":"last-key","a":42}));
    assert_eq!(
        cli.parse_from(
            [
                "test",
                "lists",
                "document",
                "edit",
                "--json",
                r#"{"z":"first","a":2}"#
            ],
            Unread
        )
        .unwrap()
        .input,
        json!({"z":"first","a":2})
    );
}

#[test]
fn help_uses_title_description_property_descriptions_and_effect() {
    let (cli, calls) = fixture(
        descriptor(
            json!({"type":"object","properties":{"value":{"type":"string","description":"Text to insert."}}}),
        ),
        ExecutionMode::InProcess,
        Bounds::default(),
    );
    for flag in ["--help", "-h"] {
        let error = cli
            .parse_from(["test", "lists", "document", "edit", flag], Unread)
            .unwrap_err();
        let CliError::Help(text) = error else {
            panic!("expected help")
        };
        for expected in [
            "Edit a document",
            "Apply the supplied document fields.",
            "Text to insert.",
            "Effect: mutation",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    cli.command().debug_assert();
}

#[test]
fn help_and_usage_name_every_value_instead_of_an_argument_id() {
    let (cli, _) = fixture(
        descriptor(
            json!({"type":"object","properties":{"value":{"type":"string","description":"Text to insert."}}}),
        ),
        ExecutionMode::InProcess,
        Bounds::default(),
    );
    let mut paths = vec![Vec::<String>::new()];
    let mut pending = vec![(Vec::<String>::new(), cli.command())];
    while let Some((path, command)) = pending.pop() {
        for child in command.get_subcommands() {
            let mut child_path = path.clone();
            child_path.push(child.get_name().to_owned());
            paths.push(child_path.clone());
            pending.push((child_path, child.clone()));
        }
    }
    for path in &paths {
        let args = std::iter::once("test")
            .chain(path.iter().map(String::as_str))
            .chain(["--help"]);
        let CliError::Help(text) = cli.parse_from(args, Unread).unwrap_err() else {
            panic!("expected help for {path:?}")
        };
        assert!(
            !text.contains("<cli:"),
            "argument id in help for {path:?}: {text}"
        );
        assert!(
            text.contains("--format <FORMAT>"),
            "unnamed --format for {path:?}: {text}"
        );
    }
    let CliError::Refusal(refusal) = cli.parse_from(["test", "completions"], Unread).unwrap_err()
    else {
        panic!("expected a usage refusal")
    };
    assert!(
        !refusal.message.contains("cli:"),
        "argument id in usage: {}",
        refusal.message
    );
    assert!(
        refusal.message.contains("<SHELL>"),
        "unnamed shell: {}",
        refusal.message
    );
}

#[test]
fn daemon_operations_never_run_even_in_a_daemon_composed_set() {
    for mode in [ExecutionMode::InProcess, ExecutionMode::Daemon] {
        let mut operation = descriptor(json!({"type":"object"}));
        operation.locality = clapham::Locality::Daemon;
        let (cli, calls) = fixture(operation, mode, Bounds::default());
        let CliError::Refusal(refusal) =
            run(&cli, &["test", "lists", "document", "edit"]).unwrap_err()
        else {
            panic!("expected refusal")
        };
        assert_eq!(refusal.code, "no_daemon");
        assert_eq!(refusal.evidence, Evidence::NotDispatched);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn malformed_json_is_usage_but_schema_invalid_json_keeps_invalid_input() {
    let (cli, calls) = fixture(
        descriptor(json!({"type":"object"})),
        ExecutionMode::InProcess,
        Bounds::default(),
    );
    for (document, exit) in [("{", 2), ("[]", 65), ("null", 65), ("true", 65)] {
        assert_eq!(
            cli.parse_from(
                ["test", "lists", "document", "edit", "--json", document],
                Unread
            )
            .unwrap_err()
            .exit_code(),
            exit
        );
    }
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("broken input"))
        }
    }
    assert_eq!(
        cli.parse_from(["test", "lists", "document", "edit", "--json", "-"], Broken)
            .unwrap_err()
            .exit_code(),
        2
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn local_refs_and_complex_schemas_are_bound_without_losing_validation() {
    let (cli, _) = fixture(
        descriptor(
            json!({"type":"object", "$defs":{"Count":{"type":"integer"}},"properties":{
        "count":{"$ref":"#/$defs/Count"}, "choice":{"oneOf":[{"type":"string"},{"type":"null"}]}
    },"required":["count","choice"]}),
        ),
        ExecutionMode::InProcess,
        Bounds::default(),
    );
    let invocation = cli
        .parse_from(
            [
                "test",
                "lists",
                "document",
                "edit",
                "--count",
                "4",
                "--choice-json",
                "null",
            ],
            Unread,
        )
        .unwrap();
    assert_eq!(invocation.input, json!({"count":4,"choice":null}));
    assert_eq!(
        cli.parse_from(
            [
                "test",
                "lists",
                "document",
                "edit",
                "--count",
                "no",
                "--choice-json",
                "null"
            ],
            Unread
        )
        .unwrap_err()
        .exit_code(),
        2
    );
}

#[test]
fn command_prefixes_can_be_operations_as_well_as_namespaces() {
    let mut parent = descriptor(json!({"type":"object"}));
    parent.name = "lists.document".parse().unwrap();
    let child = descriptor(json!({"type":"object"}));
    let set = clapham::compose(
        [Contribution::new("lists")
            .operation(parent, |_: Call| async {
                Ok(Outcome::new(json!("parent")))
            })
            .operation(child, |_: Call| async { Ok(Outcome::new(json!("child"))) })],
        Bounds::default(),
    )
    .unwrap();
    let cli = Cli::new(
        "test",
        set,
        oauth_context(
            "account",
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
        ),
    )
    .unwrap();
    assert_eq!(run(&cli, &["test", "lists", "document"]).unwrap(), "parent");
    assert_eq!(
        run(&cli, &["test", "lists", "document", "edit"]).unwrap(),
        "child"
    );
}

#[test]
fn invalid_bindings_return_configuration_refusals_instead_of_panicking() {
    for (name, schema, positional) in [
        ("lists..edit", json!({"type":"object"}), vec![]),
        (
            "lists.edit",
            json!({"type":"object","properties":{"json":{"type":"string"}}}),
            vec![],
        ),
        (
            "lists.edit",
            json!({"type":"object","properties":{"yes":{"type":"boolean"}}}),
            vec![],
        ),
        (
            "lists.edit",
            json!({"type":"object","properties":{"format":{"type":"string"}}}),
            vec![],
        ),
        (
            "lists.edit",
            json!({"type":"object","properties":{"data":{"type":"object"},"data-json":{"type":"string"}}}),
            vec![],
        ),
        (
            "lists.edit",
            json!({"type":"object"}),
            vec!["absent".into()],
        ),
        (
            "lists.edit",
            json!({"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}},"required":["b"]}),
            vec!["a".into(), "b".into()],
        ),
    ] {
        let mut operation = descriptor(schema);
        operation.name = name.parse().unwrap();
        operation.positional = positional;
        let set = clapham::compose(
            [Contribution::new("lists").operation(operation, |_: Call| async { unreachable!() })],
            Bounds::default(),
        )
        .unwrap();
        let refusal = Cli::new(
            "test",
            set,
            oauth_context(
                "account",
                &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            ),
        )
        .unwrap_err();
        assert_eq!(refusal.code, "cli_configuration");
    }
}

#[test]
fn cancellation_and_handler_refusals_keep_the_core_contract() {
    let (cli, calls) = fixture(
        descriptor(json!({"type":"object"})),
        ExecutionMode::InProcess,
        Bounds::default(),
    );
    let invocation = cli
        .parse_from(["test", "lists", "document", "edit"], Unread)
        .unwrap();
    let cancel = Cancellation::new();
    cancel.cancel();
    let refusal = block_on(cli.call(invocation, RecordSink::default(), cancel)).unwrap_err();
    assert_eq!(refusal.code, "cancelled");
    assert_eq!(refusal.evidence, Evidence::NotDispatched);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn integer_arguments_preserve_unsigned_precision_and_integral_json_numbers() {
    let (cli, _) = fixture(
        descriptor(json!({
            "type":"object", "properties":{"value":{"type":"integer"}}, "required":["value"]
        })),
        ExecutionMode::InProcess,
        Bounds::default(),
    );
    let parsed = cli
        .parse_from(
            [
                "test",
                "lists",
                "document",
                "edit",
                "--value",
                "18446744073709551615",
            ],
            Unread,
        )
        .unwrap();
    assert_eq!(parsed.input["value"].as_u64(), Some(u64::MAX));
    let parsed = cli
        .parse_from(
            ["test", "lists", "document", "edit", "--value", "1.0"],
            Unread,
        )
        .unwrap();
    assert_eq!(parsed.input["value"], json!(1.0));
}

#[test]
fn json_cannot_mix_with_positionals_and_unknown_arguments_are_usage() {
    let mut operation = descriptor(
        json!({"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}),
    );
    operation.positional = vec!["id".into()];
    let (cli, calls) = fixture(operation, ExecutionMode::InProcess, Bounds::default());
    for args in [
        vec![
            "test",
            "lists",
            "document",
            "edit",
            "a",
            "--json",
            r#"{"id":"b"}"#,
        ],
        vec!["test", "lists", "document", "edit", "--unknown"],
        vec!["test", "lists", "document", "absent"],
        vec!["test", "lists", "document", "edit"],
    ] {
        assert_eq!(cli.parse_from(args, Unread).unwrap_err().exit_code(), 2);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn optional_properties_stay_absent_and_whole_json_is_bounded_in_both_forms() {
    let bounds = Bounds {
        message_bytes: 8192,
        schema_bytes: 8192,
        ..Bounds::default()
    };
    let (cli, calls) = fixture(
        descriptor(
            json!({"type":"object","properties":{"value":{"type":"string","default":"example"}}}),
        ),
        ExecutionMode::InProcess,
        bounds,
    );
    assert_eq!(
        cli.parse_from(["test", "lists", "document", "edit"], Unread)
            .unwrap()
            .input,
        json!({})
    );
    let prefix = r#"{"value":""#;
    let suffix = r#""}"#;
    let at_limit = format!(
        "{prefix}{}{suffix}",
        "x".repeat(8192 - prefix.len() - suffix.len())
    );
    let oversized = format!("{at_limit} ");
    for document in [&at_limit, &oversized] {
        let results = [
            cli.parse_from(
                ["test", "lists", "document", "edit", "--json", document],
                Unread,
            ),
            cli.parse_from(
                ["test", "lists", "document", "edit", "--json", "-"],
                document.as_bytes(),
            ),
        ];
        for result in results {
            if document.len() == 8192 {
                assert_eq!(
                    result.unwrap().input["value"].as_str().unwrap().len(),
                    8192 - prefix.len() - suffix.len()
                );
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.exit_code(), 2);
                assert!(error.to_string().contains("bounds.message_bytes"));
            }
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn schema_refusals_are_carried_unchanged_for_flags_json_and_prepared_calls() {
    for (schema, flag, text, input) in [
        (
            json!({"type":"string","minLength":2}),
            "--value",
            "x",
            json!({"value":"x"}),
        ),
        (
            json!({"enum":["a","b"]}),
            "--value",
            "c",
            json!({"value":"c"}),
        ),
        (
            json!({"type":"integer","minimum":2}),
            "--value",
            "1",
            json!({"value":1}),
        ),
        (
            json!({"type":"array","items":{"type":"integer"}}),
            "--value-json",
            r#"["x"]"#,
            json!({"value":["x"]}),
        ),
    ] {
        let operation =
            descriptor(json!({"type":"object","properties":{"value":schema},"required":["value"]}));
        let set = clapham::compose(
            [Contribution::new("lists")
                .operation(operation.clone(), |_: Call| async { unreachable!() })],
            Bounds::default(),
        )
        .unwrap();
        let expected = set
            .get("lists.document.edit")
            .unwrap()
            .validate_input(&input)
            .unwrap_err();
        let (cli, calls) = fixture(operation, ExecutionMode::InProcess, Bounds::default());
        let document = input.to_string();
        let errors = [
            run(&cli, &["test", "lists", "document", "edit", flag, text]).unwrap_err(),
            cli.parse_from(
                ["test", "lists", "document", "edit", "--json", &document],
                Unread,
            )
            .unwrap_err(),
            cli.parse_from(
                ["test", "lists", "document", "edit", "--json", "-"],
                document.as_bytes(),
            )
            .unwrap_err(),
        ];
        for error in errors {
            assert_eq!(error.exit_code(), 65);
            assert_eq!(error, CliError::Refusal(expected.clone()));
        }
        // Public Invocation fields can be set without parse_from, so call must
        // apply the same schema validator before the handler is reached.
        let invocation = clapham_cli::Invocation::new("lists.document.edit", input);
        assert_eq!(
            block_on(cli.call(invocation, RecordSink::default(), Cancellation::new())).unwrap_err(),
            expected
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn built_in_command_namespaces_cannot_be_claimed_by_contributions() {
    for name in [
        "describe.read",
        "describe.document.read",
        "completions.read",
    ] {
        let namespace = name.split_once('.').unwrap().0;
        let mut operation = descriptor(json!({"type":"object"}));
        operation.name = name.parse().unwrap();
        let set =
            clapham::compose(
                [Contribution::new(namespace)
                    .operation(operation, |_: Call| async { unreachable!() })],
                Bounds::default(),
            )
            .unwrap();
        let error = Cli::new(
            "test",
            set,
            oauth_context(
                "account",
                &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            ),
        )
        .unwrap_err();
        assert_eq!(error.code, "cli_configuration");
        assert!(error.message.contains(namespace));
    }
}

#[test]
fn required_positionals_can_be_followed_by_optional_ones() {
    let mut operation = descriptor(
        json!({"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}},"required":["a"]}),
    );
    operation.positional = vec!["a".into(), "b".into()];
    let (cli, _) = fixture(operation, ExecutionMode::InProcess, Bounds::default());
    assert_eq!(
        cli.parse_from(["test", "lists", "document", "edit", "first"], Unread)
            .unwrap()
            .input,
        json!({"a":"first"})
    );
    assert_eq!(
        cli.parse_from(
            ["test", "lists", "document", "edit", "first", "second"],
            Unread
        )
        .unwrap()
        .input,
        json!({"a":"first","b":"second"})
    );
}

#[test]
fn a_type_next_to_ref_controls_the_argument_spelling_and_conversion() {
    let (cli, calls) = fixture(
        descriptor(json!({
            "type":"object", "$defs":{"Open":{}}, "properties":{
                "value":{"$ref":"#/$defs/Open","type":"integer","description":"The item count."}
            },"required":["value"]
        })),
        ExecutionMode::InProcess,
        Bounds::default(),
    );
    assert_eq!(
        cli.parse_from(
            ["test", "lists", "document", "edit", "--value", "3"],
            Unread
        )
        .unwrap()
        .input,
        json!({"value":3})
    );
    assert_eq!(
        cli.parse_from(
            ["test", "lists", "document", "edit", "--value", "false"],
            Unread
        )
        .unwrap_err()
        .exit_code(),
        2
    );
    assert!(
        cli.parse_from(["test", "lists", "document", "edit", "--help"], Unread)
            .unwrap_err()
            .to_string()
            .contains("The item count.")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// A command line over one query operation for each of `names`, each contributed under its
/// namespace and returning its own name.
fn named(names: &[&str]) -> Cli {
    named_with(names, ComposeOptions::default(), None)
}

/// [`named`], composed with `options` and selecting `selected`, or every operation.
fn named_with(names: &[&str], options: ComposeOptions, selected: Option<&[&str]>) -> Cli {
    named_select(names, options, selected).unwrap()
}

fn named_select(
    names: &[&str],
    options: ComposeOptions,
    selected: Option<&[&str]>,
) -> Result<Cli, clapham::Refusal> {
    let mut namespaces = std::collections::BTreeMap::<String, Contribution>::new();
    for name in names {
        let mut operation = descriptor(json!({"type":"object"}));
        operation.name = name.parse().unwrap();
        let namespace = operation.name.namespace().unwrap().to_owned();
        let result = json!(name);
        let contribution = namespaces
            .remove(&namespace)
            .unwrap_or_else(|| Contribution::new(namespace.clone()));
        let contribution = contribution.operation(operation, move |_: Call| {
            let result = result.clone();
            async move { Ok(Outcome::new(result)) }
        });
        namespaces.insert(namespace, contribution);
    }
    let contributions = namespaces.into_values();
    let set = compose_with_options(contributions, Bounds::default(), options).unwrap();
    let auth = oauth_context(
        "account",
        &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
    );
    match selected {
        Some(selected) => Cli::selected("test", set, selected.iter().copied(), auth),
        None => Cli::new("test", set, auth),
    }
}

#[test]
fn a_root_namespace_runs_its_commands_from_the_top_level_and_keeps_the_full_path() {
    let cli = named(&["lists.document.edit", "lists.read", "items.read"])
        .with_root("lists")
        .unwrap();
    for (args, expected) in [
        (&["test", "document", "edit"][..], "lists.document.edit"),
        (
            &["test", "lists", "document", "edit"],
            "lists.document.edit",
        ),
        (&["test", "read"], "lists.read"),
        (&["test", "items", "read"], "items.read"),
    ] {
        assert_eq!(run(&cli, args).unwrap(), expected, "{args:?}");
    }
    let command = cli.command();
    let hidden = |name: &str| {
        command
            .find_subcommand(name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .is_hide_set()
    };
    assert!(hidden("lists"));
    assert!(!hidden("document") && !hidden("items"));
    let script = cli.completions(clapham_cli::Shell::Bash);
    assert!(script.contains("document"), "{script}");
    assert!(!script.contains("lists"), "{script}");
}

#[test]
fn a_root_namespace_command_named_for_another_top_level_command_refuses() {
    for (names, collision) in [
        (&["lists.items.read", "items.read"][..], "lists.items"),
        (&["lists.describe.read"], "lists.describe"),
        (&["lists.completions"], "lists.completions"),
        (&["lists.lists.read"], "lists.lists"),
    ] {
        let error = named(names).with_root("lists").unwrap_err();
        assert_eq!(error.code, "cli_configuration", "{names:?}");
        assert!(error.message.contains(collision), "{}", error.message);
    }
    for namespace in ["lists.document", "", "a list"] {
        let error = named(&["lists.read"]).with_root(namespace).unwrap_err();
        assert_eq!(error.code, "cli_configuration", "{namespace:?}");
    }
    // A root namespace that is absent moves nothing.
    let cli = named(&["items.read"]).with_root("lists").unwrap();
    assert_eq!(run(&cli, &["test", "items", "read"]).unwrap(), "items.read");
}

#[test]
fn a_selection_limits_the_commands_and_calls_to_the_selected_operations() {
    let cli = named_with(
        &["lists.read", "items.read"],
        ComposeOptions::default(),
        Some(&["lists.read"]),
    );
    assert_eq!(run(&cli, &["test", "lists", "read"]).unwrap(), "lists.read");
    let command = cli.command();
    for name in ["items", "clapham", "describe"] {
        assert!(command.find_subcommand(name).is_none(), "{name}");
    }
    let Err(CliError::Refusal(refused)) = run(&cli, &["test", "items", "read"]) else {
        panic!("an unselected command must not parse")
    };
    assert_eq!(refused.code, "usage");
    let refused = block_on(cli.call(
        clapham_cli::Invocation::new("items.read", json!({})),
        RecordSink::default(),
        Cancellation::new(),
    ))
    .unwrap_err();
    assert_eq!(refused.code, "unknown_operation");
    // Confirmation and locality apply only to selected operations.
    let mut read = descriptor(json!({"type":"object"}));
    read.name = "lists.read".parse().unwrap();
    let mut purge = descriptor(json!({"type":"object"}));
    purge.name = "lists.purge".parse().unwrap();
    purge.effect = clapham::Effect::Destructive;
    let mut watch = descriptor(json!({"type":"object"}));
    watch.name = "lists.watch".parse().unwrap();
    watch.locality = clapham::Locality::Daemon;
    let unreached = |_: Call| async { unreachable!("an unselected operation is never called") };
    let set = clapham::compose(
        [Contribution::new("lists")
            .operation(read, unreached)
            .operation(purge, unreached)
            .operation(watch, unreached)],
        Bounds::default(),
    )
    .unwrap();
    let cli = Cli::selected(
        "test",
        set,
        ["lists.read"],
        oauth_context("account", &["lists:read"][..]),
    )
    .unwrap();
    for name in ["lists.purge", "lists.watch"] {
        let refused = block_on(cli.call(
            clapham_cli::Invocation::new(name, json!({})),
            RecordSink::default(),
            Cancellation::new(),
        ))
        .unwrap_err();
        assert_eq!(refused.code, "unknown_operation", "{name}");
    }
    let refused = named_select(
        &["lists.read"],
        ComposeOptions::default(),
        Some(&["lists.missing"]),
    )
    .unwrap_err();
    assert_eq!(refused.code, "unknown_operation");
}

#[test]
fn describe_is_an_ordinary_command_while_clapham_describe_is_unselected() {
    let options = || ComposeOptions {
        built_ins: [(
            "lists.describe".parse().unwrap(),
            clapham::BuiltIn::Describe,
        )]
        .into(),
        ..ComposeOptions::default()
    };
    let cli = named_with(
        &["lists.read"],
        options(),
        Some(&["lists.read", "lists.describe"]),
    )
    .with_root("lists")
    .unwrap();
    let listed = run(&cli, &["test", "describe"]).unwrap();
    let names: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|operation| operation["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["lists.describe", "lists.read"]);
    // `clapham.describe` reserves the top-level `describe` command.
    let refused = named_with(&["lists.read"], options(), None)
        .with_root("lists")
        .unwrap_err();
    assert_eq!(refused.code, "cli_configuration");
    assert!(
        refused.message.contains("lists.describe"),
        "{}",
        refused.message
    );
    // Without `clapham.describe`, a `describe` namespace is an ordinary command.
    let cli = named_with(
        &["describe.read"],
        ComposeOptions::default(),
        Some(&["describe.read"]),
    );
    assert_eq!(
        run(&cli, &["test", "describe", "read"]).unwrap(),
        "describe.read"
    );
}

fn oauth_context(subject: impl Into<String>, scopes: &[&str]) -> clapham::OAuthContext {
    clapham::OAuthContext::from_verified(
        "https://identity.example.com",
        "https://lists.example.com",
        subject,
        scopes.iter().copied(),
    )
}
