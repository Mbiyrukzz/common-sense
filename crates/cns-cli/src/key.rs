//! The key that signs apps for Android. A phone only takes a new version of an app if it is signed with the same one, so there is one for
//! all apps of whoever uses this computer. The first app makes it.

use std::fmt::{self, Display};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::{env, fs, io};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use cns_system::{from_base64, to_base64};

use crate::paths::Shown;

pub struct Key {
    pair: EcdsaKeyPair,
    /// Says whose key it is. Nobody looks at that, but it has to be there, and always the same.
    certificate: Vec<u8>,
}

#[derive(Debug)]
pub struct KeyError(String);

impl Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The two parts of its file, in this order. Others can read this format too, such as `openssl`.
const PARTS: [&str; 2] = ["PRIVATE KEY", "CERTIFICATE"];

/// Where the key of this user is.
pub fn place() -> Result<PathBuf, KeyError> {
    let of = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let (home, settings) = match cfg!(windows) {
        true => ("APPDATA", of("APPDATA")),
        false => ("HOME", of("HOME").map(|home| home.join(".config"))),
    };
    let settings = of("XDG_CONFIG_HOME").or(settings).ok_or_else(|| {
        KeyError(format!(
            "there is no folder for the key that signs apps, as `{home}` is not set"
        ))
    })?;
    Ok(settings.join("cns/android.pem"))
}

impl Key {
    /// Reads the key, if there is one.
    pub fn find(path: &Path) -> Result<Option<Self>, KeyError> {
        let shown = path.shown();
        match fs::read_to_string(path) {
            Ok(text) => {
                let key = Key::read(&text);
                let key = key.ok_or_else(|| KeyError(format!("{shown} is no key that signs apps. If you have a copy of the right one, put it there")))?;
                Ok(Some(key))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(KeyError(format!(
                "cannot read {shown}, the key that signs apps: {error}"
            ))),
        }
    }

    /// Reads the key, or makes a new one. Also says whether it did that.
    pub fn open(path: &Path) -> Result<(Self, bool), KeyError> {
        if let Some(key) = Key::find(path)? {
            return Ok((key, false));
        }
        let shown = path.shown();
        let (key, text) = Key::new()?;
        match keep(path, &text) {
            Ok(()) => Ok((key, true)),
            // Another `cns` was faster, and that one is right.
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Key::open(path),
            Err(error) => Err(KeyError(format!(
                "cannot write {shown}, the key that signs apps: {error}"
            ))),
        }
    }

    fn new() -> Result<(Self, String), KeyError> {
        let random = SystemRandom::new();
        let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random);
        let secret = made.map_err(|_| KeyError("cannot make a key for apps".to_string()))?;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, secret.as_ref());
        let pair = pair.map_err(|_| KeyError("cannot make a key for apps".to_string()))?;
        let mut key = Key {
            pair,
            certificate: Vec::new(),
        };
        key.certificate = key.certify()?;
        let mut text = String::new();
        for (name, content) in PARTS.iter().zip([secret.as_ref(), &key.certificate]) {
            text += &format!("-----BEGIN {name}-----\n");
            let content = to_base64(content);
            for line in content.as_bytes().chunks(64) {
                text += &String::from_utf8_lossy(line);
                text.push('\n');
            }
            text += &format!("-----END {name}-----\n");
        }
        Ok((key, text))
    }

    #[cfg(test)]
    pub fn for_test() -> Self {
        Key::new().unwrap().0
    }

    fn read(text: &str) -> Option<Self> {
        let part = |name: &str| {
            let (_, rest) = text.split_once(&format!("-----BEGIN {name}-----"))?;
            let (content, _) = rest.split_once("-----END ")?;
            from_base64(&content.split_whitespace().collect::<String>())
        };
        let [secret, certificate] = PARTS.map(part);
        let key = Key {
            pair: EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &secret?).ok()?,
            certificate: certificate?,
        };
        // Android would not take an app if the two do not belong together.
        let public = key.public();
        let fits = key
            .certificate
            .windows(public.len())
            .any(|part| part == public);
        fits.then_some(key)
    }

    pub fn certificate(&self) -> &[u8] {
        &self.certificate
    }

    /// The part that everybody may know, with what kind of key it is.
    pub fn public(&self) -> Vec<u8> {
        let point = [&[0][..], self.pair.public_key().as_ref()].concat();
        list(&[&list(&[EC_KEY, P256]), &der(0x03, &point)])
    }

    pub fn sign(&self, bytes: &[u8]) -> Result<Vec<u8>, KeyError> {
        let signature = self.pair.sign(&SystemRandom::new(), bytes);
        let signature = signature.map_err(|_| KeyError("cannot sign the app".to_string()))?;
        Ok(signature.as_ref().to_vec())
    }

    /// Makes a certificate in which the key signs itself. It does not say who has made it, and is good for all times.
    fn certify(&self) -> Result<Vec<u8>, KeyError> {
        let name = list(&[&der(0x31, &list(&[COMMON_NAME, &der(0x0c, b"cns")]))]);
        let times = list(&[&der(0x17, b"260101000000Z"), &der(0x18, b"99991231235959Z")]);
        let version = der(0xa0, &der(0x02, &[2]));
        let number = der(0x02, &[1]);
        let algorithm = list(&[ECDSA_WITH_SHA256]);
        let about = list(&[
            &version,
            &number,
            &algorithm,
            &name,
            &times,
            &name,
            &self.public(),
        ]);
        let signature = [&[0][..], &self.sign(&about)?].concat();
        Ok(list(&[&about, &algorithm, &der(0x03, &signature)]))
    }
}

