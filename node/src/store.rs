//! What a validator keeps on disk of the chain, so that it can stop and start again.
//!
//! One directory, `<storage>/chain`, with two kinds of file:
//!
//! - `snap-<height>.bin`, a [`crate::snapshot::Snapshot`]: the whole state after a finalized
//!   block, with the block and its certificate. Written to a temporary name, synced, and
//!   renamed, so a snapshot is whole or absent. The two newest are kept.
//! - `log-<n>.bin`, a log of records appended in order: every block this validator proposed,
//!   voted for or executed, and for every block it saw finalized by a certificate of its own,
//!   the digest and the certificate. A new log is begun at each snapshot and at each start,
//!   numbered in order. A block record is synced before the validator votes for the block, so
//!   a block it voted for is on its disk; a finalization record is not synced by itself (it
//!   can be had again from the consensus journal or from a peer).
//!
//! Starting again is: load the newest snapshot that verifies, then run the logged blocks that
//! the logged certificates finalize after it. Logs are kept back to the older of the two
//! snapshots and far enough to serve a peer that fell behind (`keep_blocks`).
//!
//! Nothing here is secret: all of it is in finalized blocks or follows from them. A validator's
//! key share is kept elsewhere, encrypted (`keystore.rs`).
use crate::types::{dec, Block, Digest};
use commonware_codec::Encode;
use mine_core::keccak256;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const BLOCK: u8 = 0;
const FINAL: u8 = 1;

/// What was on disk when the store was opened.
#[derive(Default)]
pub struct Recovered {
    /// The snapshots' bytes with their heights, newest first.
    pub snapshots: Vec<(u64, Vec<u8>)>,
    /// Every logged block, oldest first.
    pub blocks: Vec<Block>,
    /// Every logged finalization, oldest first: the block's digest and its certificate.
    pub finals: Vec<(Digest, Vec<u8>)>,
}

/// The directory and the log being appended to.
pub struct Store {
    dir: PathBuf,
    log: File,
    keep_blocks: u64,
    /// Every log, oldest first, with the highest block in it. The last is the one written to.
    logs: Vec<(u64, PathBuf, u64)>,
}

fn name(kind: &str, height: u64) -> String {
    format!("{kind}-{height:020}.bin")
}

/// The files of one kind, by the height in their name, ascending.
fn list(dir: &Path, kind: &str) -> io::Result<Vec<(u64, PathBuf)>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let height = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| {
                n.strip_prefix(kind)?
                    .strip_prefix('-')?
                    .strip_suffix(".bin")
            })
            .and_then(|n| n.parse::<u64>().ok());
        if let Some(height) = height {
            out.push((height, path));
        }
    }
    out.sort();
    Ok(out)
}

fn record(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 9);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    let mut sum = vec![kind];
    sum.extend_from_slice(payload);
    out.extend_from_slice(&keccak256(&sum)[..4]);
    out
}

/// Read a log's records until the first that is cut short or does not match its checksum: a
/// process that died while writing leaves such a tail, and what follows it in that log is not
/// trusted. Returns the highest block read.
fn read_log(bytes: &[u8], into: &mut Recovered) -> u64 {
    let mut rest = bytes;
    let mut highest = 0;
    while let Some((len, tail)) = rest.split_first_chunk::<4>() {
        let len = u32::from_be_bytes(*len) as usize;
        if tail.len() < len + 5 {
            break;
        }
        let (body, tail) = tail.split_at(len + 1);
        let (sum, tail) = tail.split_at(4);
        if keccak256(body)[..4] != *sum {
            break;
        }
        match body[0] {
            BLOCK => match Block::decode(&body[1..]) {
                Some(block) => {
                    highest = highest.max(block.height);
                    into.blocks.push(block);
                }
                None => break,
            },
            FINAL if body.len() > 33 => match dec::<Digest>(&body[1..33]) {
                Some(digest) => into.finals.push((digest, body[33..].to_vec())),
                None => break,
            },
            _ => break,
        }
        rest = tail;
    }
    highest
}

impl Store {
    /// Open the directory, creating it if it is not there, and read what it holds.
    /// `keep_blocks` is how many heights of logged blocks are kept below the newest snapshot.
    pub fn open(dir: impl Into<PathBuf>, keep_blocks: u64) -> io::Result<(Store, Recovered)> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let mut recovered = Recovered::default();
        for (height, path) in list(&dir, "snap")?.into_iter().rev() {
            recovered.snapshots.push((height, fs::read(path)?));
        }
        let mut logs = Vec::new();
        for (number, path) in list(&dir, "log")? {
            let mut bytes = Vec::new();
            File::open(&path)?.read_to_end(&mut bytes)?;
            let highest = read_log(&bytes, &mut recovered);
            logs.push((number, path, highest));
        }
        let mut store = Store {
            // Replaced at once: a start goes on in a new log, so that a tail cut short in the
            // last one is never written after.
            log: File::open(&dir)?,
            dir,
            keep_blocks,
            logs,
        };
        store.next_log()?;
        Ok((store, recovered))
    }

    /// The file a snapshot being fetched from a peer is written to, part by part.
    pub fn sync_file(&self) -> PathBuf {
        self.dir.join("sync.part")
    }

    fn next_log(&mut self) -> io::Result<()> {
        let number = self.logs.last().map_or(0, |(number, ..)| number + 1);
        let path = self.dir.join(name("log", number));
        self.log = OpenOptions::new().create(true).append(true).open(&path)?;
        self.logs.push((number, path, 0));
        Ok(())
    }

    /// Log a block, and have it on the disk before returning.
    pub fn block(&mut self, block: &Block) -> io::Result<()> {
        self.log.write_all(&record(BLOCK, &block.encode()))?;
        if let Some((.., highest)) = self.logs.last_mut() {
            *highest = (*highest).max(block.height);
        }
        self.log.sync_data()
    }

    /// Log that a block is final, with its certificate.
    pub fn finalized(&mut self, digest: &Digest, certificate: &[u8]) -> io::Result<()> {
        let mut payload = digest.encode().to_vec();
        payload.extend_from_slice(certificate);
        self.log.write_all(&record(FINAL, &payload))
    }

    /// Write a snapshot of the state at `height`, begin a new log after it, and drop what is no
    /// longer needed: snapshots older than the two newest, and logs whose every block is at or
    /// below both the older snapshot and the blocks kept for peers.
    pub fn snapshot(&mut self, height: u64, bytes: &[u8]) -> io::Result<()> {
        let path = self.dir.join(name("snap", height));
        let tmp = path.with_extension("tmp");
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, &path)?;
        self.log.sync_data()?;
        self.next_log()?;
        File::open(&self.dir)?.sync_all()?;

        let snapshots = list(&self.dir, "snap")?;
        let keep_from = snapshots.len().saturating_sub(2);
        for (_, old) in &snapshots[..keep_from] {
            fs::remove_file(old)?;
        }
        let older = snapshots[keep_from].0;
        let cut = older.min(height.saturating_sub(self.keep_blocks));
        let current = self.logs.len() - 1;
        let mut kept = Vec::new();
        for (i, (number, path, highest)) in std::mem::take(&mut self.logs).into_iter().enumerate() {
            if i < current && highest <= cut {
                fs::remove_file(&path)?;
            } else {
                kept.push((number, path, highest));
            }
        }
        self.logs = kept;
        Ok(())
    }
}
