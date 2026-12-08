use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ail_proto::{cert_from_pem, fingerprint, key_from_pem, server_config};
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose,
    IsCa, Issuer, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, PublicKeyData,
    SignatureAlgorithm,
};
use rustls::ServerConfig;
use rustls::pki_types::CertificateDer;

use crate::error::DeskError;

const TLS_DIR: &str = "tls";
const CA_CERT: &str = "ca.pem";
const CA_KEY: &str = "ca.key";
const SERVER_CERT: &str = "server.pem";
const SERVER_KEY: &str = "server.key";
const CA_NAME: &str = "ail desk CA";
const P256_POINT_BYTES: usize = 65;

pub(crate) struct DeskTls {
    ca_pem: String,
    fingerprint: String,
    issuer: Issuer<'static, KeyPair>,
    server: Arc<ServerConfig>,
}

fn ca_params() -> Result<CertificateParams, DeskError> {
    let mut params = CertificateParams::new(Vec::<String>::new())
        .map_err(|e| DeskError::io("describe the desk CA", e))?;
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, CA_NAME);
    params.distinguished_name = name;
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    Ok(params)
}

struct RawP256(Vec<u8>);

impl PublicKeyData for RawP256 {
    fn der_bytes(&self) -> &[u8] {
        &self.0
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &PKCS_ECDSA_P256_SHA256
    }
}

fn write_secret(path: &Path, text: &str) -> Result<(), DeskError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| DeskError::io(format!("create {}", path.display()), e))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| DeskError::io(format!("write {}", path.display()), e))
}

fn read(path: &Path) -> Result<String, DeskError> {
    fs::read_to_string(path).map_err(|e| DeskError::io(format!("read {}", path.display()), e))
}

impl DeskTls {
    pub(crate) fn load_or_create(data_dir: &Path, instance: &str) -> Result<DeskTls, DeskError> {
        let dir = data_dir.join(TLS_DIR);
        let files: Vec<PathBuf> = [CA_CERT, CA_KEY, SERVER_CERT, SERVER_KEY]
            .iter()
            .map(|name| dir.join(name))
            .collect();
        let present: Vec<&PathBuf> = files.iter().filter(|path| path.exists()).collect();
        if present.is_empty() {
            create(&dir, instance)?;
        } else if present.len() != files.len() {
            return Err(DeskError::TlsStateCorrupt {
                dir,
                present: present.iter().map(|p| p.display().to_string()).collect(),
            });
        }
        let ca_pem = read(&files[0])?;
        let ca_key = KeyPair::from_pem(&read(&files[1])?)
            .map_err(|e| DeskError::io(format!("parse {}", files[1].display()), e))?;
        let server_pem = read(&files[2])?;
        let server_key = key_from_pem(&read(&files[3])?).map_err(|e| DeskError::Tls(e.to_string()))?;
        let ca_der = cert_from_pem(&ca_pem).map_err(|e| DeskError::Tls(e.to_string()))?;
        let server_der = cert_from_pem(&server_pem).map_err(|e| DeskError::Tls(e.to_string()))?;
        let server = server_config(&ca_der, vec![server_der, ca_der.clone()], server_key)
            .map_err(|e| DeskError::Tls(e.to_string()))?;
        Ok(DeskTls {
            fingerprint: fingerprint(&ca_der),
            ca_pem,
            issuer: Issuer::new(ca_params()?, ca_key),
            server,
        })
    }

    pub(crate) fn ca_pem(&self) -> &str {
        &self.ca_pem
    }

    pub(crate) fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub(crate) fn server(&self) -> Arc<ServerConfig> {
        self.server.clone()
    }

    pub(crate) fn sign_client(
        &self,
        name: &str,
        public_key: Vec<u8>,
    ) -> Result<(String, String), String> {
        if public_key.len() != P256_POINT_BYTES || public_key[0] != 0x04 {
            return Err(format!(
                "public_key must be an uncompressed P-256 point of {P256_POINT_BYTES} bytes"
            ));
        }
        let mut params = CertificateParams::new(Vec::<String>::new())
            .map_err(|e| format!("describe the client certificate: {e}"))?;
        let mut subject = DistinguishedName::new();
        subject.push(DnType::CommonName, name);
        params.distinguished_name = subject;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let cert = params
            .signed_by(&RawP256(public_key), &self.issuer)
            .map_err(|e| format!("sign the client certificate: {e}"))?;
        let der: &CertificateDer<'static> = cert.der();
        Ok((cert.pem(), fingerprint(der)))
    }
}

fn create(dir: &Path, instance: &str) -> Result<(), DeskError> {
    fs::create_dir_all(dir).map_err(|e| DeskError::io(format!("create {}", dir.display()), e))?;
    let ca_key = KeyPair::generate().map_err(|e| DeskError::io("generate the CA key", e))?;
    let ca_cert = ca_params()?
        .self_signed(&ca_key)
        .map_err(|e| DeskError::io("self-sign the desk CA", e))?;
    let server_key = KeyPair::generate().map_err(|e| DeskError::io("generate the server key", e))?;
    let mut server_params = CertificateParams::new(vec![ail_proto::DESK_SERVER_NAME.to_string()])
        .map_err(|e| DeskError::io("describe the server certificate", e))?;
    let mut subject = DistinguishedName::new();
    subject.push(DnType::CommonName, ail_proto::DESK_SERVER_NAME);
    server_params.distinguished_name = subject;
    server_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let issuer = Issuer::new(ca_params()?, ca_key);
    let server_cert = server_params
        .signed_by(&server_key, &issuer)
        .map_err(|e| DeskError::io("sign the server certificate", e))?;
    write_secret(&dir.join(CA_KEY), &issuer.key().serialize_pem())?;
    write_secret(&dir.join(SERVER_KEY), &server_key.serialize_pem())?;
    write_secret(&dir.join(SERVER_CERT), &server_cert.pem())?;
    write_secret(&dir.join(CA_CERT), &ca_cert.pem())?;
    tracing::info!(
        event = "desk.tls_created",
        instance,
        dir = %dir.display(),
        ca_fingerprint = %fingerprint(ca_cert.der()),
    );
    Ok(())
}
