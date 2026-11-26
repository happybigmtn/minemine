//! Quorum custody for ordinary MINE, bridged assets, and genesis vesting beneficiaries (D-489, D-505).

use crate::num::{part, Amount};
use crate::state::BridgeIssuerMode;
use crate::types::{business_ids, AssetId, BusinessId, StakeToken};
use crate::{AccountId, Effect, Refusal, State, MINE};

const MAX_SIGNERS: usize = 16;
const MAX_DESTINATIONS: usize = 64;
/// One UTC day in milliseconds.
pub const DAY_MS: u64 = 86_400_000;
/// Mandatory minimum time between approval and execution of `Action::Rotate` in `Slot::Main` (48h, D-505).
pub const ROTATE_DELAY_MS: u64 = 48 * 3_600_000;
/// Minimum time between approval and execution of guardian recovery (7 days).
pub const RECOVERY_DELAY_MS: u64 = 7 * DAY_MS;
/// Minimum active proposal expiry window beyond required timelock delay (15 minutes, D-505).
pub const MIN_PROPOSAL_MS: u64 = 15 * 60_000;
/// Maximum active proposal expiry window beyond required timelock delay (24 hours, D-505).
pub const MAX_PROPOSAL_MS: u64 = 24 * 3_600_000;
/// Maximum permitted transfer timelock delay in a policy (30 days).
pub const MAX_TIMELOCK_MS: u64 = 30 * DAY_MS;
/// D-489 large-transfer timelock threshold (`1_000_000 MINE`).
pub const D489_TIMELOCK_THRESHOLD: Amount = 1_000_000 * MINE;
/// D-489 treasury UTC-day spend cap in basis points (`200` = 2%).
pub const D489_TREASURY_DAY_LIMIT_BPS: u16 = 200;

/// An ordered set of Ed25519 keys and the approvals it requires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quorum {
    /// Strictly ascending public keys.
    pub signers: Vec<AccountId>,
    /// Minimum distinct approvals.
    pub threshold: u8,
}

impl Quorum {
    pub(crate) fn valid(&self) -> bool {
        self.threshold > 0
            && usize::from(self.threshold) <= self.signers.len()
            && ordered(&self.signers, MAX_SIGNERS)
    }

    pub(crate) fn bit(&self, actor: AccountId) -> Result<u16, Refusal> {
        self.signers
            .binary_search(&actor)
            .map(|i| 1 << i)
            .map_err(|_| Refusal::NotAllowed)
    }

    pub(crate) fn met(&self, approvals: u16) -> bool {
        approvals.count_ones() >= u32::from(self.threshold)
    }
}

fn ordered(keys: &[AccountId], max: usize) -> bool {
    keys.len() <= max && keys.windows(2).all(|p| p[0] < p[1])
}

/// Additional restrictions fixed at account creation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// Threshold amount and delay in milliseconds for larger transfers.
    pub timelock: Option<(Amount, u64)>,
    /// Maximum ordinary MINE sent in a mining epoch.
    pub epoch_limit: Option<Amount>,
    /// Maximum fraction of the vault's balance spendable in one UTC day, in basis points (`Some(200)` = 2%, D-505).
    pub day_limit_bps: Option<u16>,
    /// Strictly ascending destinations. Empty permits every destination.
    pub destinations: Vec<AccountId>,
    /// Separate quorum that can recover the main signer set.
    pub guardians: Option<Quorum>,
}

/// Initial configuration committed by the custody address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Main quorum.
    pub main: Quorum,
    /// Transfer and recovery restrictions.
    pub policy: Policy,
    /// Public, caller-supplied address salt.
    pub salt: [u8; 32],
}

impl Config {
    /// Canonical D-489 Investors custody configuration: 3-of-5 main quorum, >1M MINE 48h timelock,
    /// and 3-of-5 disjoint guardian quorum with 7-day recovery delay.
    ///
    /// Under D-436, Investors receive 30% (`300M MINE`) lockstep-vested into this vault and may
    /// stake vested `MINE` into `veMINE` (`1–60` months), extend locks, claim `veMINE`/`veDROP`
    /// fee revenue, and withdraw upon expiry via quorum proposals.
    pub fn d489_investors(
        signers: [AccountId; 5],
        guardians: [AccountId; 5],
        salt: [u8; 32],
    ) -> Result<Self, Refusal> {
        build_d489(&signers, 3, &guardians, 3, None, salt)
    }

    /// Canonical D-489 Team custody configuration: 3-of-5 main quorum, >1M MINE 48h timelock,
    /// and 3-of-5 disjoint guardian quorum with 7-day recovery delay.
    ///
    /// Under D-436, Team receives 30% (`300M MINE`) lockstep-vested into this vault, may stake
    /// vested `MINE` into `veMINE` (`1–60` months) via quorum proposals, and may transfer the
    /// remainder to ordinary Team agent fleet wallets (NOT in `ProjectKeys::bots`) which play
    /// games and earn drop tokens, `veDROP`, and `veMINE` identically to any ordinary player.
    pub fn d489_team(
        signers: [AccountId; 5],
        guardians: [AccountId; 5],
        salt: [u8; 32],
    ) -> Result<Self, Refusal> {
        build_d489(&signers, 3, &guardians, 3, None, salt)
    }

