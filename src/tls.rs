//! Pure-Rust TLS 1.3 configuration using `rustls` with a minimal post-quantum
//! hybrid `CryptoProvider` aligned with CNSA 2.0 / P-384 interim guidance.
//!
//! Key exchange (preference order):
//! 1. `X25519MLKEM768` (ML-KEM-768 || X25519 hybrid, default in modern browsers)
//! 2. `secp384r1MLKEM1024` (secp384r1 || ML-KEM-1024 hybrid)
//! 3. `secp384r1` (interim classical fallback)
//!
//! Standalone P-256 and standalone X25519 key exchange are intentionally excluded.
//! Cipher suites: `TLS_AES_256_GCM_SHA384` and `TLS_CHACHA20_POLY1305_SHA256`.
//! Certificates: ECDSA P-384 (SHA-384).
//!
//! Uses an explicit PEM cert/key (ECDSA P-384) when configured, otherwise loads or
//! generates a per-device self-signed ECDSA P-384 certificate. Generated certs are
//! persisted once only when `UI_DATA_DIR` already exists and is writable.

use crate::config::Config;
use ml_kem::kem::{Ciphertext, Decapsulate, Key, KeyExport};
use ml_kem::{
    B32, DecapsulationKey768, DecapsulationKey1024, EncapsulationKey768, EncapsulationKey1024,
    MlKem768, MlKem1024, Seed,
};
use p384::ecdh::EphemeralSecret as P384EphemeralSecret;
use p384::ecdsa::signature::Signer as _;
use p384::ecdsa::{Signature, SigningKey};
use p384::{EncodedPoint, PublicKey as P384PublicKey, SecretKey};
use pkcs8::{DecodePrivateKey, EncodePrivateKey, LineEnding};
use rand_core::{OsRng, RngCore};
use rcgen::{
    CertificateParams, DistinguishedName, DnType, KeyPair, RemoteKeyPair, SanType, SerialNumber,
    SignatureAlgorithm as RcgenSigAlg,
};
use rustls::crypto::{
    ActiveKeyExchange, CompletedKeyExchange, CryptoProvider, KeyProvider, SharedSecret,
    SupportedKxGroup, WebPkiSupportedAlgorithms,
};
use rustls::ffdhe_groups::FfdheGroup;
use rustls::server::ServerSessionMemoryCache;
use rustls::sign::{Signer, SigningKey as RustlsSigningKey};
use rustls::{
    Error as TlsError, NamedGroup, PeerMisbehaved, ProtocolVersion, ServerConfig,
    SignatureAlgorithm, SignatureScheme,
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

const X25519_LEN: usize = 32;
const SECP384R1_LEN: usize = 97;
const MLKEM768_EK_LEN: usize = 1184;
const MLKEM768_CT_LEN: usize = 1088;
const MLKEM1024_EK_LEN: usize = 1568;
const MLKEM1024_CT_LEN: usize = 1568;

fn invalid_key_share() -> TlsError {
    TlsError::from(PeerMisbehaved::InvalidKeyShare)
}

fn random_seed() -> Result<Seed, TlsError> {
    let mut seed = Seed::default();
    OsRng
        .try_fill_bytes(&mut seed)
        .map_err(|_| TlsError::General("RNG failure generating ML-KEM seed".into()))?;
    Ok(seed)
}

fn random_b32() -> Result<B32, TlsError> {
    let mut m = B32::default();
    OsRng
        .try_fill_bytes(&mut m)
        .map_err(|_| TlsError::General("RNG failure generating ML-KEM randomness".into()))?;
    Ok(m)
}

/// Hybrid `X25519MLKEM768` (`draft-ietf-tls-ecdhe-mlkem`):
/// client share = ML-KEM-768 ek (1184) || X25519 pub (32)
/// server share = ML-KEM-768 ct (1088) || X25519 pub (32)
/// shared secret = ML-KEM-768 ss (32) || X25519 ss (32)
#[derive(Debug)]
pub struct X25519MlKem768Kx;

impl SupportedKxGroup for X25519MlKem768Kx {
    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }

    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, TlsError> {
        let dk = Box::new(DecapsulationKey768::from_seed(random_seed()?));
        let x_secret = X25519EphemeralSecret::random_from_rng(OsRng);
        let x_pub = X25519PublicKey::from(&x_secret);
        let ek_bytes = dk.encapsulation_key().to_bytes();
        let mut combined = Vec::with_capacity(MLKEM768_EK_LEN + X25519_LEN);
        combined.extend_from_slice(&ek_bytes);
        combined.extend_from_slice(x_pub.as_bytes());
        Ok(Box::new(X25519MlKem768Active {
            dk,
            x_secret,
            combined_pub_key: combined,
        }))
    }

    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, TlsError> {
        if client_share.len() != MLKEM768_EK_LEN + X25519_LEN {
            return Err(invalid_key_share());
        }
        let (pq_share, cl_share) = client_share.split_at(MLKEM768_EK_LEN);
        let ek_arr =
            Key::<EncapsulationKey768>::try_from(pq_share).map_err(|_| invalid_key_share())?;
        let ek = Box::new(EncapsulationKey768::new(&ek_arr).map_err(|_| invalid_key_share())?);
        let (ct, pq_ss) = ek.encapsulate_deterministic(&random_b32()?);

        let peer_x: [u8; X25519_LEN] = cl_share.try_into().map_err(|_| invalid_key_share())?;
        let x_secret = X25519EphemeralSecret::random_from_rng(OsRng);
        let x_pub = X25519PublicKey::from(&x_secret);
        let x_ss = x_secret.diffie_hellman(&X25519PublicKey::from(peer_x));

        let mut pub_key = Vec::with_capacity(MLKEM768_CT_LEN + X25519_LEN);
        pub_key.extend_from_slice(&ct);
        pub_key.extend_from_slice(x_pub.as_bytes());

        let mut secret = Vec::with_capacity(64);
        secret.extend_from_slice(&pq_ss);
        secret.extend_from_slice(x_ss.as_bytes());

        Ok(CompletedKeyExchange {
            group: NamedGroup::X25519MLKEM768,
            pub_key,
            secret: SharedSecret::from(secret),
        })
    }
}

