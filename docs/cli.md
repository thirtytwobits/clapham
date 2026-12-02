# Command line

`Cli::connect` derives its commands from an authenticated operation service. Connecting reads
nothing; each invocation resolves the command its arguments name and compiles the input schema
of the operation it runs, so its cost does not depend on how many operations the service serves.
Completions read every command. `McpBackend`
calls the daemon's MCP server through Clapham's MCP client, over Streamable HTTP with an OAuth
token supplied by the host's credential store, or over the standard streams of a daemon the
host launched. The service owns execution, resource access and shared validation. `Cli::new` supports trusted in-process embedding with
verified authority supplied by its host.

Commands split complete operation names at dots. `with_root` also places one namespace's
commands at the top level, so a program named after its namespace need not repeat it; the
namespace's own command stays, hidden from help and completions. A moved command that has the
name of another top-level command refuses as `cli_configuration`. `Cli::selected` builds the
in-process command line from a selection. The top-level `describe` command runs
`clapham.describe` while the selection includes it or the service serves it; otherwise
`describe` is an ordinary command. Flags derive from the input schema;
positionals, descriptions and titles supply presentation. Scalar binding retains JSON types.
Object/array inputs accept JSON values. Whole-object JSON and individual properties conflict.
Use the generated `--help` for syntax.

Confirmation and unsupported-preview checks precede stdin reads. Confirmation does not grant
permission. Remote calls send only operation arguments and preview; the OAuth grant determines
authority. Discovery-hidden commands fail as usage errors before dispatch.

Terminal output uses fields or tables. Pipes use versioned NDJSON envelopes. Ordered records
arrive under the [records extension](mcp.md#records-extension) and are flushed before the sink
acknowledges them, followed by one terminal result. Domain
refusals are unchanged JSON on stderr and use their category's exit code. Human renderers
can be registered per operation without changing structured output.

Cancellation and timeouts affect only the invocation and close the call's response stream.
Lost delivery leaves effects uncertain; HTTP redirects and retries are disabled. A credential the
daemon does not accept refuses as `mcp_unauthenticated`. See [daemon mode](mcp.md#cli-daemon-mode). See [the library](../crates/clapham-cli/README.md),
[application guide](composing.md) and [contract](contract.md).