    /// Canonical D-489 Treasury custody configuration: 4-of-7 main quorum, >1M MINE 48h timelock,
    /// 2% UTC-day spend cap (`day_limit_bps = Some(200)`), and 3-of-5 disjoint guardian quorum
    /// with 7-day recovery delay.
    pub fn d489_treasury(
        signers: [AccountId; 7],
        guardians: [AccountId; 5],
        salt: [u8; 32],
    ) -> Result<Self, Refusal> {
        build_d489(
            &signers,
            4,
            &guardians,
            3,
            Some(D489_TREASURY_DAY_LIMIT_BPS),
            salt,
        )
    }

    /// Derives the 32-byte address from the full initial configuration.
    pub fn address(&self) -> AccountId {
        let mut bytes = b"draupnir/custody/address/v1".to_vec();
        bytes.extend(self.bytes());
        AccountId(crate::art_hash::sha256(&bytes))
    }

    /// Returns the canonical configuration encoding.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = self.salt.to_vec();
        put_quorum(&mut out, &self.main);
        match self.policy.timelock {
            None => out.push(0),
            Some((above, delay)) => {
                out.push(1);
                out.extend(above.to_be_bytes());
                out.extend(delay.to_be_bytes());
            }
        }
        match self.policy.epoch_limit {
            None => out.push(0),
            Some(limit) => {
                out.push(1);
                out.extend(limit.to_be_bytes());
            }
        }
        match self.policy.day_limit_bps {
            None => out.push(0),
            Some(bps) => {
                out.push(1);
                out.extend(bps.to_be_bytes());
            }
        }
        put_keys(&mut out, &self.policy.destinations);
        match &self.policy.guardians {
            None => out.push(0),
            Some(guardians) => {
                out.push(1);
                put_quorum(&mut out, guardians);
            }
        }
        out
    }
}

fn build_d489(
    signers: &[AccountId],
    threshold: u8,
    guardians: &[AccountId],
    guardian_threshold: u8,
    day_limit_bps: Option<u16>,
    salt: [u8; 32],
) -> Result<Config, Refusal> {
    let main = Quorum {
        signers: signers.to_vec(),
        threshold,
    };
    let guard = Quorum {
        signers: guardians.to_vec(),
        threshold: guardian_threshold,
    };
    if !main.valid()
        || !guard.valid()
        || main.signers.iter().any(|k| guard.signers.contains(k))
    {
        return Err(Refusal::CustodyConfig);
    }
    Ok(Config {
        main,
        policy: Policy {
            timelock: Some((D489_TIMELOCK_THRESHOLD, ROTATE_DELAY_MS)),
            epoch_limit: None,
            day_limit_bps,
            destinations: Vec::new(),
            guardians: Some(guard),
        },
        salt,
    })
}

fn put_keys(out: &mut Vec<u8>, keys: &[AccountId]) {
    out.push(keys.len() as u8);
    for key in keys {
        out.extend(key.0);
    }
}

fn put_quorum(out: &mut Vec<u8>, quorum: &Quorum) {
    out.push(quorum.threshold);
    put_keys(out, &quorum.signers);
}

/// An action authorized by a custody proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Send an asset (`AssetId::MINE` or bridged external asset) to a destination.
    Transfer {
        /// Asset to transfer.
        asset: AssetId,
        /// Destination account.
        to: AccountId,
        /// Amount to transfer.
        amount: Amount,
    },
    /// Replace the main signer set and threshold (enforces mandatory 48h timelock in `Slot::Main`).
    Rotate(Quorum),
    /// Stake custody funds into vote-escrow (`veMINE` / `veDROP`, D-436) or legacy MINE staking.
    ///
    /// When `fee_router_enabled` is active, locks `amount > 0` of `AssetId::MINE` or
    /// `AssetId::product(...)` for `months` (`1..=max_months`), or extends an existing VE lock
    /// when `amount == 0`.
    Stake {
        /// Asset to stake (`AssetId::MINE` or `AssetId::product(...)`).
        asset: AssetId,
        /// Amount to stake (`0` extends an existing VE lock without adding principal).
        amount: Amount,
        /// Lock term in months (`1..=max_months` for VE staking).
        months: u8,
    },
    /// Withdraw an expired vote-escrow position (`veMINE` / `veDROP`) or give notice to unstake
    /// legacy MINE staking.
    Unstake {
        /// Asset to unstake (`AssetId::MINE` or `AssetId::product(...)`).
        asset: AssetId,
        /// Amount to unstake (`0` or exact locked principal for VE expiry withdrawal).
        amount: Amount,
    },
    /// Claim accrued `veMINE` / `veDROP` fee revenue or legacy product/house fees into the vault.
    ClaimFees {
        /// Asset whose fees are claimed (`AssetId::MINE` or `AssetId::product(...)`).
        asset: AssetId,
    },
}

