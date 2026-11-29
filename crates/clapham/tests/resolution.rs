//! The operation-name tree read one node at a time, under the same admission as describe.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use clapham::{
    Admission, Bounds, Child, ComposeOptions, ComposedSet, CompositionCode, Contribution,
    Discovery, OAuthContext, OAuthResource, Operation, Resolution, compose, compose_with_options,
};
use serde_json::json;

fn operation(name: &str) -> Operation {
    serde_json::from_value(json!({
        "name": name, "title": format!("Title of {name}"), "description": format!("Describe {name}."),
        "input": { "type": "object" }, "effect": "query", "locality": "workspace",
        "idempotent": true, "open_world": false
    }))
    .unwrap()
}

fn contribution(namespace: &str, names: &[&str]) -> Contribution {
    names
        .iter()
        .fold(Contribution::new(namespace), |contribution, name| {
            contribution.operation(operation(name), |_| async {
                panic!("discovery must not dispatch an operation")
            })
        })
}

fn auth() -> OAuthContext {
    OAuthContext::from_verified(
        "https://identity.example.com",
        "https://lists.example.com",
        "reader",
        ["lists:read"],
    )
}

/// A set whose gate denies the names in `denied` and counts every admission check.
fn gated(
    contributions: Vec<Contribution>,
    denied: &'static [&'static str],
) -> (ComposedSet, Arc<Mutex<Vec<String>>>) {
    let checked = Arc::new(Mutex::new(Vec::new()));
    let seen = checked.clone();
    let set = compose_with_options(
        contributions,
        Bounds::default(),
        ComposeOptions {
            gate: Arc::new(move |_: &OAuthContext, operation: &Operation| {
                seen.lock().unwrap().push(operation.name.to_string());
                if denied.contains(&operation.name.as_str()) {
                    Admission::Deny
                } else {
                    Admission::Allow
                }
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    (set, checked)
}

fn discovery<'a>(
    set: &'a ComposedSet,
    selection: &'a clapham::Selection,
    auth: &'a OAuthContext,
) -> Discovery<'a> {
    set.discovery(selection, auth).unwrap()
}

fn segments(children: impl Iterator<Item = Child>) -> Vec<String> {
    children.map(|child| child.segment).collect()
}

fn lists() -> Contribution {
    contribution(
        "lists",
        &[
            "lists.document",
            "lists.document.edit",
            "lists.document.read",
            "lists.hidden.only",
            "lists.item-a",
            "lists.item.tick",
        ],
    )
}

#[test]
fn locate_finds_the_deepest_admitted_node_and_ignores_trailing_arguments() {
    let (set, _) = gated(vec![lists()], &["lists.hidden.only"]);
    let selection = set.all();
    let auth = auth();
    let located = discovery(&set, &selection, &auth)
        .locate(&["lists", "document", "edit", "value", "--flag"]);
    assert_eq!(located.depth, 3);
    assert_eq!(
        located.operation.map(|operation| operation.name.as_str()),
        Some("lists.document.edit")
    );
    let group = discovery(&set, &selection, &auth).locate(&["lists", "item"]);
    assert_eq!((group.depth, group.operation), (2, None));
    // A node whose only operation is denied does not exist.
    assert_eq!(
        discovery(&set, &selection, &auth)
            .locate(&["lists", "hidden", "only"])
            .depth,
        1
    );
    assert_eq!(
        discovery(&set, &selection, &auth)
            .locate(&["missing"])
            .depth,
        0
    );
    assert_eq!(
        discovery(&set, &selection, &auth)
            .locate(&[] as &[&str])
            .depth,
        0
    );
}

#[test]
fn children_list_each_admitted_child_once_with_its_operation_summary() {
    let (set, _) = gated(vec![lists()], &["lists.hidden.only"]);
    let selection = set.all();
    let auth = auth();
    let children: Vec<_> = discovery(&set, &selection, &auth)
        .children("lists", None)
        .collect();
    // `-` sorts before `.`, so `item-a` comes between `item` and `item`'s descendants.
    assert_eq!(
        children
            .iter()
            .map(|child| (child.segment.as_str(), child.operation, child.group))
            .collect::<Vec<_>>(),
        [
            ("document", true, true),
            ("item-a", true, false),
            ("item", false, true),
        ]
    );
    assert_eq!(
        children[0].title.as_deref(),
        Some("Title of lists.document")
    );
    assert_eq!(
        children[0].description.as_deref(),
        Some("Describe lists.document.")
    );
    assert_eq!(children[2].title, None);
    assert_eq!(
        segments(discovery(&set, &selection, &auth).children("", None)),
        ["clapham", "lists"]
    );
}

#[test]
fn a_children_read_resumed_after_any_child_neither_repeats_nor_skips_one() {
    let (set, _) = gated(
        vec![contribution(
            "lists",
            &[
                "lists.a",
                "lists.a-b",
                "lists.a-b.c",
                "lists.a.c",
                "lists.a_b",
                "lists.b-c.d",
                "lists.b.d",
                "lists.b_",
            ],
        )],
        &[],
    );
    let selection = set.all();
    let auth = auth();
    let all = segments(discovery(&set, &selection, &auth).children("lists", None));
    let mut sorted = all.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), all.len());
    for (index, child) in all.iter().enumerate() {
        assert_eq!(
            segments(discovery(&set, &selection, &auth).children("lists", Some(child))),
            all[index + 1..]
        );
    }
}

