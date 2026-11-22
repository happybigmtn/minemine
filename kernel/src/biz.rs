//! The business pools (`docs/build/BUSINESS-POOL.md`): the generalisation of the EDGE house to
//! real-world business revenue. A pool declares its whole economics in a [`PoolManifest`] and
//! keeps its MINE in five custodied compartments — user escrow, obligations' backing, claims
//! unpaid, the funded distribution vault (`committed − claimed`), and unpaid payables — none of
//! which an authority can rewrite. EDGE units are a lazy reward index exactly as `house.rs`
//! keeps them; products attach through obligations and receipts without touching the deployed
//! EDGE economy.
//!
//! The invariants C1–C10 of the spec's section 2.3 are executable in `invariants::check_biz_pool`.
//!
//! Where this module takes a decision the spec left open, or where the spec's two texts differ,
//! the choice is marked `NOTE:` and listed in the lane's commit.

use crate::{
    input::Authority,
    num::{
        add, add_wide, checked_mul_div, cmp_wide, div_rem_wide, div_rem_wide_129, mul_wide, sub,
        sub_wide,
    },
    state::State,
    store::Map,
    types::{AccountId, Asset, BusinessId, GameId, Lobby, Payee, ProductId},
    Amount, Effect, Refusal,
};

/// The index's scale, as `house.rs`'s.
pub use crate::house::SCALE;

// ---- The manifest (spec §1) ----

/// A rate `num / den` — the one way a share is stated (`HouseParams`' basis points generalised:
/// `den` is any denominator, so `book_bps` = `{num: book_bps, den: 10_000}`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    /// Numerator.
    pub num: u128,
    /// Denominator; nonzero.
    pub den: u128,
}

impl Rate {
    /// `x * num / den` rounded down, saturating at `Amount::MAX`.
    pub fn of(&self, x: Amount) -> Amount {
        checked_mul_div(x, self.num, self.den).unwrap_or(Amount::MAX)
    }
}

/// A compartment of the custody map. The leaf id is a number: products and payees are
/// identified by it, so a custody map entry says which compartment of which other pool (or the
/// pool's own) an identifier belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CompartmentId {
    /// The pool's own vault (`won` + `backing`): revenue kept for holders.
    Vault,
    /// A payable ledger entry owed to the payee `PayeeRef` this id maps to (`payables`).
    Payable,
    /// The claims compartment: settlement wins owed to the users who won them.
    Claims,
    /// The distribution vault: committed unclaimed holder income.
    Distribution,
    /// The escrow compartment: locked obligation principal.
    Escrow,
}

/// One named compartment of the pool's custody map (`manifest.custody_accounts` §1.2): the leaf
/// `id` is what a `FeeLeg`'s `PayeeRef`, a `RevenueSource`'s product, or a `PoolFund` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustodyEntry {
    /// The compartment.
    pub compartment: CompartmentId,
    /// The asset it custodies: only `Mine` exists so far.
    pub asset: Asset,
    /// Who may draw against it: the account that signs `PoolFund`/receives `Collect` flows,
    /// or none for compartments only the pool's own rules draw on.
    pub owner: Option<AccountId>,
}

/// The custody map: `id → entry`. A `PayeeRef`'s `kind` selects among this map's `Payable`
/// entries by ordinal; product ids are declared by the registry instead.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CustodyMap {
    /// The entries, in declared order.
    pub entries: Vec<CustodyEntry>,
}

/// How a leg of a settlement's revenue may be routed (spec §1.2). This is the *kind* a receipt
/// names, not the leg itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevenueSource {
    /// A settled obligation's fee legs (`settle_activity` carries them).
    ObligationFees {
        /// The product the fees belong to.
        product: ProductId,
    },
    /// The counterparty's loss is the pool's revenue (the house's `won` generalised).
    ObligationNet {
        /// The product the net belongs to.
        product: ProductId,
    },
    /// Rake credited from a live `GameId`'s rake pipeline.
    TableRake {
        /// The game.
        game: GameId,
    },
    /// A venue fee credited by the business.
    VenueFee {
        /// The venue id.
        venue: u32,
    },
    /// A direct grant into backing: funding, not revenue (spec §1.2).
    Grant,
}

/// What the ownership asset represents (spec §1.4; RAKE D7): its kind, and whether units may
/// move between accounts — `[OPEN]` (K3). No transfer path exists yet, so `transferable`
/// records intent only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnershipAsset {
    /// What units entitle to.
    pub kind: AssetKind,
    /// Whether units may transfer between accounts once a ruling lands a transfer path.
    pub transferable: bool,
}

/// The kinds an ownership asset may take (spec §1.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    /// Units entitle to distributions and may vote in governance.
    Voting,
    /// Units entitle to distributions only.
    EconomicOnly,
    /// Units represent claims on specific revenue streams.
    RevenueRights,
}

/// The basis participation is issued on (spec §1.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssuanceBasis {
    /// The expected cost of a user's activity, frozen when it is recorded — `house.rs`'s `cost`.
    ExpectedCost,
    /// The account's realised loss at settlement.
    SettledLoss,
    /// Attributed rake or fee the account's activity produced.
    AttributedRevenue,
    /// A cumulative policy curve: `issued(C) = r·min(C, f) + r·s·p/(s + p)` on the account's
    /// cumulative basis `C`, with `p = C − min(C, f)`; the curve is in `IssuanceRule::curve`.
    CumulativeCurve,
}

/// When participation is issued (spec §1.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssuanceTiming {
    /// At the obligation's acceptance, on its frozen basis.
    AtAccept,
    /// At its settlement or a revenue receipt.
    AtSettle,
    /// Booked to the next period's pending bucket: units mint as the period closes.
    AtPeriodClose,
}

/// The cumulative policy curve `r·min(C,f) + r·s·p/(s+p)` (spec §1.5); all of `r`, `f`, `s` are
/// manifest parameters. `r` is in index `SCALE` units per basis unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IssuanceCurve {
    /// The rate multiplier at `SCALE` scale.
    pub r: u128,
    /// The floor of the cumulative scale `f`.
    pub f: u128,
    /// The curve's saturation parameter `s`.
    pub s: u128,
}

impl IssuanceCurve {
    /// `issued(C) = r·min(C, f)/SCALE + (r·s·p/(s + p))/SCALE` with `p = max(0, C − f)`.
    /// Saturating: a curve that asks for more than `Amount::MAX` issues `Amount::MAX`.
    pub fn issued(&self, cum: Amount) -> Amount {
        let flat = mul_wide(self.r, cum.min(self.f));
        let flat = div_rem_wide(flat.0, flat.1, SCALE)
            .map(|(q, _)| q)
            .unwrap_or(Amount::MAX);
        let p = cum.saturating_sub(self.f.min(cum));
        if self.r == 0 || self.s == 0 || p == 0 {
            return flat;
        }
        let (lo, carry) = self.s.overflowing_add(p);
        let denominator = (u128::from(carry), lo);
        let divide = |n| {
            div_rem_wide_129(n, denominator)
                .expect("curve denominator is nonzero and its quotient fits")
        };
        // sp = q(s+p) + rem. Keep the remainder when multiplying by r.
        let (q, rem) = divide(mul_wide(self.s, p));
        let correction = if rem.0 == 0 {
            divide(mul_wide(self.r, rem.1)).0
        } else {
            // rem may be 129 bits; its complement fits in 128 bits.
            // Both high halves are 1 and rem < d, so rem.1 < denominator.1.
            // floor(r*rem/d) = r - ceil(r*(d-rem)/d).
            let gap = denominator.1 - rem.1;
            let (q, rem) = divide(mul_wide(self.r, gap));
            self.r - q - u128::from(rem != (0, 0))
        };
        let curved = add_wide(mul_wide(self.r, q), (0, correction));
        let curved = div_rem_wide(curved.0, curved.1, SCALE)
            .map(|(q, _)| q)
            .unwrap_or(Amount::MAX);
        flat.saturating_add(curved)
    }
}

/// The issuance rule (spec §1.5): timing, basis, rate, curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IssuanceRule {
    /// When units mint.
    pub timing: IssuanceTiming,
    /// What they mint on.
    pub basis: IssuanceBasis,
    /// Units per basis unit (`{num, den}`): `house.rs`'s `kappa` generalised.
    pub rate: Rate,
    /// The cumulative curve, present iff `basis == CumulativeCurve`.
    pub curve: Option<IssuanceCurve>,
}

/// The eligibility rule (spec §1.3): units issued in period `p` join the supply at the close of
/// `p + delay_closes`, so they never share the close they were minted under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EligibilityRule {
    /// Closes a unit waits before it joins the supply: `house.rs`'s one-day delay generalised.
    /// At least 1 (`manifest.check` gate 9).
    pub delay_closes: u64,
    /// Whether eligible units also require the account to hold a stake — the K3/B1 slot
    /// (RAKE D7). No eligibility gate reads it yet.
    pub staking_required: bool,
}

/// One edge of a tiered share: for the equity band starting at `from` and ending at the next
/// edge's `from` (or unbounded), `rate` of the period's earnings goes to holders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TierEdge {
    /// The equity this band begins at.
    pub from: Amount,
    /// The holders' share of earnings taken while equity is in this band.
    pub rate: Rate,
}

/// How the holders' share is computed (spec §1.7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShareRule {
    /// One rate of the period's earnings.
    Flat(Rate),
    /// Piecewise over equity, as `house.rs`'s three tiers: bands in rising `from` order.
    Tiered(Vec<TierEdge>),
}

/// When the pool's closes run (spec §1.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cadence {
    /// Every chain day, with the day's roll (`house.rs`'s cadence).
    Daily,
    /// Every `n` epochs: the period is the epoch bucket.
    Epochs(u64),
    /// Only by `PoolAdmin::Close`.
    Manual,
}

/// The distribution rule (spec §1.7): the protected floor, the share, the cadence, and the
/// least eligible supply that may share (`house::MIN_SHARING` made a manifest parameter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DistributionRule {
    /// No holder share is released that would leave the pool below this equity.
    pub floor: Amount,
    /// The share of the period's earnings the holders take.
    pub share: ShareRule,
    /// When closes run.
    pub cadence: Cadence,
    /// With less than this eligible, the holders' part stays in backing (the index and carry
    /// are untouched), as `house.rs`'s `MIN_SHARING` gate.
    pub min_sharing: u128,
}

/// The admission policy (spec §1.6): A1–A4 of `CASINO-SPEC.md` generalised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiskPolicy {
    /// Per-obligation worst case as a share of capacity `K` (A1, `book_bps`).
    pub obligation_bps: u32,
    /// The same for a product declared long-odds (A1′, `long_book_bps`).
    pub long_obligation_bps: u32,
    /// Σ new worst case per window ≤ this share of `K` (A2). One window kind is declared per
    /// product; the pool charges both the product's bucket (`biz_windows`) and the pool-wide
    /// `window_used` against it.
    pub window_bps: u32,
    /// Σ open worst case ≤ this share of `K` (A3/A4, `open_bps`).
    pub open_bps: u32,
    /// The window's length in ms.
    pub window_ms: u64,
    /// The minimum capacity `K` the pool needs to activate or admit (spec's `min_backing`).
    pub min_capacity: Amount,
}

/// How a settlement's win is paid (spec §2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimStyle {
    /// Paid at settlement, like `house.rs`'s books: funded if the pool covers it, else queued.
    AtSettle,
    /// Owed as a `FundedClaim`, claimed later by `PoolCollect`: created only fully backed and
    /// never while `queue_debt > 0`.
    DeferredFunded,
}

/// How a product attributes its rake to its participants (RAKE §2.3): declared at admission
/// with its `rules_hash` and recorded on every `RakeAttribution` it produces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum AttributionFormat {
    /// Tournaments and fixed-fee entries: the participant's actual fee, prize contribution
    /// excluded.
    Entry,
    /// Cash-style pot games: `apportion(charged, weights)` over each seat's contribution into
    /// the raked pot — poker-hu's format.
    PotWeighted,
    /// Generic buy-in games: whatever the product's pinned settlement rule computes, provided
    /// it replays from the settlement record alone.
    #[default]
    Settlement,
}

/// A product the pool admits (spec §1.8): its id, its claim style, whether it is open, and the
/// rules hash the settlement module presents under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProductEntry {
    /// The product's id.
    pub product: ProductId,
    /// How its settlements are paid.
    pub claim_style: ClaimStyle,
    /// Whether new obligations may open on it.
    pub open: bool,
    /// The rules hash the product's settlement module was qualified under.
    pub rules_hash: [u8; 32],
    /// The §2.3 rule its rake reports attribute under.
    pub attribution: AttributionFormat,
}

/// How a product joins the registry (spec §1.8).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RegistryRule {
    /// Any product the authority admits.
    #[default]
    AuthorityOnly,
    /// Only products named here may be admitted.
    Allowlist(Vec<ProductId>),
}

/// The product registry (spec §1.8): a rule and the product ids declared open for business.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProductRegistry {
    /// How products join.
    pub rule: RegistryRule,
    /// The products declared in the manifest.
    pub products: Vec<ProductId>,
}

/// The pool's lifecycle state (spec §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PoolState {
    /// Manifest recorded, no custody.
    Proposed,
    /// Gates evidence recorded; backing may be funded, no obligations.
    Qualified,
    /// Obligations admit and settle.
    Active,
    /// Admissions paused; settlements, closes, claims still run.
    AdmissionPaused,
    /// No new obligations; wind-down in progress.
    WindingDown,
    /// Terminal: claimable liabilities remain payable.
    Retired,
}

