//! A local attachment: MCP over loopback for clients of a host that is already running.

use std::{
    fmt,
    future::Future,
    io,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll},
    time::Duration,
};

use clapham::{Cancellation, OAuthContext};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, tcp::OwnedWriteHalf},
    sync::Semaphore,
    task::JoinSet,
};

use crate::Server;

/// The protocol word that begins a local attachment's greeting and its acceptance.
pub const LOCAL_PROTOCOL: &str = "CLAPHAM-LOCAL/1";

/// The endpoint file's format version.
const ENDPOINT_VERSION: u32 = 1;
const TOKEN_BYTES: usize = 32;
const NAME_BYTES: usize = 64;
// The protocol word, a hex token, a name, two spaces and the newline.
const GREETING_BYTES: usize = LOCAL_PROTOCOL.len() + 2 * TOKEN_BYTES + NAME_BYTES + 3;
const GREETING_DEADLINE: Duration = Duration::from_secs(5);
const PENDING: usize = 16;

/// What a local connection presented in its greeting, after its token was accepted.
///
/// The token proves the caller can read the endpoint file; the name is the caller's own
/// claim. The grantor decides what authority the claim earns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    name: String,
}

impl Attachment {
    /// The name the caller presented: 1 to 64 ASCII letters, digits, `.`, `_` or `-`.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Whether `name` is a name a local attachment may present.
pub fn valid_attachment_name(name: &str) -> bool {
    (1..=NAME_BYTES).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// The authority a host grants an attachment, or `None` to close the connection.
pub type GrantFuture<'a> = Pin<Box<dyn Future<Output = Option<OAuthContext>> + Send + 'a>>;

/// The host's handling of a granted connection that has ended.
pub type DetachedFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

/// Builds the verified authority each accepted local connection is served under, and hears
/// when each granted connection ends.
///
/// The grant may wait, for example on a confirmation in the host's window; the
/// connection holds a pending slot until it resolves.
pub trait Grantor: Send + Sync + 'static {
    /// The authority for `attachment`, or `None` to refuse it.
    fn grant<'a>(&'a self, attachment: &'a Attachment) -> GrantFuture<'a>;

    /// Called once when a granted connection ends, including a failed greeting reply or
    /// listener shutdown. The listener passes the attachment and its grant, then closes
    /// its side of the connection once the call has completed.
    /// The default does nothing.
    fn detached<'a>(
        &'a self,
        attachment: &'a Attachment,
        authority: &'a OAuthContext,
    ) -> DetachedFuture<'a> {
        let _ = (attachment, authority);
        Box::pin(std::future::ready(()))
    }
}

impl<F> Grantor for F
where
    F: Fn(&Attachment) -> Option<OAuthContext> + Send + Sync + 'static,
{
    fn grant<'a>(&'a self, attachment: &'a Attachment) -> GrantFuture<'a> {
        Box::pin(std::future::ready(self(attachment)))
    }
}

type Wait = Pin<Box<dyn Future<Output = ()> + Send>>;
type WaitFn = dyn Fn(Duration) -> Wait + Send + Sync;

#[derive(Serialize, Deserialize)]
struct Endpoint {
    version: u32,
    port: u16,
    token: String,
}

/// A loopback listener that publishes its endpoint in a file and serves each connection
/// that presents the file's token under the authority a [`Grantor`] builds.
///
/// [`LocalListener::bind`] writes `{"version":1,"port":…,"token":…}` to the endpoint file;
/// on Unix the file has mode `0600`. A client connects to `127.0.0.1` on that port and sends
/// one line, `CLAPHAM-LOCAL/1 <token> <name>`. A wrong token, a malformed greeting or an
/// expired greeting deadline closes the connection before the grantor runs. A granted
/// connection receives `CLAPHAM-LOCAL/1 OK` and then carries MCP as
/// [`Server::serve_io`] does. Dropping the listener removes the endpoint file if it still
/// holds this listener's endpoint.
pub struct LocalListener {
    listener: TcpListener,
    file: PathBuf,
    token: String,
    wait: Arc<WaitFn>,
    deadline: Duration,
    pending: usize,
}

impl fmt::Debug for LocalListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalListener")
            .field("address", &self.listener.local_addr().ok())
            .field("file", &self.file)
            .field("deadline", &self.deadline)
            .field("pending", &self.pending)
            .finish_non_exhaustive()
    }
}

