use std::{
    ffi::OsString,
    future::Future,
    io::{self, IsTerminal, Read, Write},
    pin::Pin,
    sync::Arc,
};

use clap::Command;
use clapham::{
    Bounds, CallResult, Cancellation, Category, Evidence, Operation, OperationName, Outcome,
    RecordSink, Refusal, Resolution,
};
use clapham_mcp_client::{McpConfig, McpConnection, McpHttpOptions};
use serde_json::{Map, Value, json};

use crate::{Cli, CliError, Invocation, Shell, output, settings, tree};

/// A server response future, independent of the server's transport.
pub type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Refusal>> + Send + 'a>>;

/// An authenticated connection to the operation service that owns execution.
pub trait Backend: Send + Sync + std::fmt::Debug {
    /// Discover the operations visible to this connection's OAuth grant.
    fn catalogue(&self) -> BackendFuture<'_, Vec<Operation>>;
    /// The deepest node along `path` visible to this connection's OAuth grant, with its
    /// descriptor when it is an operation and all its children, as
    /// [`clapham::Discovery::locate`] and [`clapham::Discovery::children`] define them.
    ///
    /// The default reads the whole catalogue; a service that resolves a node directly
    /// lets an invocation's cost stay independent of the catalogue's size.
    fn resolve(&self, path: Vec<String>) -> BackendFuture<'_, Resolution> {
        Box::pin(async move { Ok(Resolution::from_catalogue(self.catalogue().await?, &path)) })
    }
    /// Invoke without accepting caller-supplied identity or scopes.
    fn call(
        &self,
        invocation: Invocation,
        records: RecordSink,
        cancel: Cancellation,
    ) -> BackendFuture<'_, clapham::Outcome>;
    /// Close the connection, resolving once it has closed. The default resolves at once.
    fn close(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::ready(()))
    }
}

impl Cli {
    /// A command line for an authenticated server's operations. Connecting reads nothing:
    /// each invocation resolves only the command its arguments name.
    pub async fn connect(
        name: impl Into<String>,
        backend: impl Backend + 'static,
        bounds: Bounds,
    ) -> Result<RemoteCli, Refusal> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(crate::configuration("the command name is empty"));
        }
        Ok(RemoteCli {
            name,
            root: None,
            backend: Arc::new(backend),
            bounds,
            deadline: settings::Deadline::default(),
            renderers: output::Renderers::default(),
        })
    }
}

/// A command line whose operations an authenticated service describes and runs.
///
/// Each invocation reads the node of the service's catalogue its arguments name, builds
/// commands for the path to that node and compiles the input schema of the operation it
/// runs. Its cost does not depend on how many operations the service serves. Completions
/// and [`Self::command`] need every command, so they read the whole catalogue.
#[derive(Debug, Clone)]
pub struct RemoteCli {
    name: String,
    root: Option<String>,
    pub(crate) backend: Arc<dyn Backend>,
    pub(crate) bounds: Bounds,
    pub(crate) deadline: settings::Deadline,
    pub(crate) renderers: output::Renderers,
}

impl RemoteCli {
    /// Register a human renderer for one operation, as [`Cli::with_renderer`] does. The
    /// service may not serve the operation; an invalid name refuses as `cli_configuration`.
    pub fn with_renderer<F>(mut self, name: &str, renderer: F) -> Result<Self, Refusal>
    where
        F: Fn(&Operation, &Value, bool) -> String + Send + Sync + 'static,
    {
        name.parse::<OperationName>()
            .map_err(|_| crate::configuration("a renderer must name an operation"))?;
        self.renderers.0.insert(name.into(), Arc::new(renderer));
        Ok(self)
    }

    /// Also place the commands of the `namespace` group at the top level, as
    /// [`Cli::with_root`] does. A namespace that is not one segment of an operation name
    /// refuses as `cli_configuration`; a moved command that has the name of another
    /// top-level command refuses when an invocation or completions read it.
    pub fn with_root(mut self, namespace: &str) -> Result<Self, Refusal> {
        self.root = Some(tree::namespace(namespace)?);
        Ok(self)
    }