/// The lifecycle record inside the manifest (spec §1.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lifecycle {
    /// The current state.
    pub state: PoolState,
    /// The block ms of each transition (0 until reached).
    pub proposed_ms: u64,
    /// When it qualified.
    pub qualified_ms: u64,
    /// When it activated.
    pub activated_ms: u64,
}

/// What the emergency rights may do at once, without the full notice (spec §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmergencyRights {
    /// May set `AdmissionPaused` immediately and close products.
    pub may_pause_obligations: bool,
    /// May force an early wind-down (claims and closes keep running).
    pub may_wind_down: bool,
}

/// The pool's authority (spec §6.3). `admin` is the `input.rs` authority the manifest declares:
/// the kernel stores it for provenance and cannot check who raised a chain item (the same wall
/// `ChainInput::HouseGame` sits behind) — the node orders what lands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolAuthority {
    /// The declared admin authority.
    pub admin: Authority,
    /// The funding account: `PoolFund`'s signer.
    pub funder: AccountId,
    /// Epochs of notice an amendment or a wind-down must give.
    pub notice_epochs: u64,
    /// The emergency rights.
    pub emergency: EmergencyRights,
}

/// The gates evidence `Qualify` records (spec §7): three hashes. Nothing else verifies them at
/// the kernel; storing them in the ledger makes the evidence a proven leaf.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GatesEvidence {
    /// The solvency-attestation hash.
    pub solvency: [u8; 32],
    /// The product risk-assessment hash.
    pub product_risk: [u8; 32],
    /// The authority sign-off hash.
    pub authority: [u8; 32],
}

/// The whole economics of a business pool (spec §1). Every economic value lives here; the
/// kernel chooses none of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolManifest {
    /// The pool's id: `kl<business_id>` prefixes every leaf of its state.
    pub business_id: BusinessId,
    /// The version of the policy this manifest carries; 1 at proposal, +1 each amendment.
    pub policy_version: u32,
    /// Closes a policy version stays acceptable for after it is replaced (`keep_versions`).
    pub keep_versions: u32,
    /// The revenue-source kinds receipts may name.
    pub revenue_sources: Vec<RevenueSource>,
    /// The custody map.
    pub custody_accounts: CustodyMap,
    /// What the ownership asset represents.
    pub ownership_asset: OwnershipAsset,
    /// How participation units issue.
    pub issuance_rule: IssuanceRule,
    /// How issued units become eligible.
    pub eligibility_rule: EligibilityRule,
    /// How the period's earnings distribute.
    pub distribution_rule: DistributionRule,
    /// The admission gates.
    pub risk_policy: RiskPolicy,
    /// The product registry.
    pub product_registry: ProductRegistry,
    /// The lifecycle record.
    pub lifecycle: Lifecycle,
    /// The authority.
    pub authority: PoolAuthority,
}

impl PoolManifest {
    /// The static checks of spec §1 — refuse `BadParam` on any of them. Only what the kernel can
    /// check is checked; a wrong-but-well-formed manifest is the authority's own.
    pub fn check(&self, params: &crate::Params) -> Result<(), Refusal> {
        // 1: the version counts from 1.
        if self.policy_version == 0 {
            return Err(Refusal::BadParam);
        }
        // 2: every rate has a nonzero denominator.
        let rates = [
            Some(self.issuance_rule.rate),
            match self.distribution_rule.share {
                ShareRule::Flat(r) => Some(r),
                ShareRule::Tiered(_) => None,
            },
        ];
        if rates.iter().flatten().any(|r| r.den == 0)
            || match &self.distribution_rule.share {
                ShareRule::Tiered(edges) => {
                    edges
                        .iter()
                        .any(|e| e.rate.den == 0 || e.rate.num > e.rate.den)
                        || edges.windows(2).any(|w| w[0].from >= w[1].from)
                }
                ShareRule::Flat(r) => r.num > r.den,
            }
        {
            return Err(Refusal::BadParam);
        }
        // 3: the tiered share's bands rise.
        // (checked inside the same arm above)
        // 4: the curve is present iff the basis is cumulative.
        if (self.issuance_rule.basis == IssuanceBasis::CumulativeCurve)
            != self.issuance_rule.curve.is_some()
        {
            return Err(Refusal::BadParam);
        }
        // 5: the registry's declared products hold no duplicates; an allowlist names only
        // declared products? No — the allowlist names what may be admitted, and the declared
        // products are admitted at proposal. Both are sets of ids; duplicates in either are
        // malformed.
        let mut ids: Vec<ProductId> = self.product_registry.products.clone();
        if let RegistryRule::Allowlist(listed) = &self.product_registry.rule {
            ids.extend(listed.iter().copied());
        }
        let mut sorted = ids.clone();
        sorted.sort();
        if sorted.windows(2).any(|w| w[0] == w[1]) || ids.is_empty() && self.is_obliging() {
            return Err(Refusal::BadParam);
        }
        // 6: `delay_closes ≥ 1` (spec gate 9), bounded by the chain's day bound (`day` is u64;
        // any delay fits — the bound that matters is the manifest's own honesty).
        if self.eligibility_rule.delay_closes == 0 {
            return Err(Refusal::BadParam);
        }
        // 7: the cadence is well-formed.
        if let Cadence::Epochs(n) = self.distribution_rule.cadence {
            if n == 0 || n > params.day_epochs {
                return Err(Refusal::BadParam);
            }
        }
        // 8: the window is nonzero.
        if self.risk_policy.window_ms == 0 {
            return Err(Refusal::BadParam);
        }
        // 9: `notice_epochs` within the params' bound: the chain's own notices wait
        // `notice_epochs`; a pool's may not ask for more than a day of epochs.
        if self.authority.notice_epochs > params.day_epochs {
            return Err(Refusal::BadParam);
        }
        Ok(())
    }

    /// Whether the manifest obliges at all: it declares an obligation-kind revenue source, so
    /// its registry must name at least one product or allowlist entry at proposal — an obliging
    /// pool with an empty registry can never settle anything. Used only by the static check
    /// above (RAKE D6: reachable for `AuthorityOnly`, whose products may still join later by
    /// admission).
    fn is_obliging(&self) -> bool {
        self.revenue_sources.iter().any(|r| {
            matches!(
                r,
                RevenueSource::ObligationFees { .. } | RevenueSource::ObligationNet { .. }
            )
        })
    }
}

// ---- The ledger and the leaves (spec §2) ----

/// One pool's whole ledger (spec §2.1): the manifest plus the five custodied compartments and
/// the counters the invariants read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PoolLedger {
    /// The pool's manifest (spec §1).
    pub manifest: PoolManifest,
    /// MINE currently in escrow, inside obligation leaves only (C2).
    pub escrow_open: Amount,
    /// Counterparty backing held for wins (C1).
    pub backing: Amount,
    /// `FundedClaim`ed wins unpaid (C3).
    pub claims_unpaid: Amount,
    /// The distribution vault: committed for holders (C8/C10).
    pub committed: Amount,
    /// Of `committed`, already paid out by `PoolClaim`.
    pub claimed: Amount,
    /// Approved unpaid fee legs (C4).
    pub payables_unpaid: Amount,
    /// Cumulative counters (spec §2.1).
    pub allocation: Amount,
    /// Revenue ever into `backing` (C1).
    pub won: Amount,
    /// Every unit released to users and payees (C1).
    pub paid: Amount,
    /// Revenue ever routed to payees (C1).
    pub payables_in: Amount,
    /// The issue counters.
    pub issued: u128,
    /// The eligible supply S.
    pub supply: u128,
    /// The reward index (at `SCALE`).
    pub index: u128,
    /// The exact remainder carried between closes.
    pub carry: u128,
    /// Unfunded claims outstanding (C5).
    pub queue_debt: Amount,
    /// The queue's first live entry number.
    pub queue_head: u64,
    /// One past the queue's last entry.
    pub queue_tail: u64,
    /// The obligation/activity id counter.
    pub next_obligation: u64,
    /// The funded-claim id counter.
    pub next_claim: u64,
    /// Σ open worst case across products (A4/C7).
    pub exposure_open: Amount,
    /// The current admission window bucket (`house.hour`).
    pub window: u64,
    /// Worst case admitted this window, pool-wide (`house.hour_profit`).
    pub window_used: Amount,
    /// The next period to close.
    pub closed: u64,
    /// The period's tallies the close reads.
    pub period_won: Amount,
    /// The period's losses.
    pub period_lost: Amount,
    /// The qualification evidence, once qualified.
    pub gates: Option<GatesEvidence>,
    /// An amendment announced for `epoch`, applied when it arrives.
    pub pending_amend: Option<(u64, PoolManifest)>,
    /// The epoch a noticed wind-down takes effect, if announced.
    pub wind_down_epoch: Option<u64>,
}

impl Default for PoolManifest {
    fn default() -> Self {
        PoolManifest {
            business_id: BusinessId(0),
            policy_version: 0,
            keep_versions: 0,
            revenue_sources: Vec::new(),
            custody_accounts: CustodyMap::default(),
            ownership_asset: OwnershipAsset {
                kind: AssetKind::EconomicOnly,
                transferable: false,
            },
            issuance_rule: IssuanceRule {
                timing: IssuanceTiming::AtSettle,
                basis: IssuanceBasis::ExpectedCost,
                rate: Rate { num: 0, den: 1 },
                curve: None,
            },
            eligibility_rule: EligibilityRule {
                delay_closes: 1,
                staking_required: false,
            },
            distribution_rule: DistributionRule {
                floor: 0,
                share: ShareRule::Flat(Rate { num: 0, den: 1 }),
                cadence: Cadence::Manual,
                min_sharing: 0,
            },
            risk_policy: RiskPolicy {
                obligation_bps: 0,
                long_obligation_bps: 0,
                window_bps: 0,
                open_bps: 0,
                window_ms: 1,
                min_capacity: 0,
            },
            product_registry: ProductRegistry::default(),
            lifecycle: Lifecycle {
                state: PoolState::Proposed,
                proposed_ms: 0,
                qualified_ms: 0,
                activated_ms: 0,
            },
            authority: PoolAuthority {
                admin: Authority::AccountKey,
                funder: AccountId([0; 32]),
                notice_epochs: 0,
                emergency: EmergencyRights {
                    may_pause_obligations: false,
                    may_wind_down: false,
                },
            },
        }
    }
}

/// An open obligation (spec §2.2): the settlement terms frozen at accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Obligation {
    /// The account its escrow belongs to and its win pays.
    pub account: AccountId,
    /// The product it is on.
    pub product: ProductId,
    /// The policy version frozen at accept (receipts pin to it).
    pub policy_version: u32,
    /// Fee-source permission at acceptance. Legacy leaves had no such field.
    pub fee_permitted: Option<bool>,
    /// Principal locked in escrow.
    pub locked: Amount,
    /// Maximum additional payout the pool may owe (`house.stake`'s most-stake generalised).
    pub worst: Amount,
    /// The issuance basis frozen at accept (`house.cost`).
    pub basis: Amount,
    /// The sub-unit part of the basis, at `SCALE` (`house.cost_frac`).
    pub basis_frac: u128,
    /// The issuance terms frozen at accept (spec §1.5's pinned contract): a
    /// manifest amendment never moves an accepted obligation's timing, basis,
    /// rate, curve or eligibility delay.
    pub issuance_rule: IssuanceRule,
    /// The eligibility delay frozen at accept, in period closes.
    pub delay_closes: u64,
    /// The admission window it was charged to.
    pub window: u64,
    /// The activity id the settlement layer chose (== its key in `biz_obligations`).
    pub activity: u64,
}

/// An unfunded claim queued against backing (spec §2.2, `house_queue`'s analogue).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolQueued {
    /// Who is owed.
    pub account: AccountId,
    /// How much.
    pub owed: Amount,
    /// The obligation it came from.
    pub obligation: u64,
}

/// A funded claim: owed and collateralised, collected by `PoolCollect` (spec §2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FundedClaim {
    /// Who is owed.
    pub account: AccountId,
    /// How much.
    pub owed: Amount,
    /// The obligation it came from.
    pub obligation: u64,
}

/// Payee kind tag for a direct, frozen account destination (`ECON-ISSUE04-MEMO` K8 Mechanism 1):
/// the recipient [`AccountId`] is frozen in `PayeeRef::id` at accrual so no manifest amendment can
/// ever redirect accrued royalties, and anyone may drain it permissionlessly via `PoolPayPayable`.
pub const PAYEE_KIND_ACCOUNT: u8 = u8::MAX;

/// A frozen payable destination (`ECON-ISSUE04-MEMO` K8 Mechanism 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PayeeDestination {
    /// A direct account destination frozen in `PayeeRef { kind: PAYEE_KIND_ACCOUNT, id: account.0 }`.
    Account(AccountId),
    /// A manifest-indexed custody slot (`kind < PAYEE_KIND_ACCOUNT`), whose `owner` is immutable
    /// across amendments (PS04).
    CustodySlot(u8),
}

/// A payee of a fee leg (spec §2.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PayeeRef {
    /// The compartment kind: selects among `custody_accounts`' `Payable` entries by ordinal,
    /// or [`PAYEE_KIND_ACCOUNT`] for a direct frozen account destination (`K8` Mechanism 1).
    pub kind: u8,
    /// The payee id (32 bytes, product-chosen; for [`PAYEE_KIND_ACCOUNT`], the frozen [`AccountId`]).
    pub id: [u8; 32],
}