impl Action {
    /// Returns the canonical action encoding.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Transfer { asset, to, amount } => {
                out.push(0);
                out.extend(asset.0.to_be_bytes());
                out.extend(to.0);
                out.extend(amount.to_be_bytes());
            }
            Self::Rotate(quorum) => {
                out.push(1);
                put_quorum(&mut out, quorum);
            }
            Self::Stake {
                asset,
                amount,
                months,
            } => {
                out.push(2);
                out.extend(asset.0.to_be_bytes());
                out.extend(amount.to_be_bytes());
                out.push(*months);
            }
            Self::Unstake { asset, amount } => {
                out.push(3);
                out.extend(asset.0.to_be_bytes());
                out.extend(amount.to_be_bytes());
            }
            Self::ClaimFees { asset } => {
                out.push(4);
                out.extend(asset.0.to_be_bytes());
            }
        }
        out
    }
}

/// A custody account's two independent proposal slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Main quorum can propose transfers, staking, fee claims, or 48h-timelocked rotations.
    Main = 0,
    /// Guardian quorum can propose 7-day-delayed rotation only.
    Recovery = 1,
}

/// The exact proposal authorized by a signer's transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProposalId {
    /// Custody account.
    pub account: AccountId,
    /// Proposal slot.
    pub slot: Slot,
    /// Account-wide proposal sequence.
    pub nonce: u64,
    /// Commitment to these coordinates, expiry and action.
    pub digest: [u8; 32],
}

/// Transactions submitted through signers' own Ed25519 accounts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// Register an account under its derived address.
    Create(Config),
    /// Store an action and count the proposer's approval.
    Propose {
        /// Custody account.
        account: AccountId,
        /// Proposal slot.
        slot: Slot,
        /// Expected next proposal nonce.
        nonce: u64,
        /// Exclusive upper bound on block time in milliseconds.
        expires_ms: u64,
        /// Proposed action.
        action: Action,
    },
    /// Record a distinct approval.
    Approve(ProposalId),
    /// Withdraw the signer's prior approval before execution (clears `ready_ms` if quorum drops).
    WithdrawApproval(ProposalId),
    /// Apply an approved, ready action.
    Execute(ProposalId),
    /// Cast a main-quorum cancellation vote in either slot.
    Cancel(ProposalId),
}

/// On-chain proposal state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    /// Proposal nonce.
    pub nonce: u64,
    /// Exclusive block-time expiry.
    pub expires_ms: u64,
    /// Proposed action.
    pub action: Action,
    /// Approval bits in slot-quorum order.
    pub approvals: u16,
    /// Cancellation bits in main-quorum order.
    pub cancellations: u16,
    /// Earliest possible execution time after approval.
    pub ready_ms: Option<u64>,
}

fn hex_short(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(16);
    for b in &bytes[..8] {
        use core::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

impl Proposal {
    /// Derives the identity approvals, execution and cancellation must name.
    pub fn id(&self, account: AccountId, slot: Slot) -> ProposalId {
        let mut bytes = b"draupnir/custody/proposal/v1".to_vec();
        bytes.extend(account.0);
        bytes.push(slot as u8);
        bytes.extend(self.nonce.to_be_bytes());
        bytes.extend(self.expires_ms.to_be_bytes());
        bytes.extend(self.action.bytes());
        ProposalId {
            account,
            slot,
            nonce: self.nonce,
            digest: crate::art_hash::sha256(&bytes),
        }
    }

    /// Deterministic human-readable clear-signing summary for hardware/wallet verification (D-505).
    pub fn clear_sign_summary(&self, account: AccountId, slot: Slot) -> String {
        let id = self.id(account, slot);
        let slot_str = match slot {
            Slot::Main => "Main",
            Slot::Recovery => "Recovery",
        };
        let action_str = match &self.action {
            Action::Transfer { asset, to, amount } => format!(
                "Transfer asset={} amount={} to={}",
                asset.0,
                amount,
                hex_short(&to.0)
            ),
            Action::Rotate(q) => format!(
                "Rotate threshold={}/{}",
                q.threshold,
                q.signers.len()
            ),
            Action::Stake {
                asset,
                amount,
                months,
            } => format!("Stake asset={} amount={} months={}", asset.0, amount, months),
            Action::Unstake { asset, amount } => {
                format!("Unstake asset={} amount={}", asset.0, amount)
            }
            Action::ClaimFees { asset } => format!("ClaimFees asset={}", asset.0),
        };
        format!(
            "Custody[{slot_str}] vault={} nonce={} expires_ms={} digest={} :: {action_str}",
            hex_short(&account.0),
            self.nonce,
            self.expires_ms,
            hex_short(&id.digest),
        )
    }
}

/// The certified state of a custody account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Custody {
    /// Original policy and salt, with the current main quorum.
    pub config: Config,
    /// Next proposal nonce, preserved across rotations.
    pub next_nonce: u64,
    /// Main and recovery proposals, in that order.
    pub proposals: [Option<Proposal>; 2],
    /// Mining epoch in which spending was counted.
    pub spend_epoch: u64,
    /// Amount sent in the recorded mining epoch.
    pub spent: Amount,
    /// UTC day (`time_ms / DAY_MS`) in which daily spending was counted (D-505).
    pub spend_day: u64,
    /// Amount sent in `spend_day` (D-505).
    pub day_spent: Amount,
}

/// Optional custody configurations fixed at genesis.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GenesisCustody {
    /// Investor allocation beneficiary.
    pub investors: Option<Config>,
    /// Team allocation beneficiary.
    pub team: Option<Config>,
    /// Treasury receipts beneficiary.
    pub treasury: Option<Config>,
}

