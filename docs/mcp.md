# MCP

Clapham's MCP adapters use MCP 2026-07-28 and require rmcp 3.11 or a later 3.x release.
`Cargo.lock` records rmcp 3.16.0, the release the gates run against. All library crates require Rust 1.95.
The core operation model has no rmcp dependency.

## Server

`Server` binds host-verified OAuth authority to a private stdio connection. `HttpServer` requires a composed OAuth resource binding and
authenticates every request using asynchronous middleware. `OAuthIntrospector` delegates
RFC 7662 requests to the OAuth library and checks active status, issuer, audience, subject,
expiry and not-before. Introspection extension claims remain available to resource policy.

`into_router` mounts MCP at `/mcp` and the protected-resource metadata. The application
supplies its listener, TLS and shutdown. Host/Origin validation and MCP protocol
handling use rmcp. Bounds limit input/output, catalogue sizes, active requests and waiting work.

The server reports the composed set's application identity as its implementation in the
`server/discover` result's metadata, or Clapham's name and version when composition recorded
none.

Tool definitions and annotations derive from operations. Scope requirements and host policy
control visibility. Calls additionally validate typed input and run resource policies. Domain
refusals retain their codes in structured tool errors, marked under
`io.github.thirtytwobits.clapham/refusal` in result metadata. Native rmcp content blocks stay inside
the adapters; the core carries opaque content. Result metadata carries explicit effect evidence
under `io.github.thirtytwobits.clapham/evidence`, and under `io.github.thirtytwobits.clapham/absent`
the outcome fields that are absent: `content`, which MCP's required content list cannot omit, and
`result`, whose absence differs from a JSON null.

`HttpServer::handle` bounds a JSON reply as a whole. It streams an SSE reply as rmcp writes it,
each event bounded, and holds the request's queue and execution permits until the stream ends.

## Records extension

The records extension, `io.github.thirtytwobits.clapham/records`, carries a streaming
operation's records over MCP. The server declares it in its `server/discover` capabilities and
the client in each request's client capabilities. A tool whose operation streams carries `true`
under the extension identifier in its `_meta`.

- A client that declares the extension sends a records token in the `tools/call` request's
  `_meta` under the extension identifier. A token in use by an in-flight call refuses the call
  with `-32602`.
- The server sends each record as an `io.github.thirtytwobits.clapham/record` notification on
  the call's response stream, with params `{token, sequence, record}` and `sequence` from 1,
  then the final result.
- The client acknowledges each record with an `io.github.thirtytwobits.clapham/acknowledge`
  request, with params `{token, sequence}`, after its sink accepts the record. The server sends
  the next record only after the acknowledgement. Only the grant that began the call may
  acknowledge its records. Repeating the acknowledgement of the record last accepted succeeds
  while the call is in flight.
- Acknowledgements are admitted outside the request queue and execution permits, and over stdio
  outside the active-request and lifetime counts. Over Streamable HTTP, a request whose
  `Mcp-Method` names the acknowledgement answers nothing else.
- The client repeats an acknowledgement once after a transport failure. An acknowledgement it
  cannot confirm, a sink refusal or a record out of sequence cancels the call with uncertain
  evidence.
- The record sink refuses a notification over `bounds.message_bytes` with `result_too_large`
  and an unacknowledged record with `record_delivery_failed`, both with uncertain evidence. A
  handler that returns the refusal carries it to the caller unchanged, without declaring it.
  Closing the response stream, or `notifications/cancelled` over stdio, cancels the call.
- A client that does not declare the extension, or sends no token, receives the final result
  alone.

The client bounds each SSE event to `bounds.message_bytes` with its framing, and an SSE reply
to one event beyond the notifications it has admitted. Acknowledgement paces a call's records,
so the record a call awaits is outside the connection's lifetime notification and byte budgets;
a record that arrives while the call holds another is counted.

## CLI daemon mode

The CLI's daemon mode is Clapham's MCP client. The server declares two catalogue extensions in
`server/discover`, and both list what `clapham.describe` would list to the caller, whether or
not the server's selection exposes it.

- `io.github.thirtytwobits.clapham/catalogue`, with an optional `cursor`, returns
  `{operations, nextCursor?}`: one page of the admitted descriptors, bounded as `tools/list` is.
