#![doc = include_str!("../README.md")]

mod backend;
pub use backend::{Backend, BackendFuture, McpBackend, RemoteCli};
mod local;
pub use local::{bridge, bridge_io};
mod input;
mod output;
mod process;
mod settings;
mod tree;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use clap::{Command, error::ErrorKind};
use clapham::{
    Bounds, CallResult, Cancellation, Category, ComposedSet, InputSchema, Locality, OAuthContext,
    Operation, RecordSink, Refusal, Selection,
};
use serde_json::Value;

pub use output::{envelope_schema, write_refusal};
pub use settings::{Format, OutputOptions, Shell};

/// A parsed invocation, ready for the ordinary composed-set call runner.
#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    /// The complete operation name, with command-line aliases resolved.
    pub name: String,
    /// The input object, validated against the operation's schema.
    pub input: Value,
    /// Whether administrative or destructive effects were explicitly confirmed.
    pub yes: bool,
    /// Whether to run a preview rather than commit a change.
    pub preview: bool,
    /// The call budget, starting after confirmation; zero cancels before dispatch.
    pub timeout: Option<Duration>,
    /// Output selection for the process-facing runner.
    pub output: OutputOptions,
}

impl Invocation {
    /// An invocation without confirmation, preview or timeout, with automatic output.
    /// The call runner still validates input and enforces every safeguard.
    pub fn new(name: impl Into<String>, input: Value) -> Self {
        Self {
            name: name.into(),
            input,
            yes: false,
            preview: false,
            timeout: None,
            output: OutputOptions::default(),
        }
    }
}

/// Help is a successful early exit; every other error retains a typed refusal.
#[derive(Debug, Clone, PartialEq)]
pub enum CliError {
    /// Help or a generated completion script, for the host to write to stdout.
    Help(String),
    /// A parsing, configuration or call refusal, for the host to report.
    Refusal(Refusal),
}

impl CliError {
    /// Zero for help, otherwise the refusal category's command-line exit code.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Help(_) => 0,
            Self::Refusal(refusal) => refusal.category.exit_code(),
        }
    }
}

impl From<Refusal> for CliError {
    fn from(refusal: Refusal) -> Self {
        Self::Refusal(refusal)
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Help(text) => formatter.write_str(text),
            Self::Refusal(refusal) => refusal.fmt(formatter),
        }
    }
}

impl std::error::Error for CliError {}

/// A command tree built from one composed set's immutable descriptors.
///
/// Construction does not run handlers or acquire workspace exclusivity. The host
/// acquires that exclusivity before composing its held-workspace contributions.
#[derive(Debug, Clone)]
pub struct Cli {
    source: Source,
    command: Command,
    tree: tree::Node,
    deadline: settings::Deadline,
    renderers: output::Renderers,
}

/// Where a command line's operations are described, validated and run.
#[derive(Debug, Clone)]
enum Source {
    /// A composed set run in this process under authority supplied by the host.
    Local(Box<Local>),
    /// Descriptors read from an authenticated service that runs them.
    Remote {
        backend: Arc<dyn Backend>,
        operations: Arc<BTreeMap<String, Remote>>,
        bounds: Bounds,
    },
}

#[derive(Debug, Clone)]
struct Local {
    set: ComposedSet,
    selection: Selection,
    auth: OAuthContext,
    /// The namespace whose commands are also at the top level.
    root: Option<String>,
}

/// A served descriptor and its input schema, compiled when an input is first validated.
#[derive(Debug)]
struct Remote {
    descriptor: Operation,
    input: OnceLock<Result<InputSchema, Refusal>>,
}

impl Remote {
    fn new(descriptor: Operation) -> Self {
        Self {
            descriptor,
            input: OnceLock::new(),
        }
    }
}