fn check_d489_vault(
    cfg: &Config,
    expected_threshold: u8,
    expected_signers: usize,
    expected_day_limit_bps: Option<u16>,
) -> Result<AccountId, &'static str> {
    if !cfg.main.valid()
        || cfg.main.threshold != expected_threshold
        || cfg.main.signers.len() != expected_signers
    {
        return Err("invalid main quorum threshold or signer count for D-489");
    }
    let Some(guardians) = &cfg.policy.guardians else {
        return Err("D-489 requires a recovery guardian quorum");
    };
    if !guardians.valid() || guardians.threshold != 3 || guardians.signers.len() != 5 {
        return Err("D-489 requires a 3-of-5 recovery guardian quorum");
    }
    if cfg
        .main
        .signers
        .iter()
        .any(|k| guardians.signers.contains(k))
    {
        return Err("D-489 guardian signers must be disjoint from main signers");
    }
    if cfg.policy.timelock != Some((D489_TIMELOCK_THRESHOLD, ROTATE_DELAY_MS)) {
        return Err("D-489 requires 48h timelock above 1,000,000 MINE");
    }
    if cfg.policy.day_limit_bps != expected_day_limit_bps {
        return Err("invalid D-489 UTC-day spend cap policy");
    }
    Ok(cfg.address())
}

impl GenesisCustody {
    /// Enforces all D-489 mainnet custody invariants across Investors (`3-of-5`), Team (`3-of-5`),
    /// and Treasury (`4-of-7`, 2% UTC-day cap), each with a disjoint `3-of-5` guardian quorum and
    /// 48h >1M MINE timelock (`D-489` / `D-507`).
    pub fn verify_d489_mainnet(&self, treasury_key: AccountId) -> Result<(), &'static str> {
        let Some(investors) = &self.investors else {
            return Err("mainnet genesis requires D-489 investors custody vault");
        };
        let Some(team) = &self.team else {
            return Err("mainnet genesis requires D-489 team custody vault");
        };
        let Some(treasury) = &self.treasury else {
            return Err("mainnet genesis requires D-489 treasury custody vault");
        };

        let inv_id = check_d489_vault(investors, 3, 5, None)?;
        let team_id = check_d489_vault(team, 3, 5, None)?;
        let treas_id = check_d489_vault(treasury, 4, 7, Some(D489_TREASURY_DAY_LIMIT_BPS))?;

        if treas_id != treasury_key {
            return Err("D-489 treasury custody address does not match project_keys.treasury");
        }
        if inv_id == team_id || inv_id == treas_id || team_id == treas_id {
            return Err("D-489 custody vault addresses must be distinct");
        }
        let vault_ids = [inv_id, team_id, treas_id];
        for cfg in [investors, team, treasury] {
            let guardians = cfg.policy.guardians.as_ref().expect("checked above");
            if cfg
                .main
                .signers
                .iter()
                .chain(guardians.signers.iter())
                .any(|k| vault_ids.contains(k))
            {
                return Err("D-489 signer or guardian cannot reuse a vault address");
            }
        }
        Ok(())
    }
}

/// An observable custody transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Account registered.
    Created,
    /// Proposal filed and first approval counted.
    Proposed(ProposalId),
    /// A distinct approval was recorded.
    Approved(ProposalId),
    /// A signer withdrew a prior approval before execution (D-505).
    ApprovalWithdrawn(ProposalId),
    /// A cancellation vote was recorded without reaching quorum.
    Vetoed(ProposalId),
    /// The main quorum canceled a proposal.
    Canceled(ProposalId),
    /// Rotation replaced the main quorum and cleared both slots.
    Rotated(ProposalId),
    /// Transfer sent an asset (`AssetId::MINE` or bridged external asset).
    Sent(ProposalId, AccountId, Amount),
    /// Custody funds were staked.
    Staked(ProposalId, AssetId, Amount, u8),
    /// Custody unstake notice was recorded.
    Unstaked(ProposalId, AssetId, Amount),
    /// Accrued protocol fees/rewards were claimed into the custody account.
    FeesClaimed(ProposalId, AssetId),
}

impl State {
    /// Whether the genesis opted into the custody transaction family.
    pub fn custody_enabled(&self) -> bool {
        self.custody_beneficiaries.iter().any(Option::is_some)
    }

