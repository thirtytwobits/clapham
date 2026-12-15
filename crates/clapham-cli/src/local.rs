//! The client side of a local attachment to a running host.

use std::{net::Ipv4Addr, path::Path};

use clapham::{Category, Evidence, Refusal};
use clapham_mcp_client::{McpConfig, McpConnection};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{
        TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
};

use crate::McpBackend;

/// The protocol word of Clapham's local attachment, as `clapham_mcp_server::LOCAL_PROTOCOL`.
const PROTOCOL: &str = "CLAPHAM-LOCAL/1";
const ENDPOINT_BYTES: u64 = 1024;
const ACCEPTANCE_BYTES: u64 = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoint {
    version: u32,
    port: u16,
    token: String,
}

/// An authenticated local attachment, before any MCP bytes. The reader keeps whatever the
/// host sent after its acceptance.
pub(crate) struct Attached {
    pub(crate) read: BufReader<OwnedReadHalf>,
    pub(crate) write: OwnedWriteHalf,
}

/// Read the endpoint file a running host published, connect to it on loopback and
/// present its token and `name`.
pub(crate) async fn attach(file: &Path, name: &str) -> Result<Attached, Refusal> {
    if !valid_name(name) {
        return Err(crate::configuration(
            "an attachment name has 1 to 64 ASCII letters, digits, '.', '_' or '-'",
        ));
    }
    let endpoint = read_endpoint(file)?;
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port))
        .await
        .map_err(|_| unavailable("the host is not accepting local connections"))?;
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read);
    write
        .write_all(format!("{PROTOCOL} {} {name}\n", endpoint.token).as_bytes())
        .await
        .map_err(|_| unauthenticated())?;
    let mut acceptance = Vec::new();
    (&mut read)
        .take(ACCEPTANCE_BYTES)
        .read_until(b'\n', &mut acceptance)
        .await
        .map_err(|_| unauthenticated())?;
    if acceptance != format!("{PROTOCOL} OK\n").as_bytes() {
        return Err(unauthenticated());
    }
    Ok(Attached { read, write })
}

fn read_endpoint(file: &Path) -> Result<Endpoint, Refusal> {
    use std::io::Read;
    let mut contents = Vec::new();
    std::fs::File::open(file)
        .map_err(|_| unavailable("the host has published no local endpoint"))?
        .take(ENDPOINT_BYTES)
        .read_to_end(&mut contents)
        .map_err(|_| unavailable("the host's local endpoint cannot be read"))?;
    serde_json::from_slice::<Endpoint>(&contents)
        .ok()
        .filter(|endpoint| endpoint.version == 1 && endpoint.port != 0)
        .ok_or_else(|| unavailable("the host's local endpoint is malformed"))
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn unavailable(message: &str) -> Refusal {
    Refusal::not_dispatched("local_unavailable", Category::Unavailable, message)
}

fn unauthenticated() -> Refusal {
    Refusal::not_dispatched(
        "mcp_unauthenticated",
        Category::Refused,
        "the host did not accept the local attachment",
    )
}

impl McpBackend {
    /// Attach to a running host through the endpoint file it published, presenting `name`.
    /// The host's grant for the attachment is the connection's authority. Closing the backend
    /// waits for the host to close it unless the transport fails or the operation deadline expires.
    ///
    /// A missing, unreadable or malformed endpoint, or a host that does not accept
    /// connections, refuses as `local_unavailable`; a host that closes the attachment
    /// refuses as `mcp_unauthenticated`. An invalid name refuses as `cli_configuration`.
    pub async fn local(file: impl AsRef<Path>, name: &str) -> Result<Self, Refusal> {
        Self::local_with(file, name, crate::backend::operator()).await
    }

    /// Attach as [`McpBackend::local`] does, over a connection `config` configures. The
    /// connection's deadlines run on `config.clock`.
    pub async fn local_with(
        file: impl AsRef<Path>,
        name: &str,
        config: McpConfig,
    ) -> Result<Self, Refusal> {
        let attached = attach(file.as_ref(), name).await?;
        McpConnection::stdio(attached.read, attached.write, Default::default(), config)
            .await
            .map(Self::new)
            .map_err(|error| error.refusal(Evidence::NotDispatched))
    }
}

/// Attach to a running host as [`McpBackend::local`] does and carry MCP between the
/// process's standard streams and the attachment, for an MCP client that launches a
/// command. Returns when the host closes the attachment; end of input half-closes it.
pub async fn bridge(file: impl AsRef<Path>, name: &str) -> Result<(), Refusal> {
    bridge_io(file, name, tokio::io::stdin(), tokio::io::stdout()).await
}

/// [`bridge`] over supplied streams.
pub async fn bridge_io<R, W>(
    file: impl AsRef<Path>,
    name: &str,
    mut input: R,
    mut output: W,
) -> Result<(), Refusal>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let Attached {
        mut read,
        mut write,
    } = attach(file.as_ref(), name).await?;
    let outbound = async {
        // A failed write means the host has gone; the inbound copy then ends.
        if tokio::io::copy(&mut input, &mut write).await.is_ok() {
            let _ = write.shutdown().await;
        }
        std::future::pending::<()>().await;
    };
    let inbound = async {
        let copied = tokio::io::copy_buf(&mut read, &mut output).await;
        let flushed = output.flush().await;
        copied.and(flushed)
    };
    tokio::select! {
        () = outbound => unreachable!("the outbound copy never completes"),
        copied = inbound => copied.map(drop).map_err(|_| {
            Refusal::new(
                "local_bridge_failed",
                Category::Unavailable,
                "the bridge could not carry the host's output",
            )
            .with_evidence(clapham::Evidence::Uncertain)
        }),
    }
}
