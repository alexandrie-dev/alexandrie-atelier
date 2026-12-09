use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SerialNumber,
};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    client::Resumption,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime},
    server::{NoServerSessionStorage, WebPkiClientVerifier},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{net::Ipv4Addr, sync::Arc};
use time::{Duration, OffsetDateTime};
use zeroize::Zeroize;

use super::{Result, random};

const HOST_CA: &str = "Atelier LAN host";
const DEVICE_CA: &str = "Atelier LAN device";
pub const DEVICE_DAYS: i64 = 90;
pub const MAX_CERT_BYTES: usize = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub cert: Vec<u8>,
    key: Vec<u8>,
}

impl Drop for Identity {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl Identity {
    fn private_key(&self) -> PrivateKeyDer<'static> {
        PrivatePkcs8KeyDer::from(self.key.clone()).into()
    }
}

fn parameters(common_name: &str, days: i64) -> Result<CertificateParams> {
    let now = OffsetDateTime::now_utc();
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, common_name);
    let mut serial = random::<16>()?;
    // Keep the serial positive and nonzero.
    serial[0] = (serial[0] & 0x7f) | 1;
    let mut params = CertificateParams::default();
    params.distinguished_name = name;
    params.serial_number = Some(SerialNumber::from_slice(&serial));
    params.not_before = now - Duration::minutes(10);
    params.not_after = now + Duration::days(days);
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    Ok(params)
}

fn authority_params(name: &str) -> Result<CertificateParams> {
    let mut params = parameters(name, 3650)?;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    Ok(params)
}

fn authority(name: &str) -> Result<Identity> {
    let params = authority_params(name)?;
    let key = KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    Ok(Identity {
        cert: cert.der().to_vec(),
        key: key.serialize_der(),
    })
}

pub fn host_authority() -> Result<Identity> {
    authority(HOST_CA)
}

fn leaf(ca: &Identity, issuer_name: &str, ip: Option<Ipv4Addr>) -> Result<Identity> {
    let mut params = parameters(
        if ip.is_some() {
            "Atelier LAN server"
        } else {
            "Atelier LAN client"
        },
        DEVICE_DAYS,
    )?;
    let purpose = if let Some(ip) = ip {
        params.subject_alt_names = vec![rcgen::SanType::IpAddress(ip.into())];
        ExtendedKeyUsagePurpose::ServerAuth
    } else {
        ExtendedKeyUsagePurpose::ClientAuth
    };
    params.extended_key_usages = vec![purpose];
    let issuer_key = KeyPair::try_from(&ca.private_key())?;
    let issuer = Issuer::new(authority_params(issuer_name)?, issuer_key);
    let key = KeyPair::generate()?;
    let cert = params.signed_by(&key, &issuer)?;
    Ok(Identity {
        cert: cert.der().to_vec(),
        key: key.serialize_der(),
    })
}

pub fn server_identity(ca: &Identity, ip: Ipv4Addr) -> Result<Identity> {
    leaf(ca, HOST_CA, Some(ip))
}

/// Issue on the connecting device. Only these two public certificates are sent to the host.
pub fn device_identity() -> Result<(Vec<u8>, Identity)> {
    let ca = authority(DEVICE_CA)?;
    let leaf = leaf(&ca, DEVICE_CA, None)?;
    Ok((ca.cert.clone(), leaf))
}

pub fn fingerprint(cert: &[u8]) -> String {
    hoh_protocol::approval::hex(&Sha256::digest(cert))
}

fn trust_roots(certs: impl IntoIterator<Item = impl AsRef<[u8]>>) -> Result<RootCertStore> {
    let mut roots = RootCertStore::empty();
    for cert in certs {
        let cert = cert.as_ref();
        if cert.len() > MAX_CERT_BYTES {
            return Err("Certificate exceeds the size limit.".into());
        }
        roots.add(CertificateDer::from(cert))?;
    }
    Ok(roots)
}

pub fn verify_device(ca: &[u8], leaf: &[u8]) -> Result<()> {
    if leaf.len() > MAX_CERT_BYTES {
        return Err("Certificate exceeds the size limit.".into());
    }
    let verifier = WebPkiClientVerifier::builder_with_provider(
        Arc::new(trust_roots([ca])?),
        Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
    )
    .build()?;
    verifier.verify_client_cert(&CertificateDer::from(leaf), &[], UnixTime::now())?;
    Ok(())
}

pub fn server_config(
    identity: &Identity,
    client_roots: Option<RootCertStore>,
) -> Result<Arc<ServerConfig>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?;
    let builder = match client_roots {
        Some(roots) => builder.with_client_cert_verifier(
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider).build()?,
        ),
        None => builder.with_no_client_auth(),
    };
    let mut config = builder.with_single_cert(
        vec![CertificateDer::from(identity.cert.clone())],
        identity.private_key(),
    )?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config.send_tls13_tickets = 0;
    config.max_tls13_tickets = 0;
    config.max_early_data_size = 0;
    config.session_storage = Arc::new(NoServerSessionStorage {});
    Ok(Arc::new(config))
}

/// No control connections can be accepted until at least one device has been enrolled.
pub fn control_config(
    identity: &Identity,
    client_cas: impl IntoIterator<Item = impl AsRef<[u8]>>,
) -> Result<Option<Arc<ServerConfig>>> {
    let roots = trust_roots(client_cas)?;
    if roots.is_empty() {
        return Ok(None);
    }
    server_config(identity, Some(roots)).map(Some)
}

pub fn client_config(host_ca: &[u8], identity: Option<&Identity>) -> Result<Arc<ClientConfig>> {
    let builder = ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])?
    .with_root_certificates(trust_roots([host_ca])?);
    let mut config = match identity {
        Some(identity) => builder.with_client_auth_cert(
            vec![CertificateDer::from(identity.cert.clone())],
            identity.private_key(),
        )?,
        None => builder.with_no_client_auth(),
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config.resumption = Resumption::disabled();
    Ok(Arc::new(config))
}
