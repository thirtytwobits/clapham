# Depending on Clapham

Clapham is under development.

The core operation model has no MCP dependency. Add `clapham-cli` for generated command lines,
`clapham-mcp-server` for MCP and `clapham-mcp-client` for remote contributions.
The MCP server's transport features are `stdio`, `http` and `local`; all are enabled by default.

Use `clapham-conformance` as a development dependency to compare fresh application fixtures
through selected adapters. See [conformance](conformance.md), [composition](composing.md) and
[contributing](../CONTRIBUTING.md).

## Taking a release

Clapham publishes nothing to crates.io. Take its crates from a release tag:

```toml
[dependencies]
CRATE = { git = "https://github.com/thirtytwobits/clapham", tag = "vX.Y.Z" }
```

Cargo treats each tag as a separate source, so take every Clapham crate from the
same tag, and commit `Cargo.lock`. The libraries need Rust 1.95 or later.

`SHA256SUMS` lists the files attached to a release. Check a download with
`sha256sum --check --ignore-missing SHA256SUMS`.
