//! A QUIC connection of quinn-proto's over the world's UDP sockets and clock: the library keeps no
//! time and opens no socket, and everything it draws comes from the run's seed, but the key shares
//! of its handshake, which change bytes and no length.

use std::{
    fmt,
    net::SocketAddr,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use bytes::BytesMut;
use cleantest_contract::SimWorld;
use quinn_proto::{
    ClientConfig, Connection, ConnectionHandle, ConnectionId, DatagramEvent, Dir, EndpointConfig, Event, HashedConnectionIdGenerator, ServerConfig, StreamEvent, StreamId, TimeSource, Transmit,
    TransportConfig,
    crypto::{
        CryptoError, HmacKey,
        rustls::{QuicClientConfig, QuicServerConfig},
    },
};
use rustls::{
    RootCertStore,
    crypto::{CryptoProvider, GetRandomFailed, SecureRandom, ring},
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, UnixTime},
    time_provider::TimeProvider,
    version::TLS13,
};
use worldports::{Event as Ready, Interest, MtuDiscover, RecvMsg, SendMeta, SendMsg, SockOpt, Timestamp, Token, UdpOf, prelude::*};

/// The instant every run's zero stands for: the library takes the machine's, and only compares.
static ZERO: LazyLock<Instant> = LazyLock::new(Instant::now);
/// 2026-12-18, inside the certificate's dates.
const DAY: Duration = Duration::from_secs(1_797_552_000);
/// Datagrams the library may hand over in one segmented send.
const BATCH: usize = 10;

/// A certificate for `quotes.test`. Every Ed25519 signature is as long as the next.
struct Identity {
    certificate: CertificateDer<'static>,
    key: Vec<u8>,
}

static IDENTITY: LazyLock<Identity> = LazyLock::new(|| {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).expect("a key");
    let mut wants = rcgen::CertificateParams::new(vec![NAME.into()]).expect("a name");
    (wants.not_before, wants.not_after) = (rcgen::date_time_ymd(2026, 1, 1), rcgen::date_time_ymd(2028, 1, 1));
    Identity {
        certificate: wants.self_signed(&key).expect("signed").der().clone(),
        key: key.serialize_der(),
    }
});
const NAME: &str = "quotes.test";

/// The next number of a seeded stream.
const fn next(x: &mut u64) -> u64 {
    *x ^= *x << 13;
    *x ^= *x >> 7;
    *x ^= *x << 17;
    *x
}

#[derive(Debug)]
struct Seeded(Mutex<u64>);

impl SecureRandom for Seeded {
    fn fill(&self, buf: &mut [u8]) -> Result<(), GetRandomFailed> {
        let mut x = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        buf.fill_with(|| next(&mut x).to_le_bytes()[4]);
        Ok(())
    }
}

#[derive(Clone)]
struct WorldTime(SimWorld);

impl WorldTime {
    fn since_1970(&self) -> Duration {
        DAY + Duration::from_nanos(self.0.clock().now().as_nanos())
    }
}

impl fmt::Debug for WorldTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WorldTime")
    }
}

impl TimeProvider for WorldTime {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(self.since_1970()))
    }
}

impl TimeSource for WorldTime {
    fn now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH + self.since_1970()
    }
}

/// The key of stateless resets, which no test here sends.
struct ResetKey;

impl HmacKey for ResetKey {
    fn sign(&self, _: &[u8], out: &mut [u8]) {
        out.fill(7);
    }
    fn signature_len(&self) -> usize {
        32
    }
    fn verify(&self, _: &[u8], signature: &[u8]) -> Result<(), CryptoError> {
        if signature.iter().all(|b| *b == 7) { Ok(()) } else { Err(CryptoError) }
    }
}

#[expect(deprecated, reason = "its key exchange is the smaller one, which is all a simulated link needs")]
fn provider(seed: u64) -> Arc<CryptoProvider> {
    let mut given = ring::default_provider();
    given.secure_random = Box::leak(Box::new(Seeded(Mutex::new(seed))));
    Arc::new(given)
}

fn server_config(w: &SimWorld, seed: u64) -> Arc<ServerConfig> {
    let time = Arc::new(WorldTime(w.clone()));
    let key = PrivatePkcs8KeyDer::from(IDENTITY.key.clone());
    let tls = rustls::ServerConfig::builder_with_details(provider(seed), Arc::clone(&time) as _)
        .with_protocol_versions(&[&TLS13])
        .expect("TLS 1.3")
        .with_no_client_auth()
        .with_single_cert(vec![IDENTITY.certificate.clone()], key.into())
        .expect("the certificate's key");
    let mut config = ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).expect("a QUIC suite")));
    config.time_source(time).transport_config(transport());
    Arc::new(config)
}