impl PayeeRef {
    /// Construct a frozen direct-account payable reference (`K8` Mechanism 1).
    pub const fn account(account: AccountId) -> Self {
        Self {
            kind: PAYEE_KIND_ACCOUNT,
            id: account.0,
        }
    }

    /// Resolve this payee reference into its frozen [`PayeeDestination`].
    pub const fn destination(&self) -> PayeeDestination {
        if self.kind == PAYEE_KIND_ACCOUNT {
            PayeeDestination::Account(AccountId(self.id))
        } else {
            PayeeDestination::CustodySlot(self.kind)
        }
    }
}

/// One fee leg of a settlement (spec §4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeeLeg {
    /// The payee; `None` routes to the pool's vault.
    pub payee: Option<PayeeRef>,
    /// The amount.
    pub amount: Amount,
}

/// An account's holding in a pool: `state.rs`'s `EdgeAccount` generalised with the cumulative
/// basis a `CumulativeCurve` needs (spec §2.1's `biz_accounts`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HolderAccount {
    /// Units issued not yet eligible, `(period, units)` in rising period order.
    pub pending: Vec<(u64, u128)>,
    /// Eligible units.
    pub eligible: u128,
    /// Sub-unit basis carried from issue to issue, at `SCALE`.
    pub frac: u128,
    /// The index the account was last settled at.
    pub checkpoint: u128,
    /// MINE accrued not yet claimed.
    pub accrued: Amount,
    /// Sub-`SCALE` part of the accrual.
    pub accrued_frac: u128,
    /// MINE ever claimed.
    pub claimed: Amount,
    /// The account's cumulative issuance basis, for `CumulativeCurve`.
    pub cum_basis: Amount,
    /// The exact remainders carried for each reduced issuance rate this account
    /// has accrued under — one stream per `(num, den)`, as a pool's amendment
    /// history may change the rate's spelling.
    pub issue_rem: Vec<IssueRem>,
}

/// The exact remainder one reduced issuance rate `num/den` carries on a holder
/// account: the numerator below `den·SCALE` not yet turned into units, stored
/// split at SCALE so every step stays inside `u128` while `den·SCALE` can pass
/// 2^128.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct IssueRem {
    /// The rate's reduced numerator.
    pub num: u128,
    /// The rate's reduced denominator.
    pub den: u128,
    /// `rem / SCALE`, below `den`.
    pub q: u128,
    /// `rem % SCALE`.
    pub r: u128,
}

/// What a receipt is keyed by (spec §3.1): `(business, product, activity)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReceiptKey {
    /// The pool.
    pub business: BusinessId,
    /// The product the fill belongs to.
    pub product: ProductId,
    /// The terminal-activity id.
    pub activity: u64,
}

/// A recorded settlement or revenue receipt (spec §3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// What it is keyed by.
    pub key: ReceiptKey,
    /// The product's policy version under which the fill settled.
    pub policy_version: u32,
    /// The account it credits, where one is named.
    pub account: Option<AccountId>,
    /// The block height it was recorded at.
    pub height: u64,
    /// The item's index in that block.
    pub item: u32,
    /// The amount the activity produced.
    pub amount: Amount,
    /// The asset: `Mine` only so far.
    pub asset: Asset,
    /// The revenue-source kind.
    pub kind: RevenueSource,
}

// ---- The rake attribution records (RAKE §2) ----

/// The settlement's attribution claim for one activity (RAKE §5.1): the pool verifies the
/// sums, the product attests the provenance. Carried on `PoolCall::SettleActivity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RakeReport {
    /// The product's match the activity belongs to; shares never cross it.
    pub match_id: u64,
    /// This participant's attributed share of `charged`.
    pub attributed: Amount,
    /// The activity's whole charged rake; identical across the match's reports.
    pub charged: Amount,
}

/// One participant's immutable attribution record (RAKE §2.1): written when the obligation
/// settles, never revised — receipt semantics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RakeAttribution {
    /// The pool.
    pub business: BusinessId,
    /// The product the activity settled under.
    pub product: ProductId,
    /// The product's match id the activity belongs to.
    pub match_id: u64,
    /// The participant the share attributes to.
    pub account: AccountId,
    /// The product's declared format, recorded for audit — the pool assigns it, the report
    /// cannot claim another.
    pub format: AttributionFormat,
    /// The attributed share.
    pub attributed: Amount,
    /// The match's charged rake.
    pub charged: Amount,
    /// The policy version the obligation settled under.
    pub policy_version: u32,
    /// The block height it settled at.
    pub height: u64,
    /// The item's index in that block.
    pub item: u32,
}

/// The per-match running sums (RAKE §5.3): `charged`, `attributed` and `fees` accumulate as
/// each participant's obligation settles; the match completes when `attributed` reaches
/// `charged`, at which point `fees` must also have reached it. The records ride the same
/// leaf — each appended once, in settle order (the spec's `MatchRake { charged, attributed,
/// fees }` plus its records).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MatchRake {
    /// The match's charged rake, set by the first report and identical after.
    pub charged: Amount,
    /// Σ `attributed` over the match's settled reports.
    pub attributed: Amount,
    /// Σ fee legs over the match's settled reports.
    pub fees: Amount,
    /// The participants' records, in settle order.
    pub records: Vec<RakeAttribution>,
}

// ---- The items' payloads (spec §6) ----

/// The terms an obligation opens under: escrowed, gates charged, frozen at accept (spec §4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcceptTerms {
    /// Principal locked.
    pub locked: Amount,
    /// Maximum additional payout.
    pub worst: Amount,
    /// The issuance basis frozen at accept.
    pub basis: Amount,
    /// Its sub-unit part at `SCALE`.
    pub basis_frac: u128,
    /// Long-odds obligation (charges `long_obligation_bps`).
    pub long: bool,
}

/// What `TableInput::Pool` carries: the settlement-module capabilities (`PoolCall`, spec §4/§6).
/// `Accept` is how a product module's handler opens an obligation (`biz::accept`, spec §4.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PoolCall {
    /// Open an obligation: debit `account`'s `locked` into escrow, charge the gates, freeze the
    /// terms. The product's transaction handler raises it, as `houseBet`'s calls `house::bet`.
    Accept {
        /// The account escrowing.
        account: AccountId,
        /// The product.
        product: ProductId,
        /// The terms it opens under.
        terms: AcceptTerms,
    },
    /// Settle an open obligation exactly once (spec §4.1).
    SettleActivity {
        /// The obligation number.
        obligation: u64,
        /// The gross return to the account, stake-first (`house.owed`).
        returned: Amount,
        /// The fee legs.
        fees: Vec<FeeLeg>,
        /// The rake attribution report (RAKE §5.1): present iff the activity bears rake —
        /// a waived, refunded or unmatched activity carries `None`.
        rake: Option<RakeReport>,
    },
    /// Record a revenue receipt (spec §4.1); identical re-presentation is idempotent.
    RecordRevenue {
        /// The receipt.
        receipt: Receipt,
    },
    /// Return an obligation's whole stake (`house::give_back`).
    RefundObligation {
        /// The obligation number.
        obligation: u64,
    },
    /// Seat from an `s.holds` hold (RAKE D8): the held buy-in escrows as `locked` in one
    /// transition — release and accept together, so a hold can never be double-spent or
    /// stranded between items. `terms.locked` must equal the hold's amount.
    AcceptFromHold {
        /// The lobby the hold sits in.
        lobby: Lobby,
        /// The hold's key.
        key: AccountId,
        /// The product.
        product: ProductId,
        /// The terms it opens under.
        terms: AcceptTerms,
    },
}

/// What `ChainInput::PoolAdmin` carries (spec §6.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PoolAdmin {
    /// Record a manifest for a new pool.
    Propose {
        /// The manifest; `lifecycle.state` must be `Proposed`, `policy_version` 1.
        manifest: PoolManifest,
    },
    /// Record the qualification evidence: `Proposed → Qualified`.
    Qualify {
        /// The gates evidence.
        gates: GatesEvidence,
    },
    /// `Qualified → Active`: needs `backing ≥ min_capacity` and one open product.
    Activate,
    /// Announce an amended manifest effective at `epoch ≥ now + notice_epochs`.
    Amend {
        /// The amended manifest; `policy_version` is the live one + 1.
        manifest: PoolManifest,
        /// The epoch it takes effect.
        epoch: u64,
    },
    /// Admit a product entry.
    AdmitProduct {
        /// The entry.
        entry: ProductEntry,
    },
    /// Close a product to new obligations; open ones still settle.
    RetireProduct {
        /// The product.
        product: ProductId,
    },
    /// Pause or resume admissions (`Active ↔ AdmissionPaused`).
    SetAdmission {
        /// Whether new obligations admit.
        open: bool,
    },
    /// The one instant power: `AdmissionPaused` now, no notice (needs `may_pause_obligations`).
    EmergencyPause,
    /// Announce wind-down at `epoch ≥ now + notice_epochs` (`may_wind_down` may go early).
    WindDown {
        /// The epoch it takes effect.
        epoch: u64,
    },
    /// An off-cadence close, for `Cadence::Manual` pools only.
    Close {
        /// The period to close: must be `closed`, the next one.
        period: u64,
    },
    /// A grant into backing out of the funder's account (`RevenueSource::Grant`).
    Grant {
        /// The amount.
        amount: Amount,
    },
    /// `WindingDown → Retired` once no obligation is open and the queue is empty.
    Retire,
    /// Drain a payable to its payee's custody entry owner (RAKE D4): the K8 payee set stays
    /// open — the mechanism pays whatever `custody_accounts` names as the `Payable` entry's
    /// owner; an entry with no owner (a sink) refuses.
    PayPayable {
        /// The payee the fee legs booked.
        payee: PayeeRef,
    },
}

// ---- Internal helpers ----

/// The capacity `K` the gates judge against: `backing` (spec §1.6).
fn capacity(p: &PoolLedger) -> Amount {
    p.backing
}

/// `part` of `x` in basis points.
fn part(x: Amount, bps: u32) -> Amount {
    x / 10_000 * bps as Amount + (x % 10_000 * bps as Amount) / 10_000
}

/// The current window bucket at `time_ms`.
fn window_at(p: &PoolLedger, time_ms: u64) -> u64 {
    time_ms / p.manifest.risk_policy.window_ms
}

/// Applies what time made due: a pending amendment whose epoch arrived, and a pending
/// wind-down. Called at the top of every pool path so the state a refusal tests is the state
/// the block's time implies.
fn due(s: &mut State, b: BusinessId, fx: &mut Vec<Effect>) {
    let Some(pool) = s.biz_pools.get_mut(&b) else {
        return;
    };
    if let Some((epoch, manifest)) = pool.pending_amend.take() {
        if epoch <= s.epoch {
            let mut manifest = manifest;
            manifest.lifecycle = pool.manifest.lifecycle;
            pool.manifest = manifest;
            fx.push(Effect::PoolAmended {
                business: b,
                policy_version: pool.manifest.policy_version,
            });
        } else {
            pool.pending_amend = Some((epoch, manifest));
        }
    }
    if let Some(epoch) = pool.wind_down_epoch {
        if epoch <= s.epoch
            && matches!(
                pool.manifest.lifecycle.state,
                PoolState::Active | PoolState::AdmissionPaused
            )
        {
            pool.wind_down_epoch = None;
            pool.manifest.lifecycle.state = PoolState::WindingDown;
            fx.push(Effect::PoolLifecycle {
                business: b,
                state: PoolState::WindingDown,
            });
        }
    }
}

/// Whether the pool's state admits new obligations (spec §6.2).
fn may_admit(state: PoolState) -> bool {
    matches!(state, PoolState::Active)
}

/// Whether the pool's state accepts settlements (obligation-bound) (spec §6.2).
pub(crate) fn may_settle(state: PoolState) -> bool {
    matches!(
        state,
        PoolState::Active | PoolState::AdmissionPaused | PoolState::WindingDown
    )
}

/// The period units issued now are booked to: the one now open (`closed` is the next to close).
fn issue_period(p: &PoolLedger) -> u64 {
    p.closed
}

/// `units x delta / SCALE` as `(whole, remainder)`, `house.rs`'s `accrue`.
fn accrue(units: u128, delta: u128) -> (Amount, u128) {
    let (hi, lo) = mul_wide(units, delta);
    div_rem_wide(hi, lo, SCALE).unwrap_or((Amount::MAX, 0))
}

/// An account's holding brought up to date with every close since its last touch — `house.rs`'s
/// `settled` generalised: a pending entry's key is the close its units join the supply at (the
/// issue period plus skew plus the delay frozen at accept), so each collecting the index from
/// the close before it, and everything eligible collecting the index since the checkpoint.
///
/// A pure function of the account's record, the index and the closes it names.
pub(crate) fn settled(
    a: &HolderAccount,
    index: u128,
    closes: &Map<(BusinessId, u64), u128>,
    b: BusinessId,
) -> HolderAccount {
    let mut a = a.clone();
    let add_accrual = |a: &mut HolderAccount, (q, r): (Amount, u128)| {
        a.accrued = a.accrued.saturating_add(q);
        a.accrued_frac += r;
        if a.accrued_frac >= SCALE {
            a.accrued_frac -= SCALE;
            a.accrued = a.accrued.saturating_add(1);
        }
    };
    let since = accrue(a.eligible, index - a.checkpoint);
    add_accrual(&mut a, since);
    a.checkpoint = index;
    let mut still = Vec::new();
    for (at_close, units) in std::mem::take(&mut a.pending) {
        match (
            closes.get(&(b, at_close)),
            at_close.checked_sub(1).and_then(|c| closes.get(&(b, c))),
        ) {
            (Some(_), Some(at)) => {
                let since = accrue(units, index - at);
                add_accrual(&mut a, since);
                a.eligible = add(a.eligible, units);
            }
            _ => still.push((at_close, units)),
        }
    }
    a.pending = still;
    a
}

