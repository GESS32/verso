//! HTTPS for the local network. The server's identity is its key: clients pin the fingerprint of the public key,
//! so neither a certificate authority nor the internet is needed.
//!
//! Keys are exchanged with X25519MLKEM768 when the client supports it, so recorded traffic stays secret even from a future
//! quantum computer. The server's signature is classical: forging it would need such a computer during the connection.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as Task, Poll};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::extract::ConnectInfo;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tower::ServiceExt;

const HANDSHAKE_TIME: Duration = Duration::from_secs(10);
/// Connections at the same time, those in a handshake too: anyone on the network can open them without a token, and
/// each takes a file descriptor (a service usually has 1024). One address takes only a part of them.
const MAX_CONNECTIONS: usize = 512;
const MAX_FROM_ADDRESS: usize = 128;
/// How long a connection may wait for a request, the first one or the next.
pub const IDLE: Duration = Duration::from_secs(120);

#[derive(Clone)]
pub struct Identity {
    config: Arc<ServerConfig>,
    pub fingerprint: String,
}

impl Identity {
    /// The server's own key, created on first use. Only the key is kept: the certificate carries no other information.
    pub fn own(key_file: &Path) -> Result<Self> {
        let bad = || format!("cannot use the server key {}", key_file.display());
        let key = match std::fs::read_to_string(key_file) {
            Ok(pem) => rcgen::KeyPair::from_pem(&pem).with_context(bad)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let key = rcgen::KeyPair::generate()?;
                crate::write_private(key_file, &key.serialize_pem())?;
                key
            }
            Err(e) => return Err(e).with_context(bad),
        };
        let cert = rcgen::CertificateParams::new(vec!["localhost".into()])?.self_signed(&key)?;
        let der = PrivateKeyDer::try_from(key.serialize_der()).map_err(anyhow::Error::msg)?;
        Self::new(vec![cert.der().clone()], der)
    }

    /// A certificate issued by someone else.
    pub fn load(cert: &Path, key: &Path) -> Result<Self> {
        let bad = |path: &Path| format!("cannot read {}", path.display());
        let chain = CertificateDer::pem_file_iter(cert)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .with_context(|| bad(cert))?;
        Self::new(chain, PrivateKeyDer::from_pem_file(key).with_context(|| bad(key))?)
    }

    fn new(chain: Vec<CertificateDer<'static>>, key: PrivateKeyDer<'static>) -> Result<Self> {
        let leaf = chain.first().context("the certificate file is empty")?;
        let public_key =
            webpki::EndEntityCert::try_from(leaf).context("invalid certificate")?.subject_public_key_info();
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let mut config = ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .context("the certificate does not match the key")?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self { config: Arc::new(config), fingerprint: verso_api::fingerprint(&public_key) })
    }
}

/// Hands out connections with a completed handshake. Handshakes run separately: a silent client delays nobody.
pub struct Listener {
    ready: mpsc::Receiver<(Stream, SocketAddr)>,
    pub address: SocketAddr,
}

impl Listener {
    pub async fn bind(address: SocketAddr, identity: &Identity) -> Result<Self> {
        let listener = TcpListener::bind(address).await.with_context(|| format!("cannot listen on {address}"))?;
        let address = listener.local_addr()?;
        let (tx, ready) = mpsc::channel(16);
        tokio::spawn(accept(listener, TlsAcceptor::from(identity.config.clone()), tx));
        Ok(Self { ready, address })
    }
}

/// Hands out connections until the receiver is dropped: then it ends at once, so the address is free again without a
/// new client having to arrive. The handshakes in progress are kept in a set of this task, so they end with it rather
/// than going on for `HANDSHAKE_TIME`.
async fn accept(listener: TcpListener, acceptor: TlsAcceptor, tx: mpsc::Sender<(Stream, SocketAddr)>) {
    let open = Arc::new(Mutex::new(Open::default()));
    let mut told: Option<std::time::Instant> = None;
    let mut handshakes: JoinSet<()> = JoinSet::new();
    loop {
        let (socket, peer) = tokio::select! {
            // The receiver is gone: the port is given back now, and dropping the set aborts the handshakes.
            _ = tx.closed() => break,
            // A handshake is done: reap it, so that the set does not grow with the connections.
            Some(_done) = handshakes.join_next(), if !handshakes.is_empty() => continue,
            // `TcpListener::accept` is cancel safe, so no connection is lost when another branch wins.
            connection = listener.accept() => match connection {
                Ok(connection) => connection,
                Err(e) => {
                    // For example, too many open files: wait for some to close, but not past the end of the address.
                    eprintln!("cannot accept a connection: {e}");
                    tokio::select! {
                        // Some have closed in the meantime: try again.
                        _ = tokio::time::sleep(Duration::from_secs(1)) => continue,
                        // The receiver is gone while waiting: the address ends now, and the set takes the handshakes.
                        _ = tx.closed() => break,
                    }
                }
            },
        };
        let Some(slot) = Slot::take(&open, peer.ip()) else {
            // Not for each one: a stranger would fill the log.
            if told.is_none_or(|at| at.elapsed() > Duration::from_secs(60)) {
                eprintln!("too many open connections, closing new ones, now from {}", peer.ip());
                told = Some(std::time::Instant::now());
            }
            continue;
        };
        let (acceptor, tx) = (acceptor.clone(), tx.clone());
        // Held here: an aborted handshake drops its slot and its socket instead of keeping the address open.
        handshakes.spawn(async move {
            if let Ok(Ok(inner)) = tokio::time::timeout(HANDSHAKE_TIME, acceptor.accept(socket)).await {
                let _ = tx.send((Stream { inner, _slot: slot }, peer)).await;
            }
        });
    }
}