fn client_config(w: &SimWorld, seed: u64) -> ClientConfig {
    let mut roots = RootCertStore::empty();
    roots.add(IDENTITY.certificate.clone()).expect("a root");
    let tls = rustls::ClientConfig::builder_with_details(provider(seed), Arc::new(WorldTime(w.clone())))
        .with_protocol_versions(&[&TLS13])
        .expect("TLS 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut config = ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).expect("a QUIC suite")));
    config.transport_config(transport());
    config.initial_dst_cid_provider(Arc::new(move || ConnectionId::new(&seed.to_le_bytes())));
    config
}

fn transport() -> Arc<TransportConfig> {
    let mut t = TransportConfig::default();
    t.max_idle_timeout(Some(Duration::from_secs(5).try_into().expect("in range")));
    Arc::new(t)
}

/// One end of a connection, on a socket of its own. What its peer sends on a stream it keeps, and a
/// server sends back.
pub struct Peer {
    w: SimWorld,
    socket: UdpOf<SimWorld>,
    endpoint: quinn_proto::Endpoint,
    connection: Option<(ConnectionHandle, Connection)>,
    serves: bool,
    /// The stream it reads, what came on it, and whether that was all.
    reads: Option<StreamId>,
    pub got: Vec<u8>,
    pub is_whole: bool,
    /// The stream it writes, and what is left to send on it.
    writes: Option<(StreamId, Vec<u8>)>,
    /// Why the connection ended, if it did.
    pub lost: Option<String>,
}

impl Peer {
    pub fn server(w: &SimWorld, at: SocketAddr, seed: u64) -> Self {
        Self::bind(w, at, seed, Some(server_config(w, seed)))
    }

    /// A client that connects to `to`.
    pub fn client(w: &SimWorld, (at, to): (SocketAddr, SocketAddr), seed: u64) -> Self {
        let mut peer = Self::bind(w, at, seed, None);
        let now = peer.now();
        peer.connection = Some(peer.endpoint.connect(now, client_config(w, seed), to, NAME).expect("a connection"));
        peer
    }

    fn bind(w: &SimWorld, at: SocketAddr, seed: u64, server: Option<Arc<ServerConfig>>) -> Self {
        let options = [SockOpt::MtuDiscover(MtuDiscover::Probe), SockOpt::UdpGro(true)];
        let mut config = EndpointConfig::new(Arc::new(ResetKey));
        let mut draws = [0; 32];
        draws[..8].copy_from_slice(&seed.to_le_bytes());
        config.rng_seed(Some(draws));
        config.cid_generator(move || Box::new(HashedConnectionIdGenerator::from_key(seed)));
        Self {
            w: w.clone(),
            socket: w.net().udp_bind(at, &options).expect("a socket"),
            serves: server.is_some(),
            endpoint: quinn_proto::Endpoint::new(Arc::new(config), server, true, None),
            connection: None,
            reads: None,
            got: Vec::new(),
            is_whole: false,
            writes: None,
            lost: None,
        }
    }

    fn now(&self) -> Instant {
        *ZERO + Duration::from_nanos(self.w.clock().now().as_nanos())
    }

    /// Sends `bytes` on a stream once the connection stands, and reads the answer, by `until`.
    pub fn ask(&mut self, bytes: &[u8], until: Timestamp) {
        let mut bytes = Some(bytes.to_vec());
        while !self.is_over() && self.w.clock().now() < until {
            if let Some((_, c)) = self.connection.as_mut().filter(|(_, c)| !c.is_handshaking())
                && let Some(bytes) = bytes.take()
            {
                let stream = c.streams().open(Dir::Bi).expect("a stream");
                (self.reads, self.writes) = (Some(stream), Some((stream, bytes)));
            }
            self.turn(until);
        }
        let now = self.now();
        if let Some((_, c)) = &mut self.connection {
            c.close(now, 0_u32.into(), bytes::Bytes::new());
        }
        self.flush();
    }

    /// Answers until the connection is closed, by `until`.
    pub fn serve(&mut self, until: Timestamp) {
        while !self.is_over() && self.w.clock().now() < until {
            self.turn(until);
        }
    }

    /// A client is done with its answer, a server with its connection.
    const fn is_over(&self) -> bool {
        self.lost.is_some() || (self.is_whole && !self.serves)
    }

    /// Takes what came, sends what the library has to, and waits for more or for its timer.
    fn turn(&mut self, until: Timestamp) {
        self.take();
        let now = self.now();
        if let Some((_, c)) = &mut self.connection
            && c.poll_timeout().is_some_and(|at| at <= now)
        {
            c.handle_timeout(now);
        }
        self.events();
        self.streams();
        self.flush();
        let timer = self.connection.as_mut().and_then(|(_, c)| c.poll_timeout());
        let timer = timer.map(|at| u64::try_from(at.saturating_duration_since(*ZERO).as_nanos()).expect("a short run"));
        let until = timer.map_or(until, |at| until.min(Timestamp::from_nanos(at)));
        if !self.is_over() && until > self.w.clock().now() {
            let poller = self.w.os().poller_create().expect("a poller");
            self.w.os().poller_add(&poller, &self.socket, Interest::READABLE, Token(1)).expect("added");
            self.w.os().poller_wait_by(&poller, &mut [Ready::default()], until).expect("a wait");
        }
    }

    fn take(&mut self) {
        let mut buf = vec![0; 1 << 16];
        loop {
            let mut msg = RecvMsg::new(&mut buf);
            let Some(n) = self.w.net().recv_msg(&self.socket, &mut msg).expect("a read") else { return };
            let from = msg.meta.from.expect("a sender");
            let each = msg.meta.stride.map_or(n, usize::from).max(1);
            for one in buf[..n].chunks(each) {
                let (now, mut reply) = (self.now(), Vec::new());
                match self.endpoint.handle(now, from, None, None, BytesMut::from(one), &mut reply) {
                    Some(DatagramEvent::ConnectionEvent(_, event)) => {
                        if let Some((_, c)) = &mut self.connection {
                            c.handle_event(event);
                        }
                    }
                    Some(DatagramEvent::NewConnection(incoming)) => {
                        self.connection = Some(self.endpoint.accept(incoming, now, &mut reply, None).map_err(|e| e.cause).expect("accepted"));
                    }
                    Some(DatagramEvent::Response(t)) => self.send(&t, &reply),
                    None => {}
                }
            }
        }
    }

    fn events(&mut self) {
        let Some((handle, c)) = &mut self.connection else { return };
        while let Some(event) = c.poll_endpoint_events() {
            if let Some(answer) = self.endpoint.handle_event(*handle, event) {
                c.handle_event(answer);
            }
        }
        while let Some(event) = c.poll() {
            match event {
                Event::ConnectionLost { reason } => self.lost = Some(reason.to_string()),
                Event::Stream(StreamEvent::Opened { dir }) => self.reads = c.streams().accept(dir),
                _ => {}
            }
        }
    }

    fn streams(&mut self) {
        let Some((_, c)) = &mut self.connection else { return };
        if let Some(id) = self.reads.filter(|_| !self.is_whole) {
            let mut stream = c.recv_stream(id);
            let mut chunks = stream.read(true).expect("a stream to read");
            loop {
                match chunks.next(usize::MAX) {
                    Ok(Some(chunk)) => self.got.extend_from_slice(&chunk.bytes),
                    Ok(None) => {
                        self.is_whole = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
            // The flush that follows sends what this asks for.
            let _sends = chunks.finalize();
            if self.is_whole && self.serves {
                self.writes = Some((id, self.got.clone()));
            }
        }
        if let Some((id, left)) = &mut self.writes {
            let mut stream = c.send_stream(*id);
            while !left.is_empty()
                && let Ok(n) = stream.write(left)
            {
                left.drain(..n);
            }
            if left.is_empty() {
                stream.finish().expect("finished once");
                self.writes = None;
            }
        }
    }

    fn flush(&mut self) {
        let (now, mut buf) = (self.now(), Vec::new());
        while let Some(t) = self.connection.as_mut().and_then(|(_, c)| c.poll_transmit(now, BATCH, &mut buf)) {
            self.send(&t, &buf);
            buf.clear();
        }
    }

    fn send(&self, t: &Transmit, buf: &[u8]) {
        let meta = SendMeta {
            to: Some(t.destination),
            segment: t.segment_size.map(|n| u16::try_from(n).expect("a datagram")),
            ..SendMeta::default()
        };
        let sent = self.w.net().send_msg(&self.socket, &SendMsg { bytes: &buf[..t.size], meta });
        // A probe for a longer path MTU that the port cannot take is as good as lost.
        assert!(sent.as_ref().err().is_none_or(|e| e.raw_os_error() == Some(libc::EMSGSIZE)), "{sent:?}");
    }
}