/// An account's holding in pool `b` as the index stands now, with every close applied: what a
/// read shows (`house::edge_of`).
pub fn account_of(s: &State, b: BusinessId, who: AccountId) -> HolderAccount {
    let Some(p) = s.biz_pools.get(&b) else {
        return HolderAccount::default();
    };
    let a = s.biz_accounts.get(&(b, who)).cloned().unwrap_or_default();
    settled(&a, p.index, &s.biz_closes, b)
}

/// Writes an account's settled holding back, if it has any (`house.settle_account`).
fn settle_account(s: &mut State, b: BusinessId, who: AccountId) {
    if let Some(a) = s.biz_accounts.get(&(b, who)) {
        let Some(index) = s.biz_pools.get(&b).map(|p| p.index) else {
            return;
        };
        let a = settled(a, index, &s.biz_closes, b);
        s.biz_accounts.insert((b, who), a);
    }
}

/// `gcd` of two `u128`s (Euclid); `den` is nonzero on every checked manifest.
fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

/// `floor(num x basis / den)` accumulated exactly on the account's `num/den` stream: each
/// event's whole basis divides first, then its `SCALE`-scaled fraction and the stream's
/// carried remainder divide by `den·SCALE` — all in 256-bit intermediates — so partitioned
/// and combined activity over the same account issue identically for every denominator
/// (the F2 repair; spec §1.5's "remainder kept on the holder account"). The remainder is one
/// `IssueRem` per reduced rate, since a pool's amendment history may change the spelling.
fn rate_issue(a: &mut HolderAccount, num: u128, den: u128, basis: Amount, frac: u128) -> Amount {
    if num == 0 || den == 0 {
        return 0;
    }
    let g = gcd(num, den);
    let (n, d) = (num / g, den / g);
    // `n·basis = q1·d + r1`: the whole-basis part and the remainder it leaves.
    let (q1, r1) = {
        let (hi, lo) = mul_wide(n, basis);
        match div_rem_wide(hi, lo, d) {
            Some(v) => v,
            None => (Amount::MAX, 0),
        }
    };
    // `n·frac = w·SCALE + z`.
    let (w, z) = {
        let (hi, lo) = mul_wide(n, frac);
        match div_rem_wide(hi, lo, SCALE) {
            Some(v) => v,
            None => (Amount::MAX, 0),
        }
    };
    // The stream's carried remainder `rem = q·SCALE + r < d·SCALE`.
    let idx = a.issue_rem.iter().position(|e| e.num == n && e.den == d);
    let (q_old, r_old) = idx.map_or((0, 0), |i| (a.issue_rem[i].q, a.issue_rem[i].r));
    // This event's numerator over `d·SCALE` is `N = C·SCALE + D`,
    // `C = r1 + w + q_old`, `D = z + r_old < 2·SCALE`. With `C = qc·d + rc`,
    // `N = qc·(d·SCALE) + E`, `E = rc·SCALE + D < 2·(d·SCALE)` — so the quotient's
    // remainder part is `qc` plus at most one more unit, and what is left is the new
    // carried remainder.
    let (c_lo, c1) = r1.overflowing_add(w);
    let (c_lo, c2) = c_lo.overflowing_add(q_old);
    let c = (u128::from(c1) + u128::from(c2), c_lo);
    let (qc, rc) = match div_rem_wide(c.0, c.1, d) {
        Some(v) => v,
        None => (Amount::MAX, 0),
    };
    let modulus = mul_wide(d, SCALE);
    let mut e = add_wide(mul_wide(rc, SCALE), (0, z + r_old));
    let mut extra = 0u128;
    if cmp_wide(e, modulus) != core::cmp::Ordering::Less {
        e = sub_wide(e, modulus);
        extra = 1;
    }
    // `e < d·SCALE`, so `e / SCALE < d` fits and the remainder splits cleanly.
    let (q_new, r_new) = div_rem_wide(e.0, e.1, SCALE).unwrap_or((0, 0));
    let entry = IssueRem {
        num: n,
        den: d,
        q: q_new,
        r: r_new,
    };
    match idx {
        Some(i) => a.issue_rem[i] = entry,
        None => {
            let at = a.issue_rem.partition_point(|x| (x.num, x.den) < (n, d));
            a.issue_rem.insert(at, entry);
        }
    }
    q1.saturating_add(qc).saturating_add(extra)
}

/// Issues `rate x basis` units to an account (spec §4.1's `issue_participation`; `house.issue`),
/// booked into the pending bucket of the close `delay` past the period `skew` past the open
/// one (`AtPeriodClose` passes 1, every other timing 0) — the key is the close the units join
/// the supply at, so the delay frozen at accept, not the live manifest's, decides it. For
/// `CumulativeCurve` the units are the curve's increment over the account's cumulative basis.
/// `rule`/`delay` are the terms the obligation (or revenue receipt's policy) pinned.
/// Returns the whole units issued.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit issuance parameters kept flat for kernel clarity"
)]
fn issue(
    s: &mut State,
    b: BusinessId,
    who: AccountId,
    basis: Amount,
    frac: u128,
    skew: u64,
    rule: &IssuanceRule,
    delay: u64,
) -> Amount {
    if basis == 0 && frac == 0 {
        return 0;
    }
    settle_account(s, b, who);
    let (period, index) = {
        let Some(p) = s.biz_pools.get(&b) else {
            return 0;
        };
        (
            issue_period(p).saturating_add(skew).saturating_add(delay),
            p.index,
        )
    };
    let mut a = s
        .biz_accounts
        .get(&(b, who))
        .cloned()
        .unwrap_or(HolderAccount {
            checkpoint: index,
            ..HolderAccount::default()
        });
    let units = match (rule.basis, rule.curve) {
        (IssuanceBasis::CumulativeCurve, Some(curve)) => {
            let old_cum = a.cum_basis;
            // Carry sub-unit basis into the curve's input, not into the units it issues.
            let whole = (a.frac / SCALE).saturating_add(frac / SCALE);
            let fraction = a.frac % SCALE + frac % SCALE;
            a.frac = fraction % SCALE;
            a.cum_basis = a
                .cum_basis
                .saturating_add(basis)
                .saturating_add(whole)
                .saturating_add(fraction / SCALE);
            curve
                .issued(a.cum_basis)
                .saturating_sub(curve.issued(old_cum))
        }
        (IssuanceBasis::AttributedRevenue, _) => {
            // Keep the reported basis, but carry fractional units at the obligation's frozen rate.
            a.cum_basis = a.cum_basis.saturating_add(basis);
            rate_issue(&mut a, rule.rate.num, rule.rate.den, basis, frac)
        }
        _ => rate_issue(&mut a, rule.rate.num, rule.rate.den, basis, frac),
    };
    if units > 0 {
        match a.pending.binary_search_by_key(&period, |(p, _)| *p) {
            Ok(i) => a.pending[i].1 = add(a.pending[i].1, units),
            Err(i) => a.pending.insert(i, (period, units)),
        }
        let pending = s.biz_pending.get(&(b, period)).copied().unwrap_or(0);
        s.biz_pending.insert((b, period), add(pending, units));
        let p = s.biz_pools.get_mut(&b).unwrap();
        p.issued = add(p.issued, units);
    }
    s.biz_accounts.insert((b, who), a);
    units
}

/// The admission gates (spec §1.6, A1–A4): which one refuses, as `house::admission` returns.
/// Reads `p` and the product bucket as they are; charges nothing.
fn admission(
    s: &State,
    p: &PoolLedger,
    product: ProductId,
    now: u64,
    whole: Amount,
    added: Amount,
    long: bool,
) -> Option<u8> {
    let product_open = s
        .biz_exposure
        .get(&(p.manifest.business_id, product))
        .copied()
        .unwrap_or(0);
    admission_with_product_open(p, product_open, now, whole, added, long)
}

/// Core A0–A4 admission check against an explicit `product_open` exposure, shared by `accept`
/// and `check_restructure_pair` so post-settle checks never need to clone `State`.
fn admission_with_product_open(
    p: &PoolLedger,
    product_open: Amount,
    now: u64,
    whole: Amount,
    added: Amount,
    long: bool,
) -> Option<u8> {
    let m = &p.manifest.risk_policy;
    let k = capacity(p);
    if k < m.min_capacity {
        return Some(0);
    }
    let limit = part(
        k,
        if long {
            m.long_obligation_bps
        } else {
            m.obligation_bps
        },
    );
    if whole > limit {
        return Some(1);
    }
    let charged = if p.window == now { p.window_used } else { 0 };
    if add(charged, added) > part(k, m.window_bps) {
        return Some(2);
    }
    if add(product_open, added) > part(k, m.open_bps) {
        return Some(3);
    }
    if add(p.exposure_open, added) > part(k, m.open_bps) {
        return Some(4);
    }
    None
}

/// Checks whether a fee-free `SettleActivity` on `obligation` returning `returned` followed
/// immediately by `accept(b, who, product, terms_new)` will both succeed, without mutating or
/// cloning `State`.
pub(crate) fn check_restructure_pair(
    s: &State,
    b: BusinessId,
    who: AccountId,
    obligation: u64,
    returned: Amount,
    product: ProductId,
    terms_new: AcceptTerms,
) -> Result<(), Refusal> {
    let p = s.biz_pools.get(&b).ok_or(Refusal::NoSuchPool)?;
    if !may_settle(p.manifest.lifecycle.state) {
        return Err(Refusal::PoolNotActive);
    }
    let ob = s
        .biz_obligations
        .get(&(b, obligation))
        .copied()
        .ok_or(Refusal::ObligationSettled)?;
    let old_claim_style = s
        .biz_products
        .get(&(b, ob.product))
        .map(|entry| entry.claim_style)
        .ok_or(Refusal::NoSuchProduct)?;
    if returned > add(ob.locked, ob.worst) {
        return Err(Refusal::SplitDoesNotAddUp);
    }
    if !may_admit(p.manifest.lifecycle.state) {
        return Err(Refusal::PoolNotActive);
    }
    if p.pending_amend
        .as_ref()
        .is_some_and(|(_, m)| changes_curve(&p.manifest.issuance_rule, &m.issuance_rule))
    {
        return Err(Refusal::PoolAdmission);
    }
    let entry = s
        .biz_products
        .get(&(b, product))
        .ok_or(Refusal::NoSuchProduct)?;
    if !entry.open {
        return Err(Refusal::NoSuchProduct);
    }
    if terms_new.locked == 0 && terms_new.worst == 0 {
        return Err(Refusal::ZeroAmount);
    }

    // Mirror the exact post-settle pool ledger scalars and `who`'s account without cloning
    // `State`: only one `PoolLedger` and one `Account` are copied.
    let mut post_p = p.clone();
    let mut post_account = s.accounts.get(&who).cloned();
    let mut credit_who = |amount: Amount| {
        if amount == 0 {
            return;
        }
        let acc = post_account.get_or_insert(crate::state::Account {
            born_day: s.day,
            ..crate::state::Account::default()
        });
        let paid = amount.min(acc.debt);
        acc.debt -= paid;
        acc.receive(s.epoch, amount - paid);
    };

    let stake_back = returned.min(ob.locked);
    let uprofit = returned - stake_back;
    let margin = ob.locked - stake_back;

    post_p.escrow_open = sub(post_p.escrow_open, ob.locked);
    post_p.exposure_open = sub(post_p.exposure_open, ob.worst);
    let now_window = window_at(&post_p, s.time_ms);
    if ob.window == now_window {
        post_p.window_used = post_p.window_used.saturating_sub(ob.worst);
    }
    if ob.account == who {
        credit_who(stake_back);
    }
    post_p.backing = add(post_p.backing, margin);

    let mut q_head = post_p.queue_head;
    while post_p.queue_debt > 0 && post_p.backing > 0 && q_head < post_p.queue_tail {
        let Some(q) = s.biz_queue.get(&(b, q_head)) else {
            break;
        };
        let pay = q.owed.min(post_p.backing);
        post_p.backing = sub(post_p.backing, pay);
        post_p.queue_debt = sub(post_p.queue_debt, pay);
        if q.account == who {
            credit_who(pay);
        }
        if pay == q.owed {
            q_head += 1;
        } else {
            break;
        }
    }

    if uprofit > 0 {
        if old_claim_style == ClaimStyle::DeferredFunded
            && post_p.queue_debt == 0
            && post_p.backing >= uprofit
        {
            post_p.backing = sub(post_p.backing, uprofit);
        } else if post_p.queue_debt == 0 {
            let paid_now = uprofit.min(post_p.backing);
            post_p.backing = sub(post_p.backing, paid_now);
            if ob.account == who {
                credit_who(paid_now);
            }
        }
    }

    let old_product_open = s.biz_exposure.get(&(b, product)).copied().unwrap_or(0);
    let post_product_open = if ob.product == product {
        old_product_open - ob.worst.min(old_product_open)
    } else {
        old_product_open
    };
    if admission_with_product_open(
        &post_p,
        post_product_open,
        now_window,
        add(terms_new.locked, terms_new.worst),
        terms_new.worst,
        terms_new.long,
    )
    .is_some()
    {
        return Err(Refusal::PoolAdmission);
    }

    let acc = post_account.as_ref().ok_or(Refusal::NoAccount)?;
    crate::ledger::spendable_unchecked(acc, terms_new.locked)?;
    Ok(())
}

