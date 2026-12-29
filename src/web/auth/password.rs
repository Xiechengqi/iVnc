//! Only the outer login has a password file. Startup runs before the Tokio runtime.

use super::{digest, HttpConfig, TokenDigest};
use argon2::{
    password_hash::{Error, Output, ParamsString, SaltString},
    Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier,
};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use std::{fs, io, os::unix::fs::OpenOptionsExt, path::PathBuf};

pub(super) enum Password {
    Cached(Output),
    Saved {
        hash: String,
        failed_basic: Option<Output>,
    },
    Locked,
}

// Output compares equal-length byte strings in constant time.
pub(super) fn fast(password: &str) -> Output {
    Output::new(&digest(password)).unwrap()
}

fn params() -> Params {
    let (kib, passes) = if cfg!(test) { (64, 1) } else { (19 * 1024, 2) };
    Params::new(kib, passes, 1, None).unwrap()
}

fn hash(secret: &[u8]) -> Result<String, String> {
    Argon2::from(params())
        .hash_password(secret, &SaltString::generate(&mut OsRng))
        .map(|hash| hash.to_string())
        .map_err(|e| e.to_string())
}

// Validate both hashes before allowing a reset or allocating Argon2 memory.
fn parse(encoded: &str) -> io::Result<PasswordHash<'_>> {
    let hash = PasswordHash::new(encoded).map_err(|_| io::ErrorKind::InvalidData)?;
    let salt = hash.salt.ok_or(io::ErrorKind::InvalidData)?;
    if hash.algorithm != argon2::ARGON2ID_IDENT
        || hash.version != Some(19)
        || hash.params != ParamsString::try_from(params()).unwrap()
        || !matches!(salt.decode_b64(&mut [0; 16]), Ok(bytes) if bytes.len() == 16)
        || hash.hash.as_ref().map(Output::len) != Some(32)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(hash)
}

#[test]
fn reject_incomplete_hashes_and_unexpected_costs() {
    let encoded = hash(b"example").unwrap();
    assert!(parse(encoded.rsplit_once('$').unwrap().0).is_err());
    assert!(parse(&encoded.replace("m=64,", "m=9999999,")).is_err());
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    configured: String,
    password: String,
    checksum: TokenDigest,
}

// A damaged configuration hash must not look like an administrator reset.
fn checksum(configured: &str, password: &str) -> TokenDigest {
    digest(&format!("{configured}\0{password}"))
}

pub(super) struct PasswordFile {
    path: PathBuf,
    configured: TokenDigest,
}

impl PasswordFile {
    pub fn new(path: PathBuf, config: &HttpConfig) -> Self {
        Self {
            path,
            configured: digest(&config.basic_auth_password),
        }
    }

    pub fn load(&self, fallback: Password) -> Password {
        match self.read() {
            Ok(Some(hash)) => Password::Saved {
                hash,
                failed_basic: None,
            },
            Ok(None) => fallback,
            Err(_) => {
                log::error!(
                    "Password login disabled: cannot read or validate {}. Set a safe configuration password, delete this file and restart.",
                    self.path.display()
                );
                Password::Locked
            }
        }
    }

    fn read(&self) -> io::Result<Option<String>> {
        let file = match fs::File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
        {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > 4096 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let record: Record = serde_json::from_reader(io::BufReader::new(file))?;
        if record.checksum != checksum(&record.configured, &record.password) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        parse(&record.password)?;
        let configured = parse(&record.configured)?;
        match Argon2::default().verify_password(&self.configured, &configured) {
            Ok(()) => Ok(Some(record.password)),
            Err(Error::Password) => {
                if let Err(e) = fs::remove_file(&self.path) {
                    log::warn!("Cannot remove obsolete {}: {e}", self.path.display());
                }
                Ok(None)
            }
            Err(_) => Err(io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn save(&self, password: &str) -> Result<(), String> {
        let configured = hash(&self.configured)?;
        let password = hash(password.as_bytes())?;
        let record = Record {
            checksum: checksum(&configured, &password),
            configured,
            password,
        };
        fs::create_dir_all(self.path.parent().unwrap()).map_err(|e| e.to_string())?;
        crate::remote::store::private_write(&self.path, &serde_json::to_vec(&record).unwrap())
    }
}
