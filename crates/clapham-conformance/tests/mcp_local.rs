//! A local attachment to a host that is already running: the endpoint file, the greeting,
//! the host's grant, and the CLI's backend and bridge.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use clapham::{
    Bounds, Call, Cancellation, Category, ComposedSet, Configuration, Contribution, Evidence,
    Exposure, OAuthContext, Operation, Outcome, RecordSink,
};
use clapham_cli::{Backend, Invocation, McpBackend};
use clapham_mcp_client::{Clock, McpConfig, Sleep};
use clapham_mcp_server::{
    Attachment, DetachedFuture, GrantFuture, Grantor, LOCAL_PROTOCOL, LocalListener, Server,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc, oneshot},
    time::Instant,
};

const ISSUER: &str = "https://identity.example.com";
const AUDIENCE: &str = "https://lists.example.com";

/// A list operation that reports the subject it was called under.
fn set() -> ComposedSet {
    let descriptor: Operation = serde_json::from_value(json!({
        "name":"lists.subject","description":"Return the caller's subject.",
        "input":{"type":"object"},"effect":"query","locality":"workspace","preview":false,
        "idempotent":true,"open_world":false,
    }))
    .unwrap();
    let lists = Contribution::new("lists").operation(descriptor, |call: Call| async move {
        Ok(Outcome::new(json!(call.auth.subject())))
    });
    Configuration::new(ISSUER, AUDIENCE)
        .provider("lists", lists)
        .expose(Exposure::new("lists", "lists.subject"))
        .compose(Bounds::default())
        .unwrap()
}

fn agent(attachment: &Attachment) -> OAuthContext {
    OAuthContext::from_verified(
        ISSUER,
        AUDIENCE,
        format!("agent:{}", attachment.name()),
        std::iter::empty::<String>(),
    )
}

/// An endpoint file path of this test's own.
fn endpoint(test: &str) -> PathBuf {
    let file =
        std::env::temp_dir().join(format!("clapham-local-{}-{test}.json", std::process::id()));
    let _ = std::fs::remove_file(&file);
    file
}

/// Records each attachment the grantor is asked about.
#[derive(Clone, Default)]
struct Asked(Arc<Mutex<Vec<String>>>);

