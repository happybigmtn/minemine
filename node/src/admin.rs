//! Public administration queue. The node verifies direct Ed25519 transaction signatures and
//! gives only quorum-approved work to the kernel. Parameter and upgrade notices use the kernel's
//! existing activation rules. The queue, including votes and exact payloads, is rooted and durable.

use crate::{
    codec::{Reader, Writer},
    exec::{decode_chain_input, encode_chain_input},
    types::{dec, Key},
};
use commonware_cryptography::ed25519;
use mine_core::{keccak256, Hash};
use mine_kernel::{ChainInput, Change, Item, State};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub use mine_kernel::state::{ADMIN_DELAY_MS, RULES_NOTICE_MS};

/// Known key for the queue, including its signing policy.
pub const LEAF_KEY: &[u8] = b"G";
const MAX_ENTRIES: usize = 16;
const MAX_KEYS: usize = 32;
const MAX_ACTION_BYTES: usize = 48 * 1024;
const MAX_REASON_BYTES: usize = 512;

/// Release provenance pinned by both the normal and emergency upgrade paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Source Git commit.
    pub source_commit: [u8; 20],
    /// SHA-256 of the release binary.
    pub binary_sha256: Hash,
}

/// The exact action proposed to the admin quorum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    /// Next public queue serial. A consumed serial cannot be used again.
    pub serial: u64,
    /// Time at which a proposal that has not reached quorum expires.
    pub expires_ms: u64,
    /// Typed, canonical payload.
    pub action: ChainInput,
    /// Required for a rules upgrade.
    pub release: Option<Release>,
    /// The published reason for using the emergency path.
    pub emergency_reason: Option<String>,
}

impl Proposal {
    /// Canonical form that the proposer signs and other members check before voting.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u64(self.serial);
        w.u64(self.expires_ms);
        w.bool(self.release.is_some());
        if let Some(release) = &self.release {
            w.fixed(&release.source_commit);
            w.fixed(&release.binary_sha256);
        }
        w.bool(self.emergency_reason.is_some());
        if let Some(reason) = &self.emergency_reason {
            w.bytes(reason.as_bytes());
        }
        let mut action = Writer::default();
        encode_chain_input(&mut action, &self.action);
        w.bytes(&action.0);
        w.0
    }

    /// Decode a proposal, refusing unauthorizable actions and noncanonical encodings.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader::new(bytes);
        let serial = r.u64()?;
        let expires_ms = r.u64()?;
        let release = if r.bool()? {
            Some(Release {
                source_commit: r.arr()?,
                binary_sha256: r.arr()?,
            })
        } else {
            None
        };
        let emergency_reason = if r.bool()? {
            let reason = std::str::from_utf8(r.bytes()?).ok()?;
            valid_reason(reason).then_some(())?;
            Some(reason.to_owned())
        } else {
            None
        };
        let data = r.bytes()?;
        if data.len() > MAX_ACTION_BYTES {
            return None;
        }
        let mut input = Reader::new(data);
        let action = decode_chain_input(&mut input)?;
        let proposal = Self {
            serial,
            expires_ms,
            action,
            release,
            emergency_reason,
        };
        (input.done() && r.done() && proposal.allowed() && proposal.encode() == bytes)
            .then_some(proposal)
    }

    /// Proposal id signed by subsequent voters. Their transactions also bind the chain id.
    pub fn id(&self) -> Hash {
        keccak256(&self.encode())
    }

    fn allowed(&self) -> bool {
        let upgrade = matches!(
            self.action,
            ChainInput::Notice {
                change: Change::RulesUpgrade { .. },
                epoch: 0
            }
        );
        let allowed = match &self.action {
            ChainInput::Notice {
                change: Change::RulesUpgrade { .. },
                ..
            } => upgrade,
            ChainInput::AnnounceBigBang { .. }
            | ChainInput::GameReleased { .. }
            | ChainInput::HouseGame { .. }
            | ChainInput::HouseWindDown
            | ChainInput::HouseRetire
            | ChainInput::FwdWindDown
            | ChainInput::FwdRetire
            | ChainInput::Notice { .. }
            | ChainInput::PoolAdmin { .. }
            | ChainInput::ArtAdmin { .. }
            | ChainInput::SpotCreatePool { .. }
            | ChainInput::Perp { .. }
            | ChainInput::MmRebalance { .. }
            | ChainInput::MemeLaunch
            | ChainInput::VaultConfigure { .. }
            | ChainInput::VaultRegisterMarket { .. }
            | ChainInput::VaultSetContractedMaker { .. }
            | ChainInput::SpotConfigureLadder { .. }
            | ChainInput::NdfConfigureGuard { .. }
            | ChainInput::OddsOpenMarket { .. }
            | ChainInput::OddsUpdateSeason { .. }
            | ChainInput::InstallLossClaim { .. }
            | ChainInput::GradRegisterDrop { .. }
            | ChainInput::InstallSeason1Points { .. } => true,
            ChainInput::Evidence { .. }
            | ChainInput::SetPlace { .. }
            | ChainInput::AdminNotice { .. }
            | ChainInput::CancelAdminNotice { .. } => false,
        };
        let requires_emergency_reason = matches!(&self.action, ChainInput::PoolAdmin { call, .. }
            if matches!(call.as_ref(), mine_kernel::biz::PoolAdmin::EmergencyPause));
        allowed
            && (!requires_emergency_reason || self.emergency_reason.is_some())
            && self.release.is_some() == upgrade
            && self
                .release
                .as_ref()
                .is_none_or(|r| r.source_commit != [0; 20] && r.binary_sha256 != [0; 32])
            && self
                .emergency_reason
                .as_deref()
                .is_none_or(|reason| valid_reason(reason) && (upgrade || is_pause(&self.action)))
    }
}

