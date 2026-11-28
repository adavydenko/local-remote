//! Device identity and pinned mutual TLS 1.3 for QUIC.
//!
//! Each device owns a self-signed certificate over a locally generated Ed25519
//! key. There is no CA: the host keeps an allow-list of client certificate
//! SHA-256 fingerprints, and the client pins the host fingerprint on first
//! pairing (TOFU), like SSH `known_hosts`.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use rustls::{
    DigitallySignedStruct, DistinguishedName, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, WebPkiSupportedAlgorithms},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use sha2::{Digest, Sha256};

pub struct Identity {
    pub cert: CertificateDer<'static>,
    pub key: PrivatePkcs8KeyDer<'static>,
}

impl Identity {
    /// Load `cert.der` / `key.der` from `dir`, generating an Ed25519 identity on first run.
    pub fn load_or_create(dir: &Path, name: &str) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let (cp, kp) = (dir.join("cert.der"), dir.join("key.der"));
        if !cp.exists() {
            let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)?;
            let cert = rcgen::CertificateParams::new(vec![name.to_string()])?.self_signed(&key)?;
            fs::write(&cp, cert.der())?;
            fs::write(&kp, key.serialize_der())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&kp, fs::Permissions::from_mode(0o600))?;
            }
        }
        Ok(Self {
            cert: CertificateDer::from(fs::read(&cp)?),
            key: PrivatePkcs8KeyDer::from(fs::read(&kp)?),
        })
    }

    pub fn fingerprint(&self) -> String {
        fingerprint(&self.cert)
    }
}

pub fn fingerprint(cert: &CertificateDer<'_>) -> String {
    hex::encode(Sha256::digest(cert.as_ref()))
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn sig_algs() -> WebPkiSupportedAlgorithms {
    rustls::crypto::ring::default_provider().signature_verification_algorithms
}

/// Line-per-fingerprint file (host: authorized clients; client: known hosts).
#[derive(Clone, Debug)]
pub struct PinStore {
    path: PathBuf,
    pins: Arc<RwLock<HashSet<String>>>,
}

impl PinStore {
    pub fn open(path: PathBuf) -> Result<Self> {
        let pins = fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        Ok(Self { path, pins: Arc::new(RwLock::new(pins)) })
    }
    pub fn contains(&self, fp: &str) -> bool {
        self.pins.read().unwrap().contains(fp)
    }
    pub fn is_empty(&self) -> bool {
        self.pins.read().unwrap().is_empty()
    }
    pub fn add(&self, fp: &str) -> Result<()> {
        let mut pins = self.pins.write().unwrap();
        if pins.insert(fp.to_string()) {
            let mut all: Vec<_> = pins.iter().cloned().collect();
            all.sort();
            fs::write(&self.path, all.join("\n") + "\n").context("write pin store")?;
        }
        Ok(())
    }
}

/// Host side: accept a client certificate only if it is pinned, or if the
/// time-boxed pairing window is open (the PIN is then checked in-band).
#[derive(Debug)]
struct ClientPinVerifier {
    store: PinStore,
    pairing: Arc<AtomicBool>,
    algs: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for ClientPinVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        if self.store.contains(&fingerprint(end_entity)) || self.pairing.load(Ordering::Relaxed) {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(rustls::Error::General("client certificate not paired".into()))
        }
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 not allowed".into()))
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.algs)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// Client side: the host certificate must match the pinned fingerprint. With
/// `tofu` set (explicit pairing) an unknown host is pinned on first use.
#[derive(Debug)]
struct ServerPinVerifier {
    store: PinStore,
    tofu: bool,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for ServerPinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity);
        if self.store.contains(&fp) {
            return Ok(ServerCertVerified::assertion());
        }
        if self.tofu {
            eprintln!("pairing: pinning host fingerprint {fp}");
            self.store.add(&fp).map_err(|e| rustls::Error::General(e.to_string()))?;
            return Ok(ServerCertVerified::assertion());
        }
        Err(rustls::Error::General(format!("unknown host fingerprint {fp}; pair first")))
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 not allowed".into()))
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.algs)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Congestion {
    Bbr,
    Cubic,
}

impl Congestion {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "bbr" => Ok(Self::Bbr),
            "cubic" => Ok(Self::Cubic),
            _ => bail!("congestion controller must be bbr or cubic"),
        }
    }
}

pub fn transport(cc: Congestion) -> quinn::TransportConfig {
    let mut t = quinn::TransportConfig::default();
    t.keep_alive_interval(Some(Duration::from_secs(1)));
    t.max_idle_timeout(Some(Duration::from_secs(10).try_into().unwrap()));
    // Keep the datagram queue short: a stale frame is worse than a dropped one.
    t.datagram_send_buffer_size(512 * 1024);
    t.datagram_receive_buffer_size(Some(4 * 1024 * 1024));
    match cc {
        Congestion::Bbr => t.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default())),
        Congestion::Cubic => t.congestion_controller_factory(Arc::new(quinn::congestion::CubicConfig::default())),
    };
    t
}

pub fn server_config(
    id: &Identity,
    clients: PinStore,
    pairing: Arc<AtomicBool>,
    cc: Congestion,
) -> Result<quinn::ServerConfig> {
    let verifier = Arc::new(ClientPinVerifier { store: clients, pairing, algs: sig_algs() });
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![id.cert.clone()], PrivateKeyDer::Pkcs8(id.key.clone_key()))?;
    tls.alpn_protocols = vec![crate::ALPN.to_vec()];
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(quinn::crypto::rustls::QuicServerConfig::try_from(tls)?));
    cfg.transport_config(Arc::new(transport(cc)));
    Ok(cfg)
}

pub fn client_config(id: &Identity, hosts: PinStore, tofu: bool, cc: Congestion) -> Result<quinn::ClientConfig> {
    let verifier = Arc::new(ServerPinVerifier { store: hosts, tofu, algs: sig_algs() });
    let mut tls = rustls::ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![id.cert.clone()], PrivateKeyDer::Pkcs8(id.key.clone_key()))?;
    tls.alpn_protocols = vec![crate::ALPN.to_vec()];
    let mut cfg = quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
    cfg.transport_config(Arc::new(transport(cc)));
    Ok(cfg)
}

/// SHA-256 fingerprint of the peer's leaf certificate on an established connection.
pub fn peer_fingerprint(conn: &quinn::Connection) -> Option<String> {
    let certs = conn.peer_identity()?.downcast::<Vec<CertificateDer<'static>>>().ok()?;
    certs.first().map(fingerprint)
}