/// Whether amending from `old` to `new` alters a cumulative curve or transitions to/from one.
/// Changing curve pricing while obligations remain open would make cumulative-curve issuance
/// depend on settlement order; forbid straddling such an amendment.
fn changes_curve(old: &IssuanceRule, new: &IssuanceRule) -> bool {
    (old.basis == IssuanceBasis::CumulativeCurve || new.basis == IssuanceBasis::CumulativeCurve)
        && (old.basis != new.basis || old.curve != new.curve)
}

/// `biz::accept` (spec §4.1): escrow in, gates, frozen terms. Returns the obligation's id.
/// Refuse-before-mutate everywhere.
pub fn accept(
    s: &mut State,
    b: BusinessId,
    who: AccountId,
    product: ProductId,
    terms: AcceptTerms,
) -> Result<u64, Refusal> {
    accept_inner(s, b, who, product, terms, None)
}

/// `biz::accept_from_hold` (RAKE D8): the obligation opens on a hold's escrowed buy-in —
/// the hold is released and the accept lands in the same item, so the money can never be
/// spent twice or stranded. The hold's owner becomes the obligation's account; a hold with
/// bound MINE refuses (obligations escrow ordinary MINE only — bound has no obligation
/// form), a bot-held hold refuses (no self-funded loop, RAKE §2.4), and
/// `terms.locked` must equal the hold's amount exactly.
pub fn accept_from_hold(
    s: &mut State,
    b: BusinessId,
    lobby: Lobby,
    key: AccountId,
    product: ProductId,
    terms: AcceptTerms,
) -> Result<u64, Refusal> {
    let Some(hold) = s.holds.get(&(lobby, key)).copied() else {
        return Err(Refusal::NotHeld);
    };
    if hold.bound > 0 {
        return Err(Refusal::NotAllowed);
    }
    let who = match hold.payee {
        Payee::Account(id) => id,
        Payee::Session(k) | Payee::Mandate(k) => s
            .sessions
            .get(&k)
            .map(|x| x.owner)
            .ok_or(Refusal::NotAllowed)?,
        Payee::Bots => return Err(Refusal::NotAllowed),
    };
    if terms.locked != hold.amount {
        return Err(Refusal::BadParam);
    }
    accept_inner(s, b, who, product, terms, Some((lobby, key)))
}

/// `accept`'s body; `hold` names the `(lobby, key)` whose escrow replaces the `debit`.
fn accept_inner(
    s: &mut State,
    b: BusinessId,
    who: AccountId,
    product: ProductId,
    terms: AcceptTerms,
    hold: Option<(Lobby, AccountId)>,
) -> Result<u64, Refusal> {
    let AcceptTerms {
        locked,
        worst,
        basis,
        basis_frac,
        long,
    } = terms;
    let Some(p) = s.biz_pools.get(&b) else {
        return Err(Refusal::NoSuchPool);
    };
    if !may_admit(p.manifest.lifecycle.state) {
        return Err(Refusal::PoolNotActive);
    }
    if p.pending_amend
        .as_ref()
        .is_some_and(|(_, m)| changes_curve(&p.manifest.issuance_rule, &m.issuance_rule))
    {
        return Err(Refusal::PoolAdmission);
    }
    let Some(entry) = s.biz_products.get(&(b, product)) else {
        return Err(Refusal::NoSuchProduct);
    };
    if !entry.open {
        return Err(Refusal::NoSuchProduct);
    }
    if locked == 0 && worst == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let window = window_at(p, s.time_ms);
    if let Some(_rule) = admission(s, p, product, window, add(locked, worst), worst, long) {
        return Err(Refusal::PoolAdmission);
    }
    let fee_permitted = p
        .manifest
        .revenue_sources
        .contains(&RevenueSource::ObligationFees { product });
    match hold {
        Some(h) => {
            let removed = s.holds.remove(&h).ok_or(Refusal::NotHeld)?;
            if let Payee::Session(k) | Payee::Mandate(k) = removed.payee {
                if let Some(session) = s.sessions.get_mut(&k) {
                    session.open = session.open.saturating_sub(1);
                }
            }
        }
        None => s.debit(who, locked)?,
    }
    let (id, policy_version, issuance_rule, delay_closes) = {
        let p = s.biz_pools.get_mut(&b).unwrap();
        let id = p.next_obligation;
        p.next_obligation += 1;
        p.escrow_open = add(p.escrow_open, locked);
        p.exposure_open = add(p.exposure_open, worst);
        if p.window != window {
            p.window = window;
            p.window_used = 0;
        }
        p.window_used = add(p.window_used, worst);
        (
            id,
            p.manifest.policy_version,
            p.manifest.issuance_rule,
            p.manifest.eligibility_rule.delay_closes,
        )
    };
    let exposure = s.biz_exposure.get(&(b, product)).copied().unwrap_or(0);
    s.biz_exposure.insert((b, product), add(exposure, worst));
    let wb = s
        .biz_windows
        .get(&(b, product, window))
        .copied()
        .unwrap_or(0);
    s.biz_windows.insert((b, product, window), add(wb, worst));
    s.biz_obligations.insert(
        (b, id),
        Obligation {
            account: who,
            product,
            policy_version,
            fee_permitted: Some(fee_permitted),
            locked,
            worst,
            basis,
            basis_frac,
            issuance_rule,
            delay_closes,
            window,
            activity: id,
        },
    );
    if issuance_rule.timing == IssuanceTiming::AtAccept {
        issue(
            s,
            b,
            who,
            basis,
            basis_frac,
            0,
            &issuance_rule,
            delay_closes,
        );
    }
    Ok(id)
}

/// The queue's drain (spec §4.2, `house::harvest`): pays the oldest entries first while backing
/// stands; a partial head payment is allowed. `queue_debt > 0` never stands with `backing > 0`.
fn harvest(s: &mut State, b: BusinessId, fx: &mut Vec<Effect>) {
    loop {
        let (mut backing, mut debt, head) = {
            let Some(p) = s.biz_pools.get(&b) else {
                return;
            };
            if p.queue_debt == 0 || p.backing == 0 || p.queue_head == p.queue_tail {
                return;
            }
            (p.backing, p.queue_debt, p.queue_head)
        };
        let _ = (&mut backing, &mut debt);
        let Some(q) = s.biz_queue.get(&(b, head)).copied() else {
            return;
        };
        let pay = q.owed.min(backing);
        let p = s.biz_pools.get_mut(&b).unwrap();
        p.backing = sub(p.backing, pay);
        p.paid = add(p.paid, pay);
        p.queue_debt = sub(p.queue_debt, pay);
        let owed = q.owed - pay;
        if owed == 0 {
            s.biz_queue.remove(&(b, head));
            p.queue_head = head + 1;
        } else {
            s.biz_queue.get_mut(&(b, head)).unwrap().owed = owed;
        }
        s.credit_winnings(q.account, pay);
        fx.push(Effect::PoolQueuePaid {
            business: b,
            account: q.account,
            amount: pay,
        });
    }
}

/// Kernel-internal settlement with an explicit `ExpectedCost` / `CumulativeCurve` settled basis
/// (D-224 P1/P2): lets a product module (such as PERP) settle on the exact spread actually
/// charged on an exit path rather than minting an uncharged exit spread.
#[allow(clippy::too_many_arguments)]
pub(crate) fn settle_with_basis(
    s: &mut State,
    b: BusinessId,
    item: u32,
    obligation: u64,
    returned: Amount,
    fees: &[FeeLeg],
    rake: Option<RakeReport>,
    settled_basis: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    settle(
        s,
        b,
        item,
        obligation,
        returned,
        fees,
        rake,
        Some(settled_basis),
        fx,
    )
}