fn valid_admin_key(bytes: &Key) -> bool {
    // Validate strictly through Commonware's canonical Ed25519 public key decoder (eliminating
    // direct curve25519-dalek divergence; COMMONWARE-MAP.md §3 item 7) while rejecting the
    // degenerate all-zero identity point.
    *bytes != [0u8; 32] && dec::<ed25519::PublicKey>(bytes).is_some()
}

fn valid_reason(reason: &str) -> bool {
    !reason.trim().is_empty()
        && reason.len() <= MAX_REASON_BYTES
        && !reason.chars().any(char::is_control)
}

fn is_pause(action: &ChainInput) -> bool {
    match action {
        ChainInput::HouseGame { on: false, .. }
        | ChainInput::ArtAdmin {
            call: mine_kernel::ArtAdmin::SetReleasePaused { paused: true, .. },
        } => true,
        ChainInput::PoolAdmin { call, .. } => {
            matches!(call.as_ref(), mine_kernel::biz::PoolAdmin::EmergencyPause)
        }
        _ => false,
    }
}

/// One direct, expiring Ed25519 vote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// Publish a new proposal and record its first approval.
    Propose(Box<Proposal>),
    /// Approve the proposal by its exact canonical id.
    Approve(Hash),
    /// Vote to cancel the proposal by its exact canonical id.
    Cancel(Hash),
    /// 0-second monotonic pause-only guardian call (D-505): immediately halts a compromised
    /// market/game/release with a mandatory public reason. Strictly unable to unpause, upgrade,
    /// change parameters, or move funds.
    EmergencyPause {
        /// Strictly monotonic pause action (`is_pause(&action)` MUST hold).
        action: Box<ChainInput>,
        /// Mandatory published incident reason.
        reason: String,
    },
    /// Propose rotating the admin key set (and optional pause-guardian set) behind the 7-day
    /// [`RULES_NOTICE_MS`] public timelock, cancellable by the current admin majority (D-505).
    ProposeRotateKeys {
        /// Next public queue serial.
        serial: u64,
        /// Expiry timestamp for gathering approval votes.
        expires_ms: u64,
        /// Replacement sorted admin key set (`2..=32` valid Ed25519 keys).
        admin_keys: Vec<Key>,
        /// Replacement sorted pause-guardian key set (empty keeps guardians equal to admin keys).
        guardian_keys: Vec<Key>,
    },
}