    /// Use a host's deadline future, as [`Cli::with_deadline`] does.
    pub fn with_deadline<F, Fut>(self, wait: F) -> Self
    where
        F: Fn(std::time::Duration) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let mut cli = self;
        cli.deadline = settings::Deadline::from_fn(wait);
        cli
    }

    /// Close the service connection, resolving once it has closed.
    pub async fn close(self) {
        self.backend.close().await;
    }

    /// Every command, read from the whole catalogue, for help, inspection or completions.
    pub async fn command(&self) -> Result<Command, Refusal> {
        Ok(self.full().await?.command())
    }

    /// Generate completions for every command, read from the whole catalogue.
    pub async fn completions(&self, shell: Shell) -> Result<String, Refusal> {
        Ok(self.full().await?.completions(shell))
    }

    /// Parse arguments including `argv[0]`, as [`Cli::parse_from`] does, after resolving
    /// the command they name.
    pub async fn parse_from<I, T>(&self, args: I, stdin: impl Read) -> Result<Invocation, CliError>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        self.scoped(&args).await?.parse_from(args, stdin)
    }

    /// Run a prepared invocation, as [`Cli::call`] does, after resolving its operation.
    /// An operation the service does not admit refuses as `unknown_operation`.
    pub async fn call(
        &self,
        invocation: Invocation,
        records: RecordSink,
        cancel: Cancellation,
    ) -> CallResult {
        let path: Vec<String> = invocation.name.split('.').map(str::to_owned).collect();
        let resolution = self.backend.resolve(path.clone()).await?;
        if resolution.depth != path.len() || resolution.operation.is_none() {
            return Err(crate::unknown_operation());
        }
        self.build(&path, resolution, None)?
            .call(invocation, records, cancel)
            .await
    }

    /// Parse and run one invocation, as [`Cli::run_from`] does.
    pub async fn run_from<I, T>(
        &self,
        args: I,
        stdin: impl Read,
        records: RecordSink,
        cancel: Cancellation,
    ) -> Result<Outcome, CliError>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        self.scoped(&args)
            .await?
            .run_from(args, stdin, records, cancel)
            .await
    }

    /// Parse, dispatch and write one process-facing invocation, as
    /// [`Cli::execute_from`] does. A resolution refusal is written to `stderr`.
    pub async fn execute_from<I, T, W>(
        &self,
        args: I,
        stdin: impl Read,
        stdout: W,
        mut stderr: impl Write,
        terminal: bool,
        cancel: Cancellation,
    ) -> u8
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
        W: Write + Send + 'static,
    {
        let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
        match self.scoped(&args).await {
            Ok(cli) => {
                cli.execute_from(args, stdin, stdout, stderr, terminal, cancel)
                    .await
            }
            Err(refusal) => output::write_refusal(&refusal, &mut stderr),
        }
    }

    /// Run process arguments using stdin/stdout/stderr and stdout's terminal status.
    /// Return the exit code to the host; this never terminates the process itself.
    pub async fn run(&self) -> u8 {
        self.execute_from(
            std::env::args_os(),
            io::stdin(),
            io::stdout(),
            io::stderr(),
            io::stdout().is_terminal(),
            Cancellation::new(),
        )
        .await
    }

    /// The command line for the node `args` name.
    async fn scoped(&self, args: &[OsString]) -> Result<Cli, Refusal> {
        let path = command_path(args);
        let first = path.first().map(String::as_str);
        if first.is_some_and(|first| first != tree::COMPLETIONS)
            && let Some(resolution) = self.lifted(&path).await?
        {
            let depth = resolution.depth - 1;
            return self.build(&path[..depth], resolution, None);
        }
        if first == Some(tree::DESCRIBE) {
            // `describe` is the built-in command while the service serves `clapham.describe`.
            let mut served = vec!["clapham".to_owned()];
            served.extend(path.iter().cloned());
            let resolution = self.backend.resolve(served).await?;
            if resolution.depth >= 2 {
                if self
                    .backend
                    .resolve(vec![tree::DESCRIBE.into()])
                    .await?
                    .depth
                    > 0
                {
                    return Err(crate::configuration(
                        "describe collides with a built-in command",
                    ));
                }
                let depth = resolution.depth - 1;
                return self.build(&path[..depth], resolution, None);
            }
        }
        match first {
            Some(tree::COMPLETIONS) => self.full().await,
            _ => {
                let resolution = self.backend.resolve(path.clone()).await?;
                if resolution.depth == 0 {
                    return self.root_from(resolution).await;
                }
                let depth = resolution.depth;
                self.build(&path[..depth], resolution, None)
            }
        }
    }

    /// The node `path` names under the root namespace, when the root namespace has a child
    /// named `path[0]`.
    async fn lifted(&self, path: &[String]) -> Result<Option<Resolution>, Refusal> {
        let (Some(root), Some(first)) = (&self.root, path.first()) else {
            return Ok(None);
        };
        let mut lifted = vec![root.clone()];
        lifted.extend(path.iter().cloned());
        let resolution = self.backend.resolve(lifted).await?;
        if resolution.depth < 2 {
            return Ok(None);
        }
        if first == tree::COMPLETIONS
            || (first == tree::DESCRIBE && self.describe().await?.is_some())
            || self.backend.resolve(vec![first.clone()]).await?.depth > 0
        {
            return Err(tree::collision(root, first));
        }
        Ok(Some(resolution))
    }

    /// The served `clapham.describe` descriptor, which the top-level `describe` command runs.
    async fn describe(&self) -> Result<Option<Operation>, Refusal> {
        Ok(self
            .backend
            .resolve(vec!["clapham".into(), tree::DESCRIBE.into()])
            .await?
            .operation
            .filter(|operation| operation.name.as_str() == "clapham.describe"))
    }

    /// The root command, which also lists `describe` when the service admits it.
    async fn root_from(&self, resolution: Resolution) -> Result<Cli, Refusal> {
        let describe = if resolution
            .children
            .iter()
            .any(|child| child.segment == "clapham" && child.group)
        {
            self.describe().await?
        } else {
            None
        };
        let mut tree = tree::Node::from_resolution(&[], &resolution, describe.as_ref())?;
        if let Some(root) = &self.root
            && resolution
                .children
                .iter()
                .any(|child| child.segment == *root && child.group)
        {
            let listed = self.backend.resolve(vec![root.clone()]).await?;
            tree.lift_listed(root, &listed)?;
        }
        Cli::remote(&self.name, tree, resolution.operation, self)
    }

    fn build(
        &self,
        path: &[String],
        resolution: Resolution,
        describe: Option<&Operation>,
    ) -> Result<Cli, Refusal> {
        let tree = tree::Node::from_resolution(path, &resolution, describe)?;
        Cli::remote(&self.name, tree, resolution.operation, self)
    }

    async fn full(&self) -> Result<Cli, Refusal> {
        let catalogue = self.backend.catalogue().await?;
        let tree = tree::Node::from_operations(&catalogue, self.root.as_deref())?;
        Cli::remote(&self.name, tree, catalogue, self)
    }
}

