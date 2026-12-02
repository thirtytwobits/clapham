//! Built-in discovery is scoped to the authenticated selection and live admission policy.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use clapham::{
    Admission, ApplicationInfo, Bounds, BuiltIn, Call, CallResult, Cancellation, Catalogue,
    Category, ComposeOptions, ComposedSet, CompositionCode, Contribution, Effect, Evidence,
    Handler, HandlerFuture, Locality, OAuthContext, Operation, Outcome, RecordSink, Selection,
    VersionInfo, compose, compose_with_options,
};
use futures_executor::block_on;
use serde_json::{Value, json};

fn operation(name: &str, effect: Effect) -> Operation {
    serde_json::from_value(json!({
        "name": name, "description": "Read or maintain a list.",
        "input": { "type": "object", "properties": { "id": { "type": "string" } } },
        "output": { "type": "array", "items": { "type": "string" } },
        "scopes": if matches!(effect, Effect::Administrative | Effect::Destructive) { vec!["lists:admin"] } else { vec![] },
        "effect": effect, "locality": "workspace", "idempotent": true, "open_world": false
    }))
    .unwrap()
}

fn contribution() -> Contribution {
    Contribution::new("lists")
        .operation(operation("lists.get", Effect::Query), |_| async {
            panic!("discovery must not dispatch the described operation")
        })
        .operation(
            operation("lists.compact", Effect::Administrative),
            |_| async { panic!("discovery must not dispatch the described operation") },
        )
}

fn call(
    set: &ComposedSet,
    selection: &Selection,
    kind: &[&str],
    name: &str,
    input: Value,
) -> CallResult {
    block_on(set.call(
        selection,
        oauth_context("list-reader", kind),
        name,
        input,
        RecordSink::default(),
        Cancellation::new(),
        false,
    ))
}

fn describe(set: &ComposedSet, selection: &Selection, kind: &[&str], input: Value) -> Value {
    let outcome = call(set, selection, kind, "clapham.describe", input).unwrap();
    assert_eq!(outcome.evidence, Evidence::Completed);
    assert!(!outcome.is_error);
    let result = outcome.result.unwrap();
    let schema: Value =
        serde_json::from_str(include_str!("../schemas/catalogue.schema.json")).unwrap();
    jsonschema::validator_for(&schema)
        .unwrap()
        .validate(&result)
        .unwrap();
    result
}

fn names(value: Value) -> Vec<String> {
    let Catalogue::Operations(operations) = serde_json::from_value(value).unwrap() else {
        panic!("expected a catalogue array")
    };
    operations
        .into_iter()
        .map(|operation| operation.name.to_string())
        .collect()
}

#[test]
fn an_empty_host_gets_both_built_ins_in_the_registry_and_all_selection() {
    let set = compose([], Bounds::default()).unwrap();
    assert_eq!(
        set.operations()
            .map(|operation| operation.name.as_str())
            .collect::<Vec<_>>(),
        ["clapham.describe", "clapham.version"]
    );
    assert_eq!(set.all().operations().len(), 2);
    for operation in set.operations() {
        assert_eq!(operation.effect, Effect::Query);
        assert_eq!(operation.locality, Locality::Workspace);
        assert!(operation.scopes.is_empty());
        assert!(operation.idempotent);
        assert!(!operation.open_world);
    }
    assert_eq!(set.all().revision(), set.revision());
    assert_eq!(
        names(describe(
            &set,
            &set.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            json!({})
        )),
        ["clapham.describe", "clapham.version"]
    );
}

#[test]
fn default_discovery_omits_administration_for_an_agent_but_lists_it_for_a_human() {
    let mut contribution = contribution();
    contribution.operations[1].0.scopes = vec!["lists:admin".into()];
    let set = compose([contribution], Bounds::default()).unwrap();
    assert_eq!(
        names(describe(
            &set,
            &set.all(),
            &["lists:read", "lists:write"][..],
            json!({})
        )),
        ["clapham.describe", "clapham.version", "lists.get"]
    );
    assert_eq!(
        names(describe(
            &set,
            &set.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            json!({})
        )),
        [
            "clapham.describe",
            "clapham.version",
            "lists.compact",
            "lists.get"
        ]
    );
}

