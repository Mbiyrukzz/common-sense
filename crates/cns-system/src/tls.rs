//! Secure connections, and whom to trust.

use std::sync::{Arc, OnceLock};

use cns_vm::Address;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::ServerName;
use rustls::{CertificateError, ClientConfig, ClientConnection, Error, RootCertStore};

use crate::network::{has_room, plain_host};

/// Whom the system trusts, and all else that connections need. This takes a while, so it
/// happens only until it has worked.
pub fn config() -> Result<Arc<ClientConfig>, String> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(config) = CONFIG.get() {
        return Ok(config.clone());
    }
    let config = load()?;
    Ok(CONFIG.get_or_init(|| config).clone())
}

fn load() -> Result<Arc<ClientConfig>, String> {
    let found = rustls_native_certs::load_native_certs();
    let mut roots = RootCertStore::empty();
    // Systems have some that nobody can read. The others are still good, unless this
    // was only because of too many open files.
    let is_complete = found.errors.is_empty() || has_room();
    roots.add_parsable_certificates(found.certs);
    if roots.is_empty() || !is_complete {
        let why = found.errors.first().map(|error| format!(": {error}"));
        let why = why.unwrap_or_default();
        return Err(format!(
            "this system has no certificates that say whom to trust{why}"
        ));
    }
    let provider = Arc::new(aws_lc_rs::default_provider());
    // The first random number takes up to a third of a second. The first connection would
    // need one, and all others would have to wait for that. If there is none, the
    // connection will say so.
    let _ = provider.secure_random.fill(&mut [0]);
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the provider has what these versions need");
    let mut config = builder.with_root_certificates(roots).with_no_client_auth();
    // Otherwise some servers would start with HTTP/2.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// The start of a connection to this place. Whoever answers has to have a certificate for
/// its name.
pub fn connect(to: &Address) -> Result<ClientConnection, String> {
    let name = ServerName::try_from(plain_host(&to.host).to_string());
    let name = name.map_err(|_| format!("`{}` cannot have a certificate", to.host))?;
    ClientConnection::new(config()?, name).map_err(|error| why(&error))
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