impl LocalListener {
    /// Listen on a loopback port and write the endpoint file at `file`, replacing any file
    /// there. The host chooses a path in the user's data directory, which must exist.
    pub async fn bind(file: impl Into<PathBuf>) -> io::Result<Self> {
        let file = file.into();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let token = random_hex(TOKEN_BYTES)?;
        let endpoint = Endpoint {
            version: ENDPOINT_VERSION,
            port: listener.local_addr()?.port(),
            token: token.clone(),
        };
        publish(&file, &serde_json::to_vec(&endpoint)?)?;
        Ok(Self {
            listener,
            file,
            token,
            wait: Arc::new(|duration| Box::pin(tokio::time::sleep(duration))),
            deadline: GREETING_DEADLINE,
            pending: PENDING,
        })
    }

    /// The loopback address the listener accepts on.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// The endpoint file.
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Wait for each greeting with a host's deadline future instead of Tokio's timer. The
    /// factory is called once per connection with `deadline`, five seconds by default; its
    /// future completes when the deadline expires. Dropping it must stop the wait.
    pub fn with_greeting_deadline<F, Fut>(mut self, deadline: Duration, wait: F) -> Self
    where
        F: Fn(Duration) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.deadline = deadline;
        self.wait = Arc::new(move |duration| Box::pin(wait(duration)));
        self
    }

    /// The number of connections that may await their greeting or grant at once, 16 by
    /// default. A connection beyond it is closed on accept. Zero is treated as one.
    pub fn with_pending(mut self, pending: usize) -> Self {
        self.pending = pending.max(1);
        self
    }

    /// Accept connections until `shutdown` fires, then close every connection and remove
    /// the endpoint file. Each granted connection is served by a clone of `server` bound to
    /// the grantor's authority in place of its own; clones share the server's execution
    /// permits. Returns once [`Grantor::detached`] has completed for every granted
    /// connection.
    pub async fn serve(
        self,
        server: Server,
        grantor: impl Grantor,
        shutdown: Cancellation,
    ) -> io::Result<()> {
        let grantor: Arc<dyn Grantor> = Arc::new(grantor);
        let pending = Arc::new(Semaphore::new(self.pending));
        let mut connections = JoinSet::new();
        // Fired once the listener stops accepting, by `shutdown` or by a failed accept.
        let closing = Cancellation::new();
        let result = loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => break Ok(()),
                Some(_) = connections.join_next() => {}
                accepted = self.listener.accept() => {
                    let stream = match accepted {
                        Ok((stream, _)) => stream,
                        Err(error) if transient(&error) => continue,
                        Err(error) => break Err(error),
                    };
                    let Ok(permit) = pending.clone().try_acquire_owned() else {
                        continue;
                    };
                    let wait = (self.wait)(self.deadline);
                    let token = self.token.clone();
                    let grantor = grantor.clone();
                    let server = server.clone();
                    let closing = closing.clone();
                    connections.spawn(async move {
                        let admitting = admit(stream, &token, wait, grantor.as_ref(), permit);
                        let admitted = tokio::select! {
                            biased;
                            () = closing.cancelled() => return,
                            admitted = admitting => admitted,
                        };
                        if let Some(granted) = admitted {
                            serve_granted(server, granted, grantor.as_ref(), &closing).await;
                        }
                    });
                }
            }
        };
        closing.cancel();
        while connections.join_next().await.is_some() {}
        result
    }
}

impl Drop for LocalListener {
    fn drop(&mut self) {
        let ours = std::fs::read(&self.file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Endpoint>(&bytes).ok())
            .is_some_and(|endpoint| endpoint.token == self.token);
        if ours {
            let _ = std::fs::remove_file(&self.file);
        }
    }
}

/// The write half of a granted connection, as the server writes to it. The listener holds the
/// half too, and closes the connection when it lets the half go: a shutdown through this handle
/// flushes and leaves the connection open.
struct Shared(Arc<Mutex<OwnedWriteHalf>>);

impl Shared {
    fn poll<T>(
        &self,
        poll: impl FnOnce(Pin<&mut OwnedWriteHalf>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        let mut half = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        poll(Pin::new(&mut *half))
    }
}

impl AsyncWrite for Shared {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll(|half| half.poll_write(cx, bytes))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll(|half| half.poll_flush(cx))
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll(|half| half.poll_flush(cx))
    }
}

async fn serve_granted(
    server: Server,
    (attachment, read, write, auth): Admitted,
    grantor: &dyn Grantor,
    closing: &Cancellation,
) {
    // Keep the socket open until the host has released the grant.
    let write = Arc::new(Mutex::new(write));
    let shared = Shared(Arc::clone(&write));
    serve_until(server.bound_to(auth.clone()), read, shared, closing).await;
    grantor.detached(&attachment, &auth).await;
    drop(write);
}