/// The open connections.
#[derive(Default)]
struct Open {
    total: usize,
    by_client: HashMap<IpAddr, usize>,
}

/// The place of one connection among the open ones, free again when it is dropped.
struct Slot {
    open: Arc<Mutex<Open>>,
    client: IpAddr,
}

impl Slot {
    fn take(open: &Arc<Mutex<Open>>, address: IpAddr) -> Option<Self> {
        let client = client_key(address);
        let mut now = open.lock().unwrap_or_else(|e| e.into_inner());
        if now.total >= MAX_CONNECTIONS || now.by_client.get(&client).is_some_and(|&n| n >= MAX_FROM_ADDRESS) {
            return None;
        }
        now.total += 1;
        *now.by_client.entry(client).or_default() += 1;
        Some(Self { open: open.clone(), client })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut now = self.open.lock().unwrap_or_else(|e| e.into_inner());
        now.total -= 1;
        if let Some(n) = now.by_client.get_mut(&self.client) {
            *n -= 1;
            if *n == 0 {
                now.by_client.remove(&self.client);
            }
        }
    }
}

/// One IPv6 network (/64) is one client: a host there has as many addresses as it wants.
pub fn client_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & !0u128 << 64)),
        v4 => v4,
    }
}

/// A connection with its place among the open ones.
pub struct Stream {
    inner: TlsStream<TcpStream>,
    _slot: Slot,
}

impl AsyncRead for Stream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Task<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Task<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Task<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Task<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Task<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// `axum::serve` with a limit on the wait for a request: it sets none, so a silent connection would stay for good.
/// The connections are in a set owned by this future and not spawned detached: when it is dropped, the set is dropped
/// with it and every connection is aborted, so nothing outlives the address it was served on.
pub async fn serve<L: axum::serve::Listener<Addr = SocketAddr>>(mut listener: L, router: axum::Router, idle: Duration) {
    let mut connections: JoinSet<()> = JoinSet::new();
    loop {
        let (stream, peer) = listener.accept().await;
        let service = router.clone().map_request(move |mut request: hyper::Request<hyper::body::Incoming>| {
            request.extensions_mut().insert(ConnectInfo(Peer(peer)));
            request.map(axum::body::Body::new)
        });
        let connection = hyper::server::conn::http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(idle)
            .serve_connection(TokioIo::new(stream), TowerToHyperService::new(service));
        // An error is the client's: it left, was silent or sent something that is not HTTP. The done ones are reaped
        // here, so the set stays small and a finished or panicked connection neither stops the loop nor is waited for.
        while connections.try_join_next().is_some() {}
        connections.spawn(async move { drop(connection.await) });
    }
}

impl axum::serve::Listener for Listener {
    type Io = Stream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(connection) => connection,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.address)
    }
}

/// The address a network client connects from.
#[derive(Clone, Copy)]
pub struct Peer(pub SocketAddr);

#[cfg(test)]
mod tests {
    use rustls::pki_types::ServerName;
    use rustls::{ClientConfig, NamedGroup, RootCertStore};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

    use super::*;

