//! Secure connections, and whom to trust.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use cns_vm::Address;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{CertificateError, ClientConfig, ClientConnection, Error, RootCertStore};
use rustls_native_certs::{CertificateResult, ErrorKind};

use crate::network::{has_room, is_no_room, note_shortage, plain_host};

/// Whom the system trusts, and all else that connections need. This takes a while, so it
/// happens only until it has worked.
pub fn config() -> Result<Arc<ClientConfig>, String> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(config) = CONFIG.get() {
        return Ok(config.clone());
    }
    // Otherwise some servers would start with HTTP/2.
    let config = config_with(system_roots()?, Some(b"http/1.1"));
    Ok(CONFIG.get_or_init(|| config).clone())
}

/// Where Android has the certificates that it trusts. Since version 14, they are in the first folder, which gets new ones without a new
/// version of the system.
#[cfg(target_os = "android")]
const TRUSTED: [&str; 2] = [
    "/apex/com.android.conscrypt/cacerts",
    "/system/etc/security/cacerts",
];

#[cfg(target_os = "android")]
fn find_certificates() -> CertificateResult {
    // As everywhere, somebody can name others.
    let named = ["SSL_CERT_FILE", "SSL_CERT_DIR"].map(std::env::var_os);
    let folder = TRUSTED.iter().map(Path::new).find(|path| path.is_dir());
    match (named, folder) {
        ([None, None], Some(folder)) => {
            rustls_native_certs::load_certs_from_paths(None, Some(folder))
        }
        _ => rustls_native_certs::load_native_certs(),
    }
}

#[cfg(not(target_os = "android"))]
fn find_certificates() -> CertificateResult {
    rustls_native_certs::load_native_certs()
}

fn system_roots() -> Result<RootCertStore, String> {
    let found = find_certificates();
    let mut roots = RootCertStore::empty();
    // Systems have some that nobody can read. The others are still good, unless this
    // was only because of too many open files.
    let was_no_room = |error: &rustls_native_certs::Error| match &error.kind {
        ErrorKind::Io { inner, .. } => {
            note_shortage(inner);
            is_no_room(inner)
        }
        _ => !has_room(),
    };
    let is_complete = !found.errors.iter().any(was_no_room);
    roots.add_parsable_certificates(found.certs);
    if roots.is_empty() || !is_complete {
        let why = found.errors.first().map(|error| format!(": {error}"));
        let why = why.unwrap_or_default();
        return Err(format!(
            "this system has no certificates that say whom to trust{why}"
        ));
    }
    Ok(roots)
}

/// `language` is what both sides speak when the connection is there, if there is a name for it.
fn config_with(roots: RootCertStore, language: Option<&[u8]>) -> Arc<ClientConfig> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    // The first random number takes up to a third of a second. The first connection would
    // need one, and all others would have to wait for that. If there is none, the
    // connection will say so.
    let _ = provider.secure_random.fill(&mut [0]);
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the provider has what these versions need");
    let mut config = builder.with_root_certificates(roots).with_no_client_auth();
    config.alpn_protocols = language.map(<[u8]>::to_vec).into_iter().collect();
    Arc::new(config)
}

/// The start of a connection to this place. Whoever answers has to have a certificate for
/// its name.
pub fn connect(to: &Address) -> Result<ClientConnection, String> {
    connect_with(config()?, &to.host)
}

fn connect_with(config: Arc<ClientConfig>, host: &str) -> Result<ClientConnection, String> {
    let name = ServerName::try_from(plain_host(host).to_string());
    let name = name.map_err(|_| format!("`{host}` cannot have a certificate"))?;
    ClientConnection::new(config, name).map_err(|error| why(&error))
}

/// What PostgreSQL calls its language. There is no name for that of MySQL.
pub const POSTGRES: &[u8] = b"postgresql";

/// The same for a database. If there is a file with certificates, only those count, and nobody
/// else whom the system trusts.
pub fn connect_database(
    host: &str,
    trusted: Option<&Path>,
    language: Option<&[u8]>,
) -> Result<ClientConnection, String> {
    static WITH_LANGUAGE: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    static WITHOUT: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    let known = if language.is_some() {
        &WITH_LANGUAGE
    } else {
        &WITHOUT
    };
    let config = match (trusted, known.get()) {
        (Some(path), _) => config_with(roots_in(path)?, language),
        (None, Some(config)) => config.clone(),
        (None, None) => {
            let config = config_with(system_roots()?, language);
            known.get_or_init(|| config).clone()
        }
    };
    connect_with(config, host)
}

fn roots_in(path: &Path) -> Result<RootCertStore, String> {
    let wrong = |why: &dyn std::fmt::Display| {
        let path = path.display();
        format!("cannot read certificates from `{path}`: {why}")
    };
    let mut roots = RootCertStore::empty();
    let all = CertificateDer::pem_file_iter(path).map_err(|error| wrong(&error))?;
    for certificate in all {
        let certificate = certificate.map_err(|error| wrong(&error))?;
        roots
            .add(certificate)
            .map_err(|error| wrong(&why(&error)))?;
    }
    match roots.is_empty() {
        true => Err(wrong(&"there are none")),
        false => Ok(roots),
    }
}

/// What is wrong with the other side.
pub fn why(error: &Error) -> String {
    use CertificateError as Wrong;
    let text = match error {
        Error::InvalidCertificate(wrong) => match wrong {
            Wrong::Expired | Wrong::ExpiredContext { .. } => "its certificate has expired",
            Wrong::NotValidYet | Wrong::NotValidYetContext { .. } => {
                "its certificate is not valid yet"
            }
            Wrong::NotValidForName | Wrong::NotValidForNameContext { .. } => {
                "its certificate is for another name"
            }
            Wrong::UnknownIssuer => "its certificate comes from nobody whom this system trusts",
            Wrong::BadSignature => "its certificate has a false signature",
            _ => return format!("its certificate is not valid: {wrong}"),
        },
        Error::InvalidMessage(_) => "it does not speak TLS",
        _ => return error.to_string(),
    };
    text.to_string()
}
