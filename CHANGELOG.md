# Changelog

## Unreleased

### Fixed

- `clapham-mcp-server` and `clapham-mcp-client` require rmcp 3.11 or a later 3.x release in
  place of exactly 3.11.0, so they resolve beside a crate that requires a later rmcp 3.x.
  The gates run against rmcp 3.16.0.

### Documentation

- The local example is a running host that serves its generated CLI and an MCP bridge through
  a local attachment, without an authorisation server.
- The Quickstart calls its operation under two grants and prints the result and the refusal.
- The README states Clapham's purpose.

## 0.12.0

### Breaking

- `McpConnection::close` is async. Use `connection.close().await` to wait for transport closure.
  A stream closes its output and waits for the server to close its own unless the transport
  fails or the operation deadline expires.

### Added

- A local listener awaits `Grantor::detached` once per granted connection before closing its
  side. `LocalListener::serve` waits for every call to finish.
- `Backend::close` and `RemoteCli::close` wait for the host to close a local attachment unless
  the transport fails or the operation deadline expires.

### Documentation

[API reference for 0.12.0](https://thirtytwobits.github.io/clapham/v0.12.0/) covers all five library
crates with all features enabled.

## 0.11.0

### Added

- `McpBackend::local_with`, a local attachment over a connection the caller's `McpConfig`
  configures. Its deadlines run on `McpConfig::clock`.

### Documentation

[API reference for 0.11.0](https://thirtytwobits.github.io/clapham/v0.11.0/) covers all five library
crates with all features enabled.

## 0.10.1

### Fixed

- `clapham-mcp-server` and `clapham-mcp-client` build without dead-code warnings in every
  feature combination.

### Documentation

[API reference for 0.10.1](https://thirtytwobits.github.io/clapham/v0.10.1/) covers all five library
crates with all features enabled.

## 0.10.0

### Breaking

- `ComposeOptions` has a `built_ins` field; a struct literal names it or uses
  `..ComposeOptions::default()`.
- The CLI reserves the top-level `describe` command only while `clapham.describe` is selected
  or served. Otherwise `describe` is an ordinary command, and a served `describe` namespace no
  longer refuses.
- The MCP server reports `ComposeOptions::application` as its identity when composition
  recorded one, in place of Clapham's name and version.

### Added

- A local attachment for MCP clients of a host that is already running. `LocalListener`
  publishes a loopback endpoint and token in a file, checks each connection's
  `CLAPHAM-LOCAL/1` greeting and serves it under the authority a `Grantor` builds from its
  `Attachment`. `McpBackend::local` connects the CLI to it, and `bridge` and `bridge_io` carry
  MCP between standard streams and the attachment.
- `Cli::with_root` and `RemoteCli::with_root`, which also place one namespace's commands at the
  top level. The namespace's own command stays, hidden from help and completions. A moved
  command that has the name of another top-level command refuses as `cli_configuration`.
- `ComposeOptions::built_ins` and `BuiltIn`, which also add `clapham.describe` or
  `clapham.version` under a name in a contributed namespace, so an application presents them
  as its own operations. `ComposedSet::application` returns the recorded identity.
- `Cli::selected`, an in-process command line over a selection, so an application can leave
  the `clapham` namespace out of its commands.

### Documentation

- `docs/mcp.md` cites the rmcp 3.11.0 source for each rmcp fact.

[API reference for 0.10.0](https://thirtytwobits.github.io/clapham/v0.10.0/) covers all five library
crates with all features enabled.

## 0.9.0

### Breaking

- `Cli::connect` returns a `RemoteCli`. Connecting reads nothing; `RemoteCli::parse_from`,
  `command` and `completions` are async. A served `describe` or `completions` namespace refuses
  as `cli_configuration` when the root command or `describe` is used, rather than on connecting.
- Catalogue, `tools/list` and resource list cursors resume after the last name returned. A page
  reflects admission when it is served, so a gate change during a read no longer makes the next
  cursor stale.

### Added

- The resolve extension, `io.github.thirtytwobits.clapham/catalogue/resolve`: the deepest
  admitted node along a path of name segments, its descriptor and its admitted children.
- `ComposedSet::discovery`, which refuses discovery as a call to `clapham.describe` would, and
  the `Discovery` it returns, with `admits`, `admitted`, `admitted_after`, `locate`, `children`
  and `candidates`; `Selection::range`; `Resolution`, `Child`, `Located` and `Candidate`.
- `Operation::compile_input` and `InputSchema`, which compile an input schema outside
  composition with composition's checks.
- `Backend::resolve`, whose default reads the whole catalogue, and `McpConnection::resolve` and
  `McpConnection::resolves`.

### Fixed

- `server/discover` declares capabilities without describing every operation, and a paged
  catalogue consults the gate for each operation once. A CLI invocation against a daemon resolves
  its command in one request and compiles one input schema.
- `clapham-cli`'s help names the values of `--format` (`FORMAT`) and of `completions` (`SHELL`)
  in place of their argument ids.

### Documentation

[API reference for 0.9.0](https://thirtytwobits.github.io/clapham/v0.9.0/) covers all five library
crates with all features enabled.

## 0.8.0

### Breaking

- `clapham-mcp-server` and `clapham-mcp-client` build on rmcp 3.11.0, pinned exactly. `Server`
  implements rmcp 3.11.0's `ServerHandler` and `Service`, and `serve_io` and `serve_stdio` return
  its `RunningService`.

### Fixed

- Clapham takes `jsonschema` 0.61.

### Documentation

[API reference for 0.8.0](https://thirtytwobits.github.io/clapham/v0.8.0/) covers all five library
crates with all features enabled.

## 0.7.0

### Breaking

- `clapham-cli`'s `--timeout` refuses months and years, which `humantime` took as 30.44 and 365.25
  days.

### Fixed

- `clapham-cli` parses `--timeout` with `jiff` in place of `humantime`, which is unmaintained
  (RUSTSEC-2026-0542). A day is 24 hours and a week seven days.
- The lockfile takes `url` 2.5.9 for RUSTSEC-2026-0592, a stack overflow in `Url::origin()`.

### Documentation

[API reference for 0.7.0](https://thirtytwobits.github.io/clapham/v0.7.0/) covers all five library
crates with all features enabled.

## 0.6.0

### Breaking

- `clapham-mcp-server` and `clapham-mcp-client` build on rmcp 3.9.0, pinned exactly. `Server`
  implements rmcp 3.9.0's `ServerHandler` and `Service`, and `serve_io` and `serve_stdio` return
  its `RunningService`.

### Fixed

- rmcp 3.9.0 closes RUSTSEC-2026-0457, the OAuth client's SSRF filter checking host strings
  rather than resolved addresses, and RUSTSEC-2026-0462, unbounded response body buffering in the
  Streamable HTTP clients.

### Documentation

- `docs/mcp.md` cites the rmcp 3.9.0 source for each rmcp fact.

[API reference for 0.6.0](https://thirtytwobits.github.io/clapham/v0.6.0/) covers all five library
crates with all features enabled.

## 0.5.2

### Fixed

- The libraries build on sha2 0.11.

### Documentation

[API reference for 0.5.2](https://thirtytwobits.github.io/clapham/v0.5.2/) covers all five library
crates with all features enabled.

## 0.5.1

### Fixed

- The `Cargo.lock` each crate ships resolves uuid 1.29.0.

### Documentation

[API reference for 0.5.1](https://thirtytwobits.github.io/clapham/v0.5.1/) covers all five library
crates with all features enabled.

## 0.5.0

### Breaking

- `McpConfig` has a `clock`, an `Arc<dyn Clock>` that operation and request deadlines run on.
  `McpConfig::new` uses `TokioClock`; a host whose tests advance their own clock supplies it. A
  finite HTTP request or response body that passes its deadline fails with `mcp_timeout`.

### Documentation

[API reference for 0.5.0](https://thirtytwobits.github.io/clapham/v0.5.0/) covers all five library
crates with all features enabled.

## 0.4.0

### Breaking

- The crates need Rust 1.95 or later.

### Documentation

[API reference for 0.4.0](https://thirtytwobits.github.io/clapham/v0.4.0/) covers all five library
crates with all features enabled.

## 0.3.3

### Added

- Each release attaches its API reference, `clapham-api-vVERSION.tar.gz`, and the `SHA256SUMS`
  of its files.

### Documentation

- `RELEASING.md` holds the release procedure the London Project shares among its pieces.

[API reference for 0.3.3](https://thirtytwobits.github.io/clapham/v0.3.3/) covers all five library
crates with all features enabled.

## 0.3.2

### Breaking

`docs/contract.md` revises C12.

- A `resources/read` for a URI that no registered template matches answers JSON-RPC `-32602`
  (Invalid Params) with the URI under `data.uri`, where it answered `-32002`. MCP 2026-07-28
  requires `-32602`.
- `Case` is no longer `UnwindSafe` or `RefUnwindSafe`.

### Added

- A resource template may end with one RFC 6570 form-style query expression. `{?a,b}` binds
  optional string properties and `{?name*}` binds every other query parameter into an optional
  object property whose values are strings. Registration refuses a query variable that names a
  required or non-string property or a name another expression binds, and a query template
  beside a template of its path alone. Path-only templates are unchanged.
- `Case::compare` sets a projection that the conformance harness applies to the baseline's
  successful result and to each front end's MCP result or CLI data before comparing them. A
  case without a projection compares its whole result.

### Documentation

`docs/mcp.md` records the accepted template forms and the MCP and rmcp facts they rely on.
`docs/conformance.md` states when a case projects its result.

[API reference for 0.3.2](https://thirtytwobits.github.io/clapham/v0.3.2/) covers all five library
crates with all features enabled.

## 0.3.1

### Breaking

The conformance harness compares resource-policy refusals across front ends. `docs/contract.md`
revises C12. The changes are confined to `clapham-conformance`.

- `Fixture::contributions` is replaced by `Fixture::compose`, which composes fresh state within
  the fixture's bounds under the caller's options. A host executable composes its fixture
  through it.
- `run` compares refusal evidence; a front end that changes a refusal's evidence fails.
- `lists_fixture` composes a configuration bound to the `https://identity.example.com` issuer
  and `https://lists.example.com` audience. It adds the list `private`, belonging to `owner`, and
  four cases. Its configuration attaches the `lists.private` resource policy to `lists.get`, and
  its `items.tick` descriptor names `items.private` and declares `list_access_denied`.
  `ListsHandle::contributions` is unchanged.

### Added

- `Fixture::configured` composes a `Configuration` factory with its providers, resource
  policies, exposures and OAuth resource binding. `Fixture::new` composes contributions directly.

### Documentation

The lists JSON configuration moves from `examples/lists` to `clapham-conformance`, where the
lists fixture and the reference executable share it.

[API reference for 0.3.1](https://thirtytwobits.github.io/clapham/v0.3.1/) covers all five library
crates with all features enabled.

## 0.3.0

### Breaking

The CLI calls its daemon over MCP, and the operation HTTP interface is removed. MCP carries
ordered records under the records extension. `docs/contract.md` revises C02, C05, C06, C08 and
C10 to C12.

- Operation HTTP is removed: `HttpServer::handle_operations` and the `/operations`, `/call` and
  `/ack/{ticket}` routes. `into_router` mounts `/mcp` and the protected-resource metadata.
- `clapham_cli::HttpBackend` is replaced by `McpBackend`, which connects over Streamable HTTP
  with `McpBackend::http` or over a launched daemon's standard streams with
  `McpBackend::stdio`. `clapham-cli` depends on `clapham-mcp-client`.
- `HttpServer::handle` returns a boxed body, and `HttpServer::Response` changes with it, so
  that an SSE reply streams as rmcp writes it.
- `McpError` gains `Unauthenticated` and `Forbidden`. A rejected credential refuses the
  connection as `mcp_unauthenticated`; a binding receives `mcp_forbidden` for a server's 403 and
  `mcp_busy` for its 503, with not-dispatched evidence, where these were `mcp_transport`.
- A record-sink refusal that a handler returns reaches the caller unchanged instead of becoming
  `undeclared_refusal`.
- `ProcessKind` gains `CommandLineStdio`; the conformance suite drives seven front ends.

### Added

- The records extension, `io.github.thirtytwobits.clapham/records`. The server sends each
  record as a notification on the call's response stream and the next only after the client
  acknowledges it; acknowledgements are idempotent and admitted outside the request limits.
  Bound remote tools pass records to the call's sink. A client without the extension receives
  the final result alone.
- The catalogue extension, `io.github.thirtytwobits.clapham/catalogue`, which pages the
  descriptors admitted to the caller whether or not the server's selection exposes
  `clapham.describe`.
- `RECORDS_EXTENSION`, `RECORD_NOTIFICATION`, `ACKNOWLEDGE_REQUEST` and `CATALOGUE_EXTENSION`
  in `clapham-mcp-server`, which answers both extensions' requests through
  `Server::on_custom_request`.
- `McpConnection::call_tool` and `McpConnection::operations` for calls and discovery outside a
  binding, and `McpConfig::operator`, which sizes a connection for an operator such as the CLI.
  A direct call has no deadline; its caller bounds it.
- Tool-result metadata names absent outcome fields under `io.github.thirtytwobits.clapham/absent`
  and marks refusals under `io.github.thirtytwobits.clapham/refusal`, so MCP preserves absent
  content, an absent result and an error outcome whose result has a refusal's shape.
- The reference executable's CLI calls its daemon over stdio with `CLAPHAM_TRANSPORT=stdio`.

### Documentation

`docs/mcp.md` records the MCP 2026-07-28 and rmcp 3.6.0 facts Clapham relies on, with tests
pinning each rmcp fact.

[API reference for 0.3.0](https://thirtytwobits.github.io/clapham/v0.3.0/) covers all five library
crates with all features enabled.

## 0.2.0

### Breaking

Operations are defined with typed Rust inputs, outputs and handlers, and authority comes from
verified OAuth grants. `docs/contract.md` records the revised guarantees C01 to C12.

- Principals are removed: `Principal`, `PrincipalKind`, effect-derived admission defaults,
  `clapham_cli::process_principal` and the CLI `--as` flag. `Call::new`, `Cli::new` and
  `Server::new` take an `OAuthContext`; `Invocation` no longer carries a principal.
- Admission enforces the OAuth resource binding, every required scope and application resource
  policies. Discovery checks operation-level authority; calls also check resource access.
- `Authenticator::authenticate` is asynchronous and returns an `OAuthContext`.
  `McpSelection::principals` is replaced by `McpSelection::scopes`.
- `clapham::ContentBlock` is removed. The operation core carries opaque content; the MCP
  adapters use rmcp's native content types.
- The CLI runs against the authenticated service through a `Backend` instead of in-process.
- `clapham` and `clapham-cli` require Rust 1.88.

### Added

- `TypedOperation` and `TypedOutcome`, which generate schemas and wire conversion from Serde and
  schemars types. Conversion failures are reported separately from application refusals.
- `Configuration`, one atomic composition path for declarative JSON, Rust builders and JSON
  extended programmatically, with a published configuration schema.
- `OAuthIntrospector` for bounded RFC 7662 token introspection, `ScopeGate` and
  `ResourcePolicy`. Token acquisition, refresh and credential storage remain host responsibilities.
- `HttpBackend` for the CLI, with bounded record streaming, one-use authenticated
  acknowledgements, cancellation and effect evidence.
- A typed-operation example and OAuth conformance coverage.

### Documentation

[API reference for 0.2.0](https://thirtytwobits.github.io/clapham/v0.2.0/) covers all five library
crates with all features enabled.

## 0.1.1

### Breaking

Documentation changes only.

### Documentation

[API reference for 0.1.1](https://thirtytwobits.github.io/clapham/v0.1.1/) covers all five library
crates with all features enabled.

## 0.1.0

### Breaking

Initial stable release; there is no earlier Clapham release contract. The MCP client
extraction replaces its source library's model and tool-registry integration with Clapham
contributions, outcomes, refusals and shared bounds. See `provenance.json` for the source
commit, paths and adaptations.

### Added

- Operation descriptors, principals, composition, selection, admission gates and calls, with
  bounded validation, revisions, preview and explicit dispatch evidence.
- Clapham-owned `Principal { id, kind }` and a default gate that admits descriptor principal
  kinds; the defaults exclude agents from administrative and destructive operations until
  the application admits them.
- Descriptor-derived command line with input binding, formats, confirmations and exit codes.
- MCP server over stdio and stateless Streamable HTTP, with authenticated discovery and calls.
- MCP client binding remote tools as daemon contributions over either transport.
- Neutral lists-and-items contribution, reference executable and reusable conformance harness
  covering all six front ends, refusals, discovery, gate visibility and ordered records.
- Generated schemas, wire record and public API snapshots, with Cargo repository gates.
- The 0.1.0 contract with named test evidence, a compiling application walkthrough, and
  command-line, MCP and conformance usage guides. Documentation gates check evidence
  references and keep the walkthrough's Rust example aligned with the core README doctest.
- Release metadata and package inventories, private security reporting and a gated workflow
  that creates draft releases from tags on `main`.

### Scope

The command line runs workspace operations in-process; daemon routing is deferred.
MCP returns final results and discards streaming records in 0.1.0. Applications own workspace
locks, persistence, transactions, authentication, approval coordination and shutdown.

### Documentation

[API reference for 0.1.0](https://thirtytwobits.github.io/clapham/v0.1.0/) covers all five library
crates with all features enabled.