/// The leading command segments of `args`, after `argv[0]` and global options. A help
/// flag, an operation's own option or a token that cannot name a command ends the path.
fn command_path(args: &[OsString]) -> Vec<String> {
    let mut path = Vec::new();
    let mut tokens = args.iter().skip(1);
    while let Some(token) = tokens.next() {
        let Some(token) = token.to_str() else {
            break;
        };
        match token {
            "--yes" | "--dry-run" | "--raw" => {}
            "--timeout" | "--format" => {
                tokens.next();
            }
            _ if token.starts_with("--timeout=") || token.starts_with("--format=") => {}
            _ if token.starts_with('-') || !tree::valid_name(token) => break,
            _ => path.push(token.to_owned()),
        }
    }
    path
}

/// The request `_meta` key that selects a dry run on Clapham's MCP server.
const PREVIEW_META_KEY: &str = "io.github.thirtytwobits.clapham/preview";

/// The daemon's MCP server, reached through Clapham's MCP client.
///
/// The catalogue comes from the daemon's catalogue extension, which answers from
/// `clapham.describe` whether or not the daemon's selection exposes it. A call is
/// `tools/call`, with the operation's input as its arguments and preview in request `_meta`.
/// Records arrive under the records extension and are acknowledged after the sink accepts
/// each one. A refusal is the daemon's refusal, unchanged; an error outcome stays an outcome.
/// Cancelling a call closes its response stream.
#[derive(Clone)]
pub struct McpBackend {
    connection: McpConnection,
}

