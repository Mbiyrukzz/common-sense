//! Certificates of all kinds, good and wrong ones, and servers that have them.

use std::net::{IpAddr, TcpStream};
use std::sync::Arc;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, ServerConfig, ServerConnection,
    StreamOwned, SupportedProtocolVersion,
};

/// A certificate with its key.
pub struct Certificate {
    pub der: Vec<u8>,
    pub key: Vec<u8>,
    name: String,
}

/// What is in a certificate, except for its key.
#[derive(Clone)]
pub struct Contents<'a> {
    /// The first and the last year.
    pub years: (u16, u16),
    /// For whom it is.
    pub hosts: &'a [&'a str],
    /// True if it can sign others.
    pub signs: bool,
}

/// Fine for this computer.
pub const GOOD: Contents = Contents {
    years: (2020, 2049),
    hosts: &["localhost", "127.0.0.1", "::1"],
    signs: false,
};

/// Can sign others.
pub const SIGNS: Contents = Contents {
    years: (2020, 2049),
    hosts: &[],
    signs: true,
};

/// One value in the format of certificates: what it is, how long, and what is in it.
fn value(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let inside = parts.concat();
    let size = inside.len();
    let mut out = vec![tag];
    match size {
        0..128 => out.push(size as u8),
        128..256 => out.extend([0x81, size as u8]),
        _ => out.extend([0x82, (size >> 8) as u8, size as u8]),
    }
    out.extend(inside);
    out
}

const LIST: u8 = 0x30;
const SET: u8 = 0x31;
const NUMBER: u8 = 0x02;
const BITS: u8 = 0x03;
const BYTES: u8 = 0x04;
const ID: u8 = 0x06;
const TEXT: u8 = 0x0c;
const TIME: u8 = 0x17;

fn name(name: &str) -> Vec<u8> {
    let common_name = value(ID, &[&[0x55, 4, 3]]);
    let pair = value(LIST, &[&common_name, &value(TEXT, &[name.as_bytes()])]);
    value(LIST, &[&value(SET, &[&pair])])
}

impl Certificate {
    /// Without `by`, it signs itself.
    pub fn new(called: &str, contents: &Contents, by: Option<&Certificate>) -> Certificate {
        let random = SystemRandom::new();
        let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random);
        let key = key.unwrap().as_ref().to_vec();
        let pair = |key: &[u8]| EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, key);
        let own = pair(&key).unwrap();
        let (issuer, signer) = match by {
            Some(by) => (by.name.as_str(), pair(&by.key).unwrap()),
            None => (called, pair(&key).unwrap()),
        };

        let algorithm = value(ID, &[&[0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2]]);
        let algorithm = value(LIST, &[&algorithm]);
        let time = |year: u16| value(TIME, &[format!("{:02}0101000000Z", year % 100).as_bytes()]);
        let years = [contents.years.0, contents.years.1].map(time);
        let curve = [
            value(ID, &[&[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1]]),
            value(ID, &[&[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7]]),
        ];
        let public = value(BITS, &[&[0], own.public_key().as_ref()]);
        let hosts = contents.hosts.iter().map(|host| match host.parse() {
            Ok(IpAddr::V4(ip)) => value(0x87, &[&ip.octets()]),
            Ok(IpAddr::V6(ip)) => value(0x87, &[&ip.octets()]),
            Err(_) => value(0x82, &[host.as_bytes()]),
        });
        let hosts = hosts.collect::<Vec<_>>().concat();
        let mut more = Vec::new();
        if !hosts.is_empty() {
            let hosts = value(BYTES, &[&value(LIST, &[&hosts])]);
            more.extend(value(LIST, &[&value(ID, &[&[0x55, 0x1d, 17]]), &hosts]));
        }
        if contents.signs {
            let yes = [1, 1, 0xff];
            let signs = value(BYTES, &[&value(LIST, &[&yes])]);
            let id = value(ID, &[&[0x55, 0x1d, 19]]);
            more.extend(value(LIST, &[&id, &yes, &signs]));
        }
        let text = value(
            LIST,
            &[
                &value(0xa0, &[&value(NUMBER, &[&[2]])]),
                // Each has another number. With a zero at the start, it would not be valid.
                &value(NUMBER, &[&[1], &own.public_key().as_ref()[1..9]]),
                &algorithm,
                &name(issuer),
                &value(LIST, &[&years[0], &years[1]]),
                &name(called),
                &value(LIST, &[&value(LIST, &[&curve[0], &curve[1]]), &public]),
                &value(0xa3, &[&value(LIST, &[&more])]),
            ],
        );
        let signature = signer.sign(&random, &text).unwrap();
        let signature = value(BITS, &[&[0], signature.as_ref()]);
        Certificate {
            der: value(LIST, &[&text, &algorithm, &signature]),
            key,
            name: called.to_string(),
        }
    }

    /// As it is in files.
    pub fn text(&self) -> String {
        in_text("CERTIFICATE", &self.der)
    }

    pub fn key_text(&self) -> String {
        in_text("PRIVATE KEY", &self.key)
    }
}

fn in_text(what: &str, bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let byte = |at: usize| u32::from(three.get(at).copied().unwrap_or(0));
        let all = byte(0) << 16 | byte(1) << 8 | byte(2);
        for at in 0..4 {
            text.push(match at <= three.len() {
                true => DIGITS[(all >> (18 - 6 * at) & 63) as usize] as char,
                false => '=',
            });
        }
    }
    let lines = text.as_bytes().chunks(64).map(String::from_utf8_lossy);
    let lines = lines.collect::<Vec<_>>().join("\n");
    format!("-----BEGIN {what}-----\n{lines}\n-----END {what}-----\n")
}

/// A server that has the first of these certificates. The others show who has signed it.
pub fn server(
    chain: &[&Certificate],
    versions: &[&'static SupportedProtocolVersion],
) -> Arc<ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .unwrap();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(chain[0].key.clone()));
    let chain = chain
        .iter()
        .map(|one| CertificateDer::from(one.der.clone()));
    let config = config
        .with_no_client_auth()
        .with_single_cert(chain.collect(), key);
    Arc::new(config.unwrap())
}

/// The other side of a connection, which is happy with every certificate.
pub fn trusting(stream: TcpStream) -> StreamOwned<ClientConnection, TcpStream> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let everybody = Arc::new(Everybody(provider.clone()));
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(everybody)
        .with_no_client_auth();
    let name = ServerName::try_from("localhost").unwrap();
    let connection = ClientConnection::new(Arc::new(config), name).unwrap();
    let mut stream = StreamOwned::new(connection, stream);
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock).unwrap();
    }
    stream
}

#[derive(Debug)]
struct Everybody(Arc<CryptoProvider>);

impl ServerCertVerifier for Everybody {
    fn verify_server_cert(
        &self,
        _: &CertificateDer,
        _: &[CertificateDer],
        _: &ServerName,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// The secure side of a connection.
pub fn secure(
    stream: TcpStream,
    config: &Arc<ServerConfig>,
) -> StreamOwned<ServerConnection, TcpStream> {
    let connection = ServerConnection::new(config.clone()).unwrap();
    StreamOwned::new(connection, stream)
}