/// `settle_activity` (spec §4.1): the obligation is removed, escrow released stake-first, fees
/// routed, the win paid/funded/queued, the receipt written in the same transition.
#[allow(clippy::too_many_arguments)]
fn settle(
    s: &mut State,
    b: BusinessId,
    item: u32,
    obligation: u64,
    returned: Amount,
    fees: &[FeeLeg],
    rake: Option<RakeReport>,
    settled_basis: Option<Amount>,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some(p) = s.biz_pools.get(&b) else {
        return Err(Refusal::NoSuchPool);
    };
    if !may_settle(p.manifest.lifecycle.state) {
        return Err(Refusal::PoolNotActive);
    }
    let Some(ob) = s.biz_obligations.get(&(b, obligation)).copied() else {
        return Err(Refusal::ObligationSettled);
    };
    let claim_style = s
        .biz_products
        .get(&(b, ob.product))
        .map(|entry| entry.claim_style)
        .ok_or(Refusal::NoSuchProduct)?;
    let fees_total: Amount = fees
        .iter()
        .try_fold(0u128, |a, l| a.checked_add(l.amount))
        .ok_or(Refusal::SplitDoesNotAddUp)?;
    if add(returned, fees_total) > add(ob.locked, ob.worst) {
        return Err(Refusal::SplitDoesNotAddUp);
    }
    if !fees.is_empty()
        && !ob.fee_permitted.unwrap_or_else(|| {
            // Legacy obligations retain the settlement rule of their original encoding.
            p.manifest
                .revenue_sources
                .contains(&RevenueSource::ObligationFees {
                    product: ob.product,
                })
        })
    {
        return Err(Refusal::NotAllowed);
    }
    // The envelope: `returned` takes escrow stake-first; fees draw what the margin leaves, then
    // the pool's `worst`; what remains of the margin is the pool's revenue.
    let stake_back = returned.min(ob.locked);
    let uprofit = returned - stake_back;
    let margin = ob.locked - stake_back;
    // Fee coverage, decided before anything moves: a payable leg's pool-funded part must fit
    // the backing this settle leaves — what the pool already holds plus the forfeited margin
    // and vault fees it is about to book — or the whole settle refuses with no mutation (F4:
    // a payable is never credited beyond money actually removed from backing).
    let mut escrow_left = margin;
    let mut vault_fees = 0u128;
    let mut pool_funded = 0u128;
    for leg in fees {
        let from_escrow = leg.amount.min(escrow_left);
        escrow_left -= from_escrow;
        match leg.payee {
            None if from_escrow < leg.amount => return Err(Refusal::SplitDoesNotAddUp),
            None => vault_fees = add(vault_fees, from_escrow),
            Some(_) => pool_funded = add(pool_funded, leg.amount - from_escrow),
        }
    }
    // The margin left after escrow-funded fees is forfeited principal: the pool's revenue.
    let revenue = add(escrow_left, vault_fees);
    {
        let p = s.biz_pools.get(&b).unwrap();
        // Bankruptcy-remote income waterfall (D-305/D-307): FIFO queued claims have strict
        // priority over pool-funded external fee payables. Any revenue entering backing drains
        // `queue_debt` first; only backing remaining after `queue_debt` is clear can cover
        // `pool_funded` external payables.
        let free_after_queue = add(p.backing, revenue).saturating_sub(p.queue_debt);
        if pool_funded > free_after_queue {
            return Err(Refusal::PoolNotFunded);
        }
    }
    // Only fees actually funded by player escrow (not drawn from pool backing) count toward
    // attributed rake — returning principal while pool backing funds a payable can never mint
    // ownership as independently paid participation (Issue 06 / RAKE §2.4).
    let escrow_funded_fees = fees_total - pool_funded;
    // RAKE D2: the attribution report's match sums must add up — `charged` identical
    // across the match's reports, `Σ attributed ≤ charged`, `Σ fees ≤ charged`, and the
    // settle that completes `Σ attributed == charged` must also complete `Σ fees`.
    if let Some(r) = rake {
        let key = (b, ob.product, r.match_id);
        let m = s.biz_matches.get(&key);
        if let Some(m) = m {
            if r.charged != m.charged {
                return Err(Refusal::ConflictingReceipt);
            }
        }
        let charged = m.map_or(r.charged, |m| m.charged);
        let attributed = m
            .map_or(0, |m| m.attributed)
            .checked_add(r.attributed)
            .ok_or(Refusal::SplitDoesNotAddUp)?;
        let match_fees = m
            .map_or(0, |m| m.fees)
            .checked_add(escrow_funded_fees)
            .ok_or(Refusal::SplitDoesNotAddUp)?;
        // A partial match may issue only against escrow-funded fees already paid by its settlements.
        if attributed > match_fees || match_fees > charged {
            return Err(Refusal::SplitDoesNotAddUp);
        }
        if attributed == charged && match_fees != charged {
            return Err(Refusal::SplitDoesNotAddUp);
        }
    }
    // Obligation leaf out first: any later failure would have to roll the escrow back.
    s.biz_obligations.remove(&(b, obligation));
    let p = s.biz_pools.get_mut(&b).unwrap();
    p.escrow_open = sub(p.escrow_open, ob.locked);
    p.exposure_open = sub(p.exposure_open, ob.worst);
    let exposure = s.biz_exposure.get(&(b, ob.product)).copied().unwrap_or(0);
    s.biz_exposure
        .insert((b, ob.product), exposure - ob.worst.min(exposure));
    // Give the window its charge back only while the same window stands (`house.hour_profit`).
    let charged_window = ob.window;
    let now_window = window_at(p, s.time_ms);
    if charged_window == now_window {
        p.window_used = p.window_used.saturating_sub(ob.worst);
        let wb = s
            .biz_windows
            .get(&(b, ob.product, charged_window))
            .copied()
            .unwrap_or(0);
        s.biz_windows
            .insert((b, ob.product, charged_window), wb.saturating_sub(ob.worst));
    }
    s.credit_winnings(ob.account, stake_back);
    // Forfeited margin + vault fees land in backing and drain the FIFO queue IMMEDIATELY before
    // any pool-funded external payable leg can draw on backing (D-305/D-307; C6, F3).
    {
        let p = s.biz_pools.get_mut(&b).unwrap();
        p.won = add(p.won, revenue);
        p.backing = add(p.backing, revenue);
        p.period_won = add(p.period_won, revenue);
    }
    harvest(s, b, fx);
    let mut escrow_left = margin;
    let mut pool_fee_cost = 0u128;
    for leg in fees {
        let from_escrow = leg.amount.min(escrow_left);
        escrow_left -= from_escrow;
        let Some(payee) = leg.payee else {
            continue;
        };
        let from_pool = leg.amount - from_escrow;
        let p = s.biz_pools.get_mut(&b).unwrap();
        p.payables_in = add(p.payables_in, from_escrow);
        p.payables_unpaid = add(p.payables_unpaid, leg.amount);
        p.backing = sub(p.backing, from_pool);
        pool_fee_cost = add(pool_fee_cost, from_pool);
        let owed = s.biz_payables.get(&(b, payee)).copied().unwrap_or(0);
        s.biz_payables.insert((b, payee), add(owed, leg.amount));
    }
    let p = s.biz_pools.get_mut(&b).unwrap();
    p.period_lost = add(p.period_lost, uprofit);
    p.period_lost = add(p.period_lost, pool_fee_cost);
    // The win: funded, paid, or queued, stake's profit part only (`house::settle`).
    let mut claim_no = None;
    let mut queued_no = None;
    let mut paid_now = 0;
    if uprofit > 0 {
        let p = s.biz_pools.get_mut(&b).unwrap();
        if claim_style == ClaimStyle::DeferredFunded && p.queue_debt == 0 && p.backing >= uprofit {
            let n = p.next_claim;
            p.next_claim += 1;
            p.backing = sub(p.backing, uprofit);
            p.claims_unpaid = add(p.claims_unpaid, uprofit);
            s.biz_claims.insert(
                (b, n),
                FundedClaim {
                    account: ob.account,
                    owed: uprofit,
                    obligation,
                },
            );
            claim_no = Some(n);
        } else {
            let mut to_pay = uprofit;
            if p.queue_debt == 0 {
                paid_now = to_pay.min(p.backing);
                p.backing = sub(p.backing, paid_now);
                p.paid = add(p.paid, paid_now);
                to_pay -= paid_now;
            }
            if to_pay > 0 {
                let n = p.queue_tail;
                p.queue_tail += 1;
                p.queue_debt = add(p.queue_debt, to_pay);
                s.biz_queue.insert(
                    (b, n),
                    PoolQueued {
                        account: ob.account,
                        owed: to_pay,
                        obligation,
                    },
                );
                queued_no = Some(n);
            }
        }
    }
    if paid_now > 0 {
        s.credit_winnings(ob.account, paid_now);
    }
    // Participation, per the terms frozen at accept — a manifest amendment never moves an
    // accepted obligation's issuance (F1; spec §1.5's pinned contract).
    let rule = ob.issuance_rule;
    if rule.timing == IssuanceTiming::AtSettle || rule.timing == IssuanceTiming::AtPeriodClose {
        let (basis, frac) = match rule.basis {
            IssuanceBasis::ExpectedCost | IssuanceBasis::CumulativeCurve => match settled_basis {
                Some(actual) => (actual, 0),
                None => (ob.basis, ob.basis_frac),
            },
            IssuanceBasis::SettledLoss => (margin, 0),
            // D1: the basis is the report's attributed share (0 when the activity bears no
            // rake), never the pool's raw revenue and never elapsed time.
            IssuanceBasis::AttributedRevenue => (rake.map_or(0, |r| r.attributed), 0),
        };
        // `AtPeriodClose` books the units into the period that is still open when the settle
        // runs plus one — they mint as it closes (spec §1.5).
        let skew = u64::from(rule.timing == IssuanceTiming::AtPeriodClose);
        issue(s, b, ob.account, basis, frac, skew, &rule, ob.delay_closes);
    }
    // The receipt is written in the same state transition (spec §3.2.1).
    s.biz_receipts.insert(
        ReceiptKey {
            business: b,
            product: ob.product,
            activity: ob.activity,
        },
        Receipt {
            key: ReceiptKey {
                business: b,
                product: ob.product,
                activity: ob.activity,
            },
            policy_version: ob.policy_version,
            account: Some(ob.account),
            height: s.height,
            item,
            amount: returned,
            asset: Asset::Mine,
            kind: RevenueSource::ObligationNet {
                product: ob.product,
            },
        },
    );
    // RAKE D2: the match's running sums and this participant's immutable record, written in
    // the same transition as the settlement they describe.
    if let Some(r) = rake {
        let key = (b, ob.product, r.match_id);
        let mut m = s.biz_matches.get(&key).cloned().unwrap_or_default();
        m.charged = r.charged;
        m.attributed = add(m.attributed, r.attributed);
        m.fees = add(m.fees, escrow_funded_fees);
        let format = s
            .biz_products
            .get(&(b, ob.product))
            .map(|e| e.attribution)
            .unwrap_or_default();
        m.records.push(RakeAttribution {
            business: b,
            product: ob.product,
            match_id: r.match_id,
            account: ob.account,
            format,
            attributed: r.attributed,
            charged: r.charged,
            policy_version: ob.policy_version,
            height: s.height,
            item,
        });
        s.biz_matches.insert(key, m);
        fx.push(Effect::PoolAttributed {
            business: b,
            product: ob.product,
            match_id: r.match_id,
            account: ob.account,
            attributed: r.attributed,
            charged: r.charged,
        });
    }
    fx.push(Effect::PoolSettled {
        business: b,
        obligation,
        account: ob.account,
        returned,
        fees: fees_total,
        claim: claim_no,
        queued: queued_no,
    });
    Ok(())
}

/// `give_back` (spec §4.1, `house::give_back`): the obligation's whole stake back, its exposure
/// and window charge released, no receipt (the fill is void, nothing settled).
fn give_back(
    s: &mut State,
    b: BusinessId,
    obligation: u64,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some(p) = s.biz_pools.get(&b) else {
        return Err(Refusal::NoSuchPool);
    };
    if !may_settle(p.manifest.lifecycle.state) {
        return Err(Refusal::PoolNotActive);
    }
    let Some(ob) = s.biz_obligations.get(&(b, obligation)).copied() else {
        return Err(Refusal::ObligationSettled);
    };
    s.biz_obligations.remove(&(b, obligation));
    let p = s.biz_pools.get_mut(&b).unwrap();
    p.escrow_open = sub(p.escrow_open, ob.locked);
    p.exposure_open = sub(p.exposure_open, ob.worst);
    if ob.window == window_at(p, s.time_ms) {
        p.window_used = p.window_used.saturating_sub(ob.worst);
        let wb = s
            .biz_windows
            .get(&(b, ob.product, ob.window))
            .copied()
            .unwrap_or(0);
        s.biz_windows
            .insert((b, ob.product, ob.window), wb.saturating_sub(ob.worst));
    }
    let exposure = s.biz_exposure.get(&(b, ob.product)).copied().unwrap_or(0);
    s.biz_exposure
        .insert((b, ob.product), exposure - ob.worst.min(exposure));
    s.credit_winnings(ob.account, ob.locked);
    fx.push(Effect::PoolRefunded {
        business: b,
        obligation,
        account: ob.account,
        amount: ob.locked,
    });
    Ok(())
}

/// `record_revenue` (spec §4.1): the idempotent ledger write. The five checks run before any
/// mutation; an identical re-presentation returns the stored receipt and changes nothing.
fn record_revenue(
    s: &mut State,
    b: BusinessId,
    item: u32,
    receipt: Receipt,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some(p) = s.biz_pools.get(&b) else {
        return Err(Refusal::NoSuchPool);
    };
    if receipt.key.business != b {
        return Err(Refusal::NoSuchPool);
    }
    // Obligation-bound revenue is accepted wherever settlement is; standalone receipts in the
    // active state only (spec §6.2).
    // A receipt exists only for a settled activity (spec §3.2.1): while its obligation leaf
    // stands the activity is not terminal; its settlement writes the receipt itself. The
    // activity-id space is per product (RAKE D5): an obligation of another product with the
    // same number does not bar this receipt.
    if s.biz_obligations.iter().any(|((bb, _), o)| {
        *bb == b && o.product == receipt.key.product && o.activity == receipt.key.activity
    }) {
        return Err(Refusal::NotAllowed);
    }
    if p.manifest.lifecycle.state != PoolState::Active {
        return Err(Refusal::PoolNotActive);
    }
    if receipt.kind == RevenueSource::Grant {
        // A grant receipt alone moves no MINE (spec §1.2's "still receipted" reads on the
        // `PoolAdmin::Grant` path, which debits the funder and writes the receipt there).
        return Err(Refusal::NotAllowed);
    }
    if !p.manifest.revenue_sources.contains(&receipt.kind) {
        return Err(Refusal::NoSuchProduct);
    }
    let product = match receipt.kind {
        RevenueSource::ObligationFees { product } | RevenueSource::ObligationNet { product } => {
            Some(product)
        }
        _ => None,
    };
    if let Some(product) = product {
        if product != receipt.key.product || !s.biz_products.contains_key(&(b, product)) {
            return Err(Refusal::NoSuchProduct);
        }
    }
    // RAKE D5: a `TableRake` receipt's `key.product` names the product the game maps to —
    // it must be admitted, as the obligation kinds' products are.
    if matches!(receipt.kind, RevenueSource::TableRake { .. })
        && !s.biz_products.contains_key(&(b, receipt.key.product))
    {
        return Err(Refusal::NoSuchProduct);
    }
    if receipt.asset != Asset::Mine {
        return Err(Refusal::NotAllowed);
    }
    let live = p.manifest.policy_version;
    let keep = p.manifest.keep_versions;
    if receipt.policy_version > live || live.saturating_sub(receipt.policy_version) > keep {
        return Err(Refusal::StalePolicy);
    }
    // The kernel assigns `height`/`item` at recording, so an identical re-presentation carries
    // them as stored: compare everything but those two.
    if let Some(stored) = s.biz_receipts.get(&receipt.key) {
        let same = Receipt {
            height: stored.height,
            item: stored.item,
            ..receipt
        };
        if *stored == same {
            return Ok(());
        }
        return Err(Refusal::ConflictingReceipt);
    }
    // The MINE the receipt books has to come from somewhere real — `won`/`backing` may never
    // be minted (spec §4.1). It is the account's: the loser for `ObligationNet`, the rake or
    // fee payer for the rest — the settlement module presents the receipt under that account's
    // activity. A receipt naming no account credits nothing and is refused.
    let account = receipt.account.ok_or(Refusal::NotAllowed)?;
    s.debit(account, receipt.amount)?;
    let p = s.biz_pools.get_mut(&b).unwrap();
    p.won = add(p.won, receipt.amount);
    p.backing = add(p.backing, receipt.amount);
    p.period_won = add(p.period_won, receipt.amount);
    let mut stored = receipt;
    stored.height = s.height;
    stored.item = item;
    s.biz_receipts.insert(receipt.key, stored);
    harvest(s, b, fx);
    let (rule, delay) = {
        let p = s.biz_pools.get(&b).unwrap();
        (
            p.manifest.issuance_rule,
            p.manifest.eligibility_rule.delay_closes,
        )
    };
    if rule.timing != IssuanceTiming::AtAccept && rule.basis == IssuanceBasis::AttributedRevenue {
        if let Some(account) = receipt.account {
            let skew = u64::from(rule.timing == IssuanceTiming::AtPeriodClose);
            issue(s, b, account, receipt.amount, 0, skew, &rule, delay);
        }
    }
    fx.push(Effect::PoolRevenue {
        business: b,
        product: receipt.key.product,
        activity: receipt.key.activity,
        amount: receipt.amount,
    });
    Ok(())
}

/// The period's closes due by the block's day/epoch (spec §4.3). Called at every block; each
/// cadence decides its own due periods.
pub(crate) fn closes(s: &mut State, fx: &mut Vec<Effect>) {
    let pools: Vec<BusinessId> = s.biz_pools.keys().copied().collect();
    for b in pools {
        // What time made due lands here, at block level — never inside a refusable item, so a
        // refusal always leaves the `biz_*` leaves byte-identical.
        due(s, b, fx);
        let (closed, cadence, state) = {
            let Some(p) = s.biz_pools.get(&b) else {
                continue;
            };
            (
                p.closed,
                p.manifest.distribution_rule.cadence,
                p.manifest.lifecycle.state,
            )
        };
        if matches!(
            state,
            PoolState::Proposed | PoolState::Qualified | PoolState::Retired
        ) {
            continue;
        }
        let due_to = match cadence {
            Cadence::Daily => s.day,
            Cadence::Epochs(n) => s.epoch / n,
            Cadence::Manual => continue,
        };
        for period in closed..due_to {
            close(s, b, period, fx);
        }
    }
}

