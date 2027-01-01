//! Pure-Rust TLS 1.3 configuration using `rustls` with a minimal CryptoProvider.
//!
//! Only wires the algorithms this server actually uses (TLS 1.3, ChaCha20-Poly1305,
//! AES-128-GCM, X25519, secp256r1, and ECDSA P-256 signing keys) so LTO eliminates
//! unused RSA, P-384, Ed25519, TLS 1.2, and client-verification tables.
//!
//! Uses an explicit PEM cert/key (ECDSA P-256) when configured, otherwise loads or
//! generates a per-device self-signed ECDSA P-256 certificate. Generated certs are
//! persisted once only when `UI_DATA_DIR` already exists and is writable.

use crate::config::Config;
use p256::ecdh::EphemeralSecret as P256EphemeralSecret;
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use p256::{EncodedPoint, PublicKey as P256PublicKey, SecretKey};
use pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rand_core::{OsRng, RngCore};
use rcgen::{
    CertificateParams, DistinguishedName, DnType, KeyPair, RemoteKeyPair, SanType, SerialNumber,
    SignatureAlgorithm as RcgenSigAlg,
};
use rustls::crypto::{
    ActiveKeyExchange, CryptoProvider, KeyProvider, SharedSecret, SupportedKxGroup,
    WebPkiSupportedAlgorithms,
};
use rustls::server::ServerSessionMemoryCache;
use rustls::sign::{Signer, SigningKey as RustlsSigningKey};
use rustls::{
    Error as TlsError, NamedGroup, PeerMisbehaved, ServerConfig, SignatureAlgorithm,
    SignatureScheme,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use std::fs::{self, File};
use std::io::BufReader;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;
use time::{Duration, OffsetDateTime};
use x25519_dalek::{EphemeralSecret as X25519EphemeralSecret, PublicKey as X25519PublicKey};

const TLS_SESSION_CACHE_CAPACITY: usize = 16;

#[derive(Debug)]
struct X25519Kx;

impl SupportedKxGroup for X25519Kx {
    fn name(&self) -> NamedGroup {
        NamedGroup::X25519
    }

    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, TlsError> {
        let secret = X25519EphemeralSecret::random_from_rng(OsRng);
        let public = X25519PublicKey::from(&secret);
        Ok(Box::new(X25519ActiveKx { secret, public }))
    }
}

struct X25519ActiveKx {
    secret: X25519EphemeralSecret,
    public: X25519PublicKey,
}

impl ActiveKeyExchange for X25519ActiveKx {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, TlsError> {
        let peer_bytes: [u8; 32] = peer_pub_key
            .try_into()
            .map_err(|_| TlsError::from(PeerMisbehaved::InvalidKeyShare))?;
        let shared = self
            .secret
            .diffie_hellman(&X25519PublicKey::from(peer_bytes));
        Ok(SharedSecret::from(shared.as_bytes().as_slice()))
    }

    fn pub_key(&self) -> &[u8] {
        self.public.as_bytes()
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

#[derive(Debug)]
struct Secp256r1Kx;

impl SupportedKxGroup for Secp256r1Kx {
    fn name(&self) -> NamedGroup {
        NamedGroup::secp256r1
    }

    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, TlsError> {
        let secret = P256EphemeralSecret::random(&mut OsRng);
        let public = EncodedPoint::from(secret.public_key());
        Ok(Box::new(Secp256r1ActiveKx { secret, public }))
    }
}

struct Secp256r1ActiveKx {
    secret: P256EphemeralSecret,
    public: EncodedPoint,
}

impl ActiveKeyExchange for Secp256r1ActiveKx {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, TlsError> {
        let peer = P256PublicKey::from_sec1_bytes(peer_pub_key)
            .map_err(|_| TlsError::from(PeerMisbehaved::InvalidKeyShare))?;
        let shared = self.secret.diffie_hellman(&peer);
        Ok(SharedSecret::from(shared.raw_secret_bytes().as_slice()))
    }

    fn pub_key(&self) -> &[u8] {
        self.public.as_bytes()
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::secp256r1
    }
}

#[derive(Debug)]
struct P256KeyProvider;

impl KeyProvider for P256KeyProvider {
    fn load_private_key(
        &self,
        key_der: PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn RustlsSigningKey>, TlsError> {
        let key = match key_der {
            PrivateKeyDer::Pkcs8(der) => SigningKey::from_pkcs8_der(der.secret_pkcs8_der())
                .map_err(|_| TlsError::General("invalid PKCS#8 ECDSA P-256 private key".into()))?,
            PrivateKeyDer::Sec1(der) => SecretKey::from_sec1_der(der.secret_sec1_der())
                .map(SigningKey::from)
                .map_err(|_| TlsError::General("invalid SEC1 ECDSA P-256 private key".into()))?,
            _ => {
                return Err(TlsError::General(
                    "only ECDSA P-256 private keys are supported".into(),
                ));
            }
        };
        Ok(Arc::new(P256SigningKey(Arc::new(key))))
    }
}

#[derive(Debug)]
struct P256SigningKey(Arc<SigningKey>);

impl RustlsSigningKey for P256SigningKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        if offered.contains(&SignatureScheme::ECDSA_NISTP256_SHA256) {
            Some(Box::new(P256Signer(Arc::clone(&self.0))))
        } else {
            None
        }
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ECDSA
    }
}

#[derive(Debug)]
struct P256Signer(Arc<SigningKey>);

impl Signer for P256Signer {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, TlsError> {
        let sig: Signature = self.0.sign(message);
        Ok(sig.to_der().as_bytes().to_vec())
    }

    fn scheme(&self) -> SignatureScheme {
        SignatureScheme::ECDSA_NISTP256_SHA256
    }
}

/// Returns a minimal pure-Rust TLS 1.3 `CryptoProvider` for server use.
pub fn crypto_provider() -> CryptoProvider {
    CryptoProvider {
        cipher_suites: vec![
            rustls_rustcrypto::TLS13_CHACHA20_POLY1305_SHA256,
            rustls_rustcrypto::TLS13_AES_128_GCM_SHA256,
        ],
        kx_groups: vec![&X25519Kx, &Secp256r1Kx],
        signature_verification_algorithms: WebPkiSupportedAlgorithms {
            all: &[],
            mapping: &[],
        },
        secure_random: &rustls_rustcrypto::Provider,
        key_provider: &P256KeyProvider,
    }
}

struct P256RemoteKey {
    signing_key: SigningKey,
    public_key_sec1: Vec<u8>,
}

impl RemoteKeyPair for P256RemoteKey {
    fn algorithm(&self) -> &'static RcgenSigAlg {
        &rcgen::PKCS_ECDSA_P256_SHA256
    }

    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        let sig: Signature = self.signing_key.sign(msg);
        Ok(sig.to_der().as_bytes().to_vec())
    }

    fn public_key(&self) -> &[u8] {
        &self.public_key_sec1
    }
}