- `io.github.thirtytwobits.clapham/catalogue/resolve`, with `path`, an array of name segments,
  returns `{depth, operation?, children, nextCursor?}`: the deepest admitted node along `path`,
  its descriptor when it is an operation, and one page of its admitted children, each
  `{segment, operation, group, title?, description?}`. A request with a `cursor` returns the
  next page of children.

A cursor names the server's selection revision and the last entry it returned. Each page
reflects admission when it is served: an operation whose admission changes during a read may
appear or be missing, no entry is repeated, and none that stays admitted is skipped.

An invocation resolves the command its arguments name with one resolve request; completions
read the whole catalogue. Against a server that does not declare the resolve extension,
`McpBackend` reads the whole catalogue instead. `McpBackend` calls each operation as `tools/call`, with its input as arguments and
`--dry-run` as `io.github.thirtytwobits.clapham/preview` in request `_meta`. Records arrive under
the records extension and print as NDJSON, each acknowledged after the output sink accepts it.
A tool result marked as a refusal is that refusal; an error outcome stays an outcome whatever
its result's shape. Cancelling closes the call's
response stream, or sends `notifications/cancelled` over stdio.

`McpConfig::operator` sizes the connection for an operator: the largest message `Bounds`
allows and one call at a time. `McpConnection::call_tool` has no deadline: the CLI's
`--timeout` and cancellation bound each call, and a `tools/call` request over Streamable HTTP
has no request deadline of its own. The CLI obtains tokens through the application's OAuth
client or credential store and cannot choose identity in arguments. A credential the server
does not accept refuses the connection with `mcp_unauthenticated`. The server's refusal before
dispatch, such as an `insufficient_scope` challenge or `server_busy`, reaches the CLI unchanged;
a bound remote tool receives the bounded `mcp_forbidden` or `mcp_busy` instead.

## Local attachment

MCP's stdio transport has the client launch the server as a subprocess, and an implementation
using it retrieves credentials from the environment rather than through MCP authorisation. A
host that is already running is not the client's subprocess, so it serves a local attachment:

- `LocalListener::bind` listens on a loopback port and writes `{"version":1,"port":…,"token":…}`
  to a file the host names, with a token of 32 random bytes in hex. On Unix the file has mode
  `0600`. The listener removes the file when it is dropped, if the file still holds its token.
- A client connects to `127.0.0.1` on that port and sends `CLAPHAM-LOCAL/1 <token> <name>` and a
  newline, where the name has 1 to 64 ASCII letters, digits, `.`, `_` or `-`. A wrong token, a
  malformed greeting or an expired greeting deadline closes the connection before the
  `Grantor` runs.
- The grantor builds the connection's `OAuthContext` from its `Attachment`, or refuses it by
  returning `None`, which closes the connection. A granted connection receives
  `CLAPHAM-LOCAL/1 OK` and a newline, then carries MCP as `Server::serve_io` does, under a clone
  of the host's `Server` bound to the grant.
- When a granted connection ends, the listener awaits `Grantor::detached` with its `Attachment`
  and grant, then closes its side. This includes a failed greeting reply and listener shutdown
  during MCP initialisation. `LocalListener::serve` waits for every such call to finish.
- Connections awaiting a greeting or grant are bounded, 16 by default; one beyond the bound is
  closed on accept. The greeting deadline is five seconds by default and runs on Tokio's timer
  or a host's deadline future.

`McpBackend::local` refuses as `local_unavailable` when the endpoint is missing or malformed or
the host does not accept connections, and as `mcp_unauthenticated` when the host closes the
attachment. `McpBackend::local_with` attaches over a connection its `McpConfig` configures, whose
deadlines run on `McpConfig::clock`. Closing a local backend or a `RemoteCli` waits for the host
to close the attachment after the grantor has heard it detach. A transport failure or the
operation deadline can end that wait early. `bridge` copies standard input to the attachment
and the attachment to standard output. End of input half-closes the attachment, and the
bridge returns when the host closes it.

## Remote connections

The host supplies approved upstream endpoints or process streams, OAuth credentials scoped
to the upstream audience, finite bounds and explicit local permission requirements. Remote
metadata cannot grant authority. Configure required scopes on `McpSelection`; effect hints
remain behavioural information. Register the resulting contribution through the shared
configuration's connection registry or ordinary trusted composition.