/// One close of a pool (spec §4.2, `house::close`): harvest, activate the pending units whose
/// delay elapsed, share the period's earnings into the index with the exact carry, record the
/// close, retire if the wind-down is done.
fn close(s: &mut State, b: BusinessId, period: u64, fx: &mut Vec<Effect>) {
    harvest(s, b, fx);
    // Pending entries are keyed by the close their units join the supply at — the delay each
    // obligation froze at accept is already inside the key.
    let mut activated = false;
    if let Some(units) = s.biz_pending.remove(&(b, period)) {
        let p = s.biz_pools.get_mut(&b).unwrap();
        p.supply = add(p.supply, units);
        activated = true;
    }
    let p = s.biz_pools.get_mut(&b).unwrap();
    let equity = p.backing.saturating_sub(p.queue_debt);
    let earnings = p.period_won.saturating_sub(p.period_lost);
    // W2-13 (`ECON-ISSUE04-MEMO` §4.1): for non-risk 100%-sharing pools (`floor == 0`,
    // `min_capacity == 0`, flat `1:1` share), earnings arriving while `supply < min_sharing`
    // (e.g. Day 0 before first-day units activate after the 1-close delay) carry forward into the
    // next period rather than stranding in `backing`. Risk-bearing pools retain them as buffer.
    let carry_forward = p.manifest.distribution_rule.floor == 0
        && p.manifest.risk_policy.min_capacity == 0
        && matches!(
            p.manifest.distribution_rule.share,
            ShareRule::Flat(r) if r.num == r.den && r.den > 0
        );
    p.period_won = 0;
    p.period_lost = 0;
    let (mut holders, mut released, mut step) = (0, 0, 0);
    if p.queue_debt == 0 && earnings > 0 {
        // The share fills from the equity the period began with, as `house::close` splits from
        // equity less earnings.
        holders = share(
            &p.manifest.distribution_rule.share,
            equity.saturating_sub(earnings),
            earnings,
        );
        let floor = p.manifest.distribution_rule.floor;
        released = holders.min(equity.saturating_sub(floor));
        let supply = p.supply;
        holders = if supply < p.manifest.distribution_rule.min_sharing {
            if carry_forward {
                p.period_won = earnings;
            }
            0
        } else {
            released
        };
        if holders > 0 {
            let (hi, lo) = mul_wide(holders, SCALE);
            let (lo, carried) = lo.overflowing_add(p.carry);
            let hi = hi + u128::from(carried);
            match div_rem_wide(hi, lo, supply) {
                Some((q, r)) if p.index.checked_add(q).is_some() => {
                    step = q;
                    p.index += q;
                    p.carry = r;
                    p.backing = sub(p.backing, holders);
                    p.committed = add(p.committed, holders);
                }
                _ => holders = 0,
            }
        }
    }
    s.biz_closes.insert((b, period), p.index);
    p.closed = period + 1;
    // Automatic retire: a winding-down pool with no obligations and no queue debt is done.
    if p.manifest.lifecycle.state == PoolState::WindingDown
        && p.queue_debt == 0
        && !s.biz_obligations.keys().any(|(bb, _)| *bb == b)
    {
        p.manifest.lifecycle.state = PoolState::Retired;
        fx.push(Effect::PoolLifecycle {
            business: b,
            state: PoolState::Retired,
        });
    }
    if earnings == 0 && !activated {
        return;
    }
    fx.push(Effect::PoolClosed {
        business: b,
        period,
        equity,
        earnings,
        shared: holders,
        released,
        step,
        supply: p.supply,
    });
}

/// The holders' part of `earnings` at `equity` under a share rule: `Flat` is the one rate;
/// `Tiered` fills the equity bands in order at each band's rate (`house::split` generalised).
fn share(rule: &ShareRule, equity: Amount, earnings: Amount) -> Amount {
    match rule {
        ShareRule::Flat(rate) => rate.of(earnings),
        ShareRule::Tiered(edges) => {
            // `house::split` generalised: the earnings that fill a band to its upper edge are
            // what the retained part (1 - holder rate) of them buys; the holder part of each
            // band's take is the share. `e` climbs only by what is retained.
            let (mut e, mut x, mut out) = (equity, earnings, 0u128);
            for (i, edge) in edges.iter().enumerate() {
                if x == 0 {
                    break;
                }
                let hi = edges.get(i + 1).map_or(Amount::MAX, |n| n.from);
                if e >= hi {
                    continue;
                }
                let rate = edge.rate;
                if rate.num >= rate.den {
                    out = add(out, x);
                    break;
                }
                let room = hi - e;
                let keep = rate.den - rate.num;
                let need = crate::num::checked_mul_div(room, rate.den, keep)
                    .map(|q| q + u128::from(q * keep < room * rate.den))
                    .unwrap_or(Amount::MAX);
                let take = x.min(need);
                let kept = room.min(crate::num::mul_div(take, keep, rate.den));
                out = add(out, take - kept);
                e = add(e, kept);
                x -= take;
            }
            out
        }
    }
}

/// `PoolFund` (spec §6.1): the funder grants backing — ordinary MINE moves in and `allocation`
/// grows. The signer is checked by `apply` reaching `transact` first; `who` is the signer.
pub fn fund(
    s: &mut State,
    b: BusinessId,
    who: AccountId,
    amount: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some(p) = s.biz_pools.get(&b) else {
        return Err(Refusal::NoSuchPool);
    };
    if p.manifest.authority.funder != who {
        return Err(Refusal::NotAllowed);
    }
    // Bankruptcy-remote retirement (D-305/D-307): funding stays open in `Retired` so unpaid FIFO
    // claims preserved across retirement can always be drained strictly oldest-first.
    if p.manifest.lifecycle.state == PoolState::Proposed {
        return Err(Refusal::PoolNotActive);
    }
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    s.debit(who, amount)?;
    let p = s.biz_pools.get_mut(&b).unwrap();
    p.allocation = add(p.allocation, amount);
    p.backing = add(p.backing, amount);
    harvest(s, b, fx);
    fx.push(Effect::PoolFunded {
        business: b,
        account: who,
        amount,
    });
    Ok(())
}

/// `PoolClaim` (spec §5): the account takes what the index accrued to its units, into ordinary
/// MINE — `house::claim` verbatim in shape.
pub fn claim(
    s: &mut State,
    b: BusinessId,
    who: AccountId,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some(p) = s.biz_pools.get(&b) else {
        return Err(Refusal::NoSuchPool);
    };
    if p.manifest.lifecycle.state == PoolState::Proposed {
        return Err(Refusal::PoolNotActive);
    }
    let Some(a) = s.biz_accounts.get(&(b, who)) else {
        return Err(Refusal::ZeroAmount);
    };
    let a = settled(a, p.index, &s.biz_closes, b);
    let amount = a.accrued.min(p.committed - p.claimed);
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let mut a = a;
    a.accrued = 0;
    a.claimed = add(a.claimed, amount);
    s.biz_accounts.insert((b, who), a);
    let p = s.biz_pools.get_mut(&b).unwrap();
    p.claimed = add(p.claimed, amount);
    s.credit(who, amount);
    fx.push(Effect::PoolClaimed {
        business: b,
        account: who,
        amount,
    });
    Ok(())
}

/// `PoolCollect` (spec §2.2/§6): a funded claim's owner takes it.
pub fn collect(
    s: &mut State,
    b: BusinessId,
    who: AccountId,
    claim: u64,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if !s.biz_pools.contains_key(&b) {
        return Err(Refusal::NoSuchPool);
    }
    let Some(c) = s.biz_claims.get(&(b, claim)).copied() else {
        return Err(Refusal::ObligationSettled);
    };
    if c.account != who {
        return Err(Refusal::NotAllowed);
    }
    s.biz_claims.remove(&(b, claim));
    let p = s.biz_pools.get_mut(&b).unwrap();
    p.claims_unpaid = sub(p.claims_unpaid, c.owed);
    p.paid = add(p.paid, c.owed);
    s.credit_winnings(who, c.owed);
    fx.push(Effect::PoolCollected {
        business: b,
        account: who,
        claim,
        amount: c.owed,
    });
    Ok(())
}

/// `TableInput::Pool`'s dispatch (spec §4.1/§6): the settlement-module capabilities.
pub fn call(
    s: &mut State,
    b: BusinessId,
    item: u32,
    call: PoolCall,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    match call {
        PoolCall::Accept {
            account,
            product,
            terms,
        } => accept(s, b, account, product, terms).map(|_| ()),
        PoolCall::SettleActivity {
            obligation,
            returned,
            fees,
            rake,
        } => settle(s, b, item, obligation, returned, &fees, rake, None, fx),
        PoolCall::RecordRevenue { receipt } => record_revenue(s, b, item, receipt, fx),
        PoolCall::RefundObligation { obligation } => give_back(s, b, obligation, fx),
        PoolCall::AcceptFromHold {
            lobby,
            key,
            product,
            terms,
        } => accept_from_hold(s, b, lobby, key, product, terms).map(|_| ()),
    }
}

