# Clapham

Clapham serves one definition of an application's operations through MCP, a generated CLI
and direct Rust calls. Authorisation, refusals and results are the same through each.

## Purpose

An application that offers its operations to agents over MCP and to people and scripts on a
command line otherwise defines each operation twice, and keeps scopes, error codes and output
in step by hand. With Clapham the application defines each operation once:

- **Typed definition.** Rust input and output types generate the schemas, the MCP tool and
  the CLI command with its help, argument binding and completions.
- **Authority.** An operation declares the OAuth scopes and resource policies it requires.
  One runner enforces them before dispatch, and discovery lists a caller only the operations
  its grant admits.
- **Declared refusals.** An operation declares its refusal codes. A code reaches an MCP
  client, the CLI's standard error and a Rust caller unchanged, and its category sets the
  CLI's exit code.
- **Dispatch evidence.** A refusal records whether the handler was not entered, completed
  or may have run.
- **Ordered records.** A streaming operation's records are delivered in order and
  acknowledged, over MCP as well as in process.
- **Conformance.** `clapham-conformance` runs one set of cases through every front end as
  separate processes and compares results, refusals, exit codes and visibility.

[The contract](docs/contract.md) states each guarantee and names the tests that hold it.

Clapham uses [rmcp](https://github.com/modelcontextprotocol/rust-sdk) for the MCP protocol
and [clap](https://github.com/clap-rs/clap) for command-line parsing. An application that
needs an MCP server alone, or a CLI alone, can use either directly.

## Getting started

The [Quickstart](crates/clapham/README.md#quickstart) defines an operation and calls it
under two grants.

The [local example](examples/local/README.md) is a running host with a generated CLI and an
MCP bridge. It needs no authorisation server. Start the host in one terminal and call it from
another:

```console
cargo run -p clapham-local -- serve
cargo run -p clapham-local -- lists get tasks
cargo run -p clapham-local -- items tick tasks a
```

[Depending on Clapham](docs/using-a-release.md) covers adding the crates to an application.

## Design

JSON and typed Rust builders configure the same composition model. Applications can load
JSON and extend it programmatically before atomic validation.

OAuth establishes authority. The shared runner enforces scopes and application resource
policy before dispatch. rmcp implements MCP protocol machinery; the OAuth library implements
introspection requests. Applications own their authorisation server, credentials, account and
resource policy, persistence, workspace ownership and lifecycle.

The CLI discovers its authenticated service and derives commands, help, argument binding,
completions and presentation. Against a daemon it is Clapham's MCP client, and the records
extension preserves ordered records, refusal codes and effect evidence. Remote MCP contributions retain pinned definitions,
credential-scoped revisions and explicit controls over replay.

## Development

The core, CLI and MCP libraries require Rust 1.95. Repository gates use Rust 1.99.0.
Clapham is under development.

- [Local application, no authorisation server](examples/local/README.md)
- [Typed application with OAuth introspection](examples/typed/src/main.rs)
- [JSON plus Rust application](examples/lists/README.md)
- [Configuration and OAuth setup](docs/composing.md)
- [Operation contract and test evidence](docs/contract.md)
- [MCP](docs/mcp.md)
- [Conformance](docs/conformance.md)
- [Contributing](CONTRIBUTING.md)
- [Security](SECURITY.md)

## Licence

MIT. See [LICENSE](LICENSE).