Bindings pin definitions, aliases and credential-scope revisions. Tool-list notifications and
failed refreshes invalidate stale bindings. Deadlines run on `McpConfig::clock`. Call deadlines,
lost replies and disconnects preserve uncertainty. `McpConnection::close` resolves once the
transport has closed: a stream transport that has not failed closes its output and has closed
when the server closes its own, or at the connection's operation deadline. Redirects, automatic replay and session reinitialisation remain disabled
by the bounded client. Scope changes require a new authenticated connection/binding.

See [the client library](../crates/clapham-mcp-client/README.md),
[application guide](composing.md) and [contract](contract.md).

Register resource URI templates on `Server::resources` or `HttpServer::resources` against
query operations. The adapter validates templates and derives native rmcp annotations from
operation behaviour. Resource registration belongs to the MCP adapter.

A template is an [RFC 6570](https://www.rfc-editor.org/rfc/rfc6570) URI template. Simple path
expressions, `{name}`, bind string properties of the operation's input. One
[form-style query expression](https://www.rfc-editor.org/rfc/rfc6570#section-3.2.8) may end
the template:

- `{?a,b}` binds optional string properties.
- `{?name*}` binds every other query parameter into the optional object property `name`, whose
  values are strings.

A query variable that names a required property, a property of another type or a name another
expression binds refuses registration. A read URI matches when every path variable and query
parameter percent-decodes to UTF-8 and every parameter is bound. A URI that no template
matches answers `-32602` with the URI under `data.uri`. A query template shares its path's
shape, so it cannot be registered beside a template of that path alone.

## Protocol facts

Clapham's MCP design relies on these facts. The
[server fact tests](../crates/clapham-mcp-server/src/rmcp_facts.rs) and
[client fact tests](../crates/clapham-mcp-client/tests/rmcp_facts.rs) pin each rmcp row.
rmcp source paths are relative to the rmcp 3.16.0 crate root.

### MCP 2026-07-28

| Fact | Source |
|---|---|
| A server may answer any request with an SSE stream scoped to that request, carrying notifications before the final response. The notifications must relate to the originating request; `notifications/progress` and `notifications/message` are examples, not a closed set. | [Streamable HTTP: Receiving Messages](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#receiving-messages) |
| In the stdio transport the client launches the server as a subprocess; messages are delimited by newlines. | [stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio) |
| Implementations using the stdio transport should not follow MCP authorisation and instead retrieve credentials from the environment. | [Authorization: Protocol Requirements](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization#protocol-requirements) |
| Every transport carries the same patterns: a request is answered by a response, optionally preceded by notifications scoped to it. stdio carries them as newline-delimited JSON-RPC on one shared channel. | [Message patterns](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns), [stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio) |
| Messages on one request's stream arrive in the order sent, because the stream is a single SSE response or a single stdio pipe. | follows from the two rows above |
| Closing a request's SSE stream cancels that request; on stdio the client sends `notifications/cancelled`. | [Streamable HTTP: Cancellation](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#cancellation), [stdio: Cancellation](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio#cancellation) |
| Servers do not initiate requests. Server-to-client interactions are input requests inside an `InputRequiredResult` (MRTR). | [Message patterns](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns), [SEP-2322](https://modelcontextprotocol.io/seps/2322-MRTR.md) |
| The core protocol defines no client-to-server notifications over Streamable HTTP. A server that accepts a notification POST answers `202 Accepted` with no body. | [Streamable HTTP: Sending Messages](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#sending-messages) |
| Extensions are identified as `{vendor-prefix}/{extension-name}` and declared under an `extensions` map in client and server capabilities. A party whose peer lacks an extension reverts to core behaviour or rejects the request. SEP-2133 is Final. | [SEP-2133](https://modelcontextprotocol.io/seps/2133-extensions.md), [`ClientCapabilities.extensions`](https://modelcontextprotocol.io/specification/2026-07-28/schema#clientcapabilities-extensions), [`ServerCapabilities.extensions`](https://modelcontextprotocol.io/specification/2026-07-28/schema#servercapabilities-extensions) |
| A client declares its capabilities in each request's `_meta` under `io.modelcontextprotocol/clientCapabilities`; servers must not infer them from earlier requests. A server declares its capabilities in `DiscoverResult`. | [`RequestMetaObject`](https://modelcontextprotocol.io/specification/2026-07-28/schema#requestmetaobject-iomodelcontextprotocolclientcapabilities), [`DiscoverResult`](https://modelcontextprotocol.io/specification/2026-07-28/schema#discoverresult-capabilities) |
| A progress value must increase with each notification; progress carries a number, an optional total and an optional human-readable message, and both sides should rate-limit it. Progress notifications are not a record channel. | [Progress](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/progress.md) |
| Resource templates are RFC 6570 URI templates. `resources/read` names one resource by its `uri`, and servers must validate every resource URI. | [Resource Templates](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#resource-templates), [Reading Resources](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#reading-resources), [Security Considerations](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#security-considerations) |
| A server must answer a `resources/read` for a resource that does not exist with JSON-RPC `-32602` (Invalid Params); the specification's example carries the URI under `data.uri`. Clients should also accept `-32002`, which earlier protocol versions used. | [Resources: Error Handling](https://modelcontextprotocol.io/specification/2026-07-28/server/resources#error-handling) |
| A result's `_meta` may carry `io.modelcontextprotocol/serverInfo`, an `Implementation` with a required `name` and `version`; `server/discover` should include it. The value is self-reported and intended for display, logging and debugging; clients should not change their behaviour or make security decisions on it. | [`ResultMetaObject`](https://modelcontextprotocol.io/specification/2026-07-28/schema#resultmetaobject-iomodelcontextprotocolserverinfo), [`Implementation`](https://modelcontextprotocol.io/specification/2026-07-28/schema#implementation), [Discover](https://modelcontextprotocol.io/specification/2026-07-28/server/discover) |
| SEP-2998, partial tool results, was closed on 22 September 2026 without acceptance; new SEPs require a Working Group. | [modelcontextprotocol#2998](https://github.com/modelcontextprotocol/modelcontextprotocol/pull/2998) |

### rmcp 3.16.0

| Fact | Source |
|---|---|
| A server handler sends a request-scoped notification, including a `CustomNotification { method, params }`, through `RequestContext::peer`. `Peer::send_notification` returns once the transport has written the message, so a handler that awaits each send writes its notifications in order before its response. | `src/service.rs` (`RequestContext`, `Peer::send_notification`, the serve loop's `PeerSinkMessage::Notification` arm), `src/model.rs` (`CustomNotification`) |
| The stateless Streamable HTTP server prefers a JSON reply, and falls back to SSE when the handler emits a notification before its response. | `src/transport/streamable_http_server/tower.rs` (`StreamableHttpServerConfig::json_response`, `serve_negotiated_request_directly`) |
| A client receives custom notifications through `ClientHandler::on_custom_notification`. `NotificationContext` carries no originating request id, so a request-scoped notification must carry its own correlation key. | `src/handler/client.rs`, `src/service.rs` (`NotificationContext`) |
| The serve loop runs each incoming notification's handler in its own task, so handlers are not ordered with one another or with the response. A notification that carries a subscription id goes to that subscription's channel instead of a handler. | `src/service.rs` (the serve loop's `JsonRpcMessage::Notification` arm, `spawn_service_task`, `Peer::subscription_sender`) |
| The stateless server answers a client notification `202 Accepted` and drops it without calling the handler. | `src/transport/streamable_http_server/tower.rs` (`ClientJsonRpcMessage::Notification` in the stateless path of `handle_post`) |
| `ResourceTemplate::uri_template` and `ReadResourceRequestParams::uri` are strings. rmcp serialises a template and passes a read URI to `ServerHandler::read_resource` unchanged, without expanding or validating either. | `src/model/resource.rs` (`ResourceTemplate`), `src/model.rs` (`ReadResourceRequestParams`), `src/handler/server.rs` (`ServerHandler::read_resource`) |
| The client passes its cancellation token to the serve loop. `RunningService::waiting` joins that loop, which awaits `Transport::close` before it ends. | `src/service/client.rs` (`serve_client_with_lifecycle_and_ct`), `src/service.rs` (`RunningService::waiting`, `serve_inner`) |
| Server initialisation waits for a client message before returning a running service. | `src/service/server.rs` (`serve_server_with_ct_inner`) |
| Custom requests reach `ServerHandler::on_custom_request`. The serve loop runs each request's handler in its own task, so a custom request is answered while a `tools/call` is held, including on the same stdio connection. | `src/handler/server.rs`, `src/service.rs` (the serve loop's `JsonRpcMessage::Request` arm) |
