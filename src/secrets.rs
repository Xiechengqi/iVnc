use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, KeyInit, Nonce};
use rand_core::{OsRng, RngCore};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

/// ChaCha20-Poly1305 protection for secrets stored in local databases.
pub struct SecretBox {
    cipher: ChaCha20Poly1305,
}

impl std::fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretBox").finish_non_exhaustive()
    }
}

impl SecretBox {
    /// Opens a raw 32-byte key file, creating it privately when absent.
    pub fn open_key_file(path: &Path) -> Result<Self, String> {
        let mut key = [0u8; 32];
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(mut file) => {
                OsRng.fill_bytes(&mut key);
                if let Err(e) = file.write_all(&key).and_then(|_| file.sync_all()) {
                    // Never leave a short key behind; it would fail every later start.
                    let _ = fs::remove_file(path);
                    return Err(e.to_string());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                fs::File::open(path)
                    .and_then(|mut f| f.read_exact(&mut key))
                    .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
            }
            Err(e) => return Err(e.to_string()),
        }
        fs::set_permissions(path, PermissionsExt::from_mode(0o600)).map_err(|e| e.to_string())?;
        Ok(Self::from_key(&key))
    }

    pub fn from_key(key: &[u8; 32]) -> Self {
        Self {
            cipher: ChaCha20Poly1305::new(key.into()),
        }
    }

    pub fn seal(
        &self,
        aad: &[u8],
        secret: &[u8],
    ) -> Result<Vec<u8>, chacha20poly1305::aead::Error> {
        let mut nonce = [0u8; 12];
        OsRng.fill_bytes(&mut nonce);
        let encrypted = self.cipher.encrypt(
            &Nonce::from(nonce),
            chacha20poly1305::aead::Payload { msg: secret, aad },
        )?;
        let mut sealed = nonce.to_vec();
        sealed.extend(encrypted);
        Ok(sealed)
    }

    pub fn unseal(&self, aad: &[u8], sealed: &[u8]) -> Option<String> {
        if sealed.len() < 28 {
            return None;
        }
        let plain = self
            .cipher
            .decrypt(
                &Nonce::from(<[u8; 12]>::try_from(&sealed[..12]).ok()?),
                chacha20poly1305::aead::Payload {
                    msg: &sealed[12..],
                    aad,
                },
            )
            .ok()?;
        String::from_utf8(plain).ok()
    }
}

impl From<&[u8; 32]> for SecretBox {
    fn from(key: &[u8; 32]) -> Self {
        Self::from_key(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("ivnc-secrets-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn key_file_is_created_once_with_private_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempdir();
        let path = root.join("test.key");
        let first = SecretBox::open_key_file(&path).unwrap();
        let written = fs::read(&path).unwrap();
        assert_eq!(written.len(), 32);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let second = SecretBox::open_key_file(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), written);
        let sealed = first.seal(b"setting", b"secret").unwrap();
        assert_eq!(
            second.unseal(b"setting", &sealed).as_deref(),
            Some("secret")
        );
        assert_eq!(second.unseal(b"other", &sealed), None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_short_existing_key_is_an_error() {
        let root = tempdir();
        let path = root.join("test.key");
        fs::write(&path, [1, 2, 3]).unwrap();
        let error = SecretBox::open_key_file(&path).unwrap_err();
        assert!(error.starts_with(&format!("Cannot read {}: ", path.display())));
        assert_eq!(fs::read(&path).unwrap(), [1, 2, 3]);
        let _ = fs::remove_dir_all(root);
    }
}