#[test]
fn named_discovery_returns_the_exact_descriptor_including_its_schemas() {
    let set = compose([contribution()], Bounds::default()).unwrap();
    // Self-description also exercises schemas embedded inside the catalogue schema.
    for name in ["lists.get", "clapham.describe", "clapham.version"] {
        let result = describe(
            &set,
            &set.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            json!({ "name": name }),
        );
        assert_eq!(
            result,
            serde_json::to_value(set.get(name).unwrap().descriptor()).unwrap()
        );
        let Catalogue::Operation(operation) = serde_json::from_value(result).unwrap() else {
            panic!("a named lookup must return a descriptor")
        };
        assert_eq!(operation.as_ref(), set.get(name).unwrap().descriptor());
    }
}

#[test]
fn selection_membership_and_admission_hide_names_with_the_same_unknown_refusal() {
    let set = compose([contribution()], Bounds::default()).unwrap();
    let selected = set.select(["clapham.describe", "lists.compact"]).unwrap();
    assert_eq!(
        names(describe(
            &set,
            &selected,
            &["lists:read", "lists:write"][..],
            json!({})
        )),
        ["clapham.describe"]
    );
    assert_eq!(
        names(describe(
            &set,
            &selected,
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            json!({})
        )),
        ["clapham.describe", "lists.compact"]
    );
    let mut refusals = Vec::new();
    for name in [
        "lists.get",
        "lists.compact",
        "clapham.version",
        "lists.absent",
        "",
    ] {
        let refusal = call(
            &set,
            &selected,
            &["lists:read", "lists:write"][..],
            "clapham.describe",
            json!({ "name": name }),
        )
        .unwrap_err();
        assert_eq!(
            (refusal.code.as_str(), refusal.category),
            ("unknown_operation", Category::NotFound)
        );
        refusals.push(refusal);
    }
    assert!(refusals.windows(2).all(|pair| pair[0] == pair[1]));
}

