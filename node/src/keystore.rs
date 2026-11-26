//! A validator's shares of the chain's threshold keys, on disk, encrypted.
//!
//! A share is the one secret a validator holds besides its identity key (GDD 10.4). It used to
//! live in memory only, so a validator that restarted after a rekey could not sign for the new
//! term or sign the next handoff. It is now written to `<storage>/shares/term-<n>.share` when a
//! ceremony gives it, and read back at start.
//!
//! **At rest it is encrypted** with XChaCha20-Poly1305 under a 32-byte key the operator supplies
//! as a file (`--share-key <path>`: 32 raw bytes, or 64 hex digits). The key file is the
//! operator's to place: on another volume, a tmpfs filled at boot from a secret manager, or a
//! hardware-backed mount. Each file is `magic | 24-byte random nonce | ciphertext and tag`, and
//! the chain's id, the term and the validator's public key are authenticated with it, so a
//! share file moved to another term, chain or validator does not open.
//!
//! **What an attacker with the disk gets.** With the storage directory and not the key file:
//! which terms this validator held a share of, and when each file was written; nothing of a
//! share. With both, or with the key file and a backup of the directory: the validator's
//! shares of every term whose file is still there. A share of a term that is over is deleted
//! when the next term's first block is final, so that is at most the current term's share and
//! the next term's while a takeover is pending. One share is not the key: it takes a quorum of
//! them to sign (10.5 says what a quorum can do). The identity key is not kept here at all.
//!
//! Nothing in this file logs a share, a key, or anything derived from one.
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305,
};
use commonware_codec::Encode;
use commonware_cryptography::bls12381::primitives::group::Share;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use crate::types::{dec, Key};

const MAGIC: &[u8; 8] = b"DRPSHAR1";
const NONCE: usize = 24;

/// Where the shares are kept, and the key they are sealed under.
pub struct KeyStore {
    dir: PathBuf,
    cipher: XChaCha20Poly1305,
    chain_id: [u8; 32],
    me: Key,
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// The 32-byte key in a key file: the file's 32 bytes, or 64 hex digits with white space
/// around them.
pub fn read_key_file(path: &Path) -> io::Result<[u8; 32]> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)?.permissions().mode();
        if mode & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} is group/world-readable: a share sealing key must be mode 0600 or stricter",
                    path.display()
                ),
            ));
        }
    }
    let bytes = fs::read(path)?;
    if let Ok(key) = <[u8; 32]>::try_from(bytes.as_slice()) {
        return Ok(key);
    }
    let text: Vec<u8> = bytes
        .iter()
        .copied()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let digits: Option<Vec<u8>> = text.iter().map(|c| hex_digit(*c)).collect();
    match digits {
        Some(d) if d.len() == 64 => {
            let mut key = [0u8; 32];
            for (out, pair) in key.iter_mut().zip(d.chunks(2)) {
                *out = pair[0] << 4 | pair[1];
            }
            Ok(key)
        }
        // The message names the file and never its contents.
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} is not a share key: 32 bytes or 64 hex digits",
                path.display()
            ),
        )),
    }
}

impl KeyStore {
    /// The shares under `dir`, sealed with `key`, for validator `me` of chain `chain_id`.
    pub fn open(
        dir: impl Into<PathBuf>,
        key: &[u8; 32],
        chain_id: [u8; 32],
        me: Key,
    ) -> io::Result<KeyStore> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(KeyStore {
            dir,
            cipher: XChaCha20Poly1305::new(key.into()),
            chain_id,
            me,
        })
    }

    fn path(&self, term: u64) -> PathBuf {
        self.dir.join(format!("term-{term}.share"))
    }

    fn aad(&self, term: u64) -> Vec<u8> {
        let mut aad = b"draupnir/share/v1".to_vec();
        aad.extend_from_slice(&self.chain_id);
        aad.extend_from_slice(&term.to_be_bytes());
        aad.extend_from_slice(&self.me);
        aad
    }

    /// Seal a term's share and write it, whole or not at all.
    pub fn save(&self, term: u64, share: &Share) -> io::Result<()> {
        // The nonce is from the operating system. It is 24 bytes, so that drawing it at random
        // for each write cannot plausibly repeat one under the same key.
        let mut nonce = [0u8; NONCE];
        fs::File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let mut plain = share.encode().to_vec();
        let sealed = self
            .cipher
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: plain.as_slice(),
                    aad: &self.aad(term),
                },
            )
            .map_err(|_| io::Error::other("the share could not be sealed"));
        // Wipe plaintext share bytes before returning or propagating error.
        plain.fill(0);
        std::hint::black_box(&plain);
        let sealed = sealed?;
        let path = self.path(term);
        let tmp = path.with_extension("tmp");
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(MAGIC)?;
        file.write_all(&nonce)?;
        file.write_all(&sealed)?;
        file.sync_all()?;
        fs::rename(&tmp, &path)?;
        fs::File::open(&self.dir)?.sync_all()
    }

    /// A term's share, if its file is there and opens under this key for this validator, chain
    /// and term.
    pub fn load(&self, term: u64) -> Option<Share> {
        let bytes = fs::read(self.path(term)).ok()?;
        let rest = bytes.strip_prefix(MAGIC)?;
        let (nonce, sealed) = rest.split_first_chunk::<NONCE>()?;
        let mut plain = self
            .cipher
            .decrypt(
                nonce.into(),
                Payload {
                    msg: sealed,
                    aad: &self.aad(term),
                },
            )
            .ok()?;
        let decoded = dec::<Share>(&plain);
        plain.fill(0);
        std::hint::black_box(&plain);
        decoded
    }

    /// Every share that opens, by term, and the terms whose file is there and does not open:
    /// the wrong key file, or a file that was changed.
    pub fn load_all(&self) -> (BTreeMap<u64, Share>, Vec<u64>) {
        let mut shares = BTreeMap::new();
        let mut unreadable = Vec::new();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return (shares, unreadable);
        };
        for entry in entries.flatten() {
            let term = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_prefix("term-")?.strip_suffix(".share"))
                .and_then(|n| n.parse::<u64>().ok());
            let Some(term) = term else { continue };
            match self.load(term) {
                Some(share) => {
                    shares.insert(term, share);
                }
                None => unreadable.push(term),
            }
        }
        unreadable.sort_unstable();
        (shares, unreadable)
    }

    /// Delete the shares of every term before `term`: those terms are over.
    pub fn forget_before(&self, term: u64) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let old = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_prefix("term-")?.strip_suffix(".share"))
                .and_then(|n| n.parse::<u64>().ok())
                .is_some_and(|t| t < term);
            if old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}
