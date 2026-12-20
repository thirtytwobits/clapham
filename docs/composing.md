# Composing an application

Define operations independently of their protocols. JSON and Rust builders produce the same
configuration model and use the same composition and validation path.

## Typed operations

This complete Rust example defines and composes a query, then calls it under two grants:

```rust
use clapham::{
    Bounds, Call, Configuration, Contribution, Effect, Exposure, OAuthContext, TypedOperation,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const ISSUER: &str = "https://identity.example.com";
const AUDIENCE: &str = "https://lists.example.com";

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CountInput {}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let count = TypedOperation::<CountInput, u64>::new(
        "lists.count",
        "Count the lists in this workspace.",
        Effect::Query,
    )?.require_scope("lists:read");
    let lists = Contribution::new("lists")
        .typed_operation(count.clone(), |_: Call, _: CountInput| async { Ok(2) });
    let set = Configuration::new(ISSUER, AUDIENCE)
        .provider("lists", lists)
        .expose(Exposure::typed("lists", &count))
        .compose(Bounds::default())?;

    // The host verifies each caller's grant. The runner checks its scopes on every call.
    let reader = OAuthContext::from_verified(ISSUER, AUDIENCE, "reader", ["lists:read"]);
    let guest = OAuthContext::from_verified(ISSUER, AUDIENCE, "guest", ["items:tick"]);
    let counted = futures_executor::block_on(count.call(&set, reader, CountInput {}))?;
    let refused = futures_executor::block_on(count.call(&set, guest, CountInput {})).unwrap_err();
    println!("reader: {counted}");
    println!("guest: {} ({:?})", refused.code, refused.evidence);
    assert_eq!(counted, 2);
    assert_eq!(refused.code, "insufficient_scope");
    Ok(())
}
```

The example needs `schemars`, `serde` with its `derive` feature and `futures-executor`. It
prints the reader's result and the guest's refusal:

```console
reader: 2
guest: insufficient_scope (NotDispatched)
```

The [typed executable](../examples/typed/src/main.rs) adds OAuth introspection, MCP/operation
HTTP and the generated CLI. Its server uses the configured issuer and audience above.
Supply `CLAPHAM_INTROSPECTION_URL`, `CLAPHAM_OAUTH_CLIENT_ID` and
`CLAPHAM_OAUTH_CLIENT_SECRET` for the authorisation server's introspection endpoint.
For the CLI, supply `CLAPHAM_ENDPOINT` and `CLAPHAM_ACCESS_TOKEN` from the application's
OAuth client or credential store. The token must target the configured audience and include
`lists:read`.

```console
cargo run -p clapham-typed -- serve
cargo run -p clapham-typed -- lists count
```

The application owns the listener, TLS, credentials, resource policy, workspace ownership,
persistence and shutdown. `OAuthIntrospector` uses the OAuth library for RFC 7662 requests,
then checks active status, issuer, audience, subject and validity. Grant issuance, consent
and scope elevation belong to the authorisation server.

## JSON and programmatic extension

The [lists configuration](../crates/clapham-conformance/src/harness/lists.json) selects
providers and operations and attaches the `lists.private` resource policy to `lists.get`. The
[lists fixture](../crates/clapham-conformance/src/harness/lists.rs) loads that JSON, registers
the providers and policies and adds `items.tick` with a Rust builder before composition. The
[executable](../examples/lists/src/main.rs) composes the fixture.

A permission binding has this form:

```json
{
  "source": "lists",
  "name": "lists.get",
  "require": {
    "scopes": ["lists:read"],
    "policy": "lists.can_read"
  }
}
```

Register `lists.can_read` with `ResourcePolicy::typed` over the operation's input type.
The policy checks ownership, sharing, account permissions and grant-specific restrictions
using the verified context. Its failure occurs before handler dispatch. JSON names a
registered implementation; Rust can register the implementation directly. All listed scopes
are required. Configuration adds restrictions to intrinsic provider requirements.

`Source::remote` names an endpoint and host credential reference. The host establishes its
OAuth-authenticated MCP connection, discovers/binds selected tools, then registers its
contribution with `register_connection`. Incoming tokens are not forwarded to upstream servers.

## Built-in operations

Every composed set includes `clapham.describe` and `clapham.version`. Discovery takes its
admission decision from `clapham.describe`, so the catalogue and resolve extensions answer
whether or not a selection exposes it. A front end shows a built-in only when its selection
includes it: `Server::select` for MCP and `Cli::selected` for the in-process CLI. A served CLI
follows its server's selection.

`ComposeOptions::built_ins` also adds a built-in under a name in a contributed namespace, such
as `lists.describe`, so that an application presents it as one of its own operations. The
alias answers as its built-in does, and the gate admits each call to it under its own name.
The MCP server reports `ComposeOptions::application` as its identity, or Clapham's name and
version when composition recorded none.

## Authorisation

The same subject may have multiple grants. An interactive grant can carry `lists:read`,
`items:tick` and `lists:delete`; an assistant grant can carry only the first two. The shared
runner checks scopes on every call. Resource policies additionally restrict which lists the
grant can access. Verified extension claims can carry grant-specific resource restrictions.

Effects describe behaviour and adapter hints. CLI confirmation does not grant authority.
Discovery filters operation-level permissions without evaluating resource policies that
require invocation input. The invocation must still pass resource authorisation.

## Local authority

A stdio host launches its server and binds verified authority to that private connection. A
host that is already running, holding the documents and devices an agent wants, cannot be
launched by the agent's MCP client. It publishes a local attachment instead:

```no_run
# async fn example(
#     set: clapham::ComposedSet,
#     data: std::path::PathBuf,
#     shutdown: clapham::Cancellation,
# ) -> Result<(), Box<dyn std::error::Error>> {
use clapham::OAuthContext;
use clapham_mcp_server::{Attachment, LocalListener, Server};

let issuer = "https://identity.example.com";
let audience = "https://lists.example.com";
let server = Server::new(set, OAuthContext::from_verified(issuer, audience, "host", ["lists:read"]))?;
let listener = LocalListener::bind(data.join("endpoint.json")).await?;
listener
    .serve(
        server,
        move |attachment: &Attachment| {
            let subject = format!("agent:{}", attachment.name());
            Some(OAuthContext::from_verified(issuer, audience, subject, ["lists:read"]))
        },
        shutdown,
    )
    .await?;
# Ok(())
# }
```

The command the agent's client launches is `clapham_cli::bridge(path, name)`; the application's
own CLI connects with `McpBackend::local(path, name)`. The
[local executable](../examples/local/README.md) is a complete host of this form, with its CLI
and bridge. The endpoint file's token proves that the
caller can read the user's data directory. It does not show whether a person or an agent is
calling: the grantor decides what authority a name earns, and may wait on a confirmation in
the host's window before granting it. See [the local attachment](mcp.md#local-attachment).

See the [composition reference](composition.md), [call contract](calls.md),
[MCP adapters](mcp.md) and [conformance guide](conformance.md).