/// `ChainInput::PoolAdmin`'s dispatch (spec §6.1): every admin transition guards before it
/// mutates, and none of them may touch the accrued/checkpoint/claimed/issued/supply fields, a
/// frozen obligation, the queue's owed values, a receipt, or another pool's id.
pub fn admin(
    s: &mut State,
    b: BusinessId,
    item: u32,
    call: PoolAdmin,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    match call {
        PoolAdmin::Propose { manifest } => {
            if s.biz_pools.contains_key(&b) {
                return Err(Refusal::PoolAdmission);
            }
            manifest.check(&s.params)?;
            if manifest.business_id != b
                || manifest.policy_version != 1
                || manifest.lifecycle.state != PoolState::Proposed
            {
                return Err(Refusal::PoolAdmission);
            }
            let mut manifest = manifest;
            manifest.lifecycle.proposed_ms = s.time_ms;
            s.biz_pools.insert(
                b,
                PoolLedger {
                    manifest,
                    ..PoolLedger::default()
                },
            );
            // The manifest's declared products are admitted at proposal, open.
            let products = s
                .biz_pools
                .get(&b)
                .unwrap()
                .manifest
                .product_registry
                .products
                .clone();
            for product in products {
                s.biz_products.insert(
                    (b, product),
                    ProductEntry {
                        product,
                        claim_style: ClaimStyle::AtSettle,
                        open: true,
                        rules_hash: [0; 32],
                        attribution: AttributionFormat::Settlement,
                    },
                );
            }
            fx.push(Effect::PoolLifecycle {
                business: b,
                state: PoolState::Proposed,
            });
            Ok(())
        }
        PoolAdmin::Qualify { gates } => {
            let Some(p) = s.biz_pools.get_mut(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            if p.manifest.lifecycle.state != PoolState::Proposed {
                return Err(Refusal::PoolNotActive);
            }
            p.manifest.lifecycle.state = PoolState::Qualified;
            p.manifest.lifecycle.qualified_ms = s.time_ms;
            p.gates = Some(gates);
            fx.push(Effect::PoolLifecycle {
                business: b,
                state: PoolState::Qualified,
            });
            Ok(())
        }
        PoolAdmin::Activate => {
            let open_product = s.biz_products.iter().any(|((bb, _), e)| *bb == b && e.open);
            let Some(p) = s.biz_pools.get_mut(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            if p.manifest.lifecycle.state != PoolState::Qualified {
                return Err(Refusal::PoolNotActive);
            }
            if p.backing < p.manifest.risk_policy.min_capacity || !open_product {
                return Err(Refusal::PoolNotFunded);
            }
            p.manifest.lifecycle.state = PoolState::Active;
            p.manifest.lifecycle.activated_ms = s.time_ms;
            fx.push(Effect::PoolLifecycle {
                business: b,
                state: PoolState::Active,
            });
            Ok(())
        }
        PoolAdmin::Amend { manifest, epoch } => {
            manifest.check(&s.params)?;
            let Some(p) = s.biz_pools.get(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            if !matches!(
                p.manifest.lifecycle.state,
                PoolState::Qualified
                    | PoolState::Active
                    | PoolState::AdmissionPaused
                    | PoolState::WindingDown
            ) {
                return Err(Refusal::PoolNotActive);
            }
            // Payables refer to custody entries by ordinal; the declared map is structural.
            if manifest.business_id != b
                || manifest.policy_version != p.manifest.policy_version + 1
                || manifest.custody_accounts != p.manifest.custody_accounts
            {
                return Err(Refusal::PoolAdmission);
            }
            if epoch < s.epoch + p.manifest.authority.notice_epochs {
                return Err(Refusal::BadAnnouncement);
            }
            if p.pending_amend.is_some() {
                return Err(Refusal::PoolAdmission);
            }
            if changes_curve(&p.manifest.issuance_rule, &manifest.issuance_rule)
                && s.biz_obligations.keys().any(|(bb, _)| *bb == b)
            {
                return Err(Refusal::PoolAdmission);
            }
            if s.perp_markets.values().any(|m| {
                m.business == b
                    && !crate::perp::d224_bounds_ok(m.source, &m.manifest, &m.rules, &manifest)
            }) {
                return Err(Refusal::PoolAdmission);
            }
            let policy_version = manifest.policy_version;
            let p = s.biz_pools.get_mut(&b).unwrap();
            p.pending_amend = Some((epoch, manifest));
            fx.push(Effect::PoolAmended {
                business: b,
                policy_version,
            });
            Ok(())
        }
        PoolAdmin::AdmitProduct { entry } => {
            let Some(p) = s.biz_pools.get(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            if !matches!(
                p.manifest.lifecycle.state,
                PoolState::Qualified | PoolState::Active | PoolState::AdmissionPaused
            ) {
                return Err(Refusal::PoolNotActive);
            }
            match &p.manifest.product_registry.rule {
                RegistryRule::AuthorityOnly => {}
                RegistryRule::Allowlist(listed) => {
                    if !listed.contains(&entry.product) {
                        return Err(Refusal::NoSuchProduct);
                    }
                }
            }
            if s.biz_products.contains_key(&(b, entry.product)) {
                return Err(Refusal::PoolAdmission);
            }
            s.biz_products.insert((b, entry.product), entry);
            fx.push(Effect::PoolProduct {
                business: b,
                product: entry.product,
                open: entry.open,
            });
            Ok(())
        }
        PoolAdmin::RetireProduct { product } => {
            let Some(p) = s.biz_pools.get(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            if matches!(
                p.manifest.lifecycle.state,
                PoolState::Proposed | PoolState::Retired
            ) {
                return Err(Refusal::PoolNotActive);
            }
            let Some(entry) = s.biz_products.get_mut(&(b, product)) else {
                return Err(Refusal::NoSuchProduct);
            };
            entry.open = false;
            fx.push(Effect::PoolProduct {
                business: b,
                product,
                open: false,
            });
            Ok(())
        }
        PoolAdmin::SetAdmission { open } => {
            let Some(p) = s.biz_pools.get_mut(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            let state = p.manifest.lifecycle.state;
            match (open, state) {
                (false, PoolState::Active) => {
                    p.manifest.lifecycle.state = PoolState::AdmissionPaused
                }
                (true, PoolState::AdmissionPaused) => {
                    p.manifest.lifecycle.state = PoolState::Active
                }
                _ => return Err(Refusal::PoolNotActive),
            }
            fx.push(Effect::PoolLifecycle {
                business: b,
                state: p.manifest.lifecycle.state,
            });
            Ok(())
        }
        PoolAdmin::EmergencyPause => {
            let Some(p) = s.biz_pools.get_mut(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            if !p.manifest.authority.emergency.may_pause_obligations {
                return Err(Refusal::NotAllowed);
            }
            if !matches!(
                p.manifest.lifecycle.state,
                PoolState::Active | PoolState::AdmissionPaused
            ) {
                return Err(Refusal::PoolNotActive);
            }
            p.manifest.lifecycle.state = PoolState::AdmissionPaused;
            fx.push(Effect::PoolLifecycle {
                business: b,
                state: PoolState::AdmissionPaused,
            });
            Ok(())
        }
        PoolAdmin::WindDown { epoch } => {
            let Some(p) = s.biz_pools.get(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            if !matches!(
                p.manifest.lifecycle.state,
                PoolState::Active | PoolState::AdmissionPaused
            ) {
                return Err(Refusal::PoolNotActive);
            }
            let notice = p.manifest.authority.notice_epochs;
            let early = p.manifest.authority.emergency.may_wind_down;
            if epoch < s.epoch + notice && !(early && epoch >= s.epoch) {
                return Err(Refusal::BadAnnouncement);
            }
            let p = s.biz_pools.get_mut(&b).unwrap();
            if epoch <= s.epoch {
                p.manifest.lifecycle.state = PoolState::WindingDown;
                fx.push(Effect::PoolLifecycle {
                    business: b,
                    state: PoolState::WindingDown,
                });
            } else {
                p.wind_down_epoch = Some(epoch);
            }
            Ok(())
        }
        PoolAdmin::Close { period } => {
            let Some(p) = s.biz_pools.get(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            if p.manifest.distribution_rule.cadence != Cadence::Manual {
                return Err(Refusal::NotAllowed);
            }
            if !may_settle(p.manifest.lifecycle.state) {
                return Err(Refusal::PoolNotActive);
            }
            if period != p.closed {
                return Err(Refusal::PoolNotActive);
            }
            close(s, b, period, fx);
            Ok(())
        }
        PoolAdmin::Grant { amount } => {
            let Some(p) = s.biz_pools.get(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            // Bankruptcy-remote retirement (D-305/D-307): grants stay open in `Retired` so late
            // funding drains preserved FIFO claims oldest-first.
            if p.manifest.lifecycle.state == PoolState::Proposed {
                return Err(Refusal::PoolNotActive);
            }
            if amount == 0 {
                return Err(Refusal::ZeroAmount);
            }
            let funder = p.manifest.authority.funder;
            s.debit(funder, amount)?;
            let activity = {
                let p = s.biz_pools.get_mut(&b).unwrap();
                p.allocation = add(p.allocation, amount);
                p.backing = add(p.backing, amount);
                let activity = p.next_obligation;
                p.next_obligation += 1;
                activity
            };
            let key = ReceiptKey {
                business: b,
                product: ProductId(u32::MAX),
                activity,
            };
            s.biz_receipts.insert(
                key,
                Receipt {
                    key,
                    policy_version: s.biz_pools.get(&b).unwrap().manifest.policy_version,
                    account: Some(funder),
                    height: s.height,
                    item,
                    amount,
                    asset: Asset::Mine,
                    kind: RevenueSource::Grant,
                },
            );
            harvest(s, b, fx);
            fx.push(Effect::PoolFunded {
                business: b,
                account: funder,
                amount,
            });
            Ok(())
        }
        PoolAdmin::Retire => {
            let Some(p) = s.biz_pools.get(&b) else {
                return Err(Refusal::NoSuchPool);
            };
            // Bankruptcy-remote retirement (D-305/D-307): allowed once all open obligations have
            // settled, even with unpaid FIFO claims in `biz_queue`. Claims survive retirement
            // untouched and drain strictly FIFO whenever funding arrives.
            if p.manifest.lifecycle.state != PoolState::WindingDown
                || s.biz_obligations.keys().any(|(bb, _)| *bb == b)
            {
                return Err(Refusal::PoolNotActive);
            }
            let p = s.biz_pools.get_mut(&b).unwrap();
            p.manifest.lifecycle.state = PoolState::Retired;
            fx.push(Effect::PoolLifecycle {
                business: b,
                state: PoolState::Retired,
            });
            Ok(())
        }
        PoolAdmin::PayPayable { payee } => pay_payable(s, b, payee, fx),
    }
}

/// Routes exact, already-collected venue fee legs into an active or settling business pool:
/// - `artist_fee` accrues into frozen `PayeeRef::account(artist)` in `biz_payables` (`K8`
///   Mechanism 1, drained permissionlessly via `PoolPayPayable`).
/// - `pool_fee` enters the pool's `Vault` (`won`, `backing`, `period_won`), drains any FIFO queue,
///   and issues participation units strictly on `pool_fee` paid (never principal or gross volume).
///
/// The caller must already have debited `artist_fee + pool_fee` from the payer or isolated reserve
/// so global MINE conservation holds identically.
pub(crate) fn credit_venue_fees(
    s: &mut State,
    b: BusinessId,
    artist: AccountId,
    artist_fee: Amount,
    pool_fee: Amount,
    fee_payer: AccountId,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some(p) = s.biz_pools.get(&b) else {
        return Err(Refusal::NoSuchPool);
    };
    if !may_settle(p.manifest.lifecycle.state) {
        return Err(Refusal::PoolNotActive);
    }
    if artist_fee > 0 {
        if s.is_service_key(&artist) {
            return Err(Refusal::NotAllowed);
        }
        let payee = PayeeRef::account(artist);
        let p = s.biz_pools.get_mut(&b).unwrap();
        p.payables_in = add(p.payables_in, artist_fee);
        p.payables_unpaid = add(p.payables_unpaid, artist_fee);
        let owed = s.biz_payables.get(&(b, payee)).copied().unwrap_or(0);
        s.biz_payables.insert((b, payee), add(owed, artist_fee));
    }
    if pool_fee > 0 {
        let (rule, delay) = {
            let p = s.biz_pools.get_mut(&b).unwrap();
            p.won = add(p.won, pool_fee);
            p.backing = add(p.backing, pool_fee);
            p.period_won = add(p.period_won, pool_fee);
            (
                p.manifest.issuance_rule,
                p.manifest.eligibility_rule.delay_closes,
            )
        };
        harvest(s, b, fx);
        if rule.timing != IssuanceTiming::AtAccept && rule.basis == IssuanceBasis::AttributedRevenue
        {
            let skew = u64::from(rule.timing == IssuanceTiming::AtPeriodClose);
            issue(s, b, fee_payer, pool_fee, 0, skew, &rule, delay);
        }
    }
    Ok(())
}

/// Permissionless payable drain (D-224 K8 + PS04): anyone may push accrued `biz_payables` to
/// the payee's frozen destination (`FwdPayOut` pattern). Direct account destinations
/// (`PayeeDestination::Account`) are frozen in the `biz_payables` key itself at accrual, and
/// manifest custody slots (`PayeeDestination::CustodySlot`) are immutable across amendments (PS04),
/// so accrued destinations can never be redirected. Ownerless sinks refuse rather than guess.
pub fn pay_payable(
    s: &mut State,
    b: BusinessId,
    payee: PayeeRef,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    let Some(p) = s.biz_pools.get(&b) else {
        return Err(Refusal::NoSuchPool);
    };
    let owed = s.biz_payables.get(&(b, payee)).copied().unwrap_or(0);
    if owed == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let owner = match payee.destination() {
        PayeeDestination::Account(dest) => {
            if s.is_service_key(&dest) {
                return Err(Refusal::NotAllowed);
            }
            dest
        }
        PayeeDestination::CustodySlot(slot) => p
            .manifest
            .custody_accounts
            .entries
            .iter()
            .filter(|e| e.compartment == CompartmentId::Payable)
            .nth(slot as usize)
            .and_then(|e| e.owner)
            .ok_or(Refusal::NotAllowed)?,
    };
    s.biz_payables.remove(&(b, payee));
    let p = s.biz_pools.get_mut(&b).unwrap();
    p.payables_unpaid = sub(p.payables_unpaid, owed);
    p.paid = add(p.paid, owed);
    s.credit_winnings(owner, owed);
    fx.push(Effect::PoolPayable {
        business: b,
        payee,
        account: owner,
        amount: owed,
    });
    Ok(())
}

/// Settles `who` against `b`'s reward index and locks `amount` eligible units into dormant spot
/// custody (excluded from active `p.supply` while in the AMM or a resting limit order).
/// Refuses if the pool is absent, non-transferable, or lacks eligible units; pending units stay locked.
pub(crate) fn lock_units_to_spot(
    s: &mut State,
    b: BusinessId,
    who: AccountId,
    amount: Amount,
) -> Result<(), Refusal> {
    if amount == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let p = s.biz_pools.get(&b).ok_or(Refusal::NoSuchPool)?;
    if !p.manifest.ownership_asset.transferable {
        return Err(Refusal::NotAllowed);
    }
    let index = p.index;
    let Some(raw) = s.biz_accounts.get(&(b, who)) else {
        return Err(Refusal::Insufficient);
    };
    let mut a = settled(raw, index, &s.biz_closes, b);
    if a.eligible < amount {
        return Err(Refusal::Insufficient);
    }
    a.eligible -= amount;
    s.biz_accounts.insert((b, who), a);
    let p = s
        .biz_pools
        .get_mut(&b)
        .expect("biz pool verified present above");
    p.supply = sub(p.supply, amount);
    Ok(())
}

/// Settles `who` at `b`'s current reward index and unlocks `amount` dormant units back into
/// `who`'s eligible balance and active `p.supply`.
pub(crate) fn unlock_units_from_spot(s: &mut State, b: BusinessId, who: AccountId, amount: Amount) {
    if amount == 0 {
        return;
    }
    let Some(index) = s.biz_pools.get(&b).map(|p| p.index) else {
        return;
    };
    let mut a = s
        .biz_accounts
        .get(&(b, who))
        .map(|raw| settled(raw, index, &s.biz_closes, b))
        .unwrap_or(HolderAccount {
            checkpoint: index,
            ..HolderAccount::default()
        });
    a.eligible = add(a.eligible, amount);
    s.biz_accounts.insert((b, who), a);
    let p = s
        .biz_pools
        .get_mut(&b)
        .expect("biz pool verified present above");
    p.supply = add(p.supply, amount);
}

/// Credits MINE swap fees from `b`'s spot pool directly into the business pool's revenue
/// (draining any queued winner debt first, then sharing with holders at period close; 0% studio cut).
pub(crate) fn credit_spot_fee(s: &mut State, b: BusinessId, fee: Amount, fx: &mut Vec<Effect>) {
    if fee == 0 {
        return;
    }
    let Some(p) = s.biz_pools.get_mut(&b) else {
        return;
    };
    p.backing = add(p.backing, fee);
    p.won = add(p.won, fee);
    p.period_won = add(p.period_won, fee);
    harvest(s, b, fx);
}