impl Call {
    pub(crate) fn write(&self, w: &mut Writer) {
        match self {
            Self::Propose(p) => {
                w.u8(0);
                w.bytes(&p.encode());
            }
            Self::Approve(id) => {
                w.u8(1);
                w.fixed(id);
            }
            Self::Cancel(id) => {
                w.u8(2);
                w.fixed(id);
            }
            Self::EmergencyPause { action, reason } => {
                w.u8(3);
                let mut act = Writer::default();
                encode_chain_input(&mut act, action);
                w.bytes(&act.0);
                w.bytes(reason.as_bytes());
            }
            Self::ProposeRotateKeys {
                serial,
                expires_ms,
                admin_keys,
                guardian_keys,
            } => {
                w.u8(4);
                w.u64(*serial);
                w.u64(*expires_ms);
                w.count(admin_keys.len());
                for k in admin_keys {
                    w.fixed(k);
                }
                w.count(guardian_keys.len());
                for k in guardian_keys {
                    w.fixed(k);
                }
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Option<Self> {
        Some(match r.u8()? {
            0 => Self::Propose(Box::new(Proposal::decode(r.bytes()?)?)),
            1 => Self::Approve(r.arr()?),
            2 => Self::Cancel(r.arr()?),
            3 => {
                let data = r.bytes()?;
                if data.len() > MAX_ACTION_BYTES {
                    return None;
                }
                let mut ar = Reader::new(data);
                let action = decode_chain_input(&mut ar)?;
                if !ar.done() || !is_pause(&action) {
                    return None;
                }
                let reason = std::str::from_utf8(r.bytes()?).ok()?;
                if !valid_reason(reason) {
                    return None;
                }
                Self::EmergencyPause {
                    action: Box::new(action),
                    reason: reason.to_owned(),
                }
            }
            4 => {
                let serial = r.u64()?;
                let expires_ms = r.u64()?;
                let n_admin = r.count_of(32)?;
                if !(2..=MAX_KEYS).contains(&n_admin) {
                    return None;
                }
                let admin_keys = (0..n_admin).map(|_| r.arr()).collect::<Option<Vec<Key>>>()?;
                let n_guard = r.count_of(32)?;
                if n_guard > MAX_KEYS {
                    return None;
                }
                let guardian_keys = (0..n_guard).map(|_| r.arr()).collect::<Option<Vec<Key>>>()?;
                Self::ProposeRotateKeys {
                    serial,
                    expires_ms,
                    admin_keys,
                    guardian_keys,
                }
            }
            _ => return None,
        })
    }
}

/// What a block did with a public proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// First vote published the proposed action.
    Proposed,
    /// The last required approval started the delay.
    Queued,
    /// The last required approval started an emergency notice.
    EmergencyQueued,
    /// A 0-second monotonic pause-only guardian action executed immediately (D-505).
    EmergencyPaused,
    /// Admin/guardian signing keys rotated after the 7-day timelock (D-505).
    KeysRotated,
    /// The kernel applied the action.
    Executed,
    /// The quorum canceled the action.
    Cancelled,
    /// The approval window ended without a quorum.
    Expired,
    /// The kernel refused the action.
    Refused,
}

/// Where a proposal stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Waiting for distinct approvals.
    Voting,
    /// Waiting until the parent block reaches the earliest execution time.
    Waiting(u64),
    /// The kernel holds the parameter or rules notice until it is due.
    Scheduled(u64),
}

/// A proposal and its finalized votes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Exact signed proposal.
    pub proposal: Arc<Proposal>,
    /// Votes to approve, represented by positions in the sorted genesis key list.
    pub approvals: u32,
    /// Votes to cancel, represented by positions in the sorted genesis key list.
    pub cancellations: u32,
    /// Current status and earliest execution time if approved.
    pub phase: Phase,
}

pub(crate) struct Dispatch {
    pub id: Hash,
    pub item: usize,
    pub kind: DispatchKind,
}

pub(crate) enum DispatchKind {
    Schedule { emergency: bool },
    EmergencyPause,
    Execute,
    Cancel,
}

fn emergency_pause_id(action: &ChainInput, reason: &str, time_ms: u64) -> Hash {
    let mut w = Writer::default();
    w.fixed(b"draupnir/admin/emergency-pause/v1");
    w.u64(time_ms);
    w.bytes(reason.as_bytes());
    let mut act = Writer::default();
    encode_chain_input(&mut act, action);
    w.bytes(&act.0);
    keccak256(&w.0)
}

fn valid_sorted_key_set(keys: &[Key], min_len: usize) -> bool {
    if keys.len() < min_len || keys.len() > MAX_KEYS {
        return false;
    }
    keys.windows(2).all(|w| w[0] < w[1]) && keys.iter().all(valid_admin_key)
}