struct X25519MlKem768Active {
    dk: Box<DecapsulationKey768>,
    x_secret: X25519EphemeralSecret,
    combined_pub_key: Vec<u8>,
}

impl ActiveKeyExchange for X25519MlKem768Active {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, TlsError> {
        if peer_pub_key.len() != MLKEM768_CT_LEN + X25519_LEN {
            return Err(invalid_key_share());
        }
        let (pq_ct, cl_share) = peer_pub_key.split_at(MLKEM768_CT_LEN);
        let ct = Ciphertext::<MlKem768>::try_from(pq_ct).map_err(|_| invalid_key_share())?;
        let pq_ss = self.dk.decapsulate(&ct);

        let peer_x: [u8; X25519_LEN] = cl_share.try_into().map_err(|_| invalid_key_share())?;
        let x_ss = self.x_secret.diffie_hellman(&X25519PublicKey::from(peer_x));

        let mut secret = Vec::with_capacity(64);
        secret.extend_from_slice(&pq_ss);
        secret.extend_from_slice(x_ss.as_bytes());
        Ok(SharedSecret::from(secret))
    }

    fn pub_key(&self) -> &[u8] {
        &self.combined_pub_key
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

/// Hybrid `secp384r1MLKEM1024` (`draft-ietf-tls-ecdhe-mlkem`):
/// client share = secp384r1 pub (97) || ML-KEM-1024 ek (1568)
/// server share = secp384r1 pub (97) || ML-KEM-1024 ct (1568)
/// shared secret = secp384r1 ss (48) || ML-KEM-1024 ss (32)
#[derive(Debug)]
pub struct Secp384r1MlKem1024Kx;

impl SupportedKxGroup for Secp384r1MlKem1024Kx {
    fn name(&self) -> NamedGroup {
        NamedGroup::secp384r1MLKEM1024
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }

    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, TlsError> {
        let p_secret = P384EphemeralSecret::random(&mut OsRng);
        let p_pub = EncodedPoint::from(p_secret.public_key());
        let dk = Box::new(DecapsulationKey1024::from_seed(random_seed()?));
        let ek_bytes = dk.encapsulation_key().to_bytes();
        let mut combined = Vec::with_capacity(SECP384R1_LEN + MLKEM1024_EK_LEN);
        combined.extend_from_slice(p_pub.as_bytes());
        combined.extend_from_slice(&ek_bytes);
        Ok(Box::new(Secp384r1MlKem1024Active {
            p_secret,
            dk,
            combined_pub_key: combined,
        }))
    }

    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, TlsError> {
        if client_share.len() != SECP384R1_LEN + MLKEM1024_EK_LEN {
            return Err(invalid_key_share());
        }
        let (cl_share, pq_share) = client_share.split_at(SECP384R1_LEN);
        let peer_p = P384PublicKey::from_sec1_bytes(cl_share).map_err(|_| invalid_key_share())?;
        let p_secret = P384EphemeralSecret::random(&mut OsRng);
        let p_pub = EncodedPoint::from(p_secret.public_key());
        let p_ss = p_secret.diffie_hellman(&peer_p);

        let ek_arr =
            Key::<EncapsulationKey1024>::try_from(pq_share).map_err(|_| invalid_key_share())?;
        let ek = Box::new(EncapsulationKey1024::new(&ek_arr).map_err(|_| invalid_key_share())?);
        let (ct, pq_ss) = ek.encapsulate_deterministic(&random_b32()?);

        let mut pub_key = Vec::with_capacity(SECP384R1_LEN + MLKEM1024_CT_LEN);
        pub_key.extend_from_slice(p_pub.as_bytes());
        pub_key.extend_from_slice(&ct);

        let mut secret = Vec::with_capacity(80);
        secret.extend_from_slice(p_ss.raw_secret_bytes().as_slice());
        secret.extend_from_slice(&pq_ss);

        Ok(CompletedKeyExchange {
            group: NamedGroup::secp384r1MLKEM1024,
            pub_key,
            secret: SharedSecret::from(secret),
        })
    }
}

struct Secp384r1MlKem1024Active {
    p_secret: P384EphemeralSecret,
    dk: Box<DecapsulationKey1024>,
    combined_pub_key: Vec<u8>,
}

impl ActiveKeyExchange for Secp384r1MlKem1024Active {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, TlsError> {
        if peer_pub_key.len() != SECP384R1_LEN + MLKEM1024_CT_LEN {
            return Err(invalid_key_share());
        }
        let (cl_share, pq_ct) = peer_pub_key.split_at(SECP384R1_LEN);
        let peer_p = P384PublicKey::from_sec1_bytes(cl_share).map_err(|_| invalid_key_share())?;
        let p_ss = self.p_secret.diffie_hellman(&peer_p);

        let ct = Ciphertext::<MlKem1024>::try_from(pq_ct).map_err(|_| invalid_key_share())?;
        let pq_ss = self.dk.decapsulate(&ct);

        let mut secret = Vec::with_capacity(80);
        secret.extend_from_slice(p_ss.raw_secret_bytes().as_slice());
        secret.extend_from_slice(&pq_ss);
        Ok(SharedSecret::from(secret))
    }

    fn pub_key(&self) -> &[u8] {
        &self.combined_pub_key
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::secp384r1MLKEM1024
    }
}

/// Interim classical `secp384r1` key exchange fallback (CNSA 1.0).
#[derive(Debug)]
pub struct Secp384r1Kx;

impl SupportedKxGroup for Secp384r1Kx {
    fn name(&self) -> NamedGroup {
        NamedGroup::secp384r1
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }

    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, TlsError> {
        let secret = P384EphemeralSecret::random(&mut OsRng);
        let public = EncodedPoint::from(secret.public_key());
        Ok(Box::new(Secp384r1ActiveKx { secret, public }))
    }
}

struct Secp384r1ActiveKx {
    secret: P384EphemeralSecret,
    public: EncodedPoint,
}

impl ActiveKeyExchange for Secp384r1ActiveKx {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, TlsError> {
        let peer = P384PublicKey::from_sec1_bytes(peer_pub_key).map_err(|_| invalid_key_share())?;
        let shared = self.secret.diffie_hellman(&peer);
        Ok(SharedSecret::from(shared.raw_secret_bytes().as_slice()))
    }

    fn pub_key(&self) -> &[u8] {
        self.public.as_bytes()
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::secp384r1
    }
}

#[derive(Debug)]
struct P384KeyProvider;

impl KeyProvider for P384KeyProvider {
    fn load_private_key(
        &self,
        key_der: PrivateKeyDer<'static>,
    ) -> Result<Arc<dyn RustlsSigningKey>, TlsError> {
        let key = match key_der {
            PrivateKeyDer::Pkcs8(der) => SigningKey::from_pkcs8_der(der.secret_pkcs8_der())
                .map_err(|_| TlsError::General("invalid PKCS#8 ECDSA P-384 private key".into()))?,
            PrivateKeyDer::Sec1(der) => SecretKey::from_sec1_der(der.secret_sec1_der())
                .map(SigningKey::from)
                .map_err(|_| TlsError::General("invalid SEC1 ECDSA P-384 private key".into()))?,
            _ => {
                return Err(TlsError::General(
                    "only ECDSA P-384 private keys are supported".into(),
                ));
            }
        };
        Ok(Arc::new(P384SigningKey(Arc::new(key))))
    }
}

#[derive(Debug)]
struct P384SigningKey(Arc<SigningKey>);

impl RustlsSigningKey for P384SigningKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        if offered.contains(&SignatureScheme::ECDSA_NISTP384_SHA384) {
            Some(Box::new(P384Signer(Arc::clone(&self.0))))
        } else {
            None
        }
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ECDSA
    }
}

