//! The connection through the meeting point, as plain bytes each way.
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio_rustls::rustls;
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest, Message};

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub type Ws = tokio_tungstenite::WebSocketStream<Box<dyn Io>>;

/// Most bytes in one message.
pub const CHUNK: usize = 32 << 10;
/// Unread bytes before a side has to wait.
pub const ROOM: usize = 256 << 10;
const KEEP: Duration = Duration::from_secs(25);

/// A WebSocket to the meeting point, whose certificate must be one the public trusts.
pub async fn connect(url: &str) -> Result<Ws, tungstenite::Error> {
    let other = |e: String| tungstenite::Error::Io(std::io::Error::other(e));
    let request = url.into_client_request()?;
    let (host, tls) = (request.uri().host().unwrap_or_default().to_string(), request.uri().scheme_str() == Some("wss"));
    let port = request.uri().port_u16().unwrap_or(if tls { 443 } else { 80 });
    let tcp = tokio::net::TcpStream::connect((host.as_str(), port)).await?;
    let _ = tcp.set_nodelay(true);
    let io: Box<dyn Io> = if tls {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| other(e.to_string()))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(host).map_err(|e| other(e.to_string()))?;
        Box::new(tokio_rustls::TlsConnector::from(Arc::new(config)).connect(name, tcp).await?)
    } else {
        Box::new(tcp)
    };
    Ok(tokio_tungstenite::client_async(request, io).await?.0)
}

/// What goes into the returned end comes out of the other side's.
pub fn bytes(ws: Ws) -> DuplexStream {
    let (near, far) = tokio::io::duplex(ROOM);
    tokio::spawn(async move {
        let (mut read, mut write) = tokio::io::split(far);
        let (mut to, mut from) = ws.split();
        let out = async {
            let mut buffer = vec![0; CHUNK];
            loop {
                match tokio::time::timeout(KEEP, read.read(&mut buffer)).await {
                    Ok(Ok(0)) | Ok(Err(_)) => break,
                    Ok(Ok(n)) => {
                        if to.send(Message::binary(buffer[..n].to_vec())).await.is_err() {
                            break;
                        }
                    }
                    // Quiet connections are closed on the way there. The meeting point answers this itself.
                    Err(_) => {
                        if to.send(Message::text("ping")).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = to.close().await;
        };
        let back = async {
            while let Some(Ok(message)) = from.next().await {
                match message {
                    Message::Binary(b) => {
                        if write.write_all(&b).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        };
        tokio::select! { _ = out => {}, _ = back => {} }
    });
    near
}