fn generate_self_signed(extra_sans: &[String]) -> Result<(String, String), String> {
    let signing_key = SigningKey::random(&mut OsRng);
    let public_key_sec1 = signing_key
        .verifying_key()
        .to_encoded_point(false)
        .as_bytes()
        .to_vec();
    let key_pem = signing_key
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|e| format!("encode EC key: {e}"))?
        .to_string();

    let key_pair = KeyPair::from_remote(Box::new(P256RemoteKey {
        signing_key,
        public_key_sec1,
    }))
    .map_err(|e| format!("wrap EC key for rcgen: {e}"))?;

    let mut params = CertificateParams::default();
    let mut serial = [0u8; 16];
    OsRng.fill_bytes(&mut serial);
    serial[0] &= 0x7f;
    params.serial_number = Some(SerialNumber::from_slice(&serial));
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "dot1os-ui");
    params.distinguished_name = dn;
    let now = OffsetDateTime::now_utc();
    // Allow small clock skew on routers before NTP completes.
    params.not_before = now - Duration::days(30);
    params.not_after = now + Duration::days(3650);

    let mut sans = vec![
        SanType::DnsName("localhost".try_into().map_err(|e| format!("SAN: {e}"))?),
        SanType::DnsName("gateway.lan".try_into().map_err(|e| format!("SAN: {e}"))?),
        SanType::IpAddress(IpAddr::from([127, 0, 0, 1])),
        SanType::IpAddress(IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1])),
    ];
    for entry in extra_sans {
        if let Ok(ip) = entry.parse::<IpAddr>() {
            sans.push(SanType::IpAddress(ip));
        } else if let Ok(dns) = entry.clone().try_into() {
            sans.push(SanType::DnsName(dns));
        }
    }
    params.subject_alt_names = sans;

    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("generate self-signed certificate: {e}"))?;
    Ok((cert.pem(), key_pem))
}

fn load_pem_pair(
    cert_path: &Path,
    key_path: &Path,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    let cert_file =
        File::open(cert_path).map_err(|e| format!("open cert {}: {e}", cert_path.display()))?;
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut BufReader::new(cert_file))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("parse cert {}: {e}", cert_path.display()))?;
    if certs.is_empty() {
        return Err(format!("no certificates found in {}", cert_path.display()));
    }

    let key_file =
        File::open(key_path).map_err(|e| format!("open key {}: {e}", key_path.display()))?;
    let key = rustls_pemfile::private_key(&mut BufReader::new(key_file))
        .map_err(|e| format!("parse key {}: {e}", key_path.display()))?
        .ok_or_else(|| format!("no private key found in {}", key_path.display()))?;

    Ok((certs, key))
}

fn parse_pem_bytes(
    cert_pem: &str,
    key_pem: &str,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>), String> {
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("parse generated cert: {e}"))?;
    let key = rustls_pemfile::private_key(&mut key_pem.as_bytes())
        .map_err(|e| format!("parse generated key: {e}"))?
        .ok_or_else(|| "no private key in generated PEM".to_string())?;
    Ok((certs, key))
}

pub fn build_server_config(cfg: &Config) -> Result<Arc<ServerConfig>, String> {
    let (certs, key) = if let (Some(cert_p), Some(key_p)) = (&cfg.tls_cert, &cfg.tls_key) {
        load_pem_pair(cert_p, key_p)?
    } else {
        let saved_cert = cfg.data_dir.join("tls-cert.pem");
        let saved_key = cfg.data_dir.join("tls-key.pem");
        if saved_cert.exists() && saved_key.exists() {
            load_pem_pair(&saved_cert, &saved_key)?
        } else {
            let (cert_pem, key_pem) = generate_self_signed(&cfg.tls_san_ips)?;
            // Persist only when an ApplicationData directory is already mounted and writable.
            if cfg.data_dir.is_dir() {
                let _ = fs::write(&saved_cert, &cert_pem);
                let _ = fs::write(&saved_key, &key_pem);
            }
            parse_pem_bytes(&cert_pem, &key_pem)?
        }
    };

    let mut server_cfg = ServerConfig::builder_with_provider(Arc::new(crypto_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("TLS protocol versions: {e}"))?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("TLS server config: {e}"))?;
    server_cfg.session_storage = ServerSessionMemoryCache::new(TLS_SESSION_CACHE_CAPACITY);
    server_cfg.max_early_data_size = 0;
    Ok(Arc::new(server_cfg))
}
