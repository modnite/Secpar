use crate::pipe::{self, Io};
use crate::{know, known, meeting, state, Known};
use futures_util::stream::{FuturesUnordered, StreamExt};
use secpar_network::seal;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{client::TlsStream, rustls::pki_types::ServerName, TlsConnector};

/// How long known addresses have before the meeting point is asked too.
const HEAD_START: Duration = Duration::from_millis(1000);
const WAY_TIMEOUT: Duration = Duration::from_secs(4);
const TIMEOUT: Duration = Duration::from_secs(15);
/// How long addresses that didn't answer get no head start.
const FAR: Duration = Duration::from_secs(600);
/// How often a server is asked where it is.
const ASK: Duration = Duration::from_secs(600);
const MOST_WAYS: usize = 12;

pub struct Dialled {
    pub stream: TlsStream<Box<dyn Io>>,
    /// Straight to the server, not through the meeting point.
    pub direct: bool,
}

type Try = Pin<Box<dyn Future<Output = std::io::Result<Dialled>> + Send>>;

/// A connection to the server with this name, proven to be it.
pub async fn dial(name: &str) -> std::io::Result<Dialled> {
    let now = known(name);
    let pin = now.as_ref().and_then(|k| unhex(&k.certificate));
    let ways: Vec<SocketAddr> = now.iter().flat_map(|k| &k.ways).filter_map(|w| w.parse().ok()).take(MOST_WAYS).collect();
    let far = state(|s| s.far.get(name).is_some_and(|t| t.elapsed() < FAR));
    let mut tries: FuturesUnordered<Try> = FuturesUnordered::new();
    // An address proves nothing by itself, so one counts only for a server that is known.
    if pin.is_some() {
        for at in &ways {
            let (name, at) = (name.to_string(), *at);
            tries.push(Box::pin(async move {
                let connect = async {
                    let tcp = tokio::net::TcpStream::connect(at).await?;
                    let _ = tcp.set_nodelay(true);
                    secure(Box::new(tcp), &name, pin).await
                };
                let stream = tokio::time::timeout(WAY_TIMEOUT, connect).await.map_err(|_| late())??;
                Ok(Dialled { stream, direct: true })
            }));
        }
    }
    let start = tokio::time::sleep(if tries.is_empty() || far { Duration::ZERO } else { HEAD_START });
    tokio::pin!(start);
    let mut asked = false;
    let mut last = late();
    let end = tokio::time::Instant::now() + TIMEOUT;
    loop {
        if tries.is_empty() && asked {
            return Err(last);
        }
        tokio::select! {
            _ = &mut start, if !asked => {
                asked = true;
                tries.push(through(name, pin));
            }
            Some(done) = tries.next(), if !tries.is_empty() => match done {
                Ok(there) => {
                    state(|s| {
                        if there.direct { s.far.remove(name); } else if pin.is_some() && !ways.is_empty() { s.far.insert(name.into(), Instant::now()); }
                    });
                    if pin.is_none() {
                        met(name, &there.stream);
                    }
                    return Ok(there);
                }
                Err(e) => {
                    last = e;
                    if tries.is_empty() && !asked {
                        asked = true;
                        tries.push(through(name, pin));
                    }
                }
            },
            _ = tokio::time::sleep_until(end) => return Err(last),
        }
    }
}

fn late() -> std::io::Error {
    std::io::ErrorKind::TimedOut.into()
}

fn through(name: &str, pin: Option<[u8; 32]>) -> Try {
    let (url, name) = (format!("{}/v1/join?name={name}", meeting()), name.to_string());
    Box::pin(async move {
        let ws = pipe::connect(&url).await.map_err(std::io::Error::other)?;
        let stream = secure(Box::new(pipe::bytes(ws)), &name, pin).await?;
        Ok(Dialled { stream, direct: false })
    })
}

async fn secure(io: Box<dyn Io>, name: &str, pin: Option<[u8; 32]>) -> std::io::Result<TlsStream<Box<dyn Io>>> {
    let server = ServerName::try_from(format!("{name}{}", secpar_network::server::HOME)).map_err(std::io::Error::other)?;
    TlsConnector::from(seal::client_for(pin)).connect(server, io).await
}

fn met(name: &str, stream: &TlsStream<Box<dyn Io>>) {
    let Some(certificate) = stream.get_ref().1.peer_certificates().and_then(|c| c.first()) else { return };
    let certificate = hex(ring::digest::digest(&ring::digest::SHA256, certificate).as_ref());
    // Two first connections at once: the first to finish counts, and the other is checked next time.
    if known(name).is_none() {
        know(name, Known { certificate, ways: vec![] });
    }
}

/// Asks a server where it is, every now and then, for the next time.
pub(crate) fn ask_ways(name: &str) {
    let due = state(|s| {
        let due = s.asked.get(name).is_none_or(|t| t.elapsed() > ASK);
        if due {
            s.asked.insert(name.into(), Instant::now());
        }
        due
    });
    if !due {
        return;
    }
    let name = name.to_string();
    tokio::spawn(async move {
        let answer = tokio::time::timeout(TIMEOUT, async {
            let mut there = dial(&name).await.ok()?;
            there.stream.write_all(b"GET /.secpar/ways HTTP/1.1\r\nhost: home\r\nconnection: close\r\n\r\n").await.ok()?;
            let mut answer = Vec::new();
            (&mut there.stream).take(8192).read_to_end(&mut answer).await.ok();
            let body = answer.windows(4).position(|w| w == b"\r\n\r\n").map(|at| answer.split_off(at + 4))?;
            serde_json::from_slice::<Vec<String>>(&body).ok()
        });
        if let (Ok(Some(ways)), Some(now)) = (answer.await, known(&name)) {
            let ways = ways.into_iter().filter(|w| w.parse::<SocketAddr>().is_ok()).take(MOST_WAYS).collect();
            know(&name, Known { ways, ..now });
        }
    });
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(s: &str) -> Option<[u8; 32]> {
    let bytes: Vec<u8> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect::<Option<_>>()?;
    bytes.try_into().ok()
}