/// Writes the key where only this user can read it. On Windows, that is so for all files in the folder of a user. Nobody ever sees a part of it, and one that is there stays.
fn keep(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let part = path.with_added_extension(format!("{}.part", std::process::id()));
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&part).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::hard_link(&part, path)
    });
    let _ = fs::remove_file(&part);
    written
}

// Names for algorithms and more, as certificates have them.
const EC_KEY: &[u8] = &[0x06, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
const P256: &[u8] = &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7];
const ECDSA_WITH_SHA256: &[u8] = &[0x06, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2];
const COMMON_NAME: &[u8] = &[0x06, 3, 0x55, 4, 3];

/// A value as certificates have it: what it is, its size, and what is in it. None of these is longer than 64 KB.
fn der(kind: u8, content: &[u8]) -> Vec<u8> {
    let size = content.len();
    let mut out = vec![kind];
    match size {
        0..128 => out.push(size as u8),
        128..256 => out.extend([0x81, size as u8]),
        _ => out.extend([0x82, (size >> 8) as u8, size as u8]),
    }
    out.extend(content);
    out
}

fn list(parts: &[&[u8]]) -> Vec<u8> {
    der(0x30, &parts.concat())
}

#[cfg(test)]
mod tests {
    use cns_system::databases::TemporaryFolder;

    use super::*;

    #[test]
    fn a_key_is_made_once() {
        let temporary = TemporaryFolder::new(false);
        let path = temporary
            .new_path()
            .unwrap()
            .join("settings/cns/android.pem");
        let (first, is_new) = Key::open(&path).unwrap();
        assert!(is_new);
        #[cfg(unix)]
        {
            let about = fs::metadata(&path).unwrap().permissions();
            let mode = std::os::unix::fs::PermissionsExt::mode(&about);
            assert_eq!(mode & 0o777, 0o600);
        }
        let (again, is_new) = Key::open(&path).unwrap();
        assert!(!is_new);
        assert_eq!(first.certificate(), again.certificate());
        assert_eq!(first.public(), again.public());
        assert_ne!(Key::for_test().public(), first.public());
        // Nothing else stays there, and nobody writes over a key.
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        let kept = keep(&path, "another one").unwrap_err();
        assert_eq!(kept.kind(), ErrorKind::AlreadyExists);

        let text = fs::read_to_string(&path).unwrap();
        let other = Key::new().unwrap().1;
        let (secret, _) = text.split_once("-----BEGIN CERTIFICATE").unwrap();
        let (_, certificate) = other.split_once("-----BEGIN CERTIFICATE").unwrap();
        for wrong in [
            "",
            secret,
            &format!("{secret}-----BEGIN CERTIFICATE{certificate}"),
        ] {
            fs::write(&path, wrong).unwrap();
            let error = Key::open(&path).err().unwrap().to_string();
            assert!(error.contains("is no key that signs apps"), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), wrong);
        }
    }
}