    /// Registers configured custodians before any blocks and directs releases to them.
    pub fn install_genesis_custody(&mut self, config: &GenesisCustody) -> Result<(), Refusal> {
        if self.height != 0 || !self.custody.is_empty() {
            return Err(Refusal::NotAllowed);
        }
        let configs = [&config.investors, &config.team, &config.treasury];
        let ids = configs.map(|c| c.as_ref().map(Config::address));
        for (i, c) in configs.into_iter().enumerate() {
            if let (Some(c), Some(id)) = (c, ids[i]) {
                if ids[..i].contains(&Some(id)) {
                    return Err(Refusal::AccountExists);
                }
                if i == 2 && id != self.params.keys.treasury {
                    return Err(Refusal::CustodyConfig);
                }
                validate_config(self, id, c, i == 2)?;
                if c.main
                    .signers
                    .iter()
                    .chain(c.policy.guardians.iter().flat_map(|g| &g.signers))
                    .any(|key| ids.contains(&Some(*key)))
                {
                    return Err(Refusal::CustodyConfig);
                }
            }
        }
        for c in configs.into_iter().flatten() {
            register(self, c.address(), c);
        }
        self.custody_beneficiaries = ids;
        Ok(())
    }
}

fn validate_config(s: &State, id: AccountId, c: &Config, treasury: bool) -> Result<(), Refusal> {
    if s.custody.contains_key(&id)
        || (s.is_project_key(&id) && !treasury)
        || s.places.contains(&crate::PlaceHolder::Outsider(id))
        || s.accounts.get(&id).is_some_and(|account| {
            let mut balance_only = account.clone();
            balance_only.mine = 0;
            balance_only.lane.received = 0;
            balance_only.lane.received_epoch = 0;
            balance_only.born_day = 0;
            balance_only.credits_day = 0;
            balance_only != crate::Account::default()
        })
    {
        return Err(Refusal::AccountExists);
    }
    let p = &c.policy;
    if !valid_main(s, id, &c.main, p)
        || !ordered(&p.destinations, MAX_DESTINATIONS)
        || p.timelock
            .is_some_and(|(_, delay)| delay == 0 || delay >= MAX_TIMELOCK_MS)
        || p.day_limit_bps
            .is_some_and(|bps| bps == 0 || bps > 10_000)
        || p.guardians.as_ref().is_some_and(|g| {
            !g.valid()
                || g.signers
                    .iter()
                    .any(|key| *key == id || s.is_service_key(key) || s.custody.contains_key(key))
        })
    {
        return Err(Refusal::CustodyConfig);
    }
    Ok(())
}

fn valid_main(s: &State, id: AccountId, main: &Quorum, policy: &Policy) -> bool {
    main.valid()
        && main.signers.iter().all(|key| {
            *key != id
                && !s.is_service_key(key)
                && !s.custody.contains_key(key)
                && policy
                    .guardians
                    .as_ref()
                    .is_none_or(|g| !g.signers.contains(key))
        })
}

fn register(s: &mut State, id: AccountId, config: &Config) {
    s.account(id);
    s.custody.insert(
        id,
        Custody {
            config: config.clone(),
            next_nonce: 0,
            proposals: [None, None],
            spend_epoch: 0,
            spent: 0,
            spend_day: 0,
            day_spent: 0,
        },
    );
}

pub(crate) fn required_delay(vault: &Custody, slot: Slot, action: &Action) -> u64 {
    match (slot, action) {
        (Slot::Recovery, _) => RECOVERY_DELAY_MS,
        (Slot::Main, Action::Rotate(_)) => ROTATE_DELAY_MS,
        (
            Slot::Main,
            Action::Transfer {
                asset: AssetId::MINE,
                amount,
                ..
            },
        ) => vault
            .config
            .policy
            .timelock
            .filter(|(above, _)| amount > above)
            .map_or(0, |(_, delay)| delay),
        (Slot::Main, Action::Transfer { asset, .. }) if *asset != AssetId::MINE => vault
            .config
            .policy
            .timelock
            .map_or(0, |(_, delay)| delay),
        _ => 0,
    }
}

/// Validates that `expires_ms` falls within `[now + delay + 15m, now + delay + 24h]` (D-505).
pub(crate) fn validate_proposal_expiry(
    now: u64,
    expires_ms: u64,
    delay: u64,
) -> Result<(), Refusal> {
    let span = expires_ms.checked_sub(now).ok_or(Refusal::CustodyProposal)?;
    let min_span = delay
        .checked_add(MIN_PROPOSAL_MS)
        .ok_or(Refusal::CustodyProposal)?;
    let max_span = delay
        .checked_add(MAX_PROPOSAL_MS)
        .ok_or(Refusal::CustodyProposal)?;
    if span < min_span || span > max_span {
        return Err(Refusal::CustodyProposal);
    }
    Ok(())
}

/// Returns `true` iff `action` is permitted in `slot` (`Slot::Recovery` allows `Rotate` only).
pub(crate) fn check_slot_action_permitted(slot: Slot, action: &Action) -> bool {
    matches!(
        (slot, action),
        (Slot::Main, _) | (Slot::Recovery, Action::Rotate(_))
    )
}

