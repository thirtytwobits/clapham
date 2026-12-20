# Local example

A host that is already running serves two operations, `lists.get` and `items.tick`, to its
own command line and to MCP clients through a [local attachment](../../docs/mcp.md#local-attachment).
It needs no authorisation server: the host grants each attachment its authority. It keeps
one list, `tasks`, in memory.

Start the host. It prints its endpoint file and serves until it is interrupted or its
standard input closes:

```console
cargo run -p clapham-local -- serve
```

From another terminal, call it through the generated command line:

```console
cargo run -p clapham-local -- --help
cargo run -p clapham-local -- lists get tasks
cargo run -p clapham-local -- items tick tasks a
cargo run -p clapham-local -- lists get absent
```

The last command refuses as `list_not_found` on standard error and exits with 66, the exit
code of the `not_found` category.

## MCP client

`clapham-local mcp` carries MCP between its standard streams and the host. Configure an MCP
client to launch the built executable, `target/debug/clapham-local`, by its absolute path
with the argument `mcp`.

The host grants the attachment named `cli` the scopes `lists:read` and `items:tick`, and
every other attachment `lists:read` alone. The MCP client is therefore offered `lists.get`
and not `items.tick`, and reads the items the command line ticked.

## Endpoint file

The endpoint file is `clapham-local.json` in the system's temporary directory.
`CLAPHAM_LOCAL_ENDPOINT` names another path for the host and its clients. An application
names a file in its own data directory.

```console
cargo test -p clapham-local
```

The test runs the host, the command line and an MCP client through the bridge as processes.