    /// A server identity and the roots a client needs to trust it, in a temporary directory kept by the first value.
    fn test_identity() -> (tempfile::TempDir, Identity, RootCertStore) {
        let dir = tempfile::tempdir().unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap().self_signed(&key).unwrap();
        let (cert_file, key_file) = (dir.path().join("cert"), dir.path().join("key"));
        std::fs::write(&cert_file, cert.pem()).unwrap();
        std::fs::write(&key_file, key.serialize_pem()).unwrap();
        let identity = Identity::load(&cert_file, &key_file).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert.der().clone()).unwrap();
        (dir, identity, roots)
    }

    /// The client configuration for `test_identity`, with or without the post quantum group.
    fn trusting(roots: RootCertStore, post_quantum: bool) -> Arc<ClientConfig> {
        let mut provider = rustls::crypto::aws_lc_rs::default_provider();
        if !post_quantum {
            provider.kx_groups.retain(|g| g.name() != NamedGroup::X25519MLKEM768);
        }
        Arc::new(
            ClientConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }

    /// The answer to `request`, read until `until` has arrived: what follows is none of our business, and the server
    /// may end the connection with a close notify or without one. Nothing read by then and an answer that never comes
    /// are both the caller's to notice.
    async fn ask<L>(socket: &mut L, request: &str, until: &str) -> String
    where
        L: AsyncRead + AsyncWrite + Unpin,
    {
        socket.write_all(request.as_bytes()).await.unwrap();
        let read = async {
            let mut got = Vec::new();
            let mut chunk = [0; 512];
            while !String::from_utf8_lossy(&got).ends_with(until) {
                match socket.read(&mut chunk).await {
                    // The end of the connection, closed by us or dropped by the server: enough of the answer.
                    Ok(0) | Err(_) => break,
                    Ok(n) => got.extend_from_slice(&chunk[..n]),
                }
            }
            String::from_utf8_lossy(&got).into_owned()
        };
        tokio::time::timeout(Duration::from_secs(5), read)
            .await
            .unwrap_or_else(|_| panic!("the server does not answer within five seconds"))
    }

    /// A client connected to a test server at `address`, trusting its certificate.
    async fn connect(address: SocketAddr, config: Arc<ClientConfig>) -> tokio_rustls::client::TlsStream<TcpStream> {
        let socket = TcpStream::connect(address).await.unwrap();
        let name = ServerName::try_from("localhost").unwrap();
        tokio_rustls::TlsConnector::from(config).connect(name, socket).await.unwrap()
    }

    /// The key exchange group chosen with a client that supports all groups or only the classical ones.
    async fn group(post_quantum: bool) -> NamedGroup {
        let (_dir, identity, roots) = test_identity();
        let mut listener = Listener::bind("127.0.0.1:0".parse().unwrap(), &identity).await.unwrap();
        let socket = TcpStream::connect(listener.address).await.unwrap();
        let name = ServerName::try_from("localhost").unwrap();
        let client = tokio_rustls::TlsConnector::from(trusting(roots, post_quantum)).connect(name, socket);
        let (client, _server) = tokio::join!(client, axum::serve::Listener::accept(&mut listener));
        client.unwrap().get_ref().1.negotiated_key_exchange_group().unwrap().name()
    }

    #[tokio::test]
    async fn post_quantum_key_exchange_is_preferred_but_not_required() {
        assert_eq!(group(true).await, NamedGroup::X25519MLKEM768);
        assert_ne!(group(false).await, NamedGroup::X25519MLKEM768);
    }

    #[test]
    fn one_address_takes_only_a_part_of_the_connections() {
        let open = Arc::new(Mutex::new(Open::default()));
        let take = |ip: &str| Slot::take(&open, ip.parse().unwrap());
        let mut stranger: Vec<_> = (0..MAX_FROM_ADDRESS).map(|_| take("10.0.0.1").unwrap()).collect();
        assert!(take("10.0.0.1").is_none() && take("10.0.0.2").is_some());
        // one IPv6 network is one address
        let network: Vec<_> = (0..MAX_FROM_ADDRESS).map(|n| take(&format!("2001:db8::{n:x}")).unwrap()).collect();
        assert!(take("2001:db8::ffff").is_none());
        stranger.pop();
        assert!(take("10.0.0.1").is_some());
        drop((stranger, network));
        let all: Vec<_> =
            (0..MAX_CONNECTIONS).map(|n| take(&format!("10.1.{}.{}", n / 250, n % 250)).unwrap()).collect();
        assert!(take("10.0.0.3").is_none());
        drop(all);
        let open = open.lock().unwrap();
        assert!(open.total == 0 && open.by_client.is_empty());
    }

    #[tokio::test]
    async fn a_connection_without_a_request_is_closed_and_one_at_work_is_not() {
        use axum::routing::get;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let slow = get(|| async {
            tokio::time::sleep(Duration::from_millis(900)).await;
            "done"
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve(listener, axum::Router::new().route("/slow", slow), Duration::from_millis(300)));
        let answer = async |sent: &str| {
            let mut socket = TcpStream::connect(address).await.unwrap();
            socket.write_all(sent.as_bytes()).await.unwrap();
            let mut got = String::new();
            // it ends when the server closes the connection
            let read = tokio::time::timeout(Duration::from_secs(10), socket.read_to_string(&mut got)).await;
            read.expect("the connection stays open").unwrap();
            got
        };
        assert_eq!(answer("").await, "");
        assert!(!answer("GET /slow HTTP/1.1\r\nhost: x\r\n").await.contains("done"));
        assert!(answer("GET /slow HTTP/1.1\r\nhost: x\r\n\r\n").await.ends_with("done"));
    }

    /// Waits for one more report from the handler, so that the test fails instead of hanging or passing by luck.
    async fn wait_at_the_handler(asked: &mut mpsc::Receiver<()>, what: &str) {
        tokio::time::timeout(Duration::from_secs(5), asked.recv())
            .await
            .unwrap_or_else(|_| panic!("no more request reached the handler: {what}"))
            .expect("the handler is gone");
    }

    /// Aborting the task that runs `serve` must close the address for good: its connections end, and the port can be
    /// taken again without any client having to connect.
    #[tokio::test]
    async fn dropping_serve_ends_its_connections_and_frees_the_address() {
        use axum::routing::get;
        use tokio::sync::mpsc;
        let (_dir, identity, roots) = test_identity();
        let config = trusting(roots, true);
        let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), &identity).await.unwrap();
        let address = listener.address;
        // Every call of the handler reports itself here, one value per connection it serves.
        let (asked, mut at_the_handler) = mpsc::channel(4);
        let router = axum::Router::new().route(
            "/slow",
            get(move || {
                let asked = asked.clone();
                async move {
                    let _ = asked.send(()).await;
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    "done"
                }
            }),
        );
        let serving = tokio::spawn(serve(listener, router, IDLE));
        let request = b"GET /slow HTTP/1.1\r\nhost: x\r\n\r\n".as_slice();
        let mut at_work = connect(address, config.clone()).await;
        at_work.write_all(request).await.unwrap();
        // The request is in the handler, so the connection is really held by `serve` now.
        wait_at_the_handler(&mut at_the_handler, "the request of the connection at work").await;
        // One that connects and says nothing: its handshake cannot end before HANDSHAKE_TIME.
        let mut quiet = TcpStream::connect(address).await.unwrap();
        // A full connection after it: only when its request is in the handler has the silent one certainly been
        // accepted, since the connections of one address are served in order.
        let mut next = connect(address, config.clone()).await;
        next.write_all(request).await.unwrap();
        wait_at_the_handler(&mut at_the_handler, "the request after the silent connection").await;
        serving.abort();
        let mut got = Vec::new();
        // Ok or an error: the server aborts the connection without a close notify, so either way it has ended.
        let _ = tokio::time::timeout(Duration::from_secs(2), at_work.read_to_end(&mut got)).await;
        assert!(!String::from_utf8_lossy(&got).contains("done"));
        // The silent one ends as well, and much sooner than its handshake would time out.
        let mut byte = [0; 1];
        match tokio::time::timeout(Duration::from_secs(2), quiet.read(&mut byte))
            .await
            .expect("a connection in a handshake stays open")
        {
            Ok(0) | Err(_) => {}
            other => panic!("a connection in a handshake is still served: {other:?}"),
        }
        // The port is free again without a client having connected, though the accept task may still be ending.
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(binding) = TcpListener::bind(address).await {
                    break binding;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the address is still bound");
    }

    /// Another address served by the same router goes on when one of them is closed.
    #[tokio::test]
    async fn another_address_of_the_same_router_goes_on_when_one_closes() {
        use axum::routing::get;
        let (_dir, identity, roots) = test_identity();
        let config = trusting(roots, true);
        let router = axum::Router::new().route("/fast", get(|| async { "done" }));
        let closing = Listener::bind("127.0.0.1:0".parse().unwrap(), &identity).await.unwrap();
        let going = Listener::bind("127.0.0.1:0".parse().unwrap(), &identity).await.unwrap();
        let (closing_address, going_address) = (closing.address, going.address);
        let closing_task = tokio::spawn(serve(closing, router.clone(), IDLE));
        let going_task = tokio::spawn(serve(going, router, IDLE));
        let request = "GET /fast HTTP/1.1\r\nhost: x\r\n\r\n";

        let mut closing_client = connect(closing_address, config.clone()).await;
        let mut going_client = connect(going_address, config.clone()).await;
        assert!(ask(&mut closing_client, request, "done").await.contains("done"));
        closing_task.abort();
        // The connection that is dropped without a close notify is not waited for: the other answer at once.
        assert!(ask(&mut going_client, request, "done").await.contains("done"));
        // and a new connection to the address that goes on
        let mut another = connect(going_address, config).await;
        assert!(ask(&mut another, request, "done").await.contains("done"));
        going_task.abort();
    }
}