/// Enforces the UTC-day spend cap (`day_limit_bps` of `vault_balance`) and returns `next_day`.
pub(crate) fn check_day_limit(
    prev_day_spent: Amount,
    amount: Amount,
    vault_balance: Amount,
    day_limit_bps: Option<u16>,
) -> Result<Amount, Refusal> {
    let next_day = prev_day_spent
        .checked_add(amount)
        .ok_or(Refusal::OverLimit)?;
    if let Some(bps) = day_limit_bps {
        let cap = part(vault_balance, u32::from(bps));
        if next_day > cap {
            return Err(Refusal::OverLimit);
        }
    }
    Ok(next_day)
}

/// Checks that a proposal slot holds a live, non-expired proposal matching `nonce`.
pub(crate) fn check_proposal_live(
    slot: &Option<Proposal>,
    nonce: u64,
    now: u64,
) -> Result<&Proposal, Refusal> {
    slot.as_ref()
        .filter(|p| p.nonce == nonce && now < p.expires_ms)
        .ok_or(Refusal::CustodyProposal)
}

/// Records one distinct signer approval on `proposal`.
pub(crate) fn apply_approval(
    q: &Quorum,
    proposal: &mut Proposal,
    actor: AccountId,
) -> Result<(), Refusal> {
    let bit = q.bit(actor)?;
    if proposal.approvals & bit != 0 {
        return Err(Refusal::CustodyProposal);
    }
    proposal.approvals |= bit;
    Ok(())
}

/// Withdraws a prior signer approval and clears `ready_ms` if quorum drops below threshold.
pub(crate) fn apply_withdraw(
    q: &Quorum,
    proposal: &mut Proposal,
    actor: AccountId,
) -> Result<(), Refusal> {
    let bit = q.bit(actor)?;
    if proposal.approvals & bit == 0 {
        return Err(Refusal::CustodyProposal);
    }
    proposal.approvals &= !bit;
    if !q.met(proposal.approvals) {
        proposal.ready_ms = None;
    }
    Ok(())
}

pub(crate) fn apply(
    s: &mut State,
    actor: AccountId,
    call: &Call,
    item: u32,
    effects: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.custody_enabled() {
        return Err(Refusal::NotAllowed);
    }
    let (account, change) = match call {
        Call::Create(config) => {
            let id = config.address();
            validate_config(s, id, config, false)?;
            register(s, id, config);
            (id, Change::Created)
        }
        Call::Propose {
            account,
            slot,
            nonce,
            expires_ms,
            action,
        } => {
            let vault = s.custody.get(account).ok_or(Refusal::NoAccount)?;
            let now = s.time_ms;
            if vault.next_nonce != *nonce
                || vault.proposals[*slot as usize]
                    .as_ref()
                    .is_some_and(|p| now < p.expires_ms)
            {
                return Err(Refusal::CustodyProposal);
            }
            let bit = quorum(vault, *slot)?.bit(actor)?;
            if !check_slot_action_permitted(*slot, action) {
                return Err(Refusal::CustodyConfig);
            }
            match action {
                Action::Transfer { asset, to, amount } => {
                    check_transfer(vault, *account, *asset, *to, *amount)?;
                }
                Action::Rotate(main) if valid_main(s, *account, main, &vault.config.policy) => {}
                Action::Stake {
                    asset,
                    amount,
                    months,
                } => {
                    if s.params.fee_router_enabled {
                        let Some(token) = StakeToken::from_asset(*asset) else {
                            return Err(Refusal::NotAllowed);
                        };
                        if *months == 0 || *months > s.params.max_months {
                            return Err(Refusal::BadTerm);
                        }
                        if *amount == 0 && !s.ve_locks.contains_key(&(token, *account)) {
                            return Err(Refusal::ZeroAmount);
                        }
                    } else {
                        if *asset != AssetId::MINE {
                            return Err(Refusal::NotAllowed);
                        }
                        if *amount == 0 {
                            return Err(Refusal::ZeroAmount);
                        }
                        if *months > s.params.max_months {
                            return Err(Refusal::BadTerm);
                        }
                    }
                }
                Action::Unstake { asset, amount } => {
                    if s.params.fee_router_enabled {
                        let Some(token) = StakeToken::from_asset(*asset) else {
                            return Err(Refusal::NotAllowed);
                        };
                        if *amount == 0 && !s.ve_locks.contains_key(&(token, *account)) {
                            return Err(Refusal::ZeroAmount);
                        }
                    } else {
                        if *asset != AssetId::MINE {
                            return Err(Refusal::NotAllowed);
                        }
                        if *amount == 0 {
                            return Err(Refusal::ZeroAmount);
                        }
                    }
                }
                Action::ClaimFees { asset } => {
                    if StakeToken::from_asset(*asset).is_none()
                        && (asset.0 < 100 || asset.0 >= 1000)
                    {
                        return Err(Refusal::NotAllowed);
                    }
                }
                Action::Rotate(_) => return Err(Refusal::CustodyConfig),
            }
            // Enforce 15 min – 24 h active proposal expiry window beyond required delay (D-505).
            let delay = required_delay(vault, *slot, action);
            validate_proposal_expiry(now, *expires_ms, delay)?;
            let mut proposal = Proposal {
                nonce: *nonce,
                expires_ms: *expires_ms,
                action: action.clone(),
                approvals: bit,
                cancellations: 0,
                ready_ms: None,
            };
            ready(vault, *slot, &mut proposal, now)?;
            let id = proposal.id(*account, *slot);
            let vault = s.custody.get_mut(account).ok_or(Refusal::NoAccount)?;
            vault.next_nonce = nonce.checked_add(1).ok_or(Refusal::BadNonce)?;
            vault.proposals[*slot as usize] = Some(proposal);
            (*account, Change::Proposed(id))
        }
        Call::Approve(id)
        | Call::WithdrawApproval(id)
        | Call::Execute(id)
        | Call::Cancel(id) => (id.account, advance(s, actor, call, *id, effects)?),
    };
    effects.push(Effect::Custody {
        item,
        account,
        change,
    });
    Ok(())
}