/// Pending 7-day timelocked rotation of admin and pause-guardian signing keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingKeyRotation {
    /// Proposal serial.
    pub serial: u64,
    /// Voting expiry timestamp.
    pub expires_ms: u64,
    /// Replacement sorted admin key set.
    pub admin_keys: Vec<Key>,
    /// Replacement sorted pause-guardian key set.
    pub guardian_keys: Vec<Key>,
    /// Approval vote bits in current admin key order.
    pub approvals: u32,
    /// Cancellation vote bits in current admin key order.
    pub cancellations: u32,
    /// Earliest execution time (`RULES_NOTICE_MS` = 7 days after majority approval).
    pub ready_ms: Option<u64>,
}

impl PendingKeyRotation {
    /// Canonical proposal digest signed by voters approving or cancelling this rotation.
    #[must_use]
    pub fn id(&self) -> Hash {
        let mut w = Writer::default();
        w.fixed(b"draupnir/admin/rotate/v1");
        w.u64(self.serial);
        w.u64(self.expires_ms);
        w.count(self.admin_keys.len());
        for k in &self.admin_keys {
            w.fixed(k);
        }
        w.count(self.guardian_keys.len());
        for k in &self.guardian_keys {
            w.fixed(k);
        }
        keccak256(&w.0)
    }
}

/// The consensus-committed queue and its rotatable admin & 0s pause-only guardian signing policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Queue {
    keys: Arc<[Key]>,
    guardians: Arc<[Key]>,
    next_serial: u64,
    pending: BTreeMap<Hash, Entry>,
    pending_rotation: Option<PendingKeyRotation>,
}

impl Queue {
    #[allow(dead_code)]
    pub(crate) fn new(keys: &[Key]) -> Option<Self> {
        Self::with_guardians(keys, keys)
    }

    /// Create a queue with distinct admin keys and 0s pause-only guardian keys (D-505).
    pub(crate) fn with_guardians(keys: &[Key], guardians: &[Key]) -> Option<Self> {
        let unique: BTreeSet<Key> = keys.iter().copied().collect();
        if !(2..=MAX_KEYS).contains(&keys.len())
            || unique.len() != keys.len()
            || unique.iter().any(|key| !valid_admin_key(key))
        {
            return None;
        }
        let unique_g: BTreeSet<Key> = guardians.iter().copied().collect();
        if unique_g.len() != guardians.len()
            || guardians.len() > MAX_KEYS
            || unique_g.iter().any(|key| !valid_admin_key(key))
        {
            return None;
        }
        let guard_arc: Arc<[Key]> = if unique_g.is_empty() {
            unique.iter().copied().collect()
        } else {
            unique_g.into_iter().collect()
        };
        Some(Self {
            keys: unique.into_iter().collect(),
            guardians: guard_arc,
            next_serial: 0,
            pending: BTreeMap::new(),
            pending_rotation: None,
        })
    }

    /// Number of distinct admin keys required for each decision.
    pub fn threshold(&self) -> u32 {
        (self.keys.len() / 2 + 1) as u32
    }

    /// Admin Ed25519 keys in vote-bit order.
    pub fn keys(&self) -> &[Key] {
        &self.keys
    }

    /// Pause-only guardian Ed25519 keys (0s monotonic pause authority only; zero unpause/move power).
    pub fn guardians(&self) -> &[Key] {
        &self.guardians
    }

    /// Pending 7-day key rotation proposal, if any.
    pub fn pending_rotation(&self) -> Option<&PendingKeyRotation> {
        self.pending_rotation.as_ref()
    }

    /// Serial expected by the next published proposal.
    pub fn next_serial(&self) -> u64 {
        self.next_serial
    }

    /// Active proposals by their canonical id.
    pub fn entries(&self) -> &BTreeMap<Hash, Entry> {
        &self.pending
    }