impl std::fmt::Debug for McpBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpBackend").finish_non_exhaustive()
    }
}

impl McpBackend {
    /// Use a connection the host established, normally configured by [`McpConfig::operator`].
    pub fn new(connection: McpConnection) -> Self {
        Self { connection }
    }

    /// Connect to the daemon's Streamable HTTP endpoint with a token issued for its audience.
    pub async fn http(
        endpoint: impl Into<String>,
        token: impl Into<String>,
    ) -> Result<Self, Refusal> {
        let mut options = McpHttpOptions::new(endpoint);
        options.bearer_token = Some(token.into());
        McpConnection::http(options, operator())
            .await
            .map(Self::new)
            .map_err(|error| error.refusal(Evidence::NotDispatched))
    }

    /// Connect over a launched daemon's standard streams, whose authority its host bound.
    pub async fn stdio<R, W>(reader: R, writer: W) -> Result<Self, Refusal>
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        McpConnection::stdio(reader, writer, Default::default(), operator())
            .await
            .map(Self::new)
            .map_err(|error| error.refusal(Evidence::NotDispatched))
    }
}

pub(crate) fn operator() -> McpConfig {
    McpConfig::operator("daemon", "operator")
}

impl Backend for McpBackend {
    fn catalogue(&self) -> BackendFuture<'_, Vec<Operation>> {
        Box::pin(async move {
            self.connection
                .operations()
                .await
                .map_err(|error| error.refusal(Evidence::NotDispatched))
        })
    }
    /// One resolve request when the daemon declares the resolve extension; otherwise the
    /// whole catalogue, as the default does.
    fn resolve(&self, path: Vec<String>) -> BackendFuture<'_, Resolution> {
        Box::pin(async move {
            if !self.connection.resolves() {
                return Ok(Resolution::from_catalogue(self.catalogue().await?, &path));
            }
            self.connection
                .resolve(&path)
                .await
                .map_err(|error| error.refusal(Evidence::NotDispatched))
        })
    }
    fn call(
        &self,
        invocation: Invocation,
        records: RecordSink,
        cancel: Cancellation,
    ) -> BackendFuture<'_, Outcome> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(Refusal::not_dispatched(
                    "cancelled",
                    Category::Interrupted,
                    "cancelled before dispatch",
                ));
            }
            let Value::Object(arguments) = invocation.input else {
                return Err(crate::usage("operation input must be a JSON object"));
            };
            let mut meta = Map::new();
            if invocation.preview {
                meta.insert(PREVIEW_META_KEY.into(), json!(true));
            }
            let call = self
                .connection
                .call_tool(&invocation.name, arguments, meta, records);
            // Dropping the call cancels it.
            tokio::select! {
                biased;
                () = cancel.cancelled() => Err(Refusal::new(
                    "cancelled",
                    Category::Interrupted,
                    "the request was cancelled",
                )
                .with_evidence(Evidence::Uncertain)),
                outcome = call => outcome,
            }
        })
    }
    /// Close the connection as [`McpConnection::close`] does.
    fn close(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.connection.close())
    }
}