fn quorum(vault: &Custody, slot: Slot) -> Result<&Quorum, Refusal> {
    match slot {
        Slot::Main => Ok(&vault.config.main),
        Slot::Recovery => vault
            .config
            .policy
            .guardians
            .as_ref()
            .ok_or(Refusal::NotAllowed),
    }
}

pub(crate) fn ready(
    vault: &Custody,
    slot: Slot,
    proposal: &mut Proposal,
    now: u64,
) -> Result<(), Refusal> {
    if proposal.ready_ms.is_none() {
        let delay = required_delay(vault, slot, &proposal.action);
        let at = now.checked_add(delay).ok_or(Refusal::CustodyProposal)?;
        if at >= proposal.expires_ms {
            return Err(Refusal::CustodyProposal);
        }
        if quorum(vault, slot)?.met(proposal.approvals) {
            proposal.ready_ms = Some(at);
        }
    }
    Ok(())
}

fn check_transfer(
    vault: &Custody,
    from: AccountId,
    _asset: AssetId,
    to: AccountId,
    amount: Amount,
) -> Result<(), Refusal> {
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if from == to {
        return Err(Refusal::SelfTransfer);
    }
    let destinations = &vault.config.policy.destinations;
    if !destinations.is_empty() && destinations.binary_search(&to).is_err() {
        return Err(Refusal::NotAllowed);
    }
    Ok(())
}