impl Asked {
    fn grantor(&self) -> impl Grantor + use<> {
        let asked = self.0.clone();
        move |attachment: &Attachment| {
            asked.lock().unwrap().push(attachment.name().to_owned());
            Some(agent(attachment))
        }
    }
    fn names(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

struct Host {
    file: PathBuf,
    shutdown: Cancellation,
    served: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Host {
    async fn stop(self) {
        self.shutdown.cancel();
        self.served.await.unwrap().unwrap();
        assert!(
            !self.file.exists(),
            "the endpoint file outlived its listener"
        );
    }
}

fn host(listener: LocalListener, grantor: impl Grantor) -> Host {
    let file = listener.file().to_owned();
    let shutdown = Cancellation::new();
    let server = Server::new(set(), agent_of("host")).unwrap();
    let served = tokio::spawn(listener.serve(server, grantor, shutdown.clone()));
    Host {
        file,
        shutdown,
        served,
    }
}

fn agent_of(name: &str) -> OAuthContext {
    OAuthContext::from_verified(ISSUER, AUDIENCE, name, std::iter::empty::<String>())
}

async fn subject(backend: &McpBackend) -> Result<Value, clapham::Refusal> {
    backend
        .call(
            Invocation::new("lists.subject", json!({})),
            RecordSink::default(),
            Cancellation::new(),
        )
        .await
        .map(|outcome| outcome.result.unwrap())
}

fn token(file: &std::path::Path) -> String {
    let endpoint: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    endpoint["token"].as_str().unwrap().to_owned()
}

/// Whether the host closes `stream` without writing anything.
async fn closed(mut stream: TcpStream) -> bool {
    let mut byte = [0u8; 1];
    matches!(stream.read(&mut byte).await, Ok(0) | Err(_))
}

#[tokio::test]
async fn a_local_attachment_is_served_under_the_grant_built_from_its_name() {
    let asked = Asked::default();
    let listener = LocalListener::bind(endpoint("grant")).await.unwrap();
    let host = host(listener, asked.grantor());
    let backend = McpBackend::local(&host.file, "assistant").await.unwrap();
    assert_eq!(subject(&backend).await.unwrap(), json!("agent:assistant"));
    let second = McpBackend::local(&host.file, "operator.cli").await.unwrap();
    assert_eq!(subject(&second).await.unwrap(), json!("agent:operator.cli"));
    assert_eq!(asked.names(), ["assistant", "operator.cli"]);
    host.stop().await;
    let refusal = subject(&backend).await.unwrap_err();
    assert_eq!(refusal.category, Category::Unavailable, "{refusal:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn the_endpoint_file_is_readable_by_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt;
    let listener = LocalListener::bind(endpoint("mode")).await.unwrap();
    let mode = std::fs::metadata(listener.file())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[tokio::test]
async fn the_endpoint_file_names_a_loopback_port_and_a_fresh_token() {
    let first = LocalListener::bind(endpoint("form-a")).await.unwrap();
    let second = LocalListener::bind(endpoint("form-b")).await.unwrap();
    let published: Value = serde_json::from_slice(&std::fs::read(first.file()).unwrap()).unwrap();
    let address = first.local_addr().unwrap();
    assert!(address.ip().is_loopback());
    assert_eq!(published["version"], json!(1));
    assert_eq!(published["port"], json!(address.port()));
    assert_eq!(token(first.file()).len(), 64);
    assert_ne!(token(first.file()), token(second.file()));
}

#[tokio::test]
async fn a_listener_leaves_an_endpoint_file_another_listener_replaced() {
    let file = endpoint("replaced");
    let earlier = LocalListener::bind(&file).await.unwrap();
    let later = LocalListener::bind(&file).await.unwrap();
    let published = token(&file);
    drop(earlier);
    assert_eq!(token(&file), published);
    drop(later);
    assert!(!file.exists());
}

#[tokio::test]
async fn a_wrong_token_or_malformed_greeting_closes_before_the_grantor_runs() {
    let asked = Asked::default();
    let listener = LocalListener::bind(endpoint("greeting")).await.unwrap();
    let address = listener.local_addr().unwrap();
    let host = host(listener, asked.grantor());
    let token = token(&host.file);
    let wrong = "0".repeat(64);
    for greeting in [
        format!("{LOCAL_PROTOCOL} {wrong} assistant\n"),
        format!("{LOCAL_PROTOCOL} {token} assist/ant\n"),
        format!("{LOCAL_PROTOCOL} {token} {}\n", "a".repeat(65)),
        format!("{LOCAL_PROTOCOL} {token} assistant extra\n"),
        format!("{LOCAL_PROTOCOL} {token}\n"),
        format!("CLAPHAM-LOCAL/2 {token} assistant\n"),
        format!("{LOCAL_PROTOCOL} {token} {}", "a".repeat(256)),
    ] {
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(greeting.as_bytes()).await.unwrap();
        assert!(closed(stream).await, "{greeting:?}");
    }
    assert!(asked.names().is_empty());

    // The CLI reports a token the host does not accept as unauthenticated.
    let mut endpoint: Value = serde_json::from_slice(&std::fs::read(&host.file).unwrap()).unwrap();
    endpoint["token"] = json!(wrong);
    let forged = self::endpoint("greeting-forged");
    std::fs::write(&forged, endpoint.to_string()).unwrap();
    let refusal = McpBackend::local(&forged, "assistant").await.unwrap_err();
    assert_eq!(
        (refusal.code.as_str(), refusal.category, refusal.evidence),
        (
            "mcp_unauthenticated",
            Category::Refused,
            Evidence::NotDispatched
        )
    );
    std::fs::remove_file(forged).unwrap();
    assert!(asked.names().is_empty());
    host.stop().await;
}

#[tokio::test]
async fn the_cli_refuses_a_missing_endpoint_and_an_invalid_name_before_connecting() {
    let missing = endpoint("missing");
    let refusal = McpBackend::local(&missing, "assistant").await.unwrap_err();
    assert_eq!(
        (refusal.code.as_str(), refusal.category),
        ("local_unavailable", Category::Unavailable)
    );
    std::fs::write(&missing, "{}").unwrap();
    let refusal = McpBackend::local(&missing, "assistant").await.unwrap_err();
    assert_eq!(refusal.code.as_str(), "local_unavailable");
    std::fs::remove_file(&missing).unwrap();
    let refusal = McpBackend::local(&missing, "").await.unwrap_err();
    assert_eq!(
        (refusal.code.as_str(), refusal.category),
        ("cli_configuration", Category::Configuration)
    );
}

#[tokio::test]
async fn a_refused_grant_closes_the_attachment_as_unauthenticated() {
    let listener = LocalListener::bind(endpoint("refused")).await.unwrap();
    let host = host(listener, |_: &Attachment| None);
    let refusal = McpBackend::local(&host.file, "assistant")
        .await
        .unwrap_err();
    assert_eq!(refusal.code.as_str(), "mcp_unauthenticated");
    host.stop().await;
}

#[tokio::test]
async fn a_greeting_that_misses_its_deadline_is_closed() {
    let (expire, expired) = oneshot::channel::<()>();
    let expired = Mutex::new(Some(expired));
    let asked = Asked::default();
    let listener = LocalListener::bind(endpoint("deadline"))
        .await
        .unwrap()
        .with_greeting_deadline(Duration::from_secs(5), move |deadline| {
            assert_eq!(deadline, Duration::from_secs(5));
            let expired = expired.lock().unwrap().take().unwrap();
            async move {
                let _ = expired.await;
            }
        });
    let address = listener.local_addr().unwrap();
    let host = host(listener, asked.grantor());
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream.write_all(LOCAL_PROTOCOL.as_bytes()).await.unwrap();
    expire.send(()).unwrap();
    assert!(closed(stream).await);
    assert!(asked.names().is_empty());
    host.stop().await;
}

/// A clock that records the timers it is asked for and completes them when the test expires
/// it.
struct Scripted {
    now: Instant,
    timers: Mutex<Vec<Duration>>,
    expired: Cancellation,
}

impl Clock for Scripted {
    fn now(&self) -> Instant {
        self.now
    }
    fn sleep_until(&self, deadline: Instant) -> Sleep {
        self.timers.lock().unwrap().push(deadline - self.now);
        let expired = self.expired.clone();
        Box::pin(async move { expired.cancelled().await })
    }
}

#[tokio::test]
async fn a_configured_attachment_runs_its_deadlines_on_the_clock_of_its_configuration() {
    // A host that accepts the greeting and answers no MCP request.
    let silent = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = silent.local_addr().unwrap().port();
    let file = endpoint("clock");
    std::fs::write(
        &file,
        json!({"version":1,"port":port,"token":"token"}).to_string(),
    )
    .unwrap();
    let clock = Arc::new(Scripted {
        now: Instant::now(),
        timers: Mutex::default(),
        expired: Cancellation::new(),
    });
    let mut config = McpConfig::operator("daemon", "operator");
    config.operation_timeout = Duration::from_secs(7);
    config.clock = clock.clone();
    let attaching = tokio::spawn({
        let file = file.clone();
        async move { McpBackend::local_with(&file, "assistant", config).await }
    });

    let (stream, _) = silent.accept().await.unwrap();
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    assert_eq!(line, format!("{LOCAL_PROTOCOL} token assistant\n"));
    let accepted = format!("{LOCAL_PROTOCOL} OK\n");
    stream
        .get_mut()
        .write_all(accepted.as_bytes())
        .await
        .unwrap();
    // The attachment's first MCP request, which the host leaves unanswered.
    line.clear();
    stream.read_line(&mut line).await.unwrap();
    assert_eq!(*clock.timers.lock().unwrap(), [Duration::from_secs(7)]);

    clock.expired.cancel();
    let refusal = attaching.await.unwrap().unwrap_err();
    assert_eq!(refusal.code.as_str(), "mcp_timeout");
    std::fs::remove_file(&file).unwrap();
}

/// A grantor that holds each grant until the test releases it.
struct Held {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl Grantor for Held {
    fn grant<'a>(&'a self, attachment: &'a Attachment) -> GrantFuture<'a> {
        Box::pin(async move {
            self.entered.notify_one();
            self.release.notified().await;
            Some(agent(attachment))
        })
    }
}

#[tokio::test]
async fn connections_beyond_the_pending_bound_are_closed_on_accept() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let listener = LocalListener::bind(endpoint("pending"))
        .await
        .unwrap()
        .with_pending(1);
    let address = listener.local_addr().unwrap();
    let host = host(
        listener,
        Held {
            entered: entered.clone(),
            release: release.clone(),
        },
    );
    let file = host.file.clone();
    let waiting = tokio::spawn(async move { McpBackend::local(&file, "assistant").await });
    entered.notified().await;
    let beyond = TcpStream::connect(address).await.unwrap();
    assert!(closed(beyond).await);
    release.notify_one();
    let backend = waiting.await.unwrap().unwrap();
    assert_eq!(subject(&backend).await.unwrap(), json!("agent:assistant"));
    host.stop().await;
}

/// A grantor that refuses one name, grants every other, and sends the name and the granted
/// subject of each attachment it hears detach.
struct Detaching {
    refused: &'static str,
    detached: mpsc::UnboundedSender<(String, String)>,
}

impl Detaching {
    fn new(refused: &'static str) -> (Self, mpsc::UnboundedReceiver<(String, String)>) {
        let (detached, heard) = mpsc::unbounded_channel();
        (Self { refused, detached }, heard)
    }
}

impl Grantor for Detaching {
    fn grant<'a>(&'a self, attachment: &'a Attachment) -> GrantFuture<'a> {
        let granted = (attachment.name() != self.refused).then(|| agent(attachment));
        Box::pin(std::future::ready(granted))
    }
    fn detached<'a>(
        &'a self,
        attachment: &'a Attachment,
        authority: &'a OAuthContext,
    ) -> DetachedFuture<'a> {
        let heard = (attachment.name().to_owned(), authority.subject().to_owned());
        self.detached.send(heard).unwrap();
        Box::pin(std::future::ready(()))
    }
}

#[tokio::test]
async fn the_grantor_hears_an_attachment_detach_under_the_grant_it_was_served() {
    let (grantor, mut heard) = Detaching::new("");
    let listener = LocalListener::bind(endpoint("detach")).await.unwrap();
    let host = host(listener, grantor);
    let backend = McpBackend::local(&host.file, "assistant").await.unwrap();
    assert_eq!(subject(&backend).await.unwrap(), json!("agent:assistant"));
    drop(backend);
    let detached = heard.recv().await.unwrap();
    assert_eq!(detached, ("assistant".into(), "agent:assistant".into()));
    host.stop().await;
    assert!(heard.try_recv().is_err(), "an attachment detached twice");
}

#[tokio::test]
async fn shutdown_detaches_a_granted_client_that_has_not_started_mcp() {
    let (grantor, mut heard) = Detaching::new("");
    let listener = LocalListener::bind(endpoint("detach-before-init"))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let host = host(listener, grantor);
    let mut client = TcpStream::connect(address).await.unwrap();
    let greeting = format!("{LOCAL_PROTOCOL} {} reader\n", token(&host.file));
    client.write_all(greeting.as_bytes()).await.unwrap();
    let mut client = BufReader::new(client);
    let mut reply = String::new();
    client.read_line(&mut reply).await.unwrap();
    assert_eq!(reply, format!("{LOCAL_PROTOCOL} OK\n"));
    host.stop().await;
    assert_eq!(
        heard.recv().await.unwrap(),
        ("reader".into(), "agent:reader".into())
    );
    assert_eq!(heard.recv().await, None);
    assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn shutdown_reports_each_attachment_it_closes_before_serve_returns() {
    let (grantor, mut heard) = Detaching::new("");
    let listener = LocalListener::bind(endpoint("detach-shutdown"))
        .await
        .unwrap();
    let host = host(listener, grantor);
    let first = McpBackend::local(&host.file, "assistant").await.unwrap();
    let second = McpBackend::local(&host.file, "operator.cli").await.unwrap();
    assert_eq!(subject(&first).await.unwrap(), json!("agent:assistant"));
    assert_eq!(subject(&second).await.unwrap(), json!("agent:operator.cli"));
    host.stop().await;
    let mut detached = vec![heard.try_recv().unwrap(), heard.try_recv().unwrap()];
    detached.sort();
    assert_eq!(
        detached,
        [
            ("assistant".into(), "agent:assistant".into()),
            ("operator.cli".into(), "agent:operator.cli".into()),
        ]
    );
    assert!(heard.try_recv().is_err());
}

#[tokio::test]
async fn an_attachment_the_grantor_refused_is_not_reported_detached() {
    let (grantor, mut heard) = Detaching::new("intruder");
    let listener = LocalListener::bind(endpoint("detach-refused"))
        .await
        .unwrap();
    let host = host(listener, grantor);
    let refusal = McpBackend::local(&host.file, "intruder").await.unwrap_err();
    assert_eq!(refusal.code.as_str(), "mcp_unauthenticated");
    host.stop().await;
    assert!(heard.try_recv().is_err());
}

/// A grantor that grants every attachment and holds each detach it hears until the test
/// releases it.
struct HeldDetach {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl Grantor for HeldDetach {
    fn grant<'a>(&'a self, attachment: &'a Attachment) -> GrantFuture<'a> {
        Box::pin(std::future::ready(Some(agent(attachment))))
    }
    fn detached<'a>(
        &'a self,
        _attachment: &'a Attachment,
        _authority: &'a OAuthContext,
    ) -> DetachedFuture<'a> {
        Box::pin(async move {
            self.entered.notify_one();
            self.release.notified().await;
        })
    }
}

/// A remote CLI over a local attachment closes once the host's grantor has heard the
/// attachment detach. The grantor holds the detach until the test releases it.
#[tokio::test]
async fn a_remote_cli_closes_once_the_grantor_has_heard_its_attachment_detach() {
    use futures_util::FutureExt;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let listener = LocalListener::bind(endpoint("detach-close")).await.unwrap();
    let host = host(
        listener,
        HeldDetach {
            entered: entered.clone(),
            release: release.clone(),
        },
    );
    let backend = McpBackend::local(&host.file, "assistant").await.unwrap();
    assert_eq!(subject(&backend).await.unwrap(), json!("agent:assistant"));
    let cli = clapham_cli::Cli::connect("lists", backend, Bounds::default())
        .await
        .unwrap();
    let closing = cli.close();
    tokio::pin!(closing);
    tokio::select! {
        () = &mut closing => panic!("the CLI closed before its attachment detached"),
        () = entered.notified() => {}
    }
    assert!((&mut closing).now_or_never().is_none());
    release.notify_one();
    closing.await;
    host.stop().await;
}

#[tokio::test]
async fn the_bridge_carries_mcp_between_standard_streams_and_the_host() {
    let asked = Asked::default();
    let listener = LocalListener::bind(endpoint("bridge")).await.unwrap();
    let host = host(listener, asked.grantor());
    let (client_input, bridge_input) = tokio::io::duplex(64 * 1024);
    let (bridge_output, client_output) = tokio::io::duplex(64 * 1024);
    let file = host.file.clone();
    let bridged = tokio::spawn(async move {
        clapham_cli::bridge_io(&file, "assistant", bridge_input, bridge_output).await
    });
    let backend = McpBackend::stdio(client_output, client_input)
        .await
        .unwrap();
    assert_eq!(subject(&backend).await.unwrap(), json!("agent:assistant"));
    // Closing the client's output ends the bridge's input; the host then closes the
    // attachment and the bridge returns.
    drop(backend);
    bridged.await.unwrap().unwrap();
    assert_eq!(asked.names(), ["assistant"]);
    host.stop().await;
}