#[test]
fn children_consult_the_gate_once_per_operation_and_stop_below_a_child_once_admitted() {
    let names: Vec<String> = (0..20)
        .map(|index| format!("lists.group.read{index}"))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let (set, checked) = gated(vec![contribution("lists", &names)], &[]);
    let selection = set.all();
    let auth = auth();
    assert_eq!(
        segments(discovery(&set, &selection, &auth).children("lists", None)),
        ["group"]
    );
    // Discovery itself consults the gate for `clapham.describe`.
    let operations = |checked: &Mutex<Vec<String>>| {
        checked
            .lock()
            .unwrap()
            .iter()
            .filter(|name| *name != "clapham.describe")
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(operations(&checked).len(), 1);
    checked.lock().unwrap().clear();
    assert_eq!(
        segments(discovery(&set, &selection, &auth).children("lists.group", None)).len(),
        20
    );
    let mut seen = operations(&checked);
    let total = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), total);
}

#[test]
fn admission_follows_selection_scopes_gate_and_resource_binding() {
    let (set, _) = gated(vec![lists()], &["lists.item-a"]);
    let auth = auth();
    let selection = set.select(["lists.document", "lists.item-a"]).unwrap();
    let found = discovery(&set, &selection, &auth);
    let named = |name: &str| set.get(name).unwrap().descriptor().clone();
    assert!(found.admits(&named("lists.document")));
    assert!(!found.admits(&named("lists.item-a")));
    assert!(!found.admits(&named("lists.item.tick")));
    assert_eq!(
        found
            .admitted()
            .map(|operation| operation.name.as_str())
            .collect::<Vec<_>>(),
        ["lists.document"]
    );
    assert_eq!(found.admitted_after("lists.document").count(), 0);

    let other = compose([lists()], Bounds::default()).unwrap();
    assert_eq!(
        set.discovery(&other.all(), &auth).unwrap_err().code,
        "unknown_operation"
    );

    let bound = compose_with_options(
        [lists()],
        Bounds::default(),
        ComposeOptions {
            oauth: Some(OAuthResource {
                issuer: "https://identity.example.com".into(),
                audience: "https://other.example.com".into(),
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    let selection = bound.all();
    assert_eq!(
        bound.discovery(&selection, &auth).unwrap_err().code,
        "not_authenticated"
    );
}

#[test]
fn a_resolved_catalogue_matches_the_composed_tree() {
    let (set, _) = gated(vec![lists()], &["lists.hidden.only"]);
    let selection = set.all();
    let auth = auth();
    let catalogue: Vec<Operation> = discovery(&set, &selection, &auth)
        .admitted()
        .cloned()
        .collect();
    for path in [
        &["lists", "document", "edit", "value"][..],
        &["lists", "item"],
        &["lists", "hidden", "only"],
        &["lists"],
        &[],
    ] {
        let located = discovery(&set, &selection, &auth).locate(path);
        let node = path[..located.depth].join(".");
        let expected = Resolution {
            depth: located.depth,
            operation: located.operation.cloned(),
            children: discovery(&set, &selection, &auth)
                .children(&node, None)
                .collect(),
        };
        assert_eq!(
            Resolution::from_catalogue(catalogue.clone(), path),
            expected,
            "{path:?}"
        );
    }
}

#[test]
fn input_schemas_compile_outside_composition_with_composition_checks() {
    let schema = operation("lists.read")
        .compile_input(&Bounds::default())
        .unwrap();
    assert!(schema.validate(&json!({})).is_ok());
    assert_eq!(
        schema.validate(&json!([])).unwrap_err().code,
        "invalid_input"
    );

    let mut array_root = operation("lists.read");
    array_root.input = json!({"type":"array"}).as_object().unwrap().clone();
    assert_eq!(
        array_root
            .compile_input(&Bounds::default())
            .unwrap_err()
            .code,
        CompositionCode::InvalidSchema
    );
    let mut invalid = operation("lists.read");
    invalid.input = json!({"type":"object","properties":{"id":{"type":42}}})
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(
        invalid.compile_input(&Bounds::default()).unwrap_err().code,
        CompositionCode::InvalidSchema
    );
    let mut large = operation("lists.read");
    large
        .input
        .insert("description".into(), json!("x".repeat(256)));
    let bounds = Bounds {
        schema_bytes: 128,
        ..Bounds::default()
    };
    assert_eq!(
        large.compile_input(&bounds).unwrap_err().code,
        CompositionCode::SchemaTooLarge
    );
}

#[test]
fn the_gate_is_not_consulted_for_children_outside_the_node() {
    let counted = Arc::new(AtomicUsize::new(0));
    let count = counted.clone();
    let set = compose_with_options(
        [
            lists(),
            contribution("items", &["items.read", "items.write"]),
        ],
        Bounds::default(),
        ComposeOptions {
            gate: Arc::new(move |_: &OAuthContext, operation: &Operation| {
                if operation.name.as_str() != "clapham.describe" {
                    assert!(operation.name.as_str().starts_with("items."));
                    count.fetch_add(1, Ordering::SeqCst);
                }
                Admission::Allow
            }),
            ..ComposeOptions::default()
        },
    )
    .unwrap();
    let selection = set.all();
    let auth = auth();
    assert_eq!(
        segments(discovery(&set, &selection, &auth).children("items", None)),
        ["read", "write"]
    );
    assert_eq!(counted.load(Ordering::SeqCst), 2);
}

#[test]
fn denying_describe_refuses_discovery() {
    for (decision, code) in [
        (Admission::Deny, "not_admitted"),
        (Admission::Pending, "admission_pending"),
    ] {
        let set = compose_with_options(
            [lists()],
            Bounds::default(),
            ComposeOptions {
                gate: Arc::new(move |_: &OAuthContext, operation: &Operation| {
                    if operation.name.as_str() == "clapham.describe" {
                        decision
                    } else {
                        Admission::Allow
                    }
                }),
                ..ComposeOptions::default()
            },
        )
        .unwrap();
        let selection = set.all();
        let auth = auth();
        assert_eq!(set.discovery(&selection, &auth).unwrap_err().code, code);
    }
}

#[test]
fn a_candidate_is_sized_without_the_gate_and_admitted_once() {
    let (set, checked) = gated(vec![lists()], &["lists.item-a"]);
    let selection = set.all();
    let auth = auth();
    let found = discovery(&set, &selection, &auth);
    checked.lock().unwrap().clear();
    let candidates: Vec<_> = found.candidates("lists", None).collect();
    let bounds: Vec<_> = candidates
        .iter()
        .map(|candidate| candidate.bound())
        .collect();
    assert!(checked.lock().unwrap().is_empty());
    assert_eq!(
        bounds
            .iter()
            .map(|child| child.segment.as_str())
            .collect::<Vec<_>>(),
        ["document", "hidden", "item-a", "item"]
    );
    assert!(bounds.iter().all(|child| child.group));
    let admitted: Vec<_> = candidates
        .into_iter()
        .map(|candidate| candidate.admit())
        .collect();
    // `item-a` is denied and has no descendants; the others keep their bound or less.
    assert_eq!(admitted[2], None);
    assert_eq!(
        admitted[0]
            .as_ref()
            .map(|child| (child.operation, child.group)),
        Some((true, true))
    );
    assert!(admitted[1].is_some());
}