async fn serve_until(
    server: Server,
    read: BufReader<tokio::net::tcp::OwnedReadHalf>,
    mut write: Shared,
    closing: &Cancellation,
) {
    // After a grant, every exit leads back to detached, including a failed reply.
    // Shutdown also covers a client that never sends its first MCP request.
    let start = async move {
        write
            .write_all(format!("{LOCAL_PROTOCOL} OK\n").as_bytes())
            .await
            .ok()?;
        server.serve_io(read, write).await.ok()
    };
    let Some(running) = (tokio::select! {
        biased;
        () = closing.cancelled() => return,
        running = start => running,
    }) else {
        return;
    };
    let stop = running.cancellation_token();
    let served = running.waiting();
    tokio::pin!(served);
    tokio::select! {
        biased;
        _ = &mut served => {}
        () = closing.cancelled() => {
            stop.cancel();
            let _ = served.await;
        }
    }
}

type Admitted = (
    Attachment,
    BufReader<tokio::net::tcp::OwnedReadHalf>,
    tokio::net::tcp::OwnedWriteHalf,
    OAuthContext,
);

/// Read and check the greeting before the deadline, then ask for the grant.
async fn admit(
    stream: TcpStream,
    token: &str,
    wait: Wait,
    grantor: &dyn Grantor,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Option<Admitted> {
    let (read, write) = stream.into_split();
    // The reader keeps any MCP bytes sent after the greeting for the server.
    let mut read = BufReader::new(read);
    let attachment = tokio::select! {
        biased;
        attachment = greeting(&mut read, token) => attachment?,
        () = wait => return None,
    };
    let auth = grantor.grant(&attachment).await?;
    drop(permit);
    Some((attachment, read, write, auth))
}

async fn greeting(
    read: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    token: &str,
) -> Option<Attachment> {
    let mut line = Vec::with_capacity(GREETING_BYTES);
    (&mut *read)
        .take(GREETING_BYTES as u64)
        .read_until(b'\n', &mut line)
        .await
        .ok()?;
    let line = line.strip_suffix(b"\n")?;
    let line = std::str::from_utf8(line).ok()?;
    let mut fields = line.split(' ');
    let (Some(protocol), Some(presented), Some(name), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return None;
    };
    (protocol == LOCAL_PROTOCOL && same(presented.as_bytes(), token.as_bytes())).then_some(())?;
    valid_attachment_name(name).then(|| Attachment { name: name.into() })
}

/// Compare without stopping at the first differing byte.
fn same(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |difference, (l, r)| difference | (l ^ r))
            == 0
}

fn transient(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::Interrupted
    )
}

fn random_hex(bytes: usize) -> io::Result<String> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).map_err(io::Error::other)?;
    Ok(buffer.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Write `contents` beside `file` with owner-only permissions, then rename it into place.
fn publish(file: &Path, contents: &[u8]) -> io::Result<()> {
    let name = file.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "the endpoint file has no name")
    })?;
    let mut staged = name.to_owned();
    staged.push(format!(".{}.tmp", random_hex(8)?));
    let staged = file.with_file_name(staged);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = (|| {
        use std::io::Write;
        let mut handle = options.open(&staged)?;
        handle.write_all(contents)?;
        handle.sync_all()?;
        std::fs::rename(&staged, file)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Grants(AtomicUsize);

    impl Grantor for Grants {
        fn grant<'a>(&'a self, attachment: &'a Attachment) -> GrantFuture<'a> {
            Box::pin(std::future::ready(Some(OAuthContext::from_verified(
                "issuer",
                "audience",
                attachment.name(),
                std::iter::empty::<String>(),
            ))))
        }

        fn detached<'a>(
            &'a self,
            attachment: &'a Attachment,
            auth: &'a OAuthContext,
        ) -> DetachedFuture<'a> {
            assert_eq!(attachment.name(), auth.subject());
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(std::future::ready(()))
        }
    }

    #[tokio::test]
    async fn a_failed_greeting_reply_releases_the_grant_once() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let _client = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        // Fail the reply deterministically while the client still holds its end open.
        write.shutdown().await.unwrap();
        let grants = Grants::default();
        let attachment = Attachment {
            name: "reader".into(),
        };
        let auth = grants.grant(&attachment).await.unwrap();
        let set = clapham::Configuration::new("issuer", "audience")
            .compose(clapham::Bounds::default())
            .unwrap();
        let server = Server::new(set, auth.clone()).unwrap();
        let granted = (attachment, BufReader::new(read), write, auth);
        serve_granted(server, granted, &grants, &Cancellation::new()).await;
        assert_eq!(grants.0.load(Ordering::SeqCst), 1);
    }
}
