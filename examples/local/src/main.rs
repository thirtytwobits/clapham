//! A running host that serves typed operations to its own command line and to MCP clients
//! through a local attachment. It needs no authorisation server: the host grants each
//! attachment its authority.

use std::{
    collections::BTreeMap,
    error::Error,
    io::Write,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex},
};

use clapham::{
    Bounds, Call, Cancellation, Category, ComposedSet, Configuration, Contribution, Effect,
    Exposure, OAuthContext, Refusal, TypedOperation,
};
use clapham_cli::{Cli, McpBackend, bridge, write_refusal};
use clapham_mcp_server::{Attachment, LocalListener, Server};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const ISSUER: &str = "https://host.example.com";
const AUDIENCE: &str = "https://lists.example.com";
const READ: &str = "lists:read";
const TICK: &str = "items:tick";

#[derive(Clone, Serialize, JsonSchema)]
struct Item {
    id: String,
    text: String,
    ticked: bool,
}

#[derive(Clone, Serialize, JsonSchema)]
struct List {
    id: String,
    name: String,
    items: Vec<Item>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetInput {
    /// The list's identifier.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TickInput {
    /// The list's identifier.
    list: String,
    /// The item's identifier.
    item: String,
}

type Lists = Arc<Mutex<BTreeMap<String, List>>>;

fn lists() -> Lists {
    let item = |id: &str, text: &str| Item {
        id: id.into(),
        text: text.into(),
        ticked: false,
    };
    let tasks = List {
        id: "tasks".into(),
        name: "Tasks".into(),
        items: vec![item("a", "Read"), item("b", "Write")],
    };
    Arc::new(Mutex::new(BTreeMap::from([(tasks.id.clone(), tasks)])))
}

fn list_not_found() -> Refusal {
    Refusal::new(
        "list_not_found",
        Category::NotFound,
        "The list does not exist.",
    )
}

/// The host's operations. Each declares the scope it requires and the refusals it returns.
fn composed(lists: Lists) -> Result<ComposedSet> {
    let get = TypedOperation::<GetInput, List>::new(
        "lists.get",
        "Return a list and its items.",
        Effect::Query,
    )?
    .require_scope(READ)
    .refusal("list_not_found", Category::NotFound)
    .positional(["id"]);
    let tick = TypedOperation::<TickInput, Item>::new(
        "items.tick",
        "Tick an item of a list.",
        Effect::Mutation,
    )?
    .require_scope(TICK)
    .refusal("list_not_found", Category::NotFound)
    .refusal("item_not_found", Category::NotFound)
    .idempotent(true)
    .positional(["list", "item"]);

    let read = lists.clone();
    let list_operations =
        Contribution::new("lists").typed_operation(get.clone(), move |_: Call, input: GetInput| {
            let found = read.lock().unwrap().get(&input.id).cloned();
            async move { found.ok_or_else(list_not_found) }
        });
    let item_operations = Contribution::new("items").typed_operation(
        tick.clone(),
        move |_: Call, input: TickInput| {
            let ticked = (|| {
                let mut lists = lists.lock().unwrap();
                let list = lists.get_mut(&input.list).ok_or_else(list_not_found)?;
                let item = list
                    .items
                    .iter_mut()
                    .find(|item| item.id == input.item)
                    .ok_or_else(|| {
                        Refusal::new(
                            "item_not_found",
                            Category::NotFound,
                            "The item does not exist.",
                        )
                    })?;
                item.ticked = true;
                Ok(item.clone())
            })();
            async move { ticked }
        },
    );
    Ok(Configuration::new(ISSUER, AUDIENCE)
        .provider("lists", list_operations)
        .provider("items", item_operations)
        .expose(Exposure::typed("lists", &get))
        .expose(Exposure::typed("items", &tick))
        .compose(Bounds::default())?)
}

/// The authority the host grants an attachment. The host's own command line may tick
/// items; every other attachment may only read.
fn grant(attachment: &Attachment) -> Option<OAuthContext> {
    let scopes: &[&str] = if attachment.name() == "cli" {
        &[READ, TICK]
    } else {
        &[READ]
    };
    Some(OAuthContext::from_verified(
        ISSUER,
        AUDIENCE,
        format!("local:{}", attachment.name()),
        scopes.iter().copied(),
    ))
}

/// The endpoint file. An application names a file in its own data directory.
fn endpoint() -> PathBuf {
    std::env::var_os("CLAPHAM_LOCAL_ENDPOINT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("clapham-local.json"))
}

/// Serve until standard input closes or the process is interrupted.
async fn serve() -> Result<u8> {
    let host = OAuthContext::from_verified(ISSUER, AUDIENCE, "host", std::iter::empty::<String>());
    let server = Server::new(composed(lists())?, host)?;
    let listener = LocalListener::bind(endpoint()).await?;
    println!("{}", listener.file().display());
    std::io::stdout().flush()?;
    let stop = Cancellation::new();
    let stopping = stop.clone();
    tokio::spawn(async move {
        let mut input = tokio::io::stdin();
        let mut bytes = [0; 64];
        let closed =
            async { while matches!(input.read(&mut bytes).await, Ok(read) if read > 0) {} };
        tokio::select! { () = closed => {}, _ = tokio::signal::ctrl_c() => {} }
        stopping.cancel();
    });
    listener.serve(server, grant, stop).await?;
    Ok(0)
}

async fn run() -> Result<u8> {
    match std::env::args().nth(1).as_deref() {
        Some("serve") => serve().await,
        // The command an MCP client launches: MCP between its standard streams and the host.
        Some("mcp") => {
            bridge(endpoint(), "mcp").await?;
            Ok(0)
        }
        _ => {
            let backend = McpBackend::local(endpoint(), "cli").await?;
            let cli = Cli::connect("clapham-local", backend, Bounds::default()).await?;
            let code = cli.run().await;
            cli.close().await;
            Ok(code)
        }
    }
}

fn main() -> ExitCode {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let outcome = runtime.block_on(run());
    runtime.shutdown_background();
    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            let refusal = match error.downcast::<Refusal>() {
                Ok(refusal) => *refusal,
                Err(error) => Refusal::not_dispatched(
                    "application_configuration",
                    Category::Configuration,
                    error.to_string(),
                ),
            };
            ExitCode::from(write_refusal(&refusal, std::io::stderr()))
        }
    }
}