    pub(crate) fn check(
        &self,
        signer: &Key,
        call: &Call,
        time_ms: u64,
    ) -> Result<u32, &'static str> {
        if let Call::EmergencyPause { action, reason } = call {
            if self.guardians.binary_search(signer).is_err() {
                return Err("admin/not-a-guardian");
            }
            if !is_pause(action) {
                return Err("admin/not-a-pause");
            }
            if !valid_reason(reason) {
                return Err("admin/bad-reason");
            }
            return Ok(0);
        }
        let bit = 1
            << self
                .keys
                .binary_search(signer)
                .map_err(|_| "admin/not-a-member")?;
        match call {
            Call::EmergencyPause { .. } => unreachable!("handled above"),
            Call::Propose(p) => {
                if p.serial != self.next_serial || self.next_serial == u64::MAX {
                    return Err("admin/bad-serial");
                }
                if p.expires_ms <= time_ms || p.expires_ms - time_ms > ADMIN_DELAY_MS {
                    return Err("admin/bad-expiry");
                }
                if self.pending.len() >= MAX_ENTRIES {
                    return Err("admin/queue-full");
                }
                if !p.allowed() || Proposal::decode(&p.encode()).is_none() {
                    return Err("admin/bad-proposal");
                }
            }
            Call::ProposeRotateKeys {
                serial,
                expires_ms,
                admin_keys,
                guardian_keys,
            } => {
                if *serial != self.next_serial || self.next_serial == u64::MAX {
                    return Err("admin/bad-serial");
                }
                if *expires_ms <= time_ms || *expires_ms - time_ms > ADMIN_DELAY_MS {
                    return Err("admin/bad-expiry");
                }
                if self.pending_rotation.is_some() {
                    return Err("admin/rotation-pending");
                }
                if !valid_sorted_key_set(admin_keys, 2) || !valid_sorted_key_set(guardian_keys, 0) {
                    return Err("admin/bad-key-set");
                }
            }
            Call::Approve(id) | Call::Cancel(id) => {
                if let Some(rot) = self.pending_rotation.as_ref().filter(|r| r.id() == *id) {
                    if rot.ready_ms.is_none() && rot.expires_ms <= time_ms {
                        return Err("admin/expired");
                    }
                    let votes = match call {
                        Call::Approve(_) if rot.ready_ms.is_none() => rot.approvals,
                        Call::Approve(_) => return Err("admin/already-queued"),
                        _ => rot.cancellations,
                    };
                    if votes & bit != 0 {
                        return Err("admin/duplicate-vote");
                    }
                    return Ok(bit);
                }
                let entry = self.pending.get(id).ok_or("admin/not-pending")?;
                if entry.phase == Phase::Voting && entry.proposal.expires_ms <= time_ms {
                    return Err("admin/expired");
                }
                let votes = match call {
                    Call::Approve(_) if entry.phase == Phase::Voting => entry.approvals,
                    Call::Approve(_) => return Err("admin/already-queued"),
                    _ => entry.cancellations,
                };
                if votes & bit != 0 {
                    return Err("admin/duplicate-vote");
                }
            }
        }
        Ok(bit)
    }

    pub(crate) fn expire(&mut self, time_ms: u64, events: &mut Vec<(Hash, Event)>) {
        self.pending.retain(|id, entry| {
            if entry.phase == Phase::Voting && entry.proposal.expires_ms <= time_ms {
                events.push((*id, Event::Expired));
                false
            } else {
                true
            }
        });
        if let Some(rot) = &self.pending_rotation {
            if rot.ready_ms.is_none() && rot.expires_ms <= time_ms {
                let id = rot.id();
                self.pending_rotation = None;
                events.push((id, Event::Expired));
            }
        }
    }

    /// Apply a timelocked key rotation once `parent_time_ms` reaches `ready_ms`.
    pub(crate) fn apply_due_rotation(&mut self, parent_time_ms: u64, events: &mut Vec<(Hash, Event)>) {
        let Some(rot) = self.pending_rotation.as_ref() else {
            return;
        };
        if !matches!(rot.ready_ms, Some(due) if parent_time_ms >= due) {
            return;
        }
        let rot = self.pending_rotation.take().expect("checked above");
        let id = rot.id();
        self.keys = rot.admin_keys.into();
        self.guardians = if rot.guardian_keys.is_empty() {
            self.keys.clone()
        } else {
            rot.guardian_keys.into()
        };
        // Drop any open voting/waiting proposals whose bitmasks were keyed to the old admin key list;
        // scheduled kernel notices remain under kernel control until activated or re-cancelled.
        self.pending
            .retain(|_, entry| matches!(entry.phase, Phase::Scheduled(_)));
        for entry in self.pending.values_mut() {
            entry.approvals = 0;
            entry.cancellations = 0;
        }
        events.push((id, Event::KeysRotated));
    }

    pub(crate) fn vote(
        &mut self,
        signer: &Key,
        call: &Call,
        time_ms: u64,
        kernel: &State,
        items: &mut Vec<Item>,
        events: &mut Vec<(Hash, Event)>,
    ) -> Result<Option<Dispatch>, &'static str> {
        let bit = self.check(signer, call, time_ms)?;
        let threshold = self.threshold();
        match call {
            Call::EmergencyPause { action, reason } => {
                let id = emergency_pause_id(action, reason, time_ms);
                let item = items.len();
                items.push(Item::Chain(action.as_ref().clone()));
                return Ok(Some(Dispatch {
                    id,
                    item,
                    kind: DispatchKind::EmergencyPause,
                }));
            }
            Call::ProposeRotateKeys {
                serial,
                expires_ms,
                admin_keys,
                guardian_keys,
            } => {
                let rot = PendingKeyRotation {
                    serial: *serial,
                    expires_ms: *expires_ms,
                    admin_keys: admin_keys.clone(),
                    guardian_keys: guardian_keys.clone(),
                    approvals: bit,
                    cancellations: 0,
                    ready_ms: None,
                };
                let id = rot.id();
                self.pending_rotation = Some(rot);
                self.next_serial += 1;
                events.push((id, Event::Proposed));
            }
            Call::Propose(p) => {
                let id = p.id();
                self.pending.insert(
                    id,
                    Entry {
                        proposal: Arc::new(p.as_ref().clone()),
                        approvals: bit,
                        cancellations: 0,
                        phase: Phase::Voting,
                    },
                );
                self.next_serial += 1;
                events.push((id, Event::Proposed));
            }
            Call::Approve(id) => {
                if let Some(rot) = self.pending_rotation.as_mut().filter(|r| r.id() == *id) {
                    let votes = rot.approvals | bit;
                    rot.approvals = votes;
                    if votes.count_ones() >= threshold {
                        let ready_ms = time_ms
                            .checked_add(RULES_NOTICE_MS)
                            .ok_or("admin/bad-time")?;
                        rot.ready_ms = Some(ready_ms);
                        events.push((*id, Event::Queued));
                    }
                    return Ok(None);
                }
                let entry = self.pending.get_mut(id).expect("checked above");
                let votes = entry.approvals | bit;
                if votes.count_ones() < threshold {
                    entry.approvals = votes;
                    return Ok(None);
                }
                let emergency = entry.proposal.emergency_reason.is_some();
                let regular_upgrade = entry.proposal.release.is_some() && !emergency;
                let delay = if regular_upgrade {
                    RULES_NOTICE_MS
                } else {
                    ADMIN_DELAY_MS
                };
                let ready_ms = time_ms.checked_add(delay).ok_or("admin/bad-time")?;
                entry.approvals = votes;
                if let ChainInput::Notice { change, epoch } = entry.proposal.action {
                    entry.phase = Phase::Scheduled(ready_ms);
                    let item = items.len();
                    items.push(Item::Chain(ChainInput::AdminNotice {
                        change,
                        epoch,
                        emergency,
                    }));
                    return Ok(Some(Dispatch {
                        id: *id,
                        item,
                        kind: DispatchKind::Schedule { emergency },
                    }));
                }
                entry.phase = Phase::Waiting(ready_ms);
                events.push((
                    *id,
                    if emergency {
                        Event::EmergencyQueued
                    } else {
                        Event::Queued
                    },
                ));
            }
            Call::Cancel(id) => {
                if let Some(rot) = self.pending_rotation.as_mut().filter(|r| r.id() == *id) {
                    rot.cancellations |= bit;
                    if rot.cancellations.count_ones() >= threshold {
                        self.pending_rotation = None;
                        events.push((*id, Event::Cancelled));
                    }
                    return Ok(None);
                }
                let entry = self.pending.get_mut(id).expect("checked above");
                if matches!(entry.phase, Phase::Scheduled(_))
                    && notice_due(kernel, &entry.proposal, time_ms)
                {
                    return Err("admin/activation-due");
                }
                entry.cancellations |= bit;
                if entry.cancellations.count_ones() >= threshold {
                    let entry = self.pending.remove(id).expect("checked above");
                    if matches!(entry.phase, Phase::Scheduled(_)) {
                        let ChainInput::Notice { change, epoch } = entry.proposal.action else {
                            unreachable!("only notices can be scheduled");
                        };
                        let item = items.len();
                        items.push(Item::Chain(ChainInput::CancelAdminNotice { change, epoch }));
                        return Ok(Some(Dispatch {
                            id: *id,
                            item,
                            kind: DispatchKind::Cancel,
                        }));
                    }
                    events.push((*id, Event::Cancelled));
                }
            }
        }
        Ok(None)
    }

    pub(crate) fn dispatch(
        &mut self,
        parent_time_ms: u64,
        items: &mut Vec<Item>,
        out: &mut Vec<Dispatch>,
        events: &mut Vec<(Hash, Event)>,
    ) {
        self.apply_due_rotation(parent_time_ms, events);
        self.pending.retain(|id, entry| {
            if matches!(entry.phase, Phase::Waiting(due) if parent_time_ms >= due) {
                out.push(Dispatch {
                    id: *id,
                    item: items.len(),
                    kind: DispatchKind::Execute,
                });
                items.push(Item::Chain(entry.proposal.action.clone()));
                false
            } else {
                true
            }
        });
    }

    pub(crate) fn finish(
        &mut self,
        kernel: &State,
        dispatches: Vec<Dispatch>,
        refused: &BTreeMap<usize, String>,
        events: &mut Vec<(Hash, Event)>,
    ) {
        for Dispatch { id, item, kind } in dispatches {
            if refused.contains_key(&item) {
                if matches!(kind, DispatchKind::Schedule { .. }) {
                    self.pending.remove(&id);
                }
                events.push((id, Event::Refused));
                continue;
            }
            let event = match kind {
                DispatchKind::Schedule { emergency: true } => Event::EmergencyQueued,
                DispatchKind::Schedule { emergency: false } => Event::Queued,
                DispatchKind::EmergencyPause => Event::EmergencyPaused,
                DispatchKind::Cancel => Event::Cancelled,
                DispatchKind::Execute => Event::Executed,
            };
            events.push((id, event));
        }
        self.pending.retain(|id, entry| {
            if matches!(entry.phase, Phase::Scheduled(_))
                && !still_scheduled(kernel, &entry.proposal)
            {
                events.push((*id, Event::Executed));
                false
            } else {
                true
            }
        });
    }

    /// Complete canonical leaf. The same bytes are stored in snapshots.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        let has_ext = self.guardians.as_ref() != self.keys.as_ref() || self.pending_rotation.is_some();
        w.u8(if has_ext { 2 } else { 1 });
        w.count(self.keys.len());
        for key in self.keys.iter() {
            w.fixed(key);
        }
        if has_ext {
            w.count(self.guardians.len());
            for key in self.guardians.iter() {
                w.fixed(key);
            }
            w.bool(self.pending_rotation.is_some());
            if let Some(rot) = &self.pending_rotation {
                w.u64(rot.serial);
                w.u64(rot.expires_ms);
                w.count(rot.admin_keys.len());
                for k in &rot.admin_keys {
                    w.fixed(k);
                }
                w.count(rot.guardian_keys.len());
                for k in &rot.guardian_keys {
                    w.fixed(k);
                }
                w.u32(rot.approvals);
                w.u32(rot.cancellations);
                w.bool(rot.ready_ms.is_some());
                if let Some(due) = rot.ready_ms {
                    w.u64(due);
                }
            }
        }
        w.u64(self.next_serial);
        w.count(self.pending.len());
        for entry in self.pending.values() {
            w.bytes(&entry.proposal.encode());
            w.u32(entry.approvals);
            w.u32(entry.cancellations);
            match entry.phase {
                Phase::Voting => w.u8(0),
                Phase::Waiting(time) => {
                    w.u8(1);
                    w.u64(time);
                }
                Phase::Scheduled(time) => {
                    w.u8(2);
                    w.u64(time);
                }
            }
        }
        w.0
    }

    /// Read the public policy, exact actions, and current vote sets from a proven leaf.
    pub fn decode(data: &[u8]) -> Option<Self> {
        let mut r = Reader::new(data);
        let ver = r.u8()?;
        if ver != 1 && ver != 2 {
            return None;
        }
        let n = r.count_of(32)?;
        if !(2..=MAX_KEYS).contains(&n) {
            return None;
        }
        let keys = (0..n).map(|_| r.arr()).collect::<Option<Vec<Key>>>()?;
        let (guardians, pending_rotation) = if ver == 2 {
            let ng = r.count_of(32)?;
            if ng > MAX_KEYS {
                return None;
            }
            let g = (0..ng).map(|_| r.arr()).collect::<Option<Vec<Key>>>()?;
            let rot = if r.bool()? {
                let serial = r.u64()?;
                let expires_ms = r.u64()?;
                let na = r.count_of(32)?;
                if !(2..=MAX_KEYS).contains(&na) {
                    return None;
                }
                let admin_keys = (0..na).map(|_| r.arr()).collect::<Option<Vec<Key>>>()?;
                let ng2 = r.count_of(32)?;
                if ng2 > MAX_KEYS {
                    return None;
                }
                let guardian_keys = (0..ng2).map(|_| r.arr()).collect::<Option<Vec<Key>>>()?;
                if !valid_sorted_key_set(&admin_keys, 2) || !valid_sorted_key_set(&guardian_keys, 0) {
                    return None;
                }
                let approvals = r.u32()?;
                let cancellations = r.u32()?;
                let ready_ms = if r.bool()? { Some(r.u64()?) } else { None };
                Some(PendingKeyRotation {
                    serial,
                    expires_ms,
                    admin_keys,
                    guardian_keys,
                    approvals,
                    cancellations,
                    ready_ms,
                })
            } else {
                None
            };
            (g, rot)
        } else {
            (keys.clone(), None)
        };
        let mut queue = Self::with_guardians(&keys, &guardians)?;
        queue.next_serial = r.u64()?;
        let mask = u32::MAX >> (32 - n);
        if let Some(rot) = pending_rotation {
            if rot.serial >= queue.next_serial
                || (rot.approvals | rot.cancellations) & !mask != 0
                || rot.approvals == 0
                || rot.cancellations.count_ones() >= queue.threshold()
                || (rot.approvals.count_ones() >= queue.threshold()) != rot.ready_ms.is_some()
            {
                return None;
            }
            queue.pending_rotation = Some(rot);
        }
        let count = r.count()?;
        if count > MAX_ENTRIES {
            return None;
        }
        let mut serials = BTreeSet::new();
        if let Some(rot) = &queue.pending_rotation {
            serials.insert(rot.serial);
        }
        for _ in 0..count {
            let proposal = Arc::new(Proposal::decode(r.bytes()?)?);
            let approvals = r.u32()?;
            let cancellations = r.u32()?;
            let phase = match r.u8()? {
                0 => Phase::Voting,
                1 => Phase::Waiting(r.u64()?),
                2 => Phase::Scheduled(r.u64()?),
                _ => return None,
            };
            let scheduled_after_rotation = matches!(phase, Phase::Scheduled(_)) && approvals == 0;
            if proposal.serial >= queue.next_serial
                || !serials.insert(proposal.serial)
                || (approvals | cancellations) & !mask != 0
                || (approvals == 0 && !scheduled_after_rotation)
                || cancellations.count_ones() >= queue.threshold()
                || (!scheduled_after_rotation
                    && (approvals.count_ones() >= queue.threshold()) == (phase == Phase::Voting))
                || (phase != Phase::Voting
                    && matches!(phase, Phase::Scheduled(_))
                        != matches!(proposal.action, ChainInput::Notice { .. }))
            {
                return None;
            }
            queue.pending.insert(
                proposal.id(),
                Entry {
                    proposal,
                    approvals,
                    cancellations,
                    phase,
                },
            );
        }
        (r.done() && queue.encode() == data).then_some(queue)
    }
}

fn still_scheduled(kernel: &State, proposal: &Proposal) -> bool {
    match proposal.action {
        ChainInput::Notice {
            change:
                Change::RulesUpgrade {
                    rules_version,
                    height,
                },
            ..
        } => kernel
            .pending_upgrade
            .is_some_and(|u| u.rules_version == rules_version && u.height == height),
        ChainInput::Notice { change, epoch } => kernel
            .notices
            .iter()
            .any(|n| n.change == change && n.epoch == epoch),
        _ => false,
    }
}

fn notice_due(kernel: &State, proposal: &Proposal, time_ms: u64) -> bool {
    match proposal.action {
        ChainInput::Notice {
            change: Change::RulesUpgrade { .. },
            ..
        } => kernel
            .pending_upgrade
            .is_some_and(|u| u.due(kernel.height.saturating_add(1), kernel.time_ms)),
        ChainInput::Notice { epoch, .. } => kernel.params.epoch_at(time_ms) >= epoch,
        _ => false,
    }
}