fn advance(
    s: &mut State,
    actor: AccountId,
    call: &Call,
    id: ProposalId,
    fx: &mut Vec<Effect>,
) -> Result<Change, Refusal> {
    let i = id.slot as usize;
    let vault = s.custody.get(&id.account).ok_or(Refusal::NoAccount)?;
    let base_prop = check_proposal_live(&vault.proposals[i], id.nonce, s.time_ms)?;
    if base_prop.id(id.account, id.slot) != id {
        return Err(Refusal::CustodyProposal);
    }
    let mut proposal = base_prop.clone();
    let mut slot = None;
    let mut spent = None;
    let mut day_spent_update = None;
    let mut rotated = None;
    let change = match call {
        Call::Approve(_) => {
            apply_approval(quorum(vault, id.slot)?, &mut proposal, actor)?;
            ready(vault, id.slot, &mut proposal, s.time_ms)?;
            slot = Some(proposal);
            Change::Approved(id)
        }
        Call::WithdrawApproval(_) => {
            apply_withdraw(quorum(vault, id.slot)?, &mut proposal, actor)?;
            slot = Some(proposal);
            Change::ApprovalWithdrawn(id)
        }
        Call::Cancel(_) => {
            let bit = vault.config.main.bit(actor)?;
            if proposal.cancellations & bit != 0 {
                return Err(Refusal::CustodyProposal);
            }
            proposal.cancellations |= bit;
            if vault.config.main.met(proposal.cancellations) {
                Change::Canceled(id)
            } else {
                slot = Some(proposal);
                Change::Vetoed(id)
            }
        }
        Call::Execute(_) => {
            quorum(vault, id.slot)?.bit(actor)?;
            if proposal.ready_ms.is_none_or(|at| s.time_ms < at) {
                return Err(Refusal::CustodyNotReady);
            }
            match proposal.action {
                Action::Transfer { asset, to, amount } => {
                    check_transfer(vault, id.account, asset, to, amount)?;
                    if asset == AssetId::MINE {
                        let previous = if vault.spend_epoch == s.epoch {
                            vault.spent
                        } else {
                            0
                        };
                        let total = previous.checked_add(amount).ok_or(Refusal::OverLimit)?;
                        if vault
                            .config
                            .policy
                            .epoch_limit
                            .is_some_and(|limit| total > limit)
                        {
                            return Err(Refusal::OverLimit);
                        }
                        let utc_day = s.time_ms / DAY_MS;
                        let prev_day = if vault.spend_day == utc_day {
                            vault.day_spent
                        } else {
                            0
                        };
                        let bal = s.accounts.get(&id.account).map_or(0, |a| a.mine);
                        let next_day = check_day_limit(
                            prev_day,
                            amount,
                            bal,
                            vault.config.policy.day_limit_bps,
                        )?;
                        crate::apply::check_mine_destination(s, to, amount)?;
                        s.debit_custody(id.account, amount)?;
                        s.credit(to, amount);
                        spent = Some(total);
                        day_spent_update = Some((utc_day, next_day));
                    } else {
                        if s.bridge.paused || s.bridge.issuer_mode == BridgeIssuerMode::Disabled {
                            return Err(Refusal::BridgeDisabled);
                        }
                        if s.is_service_key(&to) {
                            return Err(Refusal::NotAllowed);
                        }
                        let bal = s
                            .external_balances
                            .get(&(id.account, asset))
                            .copied()
                            .unwrap_or(0);
                        check_day_limit(0, amount, bal, vault.config.policy.day_limit_bps)?;
                        let rem = bal.checked_sub(amount).ok_or(Refusal::Insufficient)?;
                        if rem == 0 {
                            s.external_balances.remove(&(id.account, asset));
                        } else {
                            s.external_balances.insert((id.account, asset), rem);
                        }
                        let dest = s.external_balances.get(&(to, asset)).copied().unwrap_or(0);
                        let next_dest = dest.checked_add(amount).ok_or(Refusal::OverLimit)?;
                        s.external_balances.insert((to, asset), next_dest);
                    }
                    Change::Sent(id, to, amount)
                }
                Action::Rotate(main) => {
                    if !valid_main(s, id.account, &main, &vault.config.policy) {
                        return Err(Refusal::CustodyConfig);
                    }
                    rotated = Some(main);
                    Change::Rotated(id)
                }
                Action::Stake {
                    asset,
                    amount,
                    months,
                } => {
                    if s.params.fee_router_enabled {
                        let token = StakeToken::from_asset(asset).ok_or(Refusal::NotAllowed)?;
                        if amount == 0 {
                            crate::staking::ve_extend_custody(s, id.account, token, months, fx)?;
                        } else {
                            crate::staking::ve_lock_custody(
                                s, id.account, token, amount, months, false, fx,
                            )?;
                        }
                    } else {
                        if asset != AssetId::MINE {
                            return Err(Refusal::NotAllowed);
                        }
                        crate::staking::stake_custody(s, id.account, amount, months)?;
                    }
                    Change::Staked(id, asset, amount, months)
                }
                Action::Unstake { asset, amount } => {
                    let Some(token) = StakeToken::from_asset(asset) else {
                        return Err(Refusal::NotAllowed);
                    };
                    if let Some(lock) = s.ve_locks.get(&(token, id.account)).copied() {
                        if amount != 0 && amount != lock.amount {
                            return Err(Refusal::BadParam);
                        }
                        let withdrawn = lock.amount;
                        crate::staking::ve_withdraw_custody(s, id.account, token, fx)?;
                        Change::Unstaked(id, asset, withdrawn)
                    } else if asset == AssetId::MINE
                        && (s.stakes.contains_key(&id.account) || !s.params.fee_router_enabled)
                    {
                        crate::staking::unstake(s, id.account, amount)?;
                        Change::Unstaked(id, asset, amount)
                    } else {
                        return Err(Refusal::NoStake);
                    }
                }
                Action::ClaimFees { asset } => {
                    if asset == AssetId::MINE {
                        crate::staking::ve_claim_custody(s, id.account, StakeToken::Mine, fx)?;
                    } else if asset.0 >= 100 && asset.0 < 1000 {
                        let ve_claimed = if let Some(token) = StakeToken::from_asset(asset) {
                            if s.ve_locks.contains_key(&(token, id.account)) {
                                if crate::staking::pending_claimable(s, token, id.account) > 0 {
                                    crate::staking::ve_claim_custody(s, id.account, token, fx)?;
                                    true
                                } else if s.params.fee_router_enabled {
                                    return Err(Refusal::ZeroAmount);
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if !ve_claimed {
                            if asset == AssetId::product(business_ids::EDGE) {
                                crate::house::claim(s, id.account, fx)?;
                            } else {
                                crate::biz::claim(s, BusinessId(asset.0 - 100), id.account, fx)?;
                            }
                        }
                    } else {
                        return Err(Refusal::NotAllowed);
                    }
                    Change::FeesClaimed(id, asset)
                }
            }
        }
        _ => return Err(Refusal::CustodyProposal),
    };
    let vault = s.custody.get_mut(&id.account).ok_or(Refusal::NoAccount)?;
    vault.proposals[i] = slot;
    if let Some(total) = spent {
        vault.spend_epoch = s.epoch;
        vault.spent = total;
    }
    if let Some((utc_day, total_day)) = day_spent_update {
        vault.spend_day = utc_day;
        vault.day_spent = total_day;
    }
    if let Some(main) = rotated {
        vault.config.main = main;
        vault.proposals = [None, None];
    }
    Ok(change)
}