#[test]
fn a_custom_gate_checks_only_selected_candidates_and_hides_pending_operations() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = seen.clone();
    let set = compose_with_options(
        [contribution()],
        Bounds::default(),
        ComposeOptions {
            gate: Arc::new(move |auth: &OAuthContext, operation: &Operation| {
                assert_eq!(
                    auth.scopes().iter().map(String::as_str).collect::<Vec<_>>(),
                    vec!["lists:admin", "lists:read", "lists:write"]
                );
                recorded.lock().unwrap().push(operation.name.to_string());
                if operation.name.as_str() == "lists.get" {
                    Admission::Pending
                } else {
                    Admission::Allow
                }
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    let selected = set
        .select(["clapham.describe", "lists.compact", "lists.get"])
        .unwrap();
    assert_eq!(
        names(describe(
            &set,
            &selected,
            &["lists:read", "lists:write", "lists:admin"][..],
            json!({})
        )),
        ["clapham.describe", "lists.compact"]
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "clapham.describe",
            "clapham.describe",
            "lists.compact",
            "lists.get"
        ]
    );
    seen.lock().unwrap().clear();
    let refusal = call(
        &set,
        &selected,
        &["lists:read", "lists:write", "lists:admin"][..],
        "clapham.describe",
        json!({ "name": "lists.get" }),
    )
    .unwrap_err();
    assert_eq!(refusal.code, "unknown_operation");
    assert!(!refusal.retryable);
    assert_eq!(*seen.lock().unwrap(), ["clapham.describe", "lists.get"]);
    seen.lock().unwrap().clear();
    let refusal = call(
        &set,
        &selected,
        &["lists:read", "lists:write", "lists:admin"][..],
        "clapham.describe",
        json!({ "name": "clapham.version" }),
    )
    .unwrap_err();
    assert_eq!(refusal.code, "unknown_operation");
    assert_eq!(*seen.lock().unwrap(), ["clapham.describe"]);
}

#[test]
fn discovery_rechecks_changing_gate_state_on_each_request() {
    let allowed = Arc::new(AtomicBool::new(false));
    let state = allowed.clone();
    let set = compose_with_options(
        [contribution()],
        Bounds::default(),
        ComposeOptions {
            gate: Arc::new(move |_: &OAuthContext, operation: &Operation| {
                if operation.name.as_str() == "lists.compact" && !state.load(Ordering::SeqCst) {
                    Admission::Deny
                } else {
                    Admission::Allow
                }
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    let selection = set.all();
    assert!(
        !names(describe(
            &set,
            &selection,
            &["lists:read", "lists:write", "lists:admin"][..],
            json!({})
        ))
        .contains(&"lists.compact".into())
    );
    allowed.store(true, Ordering::SeqCst);
    assert!(
        names(describe(
            &set,
            &selection,
            &["lists:read", "lists:write", "lists:admin"][..],
            json!({})
        ))
        .contains(&"lists.compact".into())
    );
    assert_eq!(
        describe(
            &set,
            &selection,
            &["lists:read", "lists:write", "lists:admin"][..],
            json!({"name": "lists.compact"})
        )["name"],
        "lists.compact"
    );
}

#[test]
fn the_outer_gate_can_deny_or_defer_discovery_before_any_candidate_is_examined() {
    for decision in [Admission::Deny, Admission::Pending] {
        let set = compose_with_options(
            [contribution()],
            Bounds::default(),
            ComposeOptions {
                gate: Arc::new(move |_: &OAuthContext, operation: &Operation| {
                    assert_eq!(operation.name.as_str(), "clapham.describe");
                    decision
                }),
                ..ComposeOptions::default()
            },
        )
        .unwrap();
        let refusal = call(
            &set,
            &set.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            "clapham.describe",
            json!({}),
        )
        .unwrap_err();
        assert_eq!(
            refusal.code,
            if decision == Admission::Pending {
                "admission_pending"
            } else {
                "not_admitted"
            }
        );
        assert_eq!(refusal.evidence, Evidence::NotDispatched);
    }
}

#[test]
fn built_ins_require_selection_and_accept_only_their_declared_inputs() {
    let set = compose([contribution()], Bounds::default()).unwrap();
    let selected = set.select(["lists.get"]).unwrap();
    for name in ["clapham.describe", "clapham.version"] {
        assert_eq!(
            call(
                &set,
                &selected,
                &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
                name,
                json!({})
            )
            .unwrap_err()
            .code,
            "unknown_operation"
        );
    }
    for input in [
        json!({"name": null}),
        json!({"name": 1}),
        json!({"extra": true}),
        json!([]),
    ] {
        let refusal = call(
            &set,
            &set.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            "clapham.describe",
            input,
        )
        .unwrap_err();
        assert_eq!(refusal.code, "invalid_input");
        assert_eq!(refusal.evidence, Evidence::NotDispatched);
    }
    assert_eq!(
        call(
            &set,
            &set.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            "clapham.version",
            json!({"name": "lists.get"})
        )
        .unwrap_err()
        .code,
        "invalid_input"
    );
}

#[test]
fn version_reports_the_core_and_exact_application_metadata_from_composition() {
    let application = ApplicationInfo {
        name: "Lists: é".into(),
        version: "1.2.3+local".into(),
    };
    let set = compose_with_options(
        [],
        Bounds::default(),
        ComposeOptions {
            application: Some(application.clone()),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    let result = call(
        &set.clone(),
        &set.all(),
        &["lists:read", "lists:write"][..],
        "clapham.version",
        json!({}),
    )
    .unwrap()
    .result
    .unwrap();
    assert_eq!(
        result,
        json!({"clapham": env!("CARGO_PKG_VERSION"), "application": application})
    );
    let version: VersionInfo = serde_json::from_value(result).unwrap();
    assert_eq!(version.application, Some(application));
    let default = compose([], Bounds::default()).unwrap();
    assert_eq!(
        call(
            &default,
            &default.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            "clapham.version",
            json!({})
        )
        .unwrap()
        .result
        .unwrap(),
        json!({"clapham": env!("CARGO_PKG_VERSION")})
    );
    // Identity is result metadata; it does not alter the operation contract.
    assert_eq!(set.revision(), default.revision());
}

fn aliased(built_ins: &[(&str, BuiltIn)]) -> Result<ComposedSet, clapham::CompositionError> {
    compose_with_options(
        [contribution()],
        Bounds::default(),
        ComposeOptions {
            application: Some(ApplicationInfo {
                name: "lists".into(),
                version: "2.0.0".into(),
            }),
            built_ins: built_ins
                .iter()
                .map(|(name, built_in)| (name.parse().unwrap(), *built_in))
                .collect(),
            ..ComposeOptions::default()
        },
    )
}

#[test]
fn a_built_in_alias_answers_as_its_built_in_does_under_a_contributed_name() {
    let set = aliased(&[
        ("lists.describe", BuiltIn::Describe),
        ("lists.about", BuiltIn::Version),
    ])
    .unwrap();
    for (alias, built_in) in [
        ("lists.describe", "clapham.describe"),
        ("lists.about", "clapham.version"),
    ] {
        let mut descriptor = set.get(alias).unwrap().descriptor().clone();
        descriptor.name = built_in.parse().unwrap();
        assert_eq!(
            &descriptor,
            set.get(built_in).unwrap().descriptor(),
            "{alias}"
        );
    }
    let kind = &["lists:read", "lists:write", "lists:admin", "items:tick"][..];
    // A selection without the `clapham` namespace still describes and versions.
    let selection = set
        .select(["lists.get", "lists.describe", "lists.about"])
        .unwrap();
    let listed = call(&set, &selection, kind, "lists.describe", json!({}))
        .unwrap()
        .result
        .unwrap();
    assert_eq!(
        names(listed),
        ["lists.about", "lists.describe", "lists.get"]
    );
    let version = call(&set, &selection, kind, "lists.about", json!({}))
        .unwrap()
        .result
        .unwrap();
    assert_eq!(
        version,
        call(&set, &set.all(), kind, "clapham.version", json!({}))
            .unwrap()
            .result
            .unwrap()
    );
    for name in ["clapham.describe", "clapham.version"] {
        assert_eq!(
            call(&set, &selection, kind, name, json!({}))
                .unwrap_err()
                .code,
            "unknown_operation"
        );
    }
    assert_eq!(set.application().unwrap().name, "lists");
    assert!(
        compose([], Bounds::default())
            .unwrap()
            .application()
            .is_none()
    );
}

#[test]
fn a_built_in_alias_must_be_a_new_name_in_a_contributed_namespace() {
    for (name, code) in [
        ("items.describe", CompositionCode::InvalidName),
        ("lists.get", CompositionCode::DuplicateOperation),
        ("clapham.describe", CompositionCode::InvalidName),
        ("clapham.listing", CompositionCode::InvalidName),
    ] {
        let error = aliased(&[(name, BuiltIn::Describe)]).err().unwrap();
        assert_eq!(error.code, code, "{name}: {error}");
    }
}

#[test]
fn built_in_operations_and_schemas_consume_the_same_finite_composition_budgets() {
    let set = compose([], Bounds::default()).unwrap();
    let descriptors = set.operations().collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&descriptors).unwrap().len();
    assert!(
        compose(
            [],
            Bounds {
                tools: 2,
                catalogue_bytes: bytes,
                ..Bounds::default()
            }
        )
        .is_ok()
    );
    assert_eq!(
        compose(
            [],
            Bounds {
                tools: 1,
                ..Bounds::default()
            }
        )
        .unwrap_err()
        .code,
        CompositionCode::TooManyOperations
    );
    assert_eq!(
        compose(
            [],
            Bounds {
                catalogue_bytes: bytes - 1,
                ..Bounds::default()
            }
        )
        .unwrap_err()
        .code,
        CompositionCode::CatalogueTooLarge
    );
    let schema_bytes = descriptors
        .iter()
        .map(|operation| {
            serde_json::to_vec(operation.output.as_ref().unwrap())
                .unwrap()
                .len()
        })
        .max()
        .unwrap();
    assert!(
        compose(
            [],
            Bounds {
                schema_bytes,
                ..Bounds::default()
            }
        )
        .is_ok()
    );
    assert_eq!(
        compose(
            [],
            Bounds {
                schema_bytes: schema_bytes - 1,
                ..Bounds::default()
            }
        )
        .unwrap_err()
        .code,
        CompositionCode::SchemaTooLarge
    );
}

#[test]
fn the_published_catalogue_schema_rejects_malformed_descriptors_and_result_shapes() {
    let schema: Value =
        serde_json::from_str(include_str!("../schemas/catalogue.schema.json")).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let descriptor = serde_json::to_value(operation("lists.get", Effect::Query)).unwrap();
    for valid in [json!([]), descriptor.clone(), json!([descriptor.clone()])] {
        validator.validate(&valid).unwrap();
    }
    let mut malformed = descriptor;
    malformed["input"] = json!({"type": "array"});
    for invalid in [
        json!(null),
        json!(true),
        json!({"operations": []}),
        malformed.clone(),
        json!([malformed]),
    ] {
        assert!(!validator.is_valid(&invalid), "schema accepted {invalid}");
        assert!(serde_json::from_value::<Catalogue>(invalid).is_err());
    }
}

#[test]
fn discovery_accepts_the_exact_utf8_result_budget_and_refuses_one_byte_less() {
    let contribution = || {
        let mut descriptor = operation("lists.get", Effect::Query);
        descriptor.description = "é".repeat(5_000);
        Contribution::new("lists").operation(descriptor, |_| async {
            panic!("discovery must not dispatch the described operation")
        })
    };
    let baseline = compose([contribution()], Bounds::default()).unwrap();
    let result = describe(
        &baseline,
        &baseline.all(),
        &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
        json!({}),
    );
    let bytes = serde_json::to_vec(&result).unwrap().len();
    assert!(bytes >= 8192);
    for shortfall in [0, 1] {
        let set = compose(
            [contribution()],
            Bounds {
                message_bytes: bytes - shortfall,
                schema_bytes: 8192,
                ..Bounds::default()
            },
        )
        .unwrap();
        let listing = call(
            &set,
            &set.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            "clapham.describe",
            json!({}),
        );
        if shortfall == 0 {
            assert_eq!(listing.unwrap().result, Some(result.clone()));
        } else {
            let refusal = listing.unwrap_err();
            assert_eq!(
                (refusal.code.as_str(), refusal.category, refusal.evidence),
                ("result_too_large", Category::Usage, Evidence::Completed)
            );
            assert!(!refusal.retryable);
            let refusal = block_on(set.get("clapham.describe").unwrap().invoke(Call::new(
                "clapham.describe".parse().unwrap(),
                oauth_context(
                    "list-reader",
                    &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
                ),
                json!({}),
            )))
            .unwrap_err();
            assert_eq!(refusal.code, "result_too_large");
        }
        // Named lookup remains useful when the whole catalogue does not fit.
        assert_eq!(
            describe(
                &set,
                &set.all(),
                &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
                json!({"name": "lists.get"})
            )["name"],
            "lists.get"
        );
        // A named descriptor is bounded too, independently of the listing form.
        let named_bytes = serde_json::to_vec(set.get("lists.get").unwrap().descriptor())
            .unwrap()
            .len();
        let small = compose(
            [contribution()],
            Bounds {
                message_bytes: named_bytes - 1,
                schema_bytes: 8192,
                ..Bounds::default()
            },
        )
        .unwrap();
        assert_eq!(
            call(
                &small,
                &small.all(),
                &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
                "clapham.describe",
                json!({"name": "lists.get"})
            )
            .unwrap_err()
            .code,
            "result_too_large"
        );
    }
}

#[test]
fn the_default_message_budget_applies_after_visibility_filtering() {
    let contribution = |namespace: &str| {
        let mut descriptor = operation(&format!("{namespace}.get"), Effect::Query);
        descriptor.description = "Read a list. ".repeat(50_000);
        Contribution::new(namespace).operation(descriptor, |_| async {
            panic!("discovery must not dispatch the described operation")
        })
    };
    let set = compose_with_options(
        [contribution("lists"), contribution("items")],
        Bounds::default(),
        ComposeOptions {
            gate: Arc::new(|auth: &OAuthContext, operation: &Operation| {
                if !auth.has_scope("lists:admin") && operation.name.as_str() == "items.get" {
                    Admission::Deny
                } else {
                    Admission::Allow
                }
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    assert!(
        serde_json::to_vec(&set.operations().collect::<Vec<_>>())
            .unwrap()
            .len()
            > set.bounds().message_bytes
    );
    assert_eq!(
        call(
            &set,
            &set.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            "clapham.describe",
            json!({})
        )
        .unwrap_err()
        .code,
        "result_too_large"
    );
    assert_eq!(
        names(describe(
            &set,
            &set.all(),
            &["lists:read", "lists:write"][..],
            json!({})
        )),
        ["clapham.describe", "clapham.version", "lists.get"]
    );
    assert_eq!(
        describe(
            &set,
            &set.all(),
            &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
            json!({"name": "items.get"})
        )["name"],
        "items.get"
    );
}

#[test]
fn oversized_application_metadata_gets_a_declared_bounded_result_refusal() {
    let set = compose_with_options(
        [],
        Bounds {
            message_bytes: 8192,
            schema_bytes: 8192,
            ..Bounds::default()
        },
        ComposeOptions {
            application: Some(ApplicationInfo {
                name: "é".repeat(5_000),
                version: "1.0".into(),
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    let refusal = call(
        &set,
        &set.all(),
        &["lists:read", "lists:write", "lists:admin", "items:tick"][..],
        "clapham.version",
        json!({}),
    )
    .unwrap_err();
    assert_eq!(
        (refusal.code.as_str(), refusal.category),
        ("result_too_large", Category::Usage)
    );
    assert!(!refusal.retryable);
}

struct DropHandler(Arc<AtomicBool>);
impl Handler for DropHandler {
    fn call(&self, _: Call) -> HandlerFuture<'_> {
        Box::pin(async { Ok(Outcome::new(json!([]))) })
    }
}
impl Drop for DropHandler {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[test]
fn the_description_snapshot_does_not_retain_unselected_handlers_or_form_a_cycle() {
    let dropped = Arc::new(AtomicBool::new(false));
    let set = compose(
        [Contribution::new("lists").operation(
            operation("lists.get", Effect::Query),
            DropHandler(dropped.clone()),
        )],
        Bounds::default(),
    )
    .unwrap();
    let selected = set.select(["clapham.describe"]).unwrap();
    drop(set);
    assert!(dropped.load(Ordering::SeqCst));
    assert_eq!(selected.operations().len(), 1);
}

#[test]
fn low_level_discovery_uses_the_whole_catalogue_but_still_filters_admission() {
    let set = compose([contribution()], Bounds::default()).unwrap();
    let outcome = block_on(set.get("clapham.describe").unwrap().invoke(Call::new(
        "clapham.describe".parse().unwrap(),
        oauth_context("list-reader", &["lists:read", "lists:write"][..]),
        json!({}),
    )))
    .unwrap();
    assert_eq!(
        names(outcome.result.unwrap()),
        ["clapham.describe", "clapham.version", "lists.get"]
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