impl Cli {
    /// Build nested commands and schema-derived arguments, without dispatching.
    ///
    /// Unrepresentable names and colliding flags refuse as `cli_configuration`.
    /// The host supplies authority established by trusted OAuth middleware.
    pub fn new(
        name: impl Into<String>,
        set: ComposedSet,
        auth: OAuthContext,
    ) -> Result<Self, Refusal> {
        let selection = set.all();
        Self::local(name.into(), set, selection, auth)
    }

    /// [`Self::new`] over the operations `names` select from `set`, as
    /// [`ComposedSet::select`] selects them; an unknown name refuses as `unknown_operation`.
    /// Commands, help and calls use only the selection, so an unselected operation refuses
    /// as `usage` when parsed and as `unknown_operation` when called. The top-level
    /// `describe` command exists while `clapham.describe` is selected.
    pub fn selected<I, S>(
        name: impl Into<String>,
        set: ComposedSet,
        names: I,
        auth: OAuthContext,
    ) -> Result<Self, Refusal>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let selection = set.select(names)?;
        Self::local(name.into(), set, selection, auth)
    }

    fn local(
        name: String,
        set: ComposedSet,
        selection: Selection,
        auth: OAuthContext,
    ) -> Result<Self, Refusal> {
        let tree = tree::Node::from_operations(selection.operations(), None)?;
        let command = settings::command(tree.command(&name)?);
        Ok(Self {
            source: Source::Local(Box::new(Local {
                set,
                selection,
                auth,
                root: None,
            })),
            command,
            tree,
            deadline: settings::Deadline::default(),
            renderers: output::Renderers::default(),
        })
    }

    /// Also place the commands of the `namespace` group at the top level, so that `module
    /// set` runs `namespace.module.set` as `namespace module set` does. Help and completions
    /// leave out the namespace's own command, unless it is itself an operation. A later call
    /// replaces the namespace.
    ///
    /// A moved command that has the name of another top-level command, or a namespace that
    /// is not one segment of an operation name, refuses as `cli_configuration`.
    pub fn with_root(mut self, namespace: &str) -> Result<Self, Refusal> {
        self.local_mut()?.root = Some(tree::namespace(namespace)?);
        self.rebuild()
    }

    /// The in-process source, which a served command line does not have.
    fn local_mut(&mut self) -> Result<&mut Local, Refusal> {
        match &mut self.source {
            Source::Local(local) => Ok(local),
            Source::Remote { .. } => Err(configuration(
                "a served command line follows its service's selection",
            )),
        }
    }

    /// Build the tree and command again with the root namespace.
    fn rebuild(mut self) -> Result<Self, Refusal> {
        let tree = {
            let local = self.local_mut()?;
            tree::Node::from_operations(local.selection.operations(), local.root.as_deref())?
        };
        self.command = settings::command(tree.command(self.command.get_name())?);
        self.tree = tree;
        Ok(self)
    }

    /// A command line over served descriptors, whose inputs are validated locally and
    /// whose calls go to `backend`.
    fn remote(
        name: &str,
        tree: tree::Node,
        descriptors: impl IntoIterator<Item = Operation>,
        remote: &RemoteCli,
    ) -> Result<Self, Refusal> {
        let command = settings::command(tree.command(name)?);
        let operations = descriptors
            .into_iter()
            .map(|descriptor| (descriptor.name.to_string(), Remote::new(descriptor)))
            .collect();
        Ok(Self {
            source: Source::Remote {
                backend: remote.backend.clone(),
                operations: Arc::new(operations),
                bounds: remote.bounds.clone(),
            },
            command,
            tree,
            deadline: remote.deadline.clone(),
            renderers: remote.renderers.clone(),
        })
    }

    /// The descriptor of an operation this command line can run.
    fn descriptor(&self, name: &str) -> Option<&Operation> {
        match &self.source {
            Source::Local(local) => local.set.get(name).map(|operation| operation.descriptor()),
            Source::Remote { operations, .. } => {
                operations.get(name).map(|operation| &operation.descriptor)
            }
        }
    }

    /// Validate `input` against the named operation's input schema.
    fn validate_input(&self, name: &str, input: &serde_json::Value) -> Result<(), Refusal> {
        match &self.source {
            Source::Local(local) => local
                .set
                .get(name)
                .expect("the tree uses composed operations")
                .validate_input(input),
            Source::Remote {
                operations, bounds, ..
            } => {
                let operation = operations
                    .get(name)
                    .expect("the tree uses served operations");
                operation
                    .input
                    .get_or_init(|| {
                        operation
                            .descriptor
                            .compile_input(bounds)
                            .map_err(|error| configuration(error.to_string()))
                    })
                    .as_ref()
                    .map_err(Clone::clone)?
                    .validate(input)
            }
        }
    }

    fn message_bytes(&self) -> usize {
        match &self.source {
            Source::Local(local) => local.set.bounds().message_bytes,
            Source::Remote { bounds, .. } => bounds.message_bytes,
        }
    }

    /// A detached clap tree for help, inspection or shell completion generation.
    pub fn command(&self) -> Command {
        self.command.clone()
    }

    /// Parse arguments including `argv[0]`, reading `stdin` only for `--json -`.
    ///
    /// Whole-object JSON and property arguments are mutually exclusive. Syntax
    /// and flag type-conversion errors refuse as `usage` (exit 2). Complete input
    /// validation retains the core's `invalid_input` refusal (exit 65).
    /// Help returns [`CliError::Help`] without reading stdin or calling a handler.
    pub fn parse_from<I, T>(&self, args: I, stdin: impl Read) -> Result<Invocation, CliError>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let matches = self.command().try_get_matches_from(args).map_err(|error| {
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                CliError::Help(error.to_string())
            } else {
                CliError::Refusal(usage(error.to_string()))
            }
        })?;
        if let Some(("completions", matches)) = matches.subcommand() {
            let shell = settings::shell(
                matches
                    .get_one::<String>(settings::SHELL)
                    .expect("clap requires a shell"),
            )?;
            return Err(CliError::Help(self.completions(shell)));
        }
        let (node, matches) = self.tree.selected(&matches);
        let name = node
            .operation
            .as_ref()
            .ok_or_else(|| usage("select an operation"))?;
        let operation = self
            .descriptor(name)
            .expect("the tree uses the command line's operations");
        let yes = matches.get_flag(settings::YES);
        let preview = matches.get_flag(settings::PREVIEW);
        settings::confirmation(operation, yes)?;
        settings::preview(operation, preview)?;
        let timeout = matches
            .get_one::<String>(settings::TIMEOUT)
            .map(|value| settings::timeout(value))
            .transpose()?;
        let output = OutputOptions {
            format: settings::format(
                matches
                    .get_one::<String>(settings::FORMAT)
                    .map(String::as_str),
            ),
            raw: matches.get_flag(settings::RAW),
        };
        let input = input::bind(node, matches, stdin, self.message_bytes())?;
        // Validate before returning a prepared invocation. The call runner
        // validates again because callers may construct or edit Invocation.
        self.validate_input(name, &input)?;
        Ok(Invocation {
            name: name.clone(),
            input,
            yes,
            preview,
            timeout,
            output,
        })
    }

    /// Run a prepared invocation through selection, admission and output validation.
    ///
    /// Daemon-local operations always refuse as `no_daemon` on this in-process
    /// adapter, including when the supplied set was composed for a daemon.
    /// Refusal codes and evidence from the call runner are retained unchanged.
    /// Host cancellation is forwarded to a call-local signal; a timeout does not
    /// cancel the host's signal or other calls that share it.
    pub async fn call(
        &self,
        invocation: Invocation,
        records: RecordSink,
        cancel: Cancellation,
    ) -> CallResult {
        let Local {
            set,
            selection,
            auth,
            ..
        } = match &self.source {
            Source::Local(local) => local.as_ref(),
            Source::Remote { backend, .. } => {
                let operation = self
                    .descriptor(&invocation.name)
                    .ok_or_else(unknown_operation)?;
                settings::confirmation(operation, invocation.yes)?;
                settings::preview(operation, invocation.preview)?;
                self.validate_input(&invocation.name, &invocation.input)?;
                return self
                    .dispatch(backend.as_ref(), invocation, records, cancel)
                    .await;
            }
        };
        let call_cancel = Cancellation::new();
        if cancel.is_cancelled() {
            call_cancel.cancel();
        }
        let call = set.call(
            selection,
            auth.clone(),
            &invocation.name,
            invocation.input,
            records,
            call_cancel.clone(),
            invocation.preview,
        );
        if call_cancel.is_cancelled() {
            return call.await;
        }
        // An unselected operation reaches the runner, which refuses it as `unknown_operation`.
        let selected = selection
            .contains(&invocation.name)
            .then(|| set.get(&invocation.name))
            .flatten();
        if let Some(operation) = selected {
            settings::confirmation(operation.descriptor(), invocation.yes)?;
        }
        if selected.is_some_and(|operation| operation.descriptor().locality == Locality::Daemon) {
            return Err(Refusal::not_dispatched(
                "no_daemon",
                Category::Unavailable,
                "the operation needs the running daemon",
            ));
        }
        use futures_util::future::{Either, select};
        let stopped = async {
            let Some(duration) = invocation.timeout else {
                cancel.cancelled().await;
                return;
            };
            if !duration.is_zero() {
                let _ = select(Box::pin(cancel.cancelled()), self.deadline.wait(duration)).await;
            }
        };
        match select(Box::pin(stopped), Box::pin(call)).await {
            Either::Left(((), call)) => {
                call_cancel.cancel();
                call.await
            }
            Either::Right((result, _)) => result,
        }
    }

    /// Send a validated invocation to the service under the invocation's deadline.
    async fn dispatch(
        &self,
        backend: &dyn Backend,
        invocation: Invocation,
        records: RecordSink,
        cancel: Cancellation,
    ) -> CallResult {
        if cancel.is_cancelled() {
            return Err(Refusal::not_dispatched(
                "cancelled",
                Category::Interrupted,
                "cancelled before dispatch",
            ));
        }
        if invocation.timeout.is_some_and(|timeout| timeout.is_zero()) {
            return Err(Refusal::not_dispatched(
                "cancelled",
                Category::Interrupted,
                "the call deadline expired before dispatch",
            ));
        }
        let timeout = invocation.timeout;
        let run = backend.call(invocation, records, cancel.clone());
        if let Some(timeout) = timeout {
            use futures_util::future::{Either, select};
            if let Either::Right((result, _)) = select(self.deadline.wait(timeout), run).await {
                return result;
            }
            return Err(Refusal::new(
                "cancelled",
                Category::Interrupted,
                "the call deadline expired",
            )
            .with_evidence(clapham::Evidence::Uncertain));
        }
        run.await
    }

    /// Parse and run one invocation, with records and cancellation supplied by the host.
    ///
    /// This performs no output rendering or process exit. The host retains control
    /// of its executor, output streams and lifetime of the workspace lock.
    pub async fn run_from<I, T>(
        &self,
        args: I,
        stdin: impl Read,
        records: RecordSink,
        cancel: Cancellation,
    ) -> Result<clapham::Outcome, CliError>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let invocation = self.parse_from(args, stdin)?;
        self.call(invocation, records, cancel)
            .await
            .map_err(Into::into)
    }
}

fn unknown_operation() -> Refusal {
    Refusal::not_dispatched(
        "unknown_operation",
        Category::NotFound,
        "the operation is not in this CLI selection",
    )
}

fn usage(message: impl Into<String>) -> Refusal {
    Refusal::not_dispatched("usage", Category::Usage, message)
}

fn configuration(message: impl Into<String>) -> Refusal {
    Refusal::not_dispatched("cli_configuration", Category::Configuration, message)
}