#[derive(Debug)]
struct P384Signer(Arc<SigningKey>);

impl Signer for P384Signer {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, TlsError> {
        let sig: Signature = self.0.sign(message);
        Ok(sig.to_der().as_bytes().to_vec())
    }

    fn scheme(&self) -> SignatureScheme {
        SignatureScheme::ECDSA_NISTP384_SHA384
    }
}

/// Returns a minimal pure-Rust TLS 1.3 `CryptoProvider` with hybrid ML-KEM
/// key exchange, `secp384r1` fallback, CNSA 2.0 `TLS_AES_256_GCM_SHA384`, and
/// ECDSA P-384 signing keys.
pub fn crypto_provider() -> CryptoProvider {
    CryptoProvider {
        cipher_suites: vec![
            rustls_rustcrypto::TLS13_AES_256_GCM_SHA384,
            rustls_rustcrypto::TLS13_CHACHA20_POLY1305_SHA256,
        ],
        kx_groups: vec![&X25519MlKem768Kx, &Secp384r1MlKem1024Kx, &Secp384r1Kx],
        signature_verification_algorithms: WebPkiSupportedAlgorithms {
            all: &[],
            mapping: &[],
        },
        secure_random: &rustls_rustcrypto::Provider,
        key_provider: &P384KeyProvider,
    }
}

struct P384RemoteKey {
    signing_key: SigningKey,
    public_key_sec1: Vec<u8>,
}

impl RemoteKeyPair for P384RemoteKey {
    fn algorithm(&self) -> &'static RcgenSigAlg {
        &rcgen::PKCS_ECDSA_P384_SHA384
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

    let key_pair = KeyPair::from_remote(Box::new(P384RemoteKey {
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
