//! Curated generative art on bonding curves (`docs/design/ART-VERTICAL.md`, strands AR-05/AR-06).
//!
//! Every curve price and fee partition executes in pure `u128`/`u256` integer arithmetic through
//! [`crate::num`] with zero floats. Every state leaf ([`ArtRelease`], [`ArtToken`]) is a flat
//! primitive record with no 128-bit enum payloads so Kani proofs verify cleanly.
//!
//! Primary mints, burns, and secondary P2P buys clear deterministically once per block at the end
//! of `apply::step` (`clear`), eliminating intra-block transaction-ordering MEV while preserving
//! exact curve reserve conservation (`A1`), supply/serial bounds (`A2`), permanent tombstones
//! (`A3`), unique serials (`A4`), global MINE conservation (`A5`), exact fee partitioning with 0%
//! studio cut (`A6`), bound-MINE exclusion (`A7`), and anti-self-match / zero-dilution ART pool
//! issuance (`A8`).

use std::collections::BTreeMap;

use crate::biz::{
    AssetKind, AttributionFormat, Cadence, ClaimStyle, CompartmentId, CustodyEntry, CustodyMap,
    DistributionRule, EligibilityRule, EmergencyRights, IssuanceBasis, IssuanceRule,
    IssuanceTiming, Lifecycle, OwnershipAsset, PoolAuthority, PoolLedger, PoolManifest, PoolState,
    ProductEntry, ProductRegistry, Rate, RegistryRule, RevenueSource, RiskPolicy, ShareRule,
};
use crate::effect::{Effect, Refusal};
use crate::input::Authority;
use crate::num::{add, checked_mul_div, cmp_products, sub, Amount, BPS};
use crate::state::State;
use crate::types::{AccountId, Asset, BusinessId, Owner, ProductId};

/// Canonical `BusinessId` for the ART holder pool (`0=EDGE, 1=PERP, 2=RAKE, 3=MYTH, 4=ART`).
pub const ART_BUSINESS_ID: BusinessId = crate::types::business_ids::ART;

/// Default product id registered on the ART business pool.
pub const ART_PRODUCT_ID: ProductId = ProductId(1);

/// Fixed-point scale (`10^18`), matching `biz::SCALE` and `house::SCALE`.
pub const SCALE: u128 = crate::biz::SCALE;

/// Default minimum eligible supply gate (`10^15` = 0.001 ART units, matching `ECON-ISSUE04-MEMO` B2).
pub const ART_MIN_SHARING: u128 = 1_000_000_000_000_000;

/// Maximum editions minted in a single `ArtMint` transaction (`ART-VERTICAL.md` §3.6).
pub const MAX_MINT_COUNT: u8 = 4;

/// Maximum simultaneously active editions allowed on a single curated release, bounding
/// `validate_release` and `reserve_at` loops deterministically.
pub const MAX_RELEASE_ACTIVE: u32 = 65_536;

/// Minimum blocks between creating or changing a token's P2P ask (`ART-VERTICAL.md` §4.2, MYTH M12).
pub const ASK_COOLDOWN_BLOCKS: u64 = 100;

/// Secondary P2P listing pricing mode: fixed MINE amount (`ask_price` > 0).
pub const ASK_MODE_FIXED: u8 = 0;

/// Secondary P2P listing pricing mode: live curve sell-back bid plus `ask_price` premium (`>= 0`).
pub const ASK_MODE_CURVE_PLUS: u8 = 1;

/// Default commit-reveal delay in blocks for blind ART mints (`AUD-03`, `PRODUCTION-GOAL.md` §4:
/// 300 blocks ≈ 60 seconds at 5 blocks/second).
pub const DEFAULT_REVEAL_DELAY_BLOCKS: u64 = 300;

/// Maximum committed ART editions automatically revealed per block in the head-of-block drain
/// (`AUD-03`); any backlog beyond this bound can also be revealed permissionlessly via `ArtReveal`.
pub const MAX_ART_REVEALS_PER_BLOCK: usize = 64;

/// Curve family tag: `P(s) = P0 + floor((P_cap - P0) * s / (max_active - 1))`.
pub const CURVE_LINEAR: u8 = 0;

/// Curve family tag: `P(s) = floor(P0 * r^s / SCALE)` via fixed-point exponentiation by squaring.
pub const CURVE_EXPONENTIAL: u8 = 1;

/// Curve family tag: Rational Sigmoid (Hill `n = 3`), normalized to `P_cap` at `s = max_active - 1`.
pub const CURVE_RATIONAL_SIGMOID: u8 = 2;

/// Required Hill exponent (`n = 3`) for [`CURVE_RATIONAL_SIGMOID`].
pub const SIGMOID_HILL_N: u128 = 3;

/// Canonical numeric identifier for Release 1 (`Substrate Mountain`).
///
/// Per owner ruling D-382 (21 Nov 2026), Release 1 routes 100% of mint, burn, and secondary
/// fees to the ART Holder Pool (`0 bps` to any founder/artist account, `0 bps` studio cut).
pub const RELEASE1_ID: u32 = 1;

/// Default Release 1 active supply cap (`N_max = 256`).
pub const RELEASE1_MAX_ACTIVE: u32 = 256;

/// Default Release 1 hard cumulative mint ceiling (`max_mints = 384`).
pub const RELEASE1_MAX_MINTS: u32 = 384;

/// Default Release 1 Exponential step multiplier `r ~ (1120/100)^(1/255) * 10^18`.
pub const EXP_R_STEP_RELEASE1: u128 = 1_009_523_809_523_809_524;

/// Default Release 1 Rational Sigmoid midpoint (`M = 128`).
pub const SIGMOID_MIDPOINT_RELEASE1: u128 = 128;

/// Default total mint fee (`500 bps` = 5.0%: 100% to ART Holder Pool on Release 1, 0% studio).
pub const DEFAULT_MINT_FEE_BPS: u16 = 500;
/// Default artist share of mint fee (`0 bps` per owner ruling D-382: Release 1 fees go 100% to ART holders).
pub const DEFAULT_ARTIST_MINT_BPS: u16 = 0;
/// Default total burn fee (`500 bps` = 5.0%: 100% to ART Holder Pool on Release 1, 0% studio).
pub const DEFAULT_BURN_FEE_BPS: u16 = 500;
/// Default artist share of burn fee (`0 bps` per owner ruling D-382: Release 1 fees go 100% to ART holders).
pub const DEFAULT_ARTIST_BURN_BPS: u16 = 0;
/// Default total secondary P2P fee (`500 bps` = 5.0%: 100% to ART Holder Pool on Release 1, 0% studio).
pub const DEFAULT_SECONDARY_FEE_BPS: u16 = 500;
/// Default artist share of secondary P2P fee (`0 bps` per owner ruling D-382: Release 1 fees go 100% to ART holders).
pub const DEFAULT_ARTIST_SECONDARY_BPS: u16 = 0;

/// Standard external-artist mint royalty for curated Release 2+ (`350 bps` = 3.5%).
pub const EXTERNAL_ARTIST_MINT_BPS: u16 = 350;
/// Standard external-artist burn royalty for curated Release 2+ (`250 bps` = 2.5%).
pub const EXTERNAL_ARTIST_BURN_BPS: u16 = 250;
/// Standard external-artist secondary P2P royalty for curated Release 2+ (`250 bps` = 2.5%).
pub const EXTERNAL_ARTIST_SECONDARY_BPS: u16 = 250;

/// Canonical multi-file on-chain ART bundle format (`RSARTB01` deterministic binary archive).
pub const ART_BUNDLE_FORMAT_RSARTB01: u8 = 1;
/// On-chain script/dependency compression tag: raw uncompressed bytes.
pub const ART_COMPRESSION_NONE: u8 = 0;
/// On-chain script/dependency compression tag: RFC 1952 deterministic gzip.
pub const ART_COMPRESSION_GZIP: u8 = 1;
/// On-chain script/dependency compression tag: RFC 7932 deterministic brotli.
pub const ART_COMPRESSION_BROTLI: u8 = 2;
/// Maximum raw byte length of a single on-chain script or dependency chunk (`32 KiB`).
pub const MAX_ART_CHUNK_BYTES: usize = 32 * 1024;
/// Maximum number of chunks in a single on-chain release bundle or dependency (`256` = up to `8 MiB`).
pub const MAX_ART_CHUNKS: u32 = 256;
/// Maximum decompressed size of an on-chain release bundle or dependency (`16 MiB`).
pub const MAX_ART_UNCOMPRESSED_BYTES: u32 = 16 * 1024 * 1024;
/// Maximum UTF-8 byte length of an on-chain release trait schema JSON document (`32 KiB`).
pub const MAX_ART_TRAIT_SCHEMA_BYTES: usize = 32 * 1024;
/// Maximum UTF-8 byte length of a release render entry point path (`128 B`).
pub const MAX_ART_ENTRY_POINT_BYTES: usize = 128;
/// Maximum UTF-8 byte length of an on-chain dependency `name@version` identifier (`128 B`).
pub const MAX_ART_DEP_NAME_BYTES: usize = 128;
/// Maximum number of on-chain dependencies referenced by a single release (`16`).
pub const MAX_ART_DEPS_PER_RELEASE: usize = 16;

/// Flat, Kani-safe curated release leaf (`State::art_releases`, `kcodec` `ka\x01<release_id>`).
///
/// Matches `services/art-ledger/src/leaves.rs::ArtReleaseLeaf` field-for-field (186 bytes big-endian)
/// so Phase 0 ledger exports round-trip byte-identically into `kcodec`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtRelease {
    /// Unique numeric release identifier (`>= 1`).
    pub release_id: u32,
    /// Curated artist receiving frozen royalties via `K8` Mechanism 1.
    pub artist: AccountId,
    /// `BLAKE3` digest of the immutable deterministic generator bundle.
    pub code_hash: [u8; 32],
    /// Curve family discriminant (`0 = Linear`, `1 = Exponential`, `2 = RationalSigmoid`).
    pub curve_kind: u8,
    /// Opening price `P(0)` in smallest units of MINE.
    pub p0: Amount,
    /// Cap price `P(max_active - 1)` in smallest units of MINE.
    pub p_cap: Amount,
    /// Family-specific param A (`0` for Linear, `r` scaled by `10^18` for Exponential, midpoint `M` for Sigmoid).
    pub param_a: u128,
    /// Family-specific param B (`3` for RationalSigmoid, `0` otherwise).
    pub param_b: u128,
    /// Maximum simultaneously live editions on the curve (`>= 2`).
    pub max_active: u32,
    /// Hard cumulative mint ceiling across the release's lifetime (`>= max_active`).
    pub max_mints: u32,
    /// Current number of live (unburned) editions.
    pub active_supply: u32,
    /// Highest serial issued so far (`0` before first mint, `<= max_mints`).
    pub next_serial: u32,
    /// Isolated curve reserve balance (`== Σ_{i=0}^{active_supply - 1} P(i)` identically).
    pub reserve: Amount,
    /// Total mint fee in basis points (`<= 10_000`).
    pub mint_fee_bps: u16,
    /// Total burn fee in basis points (`<= 10_000`).
    pub burn_fee_bps: u16,
    /// Artist share of mint fee in basis points (`<= mint_fee_bps`).
    pub artist_mint_bps: u16,
    /// Artist share of burn fee in basis points (`<= burn_fee_bps`).
    pub artist_burn_bps: u16,
    /// Total secondary P2P fee in basis points (`<= 10_000`).
    pub secondary_fee_bps: u16,
    /// Artist share of secondary P2P fee in basis points (`<= secondary_fee_bps`).
    pub artist_secondary_bps: u16,
    /// Block height at which minting opens.
    pub open_height: u64,
    /// Whether primary minting is currently paused.
    pub paused: bool,
    /// Blocks between mint commit and blind seed reveal (`>= 1`, default `300` ≈ 60 s; `AUD-03`).
    pub reveal_delay_blocks: u64,
    /// Undistributed cost-basis burn-cap surplus held in `reserve` for remaining collectors (`V4.2 R8`).
    /// Satisfies `reserve == reserve_at(rel, active_supply) + surplus_pool` identically (`0` when empty).
    pub surplus_pool: Amount,
    /// Cumulative burn-cap surplus per remaining live edition, scaled by `SCALE = 10^18` (`V4.2 R8`).
    pub surplus_index_scaled: u128,
}

/// Flat, Kani-safe serialized artwork token leaf (`State::art_tokens`, `kcodec` `ka\x02<rel><ser>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtToken {
    /// Release identifier.
    pub release_id: u32,
    /// Monotonic 1-based serial (`1 <= serial <= release.next_serial`).
    pub serial: u32,
    /// Current owner (or final burner when `burned == true`).
    pub owner: AccountId,
    /// Immutable 256-bit artwork seed derived via BLAKE3-256 at `reveal_height` from delayed
    /// chain beacon + consensus view entropy (`[0; 32]` until `revealed == true`; `AUD-03`).
    pub seed: [u8; 32],
    /// Block height at which this edition was minted (committed).
    pub mint_height: u64,
    /// Base curve principal paid for this edition at mint.
    pub mint_price: Amount,
    /// Permanent burn tombstone flag (once `true`, irreversible per invariant `A3`).
    pub burned: bool,
    /// Block height when burned (`0` while live).
    pub burn_height: u64,
    /// Net burn proceeds paid to the burner (`0` while live).
    pub burn_payout: Amount,
    /// Whether an active P2P ask listing stands on this token.
    pub listed: bool,
    /// Pricing mode (`ASK_MODE_FIXED = 0` for fixed price; `ASK_MODE_CURVE_PLUS = 1` for curve bid + premium).
    pub ask_mode: u8,
    /// Fixed-price P2P ask or curve-relative premium in MINE (`0` when unlisted).
    pub ask_price: Amount,
    /// Last block height an ask was set (`0` until listed; enforces 100-block cooldown).
    pub ask_height: u64,
    /// Secondary fee basis points pinned at listing (`0` when unlisted).
    pub ask_fee_bps: u16,
    /// Whether this edition's final artwork seed has been revealed (`AUD-03`).
    pub revealed: bool,
    /// Earliest block height at which this edition's seed reveals (`mint_height + reveal_delay_blocks`).
    pub reveal_height: u64,
    /// Snapshot of `ArtRelease::surplus_index_scaled` when this edition was minted (`V4.2 R8`).
    pub mint_surplus_index_scaled: u128,
}

/// Immutable specification supplied to `ArtAdmin::AdmitRelease`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtReleaseSpec {
    /// Unique numeric release identifier (`>= 1`).
    pub release_id: u32,
    /// Curated artist account receiving frozen royalties.
    pub artist: AccountId,
    /// `BLAKE3` digest of the deterministic generator bundle.
    pub code_hash: [u8; 32],
    /// Curve family tag (`CURVE_LINEAR`, `CURVE_EXPONENTIAL`, or `CURVE_RATIONAL_SIGMOID`).
    pub curve_kind: u8,
    /// Opening price `P(0)`.
    pub p0: Amount,
    /// Cap price `P(max_active - 1)`.
    pub p_cap: Amount,
    /// Curve parameter A.
    pub param_a: u128,
    /// Curve parameter B.
    pub param_b: u128,
    /// Maximum simultaneously live editions (`>= 2`).
    pub max_active: u32,
    /// Hard cumulative mint ceiling (`>= max_active`).
    pub max_mints: u32,
    /// Total mint fee in basis points.
    pub mint_fee_bps: u16,
    /// Total burn fee in basis points.
    pub burn_fee_bps: u16,
    /// Artist share of mint fee in basis points.
    pub artist_mint_bps: u16,
    /// Artist share of burn fee in basis points.
    pub artist_burn_bps: u16,
    /// Total secondary P2P fee in basis points.
    pub secondary_fee_bps: u16,
    /// Artist share of secondary P2P fee in basis points.
    pub artist_secondary_bps: u16,
    /// Block height at which minting opens.
    pub open_height: u64,
    /// Commit-reveal delay in blocks (`0` defaults to [`DEFAULT_REVEAL_DELAY_BLOCKS`] = `300`).
    pub reveal_delay_blocks: u64,
}

/// Immutable on-chain dependency library record (Art Blocks dependency-registry pattern;
/// `State::art_dependencies`, `kcodec` `ka\x06<dep_id>`).
///
/// Chunks live in `State::art_dep_chunks[(dep_id, chunk_index)]` (`ka\x07<dep_id><idx>`).
/// Once `sealed == true`, neither metadata nor chunks can ever change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtDependency {
    /// Unique dependency identifier (`>= 1`).
    pub dep_id: u32,
    /// Canonical UTF-8 identifier and version (e.g. `"p5@1.9.0"`, `1..=128` bytes).
    pub name_version: Vec<u8>,
    /// Deterministic compression algorithm (`0 = None`, `1 = Gzip RFC 1952`, `2 = Brotli RFC 7932`).
    pub compression: u8,
    /// Total number of chunks (`1..=MAX_ART_CHUNKS`).
    pub chunk_count: u32,
    /// Exact byte length of the concatenated chunk stream.
    pub stored_bytes: u32,
    /// Exact byte length after deterministic decompression (`<= MAX_ART_UNCOMPRESSED_BYTES`).
    pub uncompressed_bytes: u32,
    /// `BLAKE3-256` digest of the concatenated chunk stream (verified on-chain at seal).
    pub stored_blake3: [u8; 32],
    /// `SHA-256` digest of the concatenated chunk stream (verified on-chain at seal).
    pub stored_sha256: [u8; 32],
    /// `BLAKE3-256` digest of the decompressed payload.
    pub uncompressed_blake3: [u8; 32],
    /// `SHA-256` digest of the decompressed payload.
    pub uncompressed_sha256: [u8; 32],
    /// Permanently `true` once every chunk has been uploaded and verified on-chain.
    pub sealed: bool,
}

/// Immutable specification supplied to `ArtAdmin::RegisterDependency`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtDependencySpec {
    /// Unique dependency identifier (`>= 1`).
    pub dep_id: u32,
    /// Canonical UTF-8 identifier and version (e.g. `"p5@1.9.0"`).
    pub name_version: Vec<u8>,
    /// Compression algorithm (`ART_COMPRESSION_NONE`, `ART_COMPRESSION_GZIP`, or `ART_COMPRESSION_BROTLI`).
    pub compression: u8,
    /// Total number of chunks (`1..=MAX_ART_CHUNKS`).
    pub chunk_count: u32,
    /// Exact byte length of the concatenated chunk stream.
    pub stored_bytes: u32,
    /// Exact byte length after decompression.
    pub uncompressed_bytes: u32,
    /// Expected `BLAKE3-256` digest of the concatenated chunk stream.
    pub stored_blake3: [u8; 32],
    /// Expected `SHA-256` digest of the concatenated chunk stream.
    pub stored_sha256: [u8; 32],
    /// Expected `BLAKE3-256` digest of the decompressed payload.
    pub uncompressed_blake3: [u8; 32],
    /// Expected `SHA-256` digest of the decompressed payload.
    pub uncompressed_sha256: [u8; 32],
}

/// Immutable on-chain generator script bundle record (`State::art_release_scripts`,
/// `kcodec` `ka\x04<release_id>`).
///
/// Stores the bundle format, deterministic compression, render entry point, trait schema JSON,
/// referenced on-chain dependencies, and cryptographic digests. The bundle bytes themselves live
/// in `State::art_release_script_chunks[(release_id, chunk_index)]` (`ka\x05<rel><idx>`).
/// Once `sealed == true`, every field and chunk is permanently immutable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtReleaseScript {
    /// Release identifier matching `State::art_releases[release_id]`.
    pub release_id: u32,
    /// Multi-file bundle archive format (`ART_BUNDLE_FORMAT_RSARTB01 = 1`).
    pub bundle_format: u8,
    /// Deterministic compression algorithm (`0 = None`, `1 = Gzip RFC 1952`, `2 = Brotli RFC 7932`).
    pub compression: u8,
    /// UTF-8 render entry point inside the unpacked bundle (e.g. `"viewer.html"` or `"engine.js"`).
    pub entry_point: Vec<u8>,
    /// UTF-8 JSON trait schema (e.g. Release 1 `manifest.json::traitTables`).
    pub trait_schema: Vec<u8>,
    /// Strictly sorted, unique on-chain `ArtDependency::dep_id`s required by this release (empty for Release 1).
    pub dependency_ids: Vec<u32>,
    /// Total number of chunks (`1..=MAX_ART_CHUNKS`).
    pub chunk_count: u32,
    /// Exact byte length of the concatenated chunk stream.
    pub stored_bytes: u32,
    /// Exact byte length of the uncompressed archive (`<= MAX_ART_UNCOMPRESSED_BYTES`).
    pub uncompressed_bytes: u32,
    /// `BLAKE3-256` digest of the concatenated chunk stream (verified on-chain at seal).
    pub stored_blake3: [u8; 32],
    /// `SHA-256` digest of the concatenated chunk stream (verified on-chain at seal).
    pub stored_sha256: [u8; 32],
    /// `BLAKE3-256` digest of the uncompressed `RSARTB01` archive.
    pub uncompressed_blake3: [u8; 32],
    /// `SHA-256` digest of the uncompressed `RSARTB01` archive.
    pub uncompressed_sha256: [u8; 32],
    /// Canonical AR-02 manifest combined `BLAKE3-256` code hash (must equal `ArtRelease::code_hash`).
    pub code_hash_blake3: [u8; 32],
    /// Canonical AR-02 manifest combined `SHA-256` code hash.
    pub code_hash_sha256: [u8; 32],
    /// Permanently `true` once every chunk has been uploaded and verified on-chain.
    pub sealed: bool,
}

/// Immutable specification supplied to `ArtAdmin::RegisterReleaseScript`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtReleaseScriptSpec {
    /// Release identifier matching an admitted `ArtRelease`.
    pub release_id: u32,
    /// Multi-file bundle archive format (`ART_BUNDLE_FORMAT_RSARTB01 = 1`).
    pub bundle_format: u8,
    /// Compression algorithm (`ART_COMPRESSION_NONE`, `ART_COMPRESSION_GZIP`, or `ART_COMPRESSION_BROTLI`).
    pub compression: u8,
    /// UTF-8 render entry point inside the unpacked bundle.
    pub entry_point: Vec<u8>,
    /// UTF-8 JSON trait schema document.
    pub trait_schema: Vec<u8>,
    /// Strictly sorted, unique on-chain `ArtDependency::dep_id`s (must already exist and be sealed).
    pub dependency_ids: Vec<u32>,
    /// Total number of chunks (`1..=MAX_ART_CHUNKS`).
    pub chunk_count: u32,
    /// Exact byte length of the concatenated chunk stream.
    pub stored_bytes: u32,
    /// Exact byte length after decompression.
    pub uncompressed_bytes: u32,
    /// Expected `BLAKE3-256` digest of the concatenated chunk stream.
    pub stored_blake3: [u8; 32],
    /// Expected `SHA-256` digest of the concatenated chunk stream.
    pub stored_sha256: [u8; 32],
    /// Expected `BLAKE3-256` digest of the uncompressed archive.
    pub uncompressed_blake3: [u8; 32],
    /// Expected `SHA-256` digest of the uncompressed archive.
    pub uncompressed_sha256: [u8; 32],
    /// Expected AR-02 manifest `BLAKE3-256` code hash (must equal `ArtRelease::code_hash`).
    pub code_hash_blake3: [u8; 32],
    /// Expected AR-02 manifest `SHA-256` code hash.
    pub code_hash_sha256: [u8; 32],
}

/// Governance administration calls for curated ART releases (`ChainInput::ArtAdmin`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArtAdmin {
    /// Admit a new curated release with validated, immutable curve and fee parameters.
    AdmitRelease {
        /// The release parameters.
        spec: Box<ArtReleaseSpec>,
    },
    /// Pause or resume primary minting on an existing release (burns and P2P sales remain open).
    SetReleasePaused {
        /// The release id.
        release_id: u32,
        /// Whether primary minting is paused.
        paused: bool,
    },
    /// Register a new on-chain ART dependency library (Art Blocks dependency-registry pattern).
    RegisterDependency {
        /// The immutable dependency metadata.
        dep: Box<ArtDependencySpec>,
    },
    /// Upload one write-once chunk of an unsealed on-chain ART dependency library.
    UploadDependencyChunk {
        /// The dependency id.
        dep_id: u32,
        /// Zero-based chunk index (`0..chunk_count`).
        chunk_index: u32,
        /// Chunk payload (`1..=MAX_ART_CHUNK_BYTES`).
        data: Vec<u8>,
    },
    /// Cryptographically verify all uploaded chunks of an on-chain dependency and seal it permanently.
    SealDependency {
        /// The dependency id.
        dep_id: u32,
    },
    /// Attach an on-chain generator script bundle record to an admitted ART release.
    RegisterReleaseScript {
        /// The immutable script metadata and digests.
        script: Box<ArtReleaseScriptSpec>,
    },
    /// Upload one write-once chunk of an unsealed on-chain ART release script bundle.
    UploadReleaseScriptChunk {
        /// The release id.
        release_id: u32,
        /// Zero-based chunk index (`0..chunk_count`).
        chunk_index: u32,
        /// Chunk payload (`1..=MAX_ART_CHUNK_BYTES`).
        data: Vec<u8>,
    },
    /// Cryptographically verify all uploaded chunks of an on-chain release script and seal it permanently.
    SealReleaseScript {
        /// The release id.
        release_id: u32,
    },
}

/// Transient in-block mint order queued for once-per-block uniform clearing. Empty between blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtMintOrder {
    /// Deterministic insertion index within the block (final tie-breaker only).
    pub seq: u32,
    /// Buyer whose `max_cost` is locked in escrow until block clearing.
    pub buyer: AccountId,
    /// Target release id.
    pub release_id: u32,
    /// Number of editions requested (`1..=4`).
    pub count: u8,
    /// Maximum gross MINE locked for this mint order.
    pub max_cost: Amount,
}

/// Transient in-block burn order queued for once-per-block uniform clearing. Empty between blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtBurnOrder {
    /// Deterministic insertion index within the block.
    pub seq: u32,
    /// Token owner requesting burn.
    pub burner: AccountId,
    /// Target release id.
    pub release_id: u32,
    /// Target token serial.
    pub serial: u32,
    /// Minimum net MINE proceeds acceptable to the burner.
    pub min_proceeds: Amount,
}

/// Transient in-block secondary P2P buy bid queued for once-per-block Vickrey clearing. Empty between blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtBuyOrder {
    /// Deterministic insertion index within the block (final tie-breaker only).
    pub seq: u32,
    /// Buyer whose `max_price` is locked in escrow until block clearing.
    pub buyer: AccountId,
    /// Target release id.
    pub release_id: u32,
    /// Target token serial.
    pub serial: u32,
    /// Maximum MINE bid locked in escrow.
    pub max_price: Amount,
}

/// Canonical `PoolManifest` for the **ART Business Pool** (`BusinessId(4)`):
/// - Non-transferable `OwnershipAsset::EconomicOnly`
/// - `1:1` issuance strictly on `pool_fee` paid (`IssuanceBasis::AttributedRevenue`, `AtSettle`)
/// - 1-close eligibility delay (`delay_closes = 1`)
/// - Daily 100% net distribution (`Cadence::Daily`, `ShareRule::Flat(1/1)`, `floor = 0`, W2-13 carry)
/// - Zero house-risk backing required (`min_capacity = 0`)
/// - Artist royalties via `K8` Mechanism 1 frozen `PayeeDestination::Account`
/// - All protocol fees route strictly between artist royalties and the holder pool.
pub fn art_pool_manifest(funder: AccountId) -> PoolManifest {
    PoolManifest {
        business_id: ART_BUSINESS_ID,
        policy_version: 1,
        keep_versions: 2,
        revenue_sources: vec![RevenueSource::VenueFee {
            venue: ART_BUSINESS_ID.0,
        }],
        custody_accounts: CustodyMap {
            entries: vec![
                CustodyEntry {
                    compartment: CompartmentId::Vault,
                    asset: Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Payable,
                    asset: Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Claims,
                    asset: Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Distribution,
                    asset: Asset::Mine,
                    owner: None,
                },
                CustodyEntry {
                    compartment: CompartmentId::Escrow,
                    asset: Asset::Mine,
                    owner: None,
                },
            ],
        },
        ownership_asset: OwnershipAsset {
            kind: AssetKind::EconomicOnly,
            transferable: false,
        },
        issuance_rule: IssuanceRule {
            timing: IssuanceTiming::AtSettle,
            basis: IssuanceBasis::AttributedRevenue,
            rate: Rate { num: 1, den: 1 },
            curve: None,
        },
        eligibility_rule: EligibilityRule {
            delay_closes: 1,
            staking_required: false,
        },
        distribution_rule: DistributionRule {
            floor: 0,
            share: ShareRule::Flat(Rate { num: 1, den: 1 }),
            cadence: Cadence::Daily,
            min_sharing: ART_MIN_SHARING,
        },
        risk_policy: RiskPolicy {
            obligation_bps: 0,
            long_obligation_bps: 0,
            window_bps: 0,
            open_bps: 0,
            window_ms: 3_600_000,
            min_capacity: 0,
        },
        product_registry: ProductRegistry {
            rule: RegistryRule::AuthorityOnly,
            products: vec![ART_PRODUCT_ID],
        },
        lifecycle: Lifecycle {
            state: PoolState::Proposed,
            proposed_ms: 0,
            qualified_ms: 0,
            activated_ms: 0,
        },
        authority: PoolAuthority {
            admin: Authority::AccountKey,
            funder,
            notice_epochs: 24,
            emergency: EmergencyRights {
                may_pause_obligations: true,
                may_wind_down: false,
            },
        },
    }
}

/// Opens the curated ART fee pool during genesis. Mint proceeds supply the curve reserve.
///
/// # Errors
///
/// Refuses after genesis, for service keys, or when the ART pool already exists.
pub fn open_genesis_pool(s: &mut State, artist: AccountId) -> Result<(), Refusal> {
    if s.height != 0 || s.is_service_key(&artist) {
        return Err(Refusal::NotAllowed);
    }
    let mut manifest = art_pool_manifest(artist);
    if s.params.spot_genesis_pool_mine > 0 {
        manifest.ownership_asset.transferable = !s.params.receipts_non_transferable;
        manifest.eligibility_rule.delay_closes = s.params.fee_mint_lock_days.max(1);
    }
    manifest.check(&s.params)?;
    manifest.lifecycle = Lifecycle {
        state: PoolState::Active,
        proposed_ms: s.time_ms,
        qualified_ms: s.time_ms,
        activated_ms: s.time_ms,
    };
    if let Some(existing) = s.biz_pools.get_mut(&ART_BUSINESS_ID) {
        existing.manifest = manifest;
    } else {
        s.biz_pools.insert(
            ART_BUSINESS_ID,
            PoolLedger {
                manifest,
                ..PoolLedger::default()
            },
        );
    }
    s.biz_products.insert(
        (ART_BUSINESS_ID, ART_PRODUCT_ID),
        ProductEntry {
            product: ART_PRODUCT_ID,
            claim_style: ClaimStyle::AtSettle,
            open: true,
            rules_hash: [0; 32],
            attribution: AttributionFormat::Settlement,
        },
    );
    Ok(())
}

/// 18-decimal fixed-point exponentiation by squaring: `floor(base^exp / SCALE^(exp-1))`.
///
/// Returns `None` on overflow; uses strictly 256-bit integer intermediates from [`crate::num`].
pub fn fp_pow(mut base: u128, mut exp: u32) -> Option<u128> {
    let mut res = SCALE;
    while exp > 0 {
        if (exp & 1) == 1 {
            res = checked_mul_div(res, base, SCALE)?;
        }
        exp >>= 1;
        if exp > 0 {
            base = checked_mul_div(base, base, SCALE)?;
        }
    }
    Some(res)
}

/// Exact integer base curve price `P(supply)` for `0 <= supply < release.max_active`.
///
/// Returns `None` if parameters are invalid, `supply >= max_active`, or intermediate math overflows.
pub fn price_at(r: &ArtRelease, supply: u32) -> Option<Amount> {
    if r.max_active < 2 || supply >= r.max_active || r.p0 == 0 || r.p_cap < r.p0 {
        return None;
    }
    let s = u128::from(supply);
    let s_max = u128::from(r.max_active - 1);
    let delta = r.p_cap - r.p0;
    match r.curve_kind {
        CURVE_LINEAR => {
            let step = checked_mul_div(delta, s, s_max)?;
            r.p0.checked_add(step)
        }
        CURVE_EXPONENTIAL => {
            if r.param_a < SCALE {
                return None;
            }
            let factor = fp_pow(r.param_a, supply)?;
            checked_mul_div(r.p0, factor, SCALE)
        }
        CURVE_RATIONAL_SIGMOID => {
            if r.param_a == 0 || r.param_b != SIGMOID_HILL_N {
                return None;
            }
            let s3 = s.checked_mul(s)?.checked_mul(s)?;
            let m = r.param_a;
            let m3 = m.checked_mul(m)?.checked_mul(m)?;
            let smax3 = s_max.checked_mul(s_max)?.checked_mul(s_max)?;
            let norm = smax3.checked_add(m3)?;
            let num_factor = s3.checked_mul(norm)?;
            let den_factor = s3.checked_add(m3)?.checked_mul(smax3)?;
            let lift = checked_mul_div(delta, num_factor, den_factor)?;
            r.p0.checked_add(lift)
        }
        _ => None,
    }
}

/// Exact theoretical reserve `Σ_{i=0}^{active_supply - 1} P(i)` for `0 <= active_supply <= max_active`.
pub fn reserve_at(r: &ArtRelease, active_supply: u32) -> Option<Amount> {
    if active_supply > r.max_active {
        return None;
    }
    let mut sum: Amount = 0;
    for i in 0..active_supply {
        let p = price_at(r, i)?;
        sum = sum.checked_add(p)?;
    }
    Some(sum)
}

/// Exact curve range sum `Σ_{i=from}^{from + count - 1} P(i)`.
fn range_sum(r: &ArtRelease, from: u32, count: u32) -> Option<Amount> {
    let end = from.checked_add(count)?;
    if end > r.max_active {
        return None;
    }
    let mut sum: Amount = 0;
    for i in from..end {
        sum = sum.checked_add(price_at(r, i)?)?;
    }
    Some(sum)
}

/// Exact fee partition `(total_fee, artist_fee, pool_fee)` with zero dust (artist + holder pool).
///
/// Guarantees `artist_fee + pool_fee == total_fee` and `total_fee <= base` whenever
/// `artist_bps <= total_bps <= 10_000`.
pub fn fee_split(
    base: Amount,
    total_bps: u16,
    artist_bps: u16,
) -> Option<(Amount, Amount, Amount)> {
    if u128::from(total_bps) > BPS || artist_bps > total_bps {
        return None;
    }
    let total_fee = checked_mul_div(base, u128::from(total_bps), BPS)?;
    let artist_fee = checked_mul_div(base, u128::from(artist_bps), BPS)?;
    let pool_fee = total_fee.checked_sub(artist_fee)?;
    Some((total_fee, artist_fee, pool_fee))
}

/// Single-edition mint quote `(base_price, total_fee, artist_fee, pool_fee, gross_cost)` at `supply`.
pub fn quote_mint_one(
    r: &ArtRelease,
    supply: u32,
) -> Option<(Amount, Amount, Amount, Amount, Amount)> {
    let base = price_at(r, supply)?;
    let (total_fee, artist_fee, pool_fee) = fee_split(base, r.mint_fee_bps, r.artist_mint_bps)?;
    let gross_cost = base.checked_add(total_fee)?;
    Some((base, total_fee, artist_fee, pool_fee, gross_cost))
}

/// Single-edition burn quote `(base_price, total_fee, artist_fee, pool_fee, net_proceeds)` at `active_supply`.
pub fn quote_burn_one(
    r: &ArtRelease,
    active_supply: u32,
) -> Option<(Amount, Amount, Amount, Amount, Amount)> {
    if active_supply == 0 {
        return None;
    }
    let base = price_at(r, active_supply - 1)?;
    let (total_fee, artist_fee, pool_fee) = fee_split(base, r.burn_fee_bps, r.artist_burn_bps)?;
    let net_proceeds = base.checked_sub(total_fee)?;
    Some((base, total_fee, artist_fee, pool_fee, net_proceeds))
}

/// Exact integer curve sell-back bid (`sell to curve`) for `r` at its current `active_supply`.
///
/// Matches [`quote_burn_one`]'s `net_proceeds`; returns `None` if `active_supply == 0`.
pub fn current_curve_sell_bid(r: &ArtRelease) -> Option<Amount> {
    quote_burn_one(r, r.active_supply).map(|(_, _, _, _, net_proceeds)| net_proceeds)
}

/// Effective P2P ask price for a listed token at `r`'s current curve state.
///
/// - [`ASK_MODE_FIXED`]: `tok.ask_price` (requires `> 0`).
/// - [`ASK_MODE_CURVE_PLUS`]: `current_curve_sell_bid(r) + tok.ask_price` (floored safely at
///   `current_curve_sell_bid(r)` when `tok.ask_price == 0`).
pub fn effective_ask_price(r: &ArtRelease, tok: &ArtToken) -> Option<Amount> {
    if !tok.listed || tok.burned {
        return None;
    }
    match tok.ask_mode {
        ASK_MODE_FIXED => (tok.ask_price > 0).then_some(tok.ask_price),
        ASK_MODE_CURVE_PLUS => current_curve_sell_bid(r)?.checked_add(tok.ask_price),
        _ => None,
    }
}

/// Effective P2P ask price inside block clearing, guarding [`ASK_MODE_CURVE_PLUS`] asks against
/// same-block burn depression (`max(block_start_bid, post_clear_bid) + premium`; `FR24-036`).
pub fn effective_ask_price_guarded(
    r: &ArtRelease,
    tok: &ArtToken,
    block_start_bid: Option<Amount>,
) -> Option<Amount> {
    if !tok.listed || tok.burned {
        return None;
    }
    match tok.ask_mode {
        ASK_MODE_FIXED => (tok.ask_price > 0).then_some(tok.ask_price),
        ASK_MODE_CURVE_PLUS => {
            let post_bid = current_curve_sell_bid(r)?;
            let floor_bid = block_start_bid.map_or(post_bid, |start| start.max(post_bid));
            floor_bid.checked_add(tok.ask_price)
        }
        _ => None,
    }
}

/// Validate static curve, cap, and fee invariants of an [`ArtRelease`].
pub fn validate_release(r: &ArtRelease) -> Result<(), Refusal> {
    if r.release_id == 0
        || r.max_active < 2
        || r.max_active > MAX_RELEASE_ACTIVE
        || r.max_mints < r.max_active
        || r.p0 == 0
        || r.p_cap < r.p0
        || r.reveal_delay_blocks == 0
    {
        return Err(Refusal::BadParam);
    }
    for (total_bps, artist_bps) in [
        (r.mint_fee_bps, r.artist_mint_bps),
        (r.burn_fee_bps, r.artist_burn_bps),
        (r.secondary_fee_bps, r.artist_secondary_bps),
    ] {
        if u128::from(total_bps) > BPS || artist_bps > total_bps {
            return Err(Refusal::BadParam);
        }
    }
    // Owner ruling D-382 (21 Nov 2026): Release 1 routes 100% of mint, burn, and secondary
    // fees into the ART Holder Pool (0 bps to any founder/artist account, 0 bps studio cut).
    if r.release_id == RELEASE1_ID
        && (r.artist_mint_bps != 0 || r.artist_burn_bps != 0 || r.artist_secondary_bps != 0)
    {
        return Err(Refusal::BadParam);
    }
    match r.curve_kind {
        CURVE_LINEAR => {
            if r.param_a != 0 || r.param_b != 0 {
                return Err(Refusal::BadParam);
            }
        }
        CURVE_EXPONENTIAL => {
            if r.param_a < SCALE || r.param_b != 0 {
                return Err(Refusal::BadParam);
            }
        }
        CURVE_RATIONAL_SIGMOID => {
            if r.param_a == 0 || r.param_b != SIGMOID_HILL_N {
                return Err(Refusal::BadParam);
            }
        }
        _ => return Err(Refusal::BadParam),
    }
    // Verify endpoint pricing, monotonicity, full-supply reserve, and gross cost never overflow.
    let mut prev = price_at(r, 0).ok_or(Refusal::BadParam)?;
    let mut total_reserve: Amount = prev;
    let _ = quote_mint_one(r, 0).ok_or(Refusal::BadParam)?;
    for s in 1..r.max_active {
        let p = price_at(r, s).ok_or(Refusal::BadParam)?;
        if p < prev {
            return Err(Refusal::BadParam);
        }
        prev = p;
        total_reserve = total_reserve.checked_add(p).ok_or(Refusal::BadParam)?;
    }
    let _ = quote_mint_one(r, r.max_active - 1).ok_or(Refusal::BadParam)?;
    let _ = total_reserve;
    Ok(())
}

/// Mix the unbiasable VDF chain beacon (`State::last_beacon`, the same beacon MINE uses via
/// `BlockInputs::beacon` -> `market::beacon`) with the consensus threshold-signature view draw
/// (`BlockInputs::seed`) via domain-separated `BLAKE3-256` (`AUD-03`, `AUD-16`).
///
/// Neither input reads any producer-biasable block hash: `chain_beacon` is verified by
/// Wesolowski VDF proof (`docs/build/MINING.md` §5) and `view_seed` is the parent consensus
/// view's BLS12-381 threshold signature draw (`exec::bank_draw`).
pub fn derive_beacon_entropy(chain_beacon: &[u8; 32], view_seed: &[u8; 32]) -> [u8; 32] {
    let mut msg = [0u8; 18 + 32 + 32];
    msg[..18].copy_from_slice(b"RSOC:ART:BEACON:V2");
    msg[18..50].copy_from_slice(chain_beacon);
    msg[50..82].copy_from_slice(view_seed);
    crate::art_hash::blake3_256(&msg)
}

/// Deterministic `BLAKE3-256` 256-bit token seed derivation from delayed chain-beacon-sourced
/// entropy ([`derive_beacon_entropy`]), `release_id`, and `serial` (`AUD-03`, `AUD-16`).
pub fn derive_token_seed(beacon_entropy: &[u8; 32], release_id: u32, serial: u32) -> [u8; 32] {
    let mut msg = [0u8; 16 + 32 + 4 + 4];
    msg[..16].copy_from_slice(b"RSOC:ART:SEED:V2");
    msg[16..48].copy_from_slice(beacon_entropy);
    msg[48..52].copy_from_slice(&release_id.to_be_bytes());
    msg[52..56].copy_from_slice(&serial.to_be_bytes());
    crate::art_hash::blake3_256(&msg)
}

/// Arrival-order-independent `BLAKE3-256` commitment over a release's in-block mint batch
/// (`AUD-03`), mixed with `block_seed` so vanity-key grinding cannot win contested mint ties.
fn mint_batch_commit(
    block_seed: &[u8; 32],
    height: u64,
    release_id: u32,
    orders: &[ArtMintOrder],
) -> [u8; 32] {
    let mut canonical: Vec<(AccountId, u8, Amount)> = orders
        .iter()
        .map(|o| (o.buyer, o.count, o.max_cost))
        .collect();
    canonical.sort();
    let mut msg = Vec::with_capacity(20 + 32 + 8 + 4 + canonical.len() * (32 + 1 + 16));
    msg.extend_from_slice(b"RSOC:ART:MINT_TIE:V2");
    msg.extend_from_slice(block_seed);
    msg.extend_from_slice(&height.to_be_bytes());
    msg.extend_from_slice(&release_id.to_be_bytes());
    for (buyer, count, max_cost) in canonical {
        msg.extend_from_slice(&buyer.0);
        msg.push(count);
        msg.extend_from_slice(&max_cost.to_be_bytes());
    }
    crate::art_hash::blake3_256(&msg)
}

/// Arrival-order-independent `BLAKE3-256` commitment over a token's valid in-block Vickrey bids
/// (`AUD-03`), mixed with `block_seed` so vanity-key grinding cannot win contested P2P ties.
fn buy_batch_commit(
    block_seed: &[u8; 32],
    height: u64,
    release_id: u32,
    serial: u32,
    bids: &[ArtBuyOrder],
) -> [u8; 32] {
    let mut canonical: Vec<(AccountId, Amount)> =
        bids.iter().map(|b| (b.buyer, b.max_price)).collect();
    canonical.sort();
    let mut msg = Vec::with_capacity(19 + 32 + 8 + 4 + 4 + canonical.len() * (32 + 16));
    msg.extend_from_slice(b"RSOC:ART:BUY_TIE:V2");
    msg.extend_from_slice(block_seed);
    msg.extend_from_slice(&height.to_be_bytes());
    msg.extend_from_slice(&release_id.to_be_bytes());
    msg.extend_from_slice(&serial.to_be_bytes());
    for (buyer, max_price) in canonical {
        msg.extend_from_slice(&buyer.0);
        msg.extend_from_slice(&max_price.to_be_bytes());
    }
    crate::art_hash::blake3_256(&msg)
}

/// Deterministic `BLAKE3-256` tie-break key derived from a batch commitment and buyer account
/// (`AUD-03`; replaces predictable `account XOR block_seed`).
fn tie_key(account: &AccountId, batch_commit: &[u8; 32]) -> [u8; 32] {
    let mut msg = [0u8; 19 + 32 + 32];
    msg[..19].copy_from_slice(b"RSOC:ART:TIE_KEY:V2");
    msg[19..51].copy_from_slice(batch_commit);
    msg[51..83].copy_from_slice(&account.0);
    crate::art_hash::blake3_256(&msg)
}

/// Live owner set of `account` at `height`: written `OwnerSet::at(height)` if any, else `[Owner::Key(account.0)]`.
fn live_owners(s: &State, account: &AccountId, height: u64) -> Vec<Owner> {
    match s.owner_set(account) {
        Some(set) => set.at(height),
        None => vec![Owner::Key(account.0)],
    }
}

/// Whether `a` and `b` are the same account or share any live owner key/passkey at `height` (Invariant `A8`).
pub fn owners_overlap(s: &State, a: &AccountId, b: &AccountId, height: u64) -> bool {
    if a == b {
        return true;
    }
    let oa = live_owners(s, a, height);
    let ob = live_owners(s, b, height);
    oa.iter().any(|owner| ob.contains(owner))
}

/// Whether `(release_id, serial)` is already queued for burn in the current block.
fn is_pending_burn(s: &State, release_id: u32, serial: u32) -> bool {
    s.art_burn_batch
        .iter()
        .any(|o| o.release_id == release_id && o.serial == serial)
}

/// Whether `(release_id, serial)` already has a queued P2P buy bid in the current block.
fn is_pending_buy(s: &State, release_id: u32, serial: u32) -> bool {
    s.art_buy_batch
        .iter()
        .any(|o| o.release_id == release_id && o.serial == serial)
}

/// Validate static metadata bounds and digests of an [`ArtDependency`].
pub fn validate_dependency_meta(dep: &ArtDependency) -> Result<(), Refusal> {
    if dep.dep_id == 0
        || dep.name_version.is_empty()
        || dep.name_version.len() > MAX_ART_DEP_NAME_BYTES
        || dep.compression > ART_COMPRESSION_BROTLI
        || dep.chunk_count == 0
        || dep.chunk_count > MAX_ART_CHUNKS
        || dep.stored_bytes == 0
        || u64::from(dep.stored_bytes)
            > u64::from(dep.chunk_count).saturating_mul(MAX_ART_CHUNK_BYTES as u64)
        || dep.uncompressed_bytes == 0
        || dep.uncompressed_bytes > MAX_ART_UNCOMPRESSED_BYTES
        || dep.stored_blake3 == [0; 32]
        || dep.stored_sha256 == [0; 32]
        || dep.uncompressed_blake3 == [0; 32]
        || dep.uncompressed_sha256 == [0; 32]
    {
        return Err(Refusal::BadParam);
    }
    let name = core::str::from_utf8(&dep.name_version).map_err(|_| Refusal::BadParam)?;
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err(Refusal::BadParam);
    }
    if dep.compression == ART_COMPRESSION_NONE
        && (dep.stored_bytes != dep.uncompressed_bytes
            || dep.stored_blake3 != dep.uncompressed_blake3
            || dep.stored_sha256 != dep.uncompressed_sha256)
    {
        return Err(Refusal::BadParam);
    }
    Ok(())
}

/// Validate static metadata bounds and digests of an [`ArtReleaseScript`].
pub fn validate_release_script_meta(script: &ArtReleaseScript) -> Result<(), Refusal> {
    if script.release_id == 0
        || script.bundle_format != ART_BUNDLE_FORMAT_RSARTB01
        || script.compression > ART_COMPRESSION_BROTLI
        || script.entry_point.is_empty()
        || script.entry_point.len() > MAX_ART_ENTRY_POINT_BYTES
        || script.trait_schema.is_empty()
        || script.trait_schema.len() > MAX_ART_TRAIT_SCHEMA_BYTES
        || script.dependency_ids.len() > MAX_ART_DEPS_PER_RELEASE
        || script.chunk_count == 0
        || script.chunk_count > MAX_ART_CHUNKS
        || script.stored_bytes == 0
        || u64::from(script.stored_bytes)
            > u64::from(script.chunk_count).saturating_mul(MAX_ART_CHUNK_BYTES as u64)
        || script.uncompressed_bytes == 0
        || script.uncompressed_bytes > MAX_ART_UNCOMPRESSED_BYTES
        || script.stored_blake3 == [0; 32]
        || script.stored_sha256 == [0; 32]
        || script.uncompressed_blake3 == [0; 32]
        || script.uncompressed_sha256 == [0; 32]
        || script.code_hash_blake3 == [0; 32]
        || script.code_hash_sha256 == [0; 32]
    {
        return Err(Refusal::BadParam);
    }
    let entry = core::str::from_utf8(&script.entry_point).map_err(|_| Refusal::BadParam)?;
    if entry.trim().is_empty()
        || entry.starts_with('/')
        || entry.contains("..")
        || entry.contains('\\')
        || entry.chars().any(char::is_control)
    {
        return Err(Refusal::BadParam);
    }
    let _ = core::str::from_utf8(&script.trait_schema).map_err(|_| Refusal::BadParam)?;
    for &dep_id in &script.dependency_ids {
        if dep_id == 0 {
            return Err(Refusal::BadParam);
        }
    }
    for pair in script.dependency_ids.windows(2) {
        if pair[0] >= pair[1] {
            return Err(Refusal::BadParam);
        }
    }
    if script.compression == ART_COMPRESSION_NONE
        && (script.stored_bytes != script.uncompressed_bytes
            || script.stored_blake3 != script.uncompressed_blake3
            || script.stored_sha256 != script.uncompressed_sha256)
    {
        return Err(Refusal::BadParam);
    }
    Ok(())
}

/// Reassemble all chunks `0..dep.chunk_count` of an on-chain ART dependency, checking exact length.
pub fn reassemble_dependency(s: &State, dep: &ArtDependency) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(dep.stored_bytes as usize);
    for idx in 0..dep.chunk_count {
        let chunk = s.art_dep_chunks.get(&(dep.dep_id, idx))?;
        if chunk.is_empty() || chunk.len() > MAX_ART_CHUNK_BYTES {
            return None;
        }
        out.extend_from_slice(chunk);
        if out.len() > dep.stored_bytes as usize {
            return None;
        }
    }
    (out.len() == dep.stored_bytes as usize).then_some(out)
}

/// Reassemble all chunks `0..script.chunk_count` of an on-chain ART release script, checking exact length.
pub fn reassemble_release_script(s: &State, script: &ArtReleaseScript) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(script.stored_bytes as usize);
    for idx in 0..script.chunk_count {
        let chunk = s.art_release_script_chunks.get(&(script.release_id, idx))?;
        if chunk.is_empty() || chunk.len() > MAX_ART_CHUNK_BYTES {
            return None;
        }
        out.extend_from_slice(chunk);
        if out.len() > script.stored_bytes as usize {
            return None;
        }
    }
    (out.len() == script.stored_bytes as usize).then_some(out)
}

/// Cryptographically verify a sealed [`ArtDependency`] against its chunks on-chain.
pub fn verify_sealed_dependency(s: &State, dep: &ArtDependency) -> bool {
    let Some(assembled) = reassemble_dependency(s, dep) else {
        return false;
    };
    crate::art_hash::blake3_256(&assembled) == dep.stored_blake3
        && crate::art_hash::sha256(&assembled) == dep.stored_sha256
}

/// Cryptographically verify a sealed [`ArtReleaseScript`] against its chunks, dependencies, and
/// (when uncompressed) canonical `RSARTB01` AR-02 manifest hashes on-chain.
pub fn verify_sealed_release_script(s: &State, script: &ArtReleaseScript) -> bool {
    for &dep_id in &script.dependency_ids {
        if !s.art_dependencies.get(&dep_id).is_some_and(|d| d.sealed) {
            return false;
        }
    }
    let Some(assembled) = reassemble_release_script(s, script) else {
        return false;
    };
    if crate::art_hash::blake3_256(&assembled) != script.stored_blake3
        || crate::art_hash::sha256(&assembled) != script.stored_sha256
    {
        return false;
    }
    if script.compression == ART_COMPRESSION_NONE {
        let Some((code_b3, code_s2)) = crate::art_hash::rsartb01_manifest_hashes(&assembled) else {
            return false;
        };
        if code_b3 != script.code_hash_blake3 || code_s2 != script.code_hash_sha256 {
            return false;
        }
    }
    true
}

/// `ChainInput::ArtAdmin` dispatch: admit curated releases, pause/unpause primary minting,
/// and store immutable on-chain release generator bundles and dependencies.
pub(crate) fn admin(s: &mut State, call: &ArtAdmin, fx: &mut Vec<Effect>) -> Result<(), Refusal> {
    match call {
        ArtAdmin::AdmitRelease { spec } => {
            if s.is_service_key(&spec.artist) {
                return Err(Refusal::NotAllowed);
            }
            if s.art_releases.contains_key(&spec.release_id) {
                return Err(Refusal::BadParam);
            }
            let release = ArtRelease {
                release_id: spec.release_id,
                artist: spec.artist,
                code_hash: spec.code_hash,
                curve_kind: spec.curve_kind,
                p0: spec.p0,
                p_cap: spec.p_cap,
                param_a: spec.param_a,
                param_b: spec.param_b,
                max_active: spec.max_active,
                max_mints: spec.max_mints,
                active_supply: 0,
                next_serial: 0,
                reserve: 0,
                mint_fee_bps: spec.mint_fee_bps,
                burn_fee_bps: spec.burn_fee_bps,
                artist_mint_bps: spec.artist_mint_bps,
                artist_burn_bps: spec.artist_burn_bps,
                secondary_fee_bps: spec.secondary_fee_bps,
                artist_secondary_bps: spec.artist_secondary_bps,
                open_height: spec.open_height,
                paused: false,
                reveal_delay_blocks: if spec.reveal_delay_blocks == 0 {
                    DEFAULT_REVEAL_DELAY_BLOCKS
                } else {
                    spec.reveal_delay_blocks
                },
                surplus_pool: 0,
                surplus_index_scaled: 0,
            };
            validate_release(&release)?;
            s.art_releases.insert(spec.release_id, release);
            fx.push(Effect::ArtReleaseAdmitted {
                release_id: spec.release_id,
                artist: spec.artist,
            });
            Ok(())
        }
        ArtAdmin::SetReleasePaused { release_id, paused } => {
            let rel = s
                .art_releases
                .get_mut(release_id)
                .ok_or(Refusal::ArtNoSuchRelease)?;
            rel.paused = *paused;
            fx.push(Effect::ArtReleasePaused {
                release_id: *release_id,
                paused: *paused,
            });
            Ok(())
        }
        ArtAdmin::RegisterDependency { dep } => {
            if s.art_dependencies.contains_key(&dep.dep_id) {
                return Err(Refusal::BadParam);
            }
            let record = ArtDependency {
                dep_id: dep.dep_id,
                name_version: dep.name_version.clone(),
                compression: dep.compression,
                chunk_count: dep.chunk_count,
                stored_bytes: dep.stored_bytes,
                uncompressed_bytes: dep.uncompressed_bytes,
                stored_blake3: dep.stored_blake3,
                stored_sha256: dep.stored_sha256,
                uncompressed_blake3: dep.uncompressed_blake3,
                uncompressed_sha256: dep.uncompressed_sha256,
                sealed: false,
            };
            validate_dependency_meta(&record)?;
            s.art_dependencies.insert(dep.dep_id, record);
            fx.push(Effect::ArtDependencyRegistered { dep_id: dep.dep_id });
            Ok(())
        }
        ArtAdmin::UploadDependencyChunk {
            dep_id,
            chunk_index,
            data,
        } => {
            let Some(dep) = s.art_dependencies.get(dep_id) else {
                return Err(Refusal::BadParam);
            };
            if dep.sealed
                || *chunk_index >= dep.chunk_count
                || data.is_empty()
                || data.len() > MAX_ART_CHUNK_BYTES
                || s.art_dep_chunks.contains_key(&(*dep_id, *chunk_index))
            {
                return Err(Refusal::BadParam);
            }
            s.art_dep_chunks
                .insert((*dep_id, *chunk_index), data.clone());
            fx.push(Effect::ArtDependencyChunkUploaded {
                dep_id: *dep_id,
                chunk_index: *chunk_index,
                bytes: data.len() as u32,
            });
            Ok(())
        }
        ArtAdmin::SealDependency { dep_id } => {
            let Some(dep) = s.art_dependencies.get(dep_id).cloned() else {
                return Err(Refusal::BadParam);
            };
            if dep.sealed || !verify_sealed_dependency(s, &dep) {
                return Err(Refusal::BadParam);
            }
            let stored_blake3 = dep.stored_blake3;
            s.art_dependencies
                .get_mut(dep_id)
                .expect("dependency just checked")
                .sealed = true;
            fx.push(Effect::ArtDependencySealed {
                dep_id: *dep_id,
                stored_blake3,
            });
            Ok(())
        }
        ArtAdmin::RegisterReleaseScript { script } => {
            let Some(rel) = s.art_releases.get(&script.release_id) else {
                return Err(Refusal::ArtNoSuchRelease);
            };
            if s.art_release_scripts.contains_key(&script.release_id) {
                return Err(Refusal::BadParam);
            }
            if script.code_hash_blake3 != rel.code_hash {
                return Err(Refusal::BadParam);
            }
            for &dep_id in &script.dependency_ids {
                if !s.art_dependencies.get(&dep_id).is_some_and(|d| d.sealed) {
                    return Err(Refusal::BadParam);
                }
            }
            let record = ArtReleaseScript {
                release_id: script.release_id,
                bundle_format: script.bundle_format,
                compression: script.compression,
                entry_point: script.entry_point.clone(),
                trait_schema: script.trait_schema.clone(),
                dependency_ids: script.dependency_ids.clone(),
                chunk_count: script.chunk_count,
                stored_bytes: script.stored_bytes,
                uncompressed_bytes: script.uncompressed_bytes,
                stored_blake3: script.stored_blake3,
                stored_sha256: script.stored_sha256,
                uncompressed_blake3: script.uncompressed_blake3,
                uncompressed_sha256: script.uncompressed_sha256,
                code_hash_blake3: script.code_hash_blake3,
                code_hash_sha256: script.code_hash_sha256,
                sealed: false,
            };
            validate_release_script_meta(&record)?;
            s.art_release_scripts.insert(script.release_id, record);
            fx.push(Effect::ArtReleaseScriptRegistered {
                release_id: script.release_id,
            });
            Ok(())
        }
        ArtAdmin::UploadReleaseScriptChunk {
            release_id,
            chunk_index,
            data,
        } => {
            let Some(script) = s.art_release_scripts.get(release_id) else {
                return Err(Refusal::ArtNoSuchRelease);
            };
            if script.sealed
                || *chunk_index >= script.chunk_count
                || data.is_empty()
                || data.len() > MAX_ART_CHUNK_BYTES
                || s.art_release_script_chunks
                    .contains_key(&(*release_id, *chunk_index))
            {
                return Err(Refusal::BadParam);
            }
            s.art_release_script_chunks
                .insert((*release_id, *chunk_index), data.clone());
            fx.push(Effect::ArtReleaseScriptChunkUploaded {
                release_id: *release_id,
                chunk_index: *chunk_index,
                bytes: data.len() as u32,
            });
            Ok(())
        }
        ArtAdmin::SealReleaseScript { release_id } => {
            let Some(script) = s.art_release_scripts.get(release_id).cloned() else {
                return Err(Refusal::ArtNoSuchRelease);
            };
            if script.sealed || !verify_sealed_release_script(s, &script) {
                return Err(Refusal::BadParam);
            }
            let stored_blake3 = script.stored_blake3;
            let code_hash_blake3 = script.code_hash_blake3;
            s.art_release_scripts
                .get_mut(release_id)
                .expect("release script just checked")
                .sealed = true;
            fx.push(Effect::ArtReleaseScriptSealed {
                release_id: *release_id,
                stored_blake3,
                code_hash_blake3,
            });
            Ok(())
        }
    }
}

/// Queue an `ArtMint` order into the current block's uniform clearing batch.
///
/// Debits `max_cost` from ordinary MINE (refusing bound MINE per `A7`). Any surplus above the
/// uniform clearing cost, or full `max_cost` if unmet, is refunded in [`clear`].
pub(crate) fn mint(
    s: &mut State,
    who: AccountId,
    release_id: u32,
    count: u8,
    max_cost: Amount,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if count == 0 || count > MAX_MINT_COUNT {
        return Err(Refusal::BadParam);
    }
    if max_cost == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let pool = s
        .biz_pools
        .get(&ART_BUSINESS_ID)
        .ok_or(Refusal::NoSuchPool)?;
    if pool.manifest.lifecycle.state != PoolState::Active {
        return Err(Refusal::PoolNotActive);
    }
    let rel = s
        .art_releases
        .get(&release_id)
        .ok_or(Refusal::ArtNoSuchRelease)?;
    if rel.paused || s.height < rel.open_height {
        return Err(Refusal::ArtReleaseClosed);
    }
    if rel.next_serial.saturating_add(u32::from(count)) > rel.max_mints {
        return Err(Refusal::ArtSupplyCap);
    }
    // A7: `State::debit` spends ordinary MINE only; bound faucet MINE is never usable.
    s.debit(who, max_cost)?;
    let seq = s.art_mint_batch.len() as u32;
    s.art_mint_batch.push(ArtMintOrder {
        seq,
        buyer: who,
        release_id,
        count,
        max_cost,
    });
    Ok(())
}

/// Whether ART edition `(release_id, serial)` has been permanently burned (1-bit bitmap, D-505b).
///
/// Burned editions are compacted out of `State::art_tokens` into `State::art_burn_bitmap`
/// (256 serials per 32-byte word = 1 bit per serial instead of a 157-byte tombstone leaf).
pub fn art_is_burned(s: &State, release_id: u32, serial: u32) -> bool {
    if serial == 0 {
        return false;
    }
    let idx = serial - 1;
    let word_idx = idx / 256;
    let bit_idx = (idx % 256) as usize;
    s.art_burn_bitmap
        .get(&(release_id, word_idx))
        .is_some_and(|w| (w[bit_idx / 8] & (1u8 << (bit_idx % 8))) != 0)
}

/// Permanently sets the burn bit for `(release_id, serial)` in `State::art_burn_bitmap`.
fn set_art_burned(s: &mut State, release_id: u32, serial: u32) {
    debug_assert!(serial > 0);
    let idx = serial - 1;
    let word_idx = idx / 256;
    let bit_idx = (idx % 256) as usize;
    let mut word = s
        .art_burn_bitmap
        .get(&(release_id, word_idx))
        .copied()
        .unwrap_or([0u8; 32]);
    word[bit_idx / 8] |= 1u8 << (bit_idx % 8);
    s.art_burn_bitmap.insert((release_id, word_idx), word);
}

/// Whether ART edition `(release_id, serial)` is still within its `art_burn_lockout_days`
/// (`1-close` burn lockout, `P1-4`).
pub fn is_burn_locked(s: &State, release_id: u32, serial: u32) -> bool {
    if s.params.art_burn_lockout_days == 0 {
        return false;
    }
    s.biz_pools.get(&ART_BUSINESS_ID).is_some_and(|p| {
        p.art_burn_unlocks
            .iter()
            .any(|&(rel, lo, hi, unlock_day)| {
                rel == release_id && serial >= lo && serial <= hi && s.day < unlock_day
            })
    })
}

/// Records a `1-close` burn-lockout window for newly minted serials `first_serial..=last_serial`.
fn record_burn_lockout(s: &mut State, release_id: u32, first_serial: u32, last_serial: u32) {
    if s.params.art_burn_lockout_days == 0 || last_serial < first_serial {
        return;
    }
    let unlock_day = s.day.saturating_add(s.params.art_burn_lockout_days);
    if let Some(p) = s.biz_pools.get_mut(&ART_BUSINESS_ID) {
        if let Some((_, _, hi, _)) = p
            .art_burn_unlocks
            .iter_mut()
            .find(|(rel, _, hi, ud)| *rel == release_id && *ud == unlock_day && *hi + 1 == first_serial)
        {
            *hi = last_serial;
        } else {
            p.art_burn_unlocks
                .push((release_id, first_serial, last_serial, unlock_day));
        }
    }
}

/// Queue an `ArtBurn` order into the current block's uniform clearing batch.
pub(crate) fn burn(
    s: &mut State,
    who: AccountId,
    release_id: u32,
    serial: u32,
    min_proceeds: Amount,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    let pool = s
        .biz_pools
        .get(&ART_BUSINESS_ID)
        .ok_or(Refusal::NoSuchPool)?;
    if !crate::biz::may_settle(pool.manifest.lifecycle.state) {
        return Err(Refusal::PoolNotActive);
    }
    if !s.art_releases.contains_key(&release_id) {
        return Err(Refusal::ArtNoSuchRelease);
    }
    if art_is_burned(s, release_id, serial) {
        return Err(Refusal::ArtTokenBurned);
    }
    let tok = s
        .art_tokens
        .get(&(release_id, serial))
        .ok_or(Refusal::ArtNoSuchToken)?;
    if tok.burned {
        return Err(Refusal::ArtTokenBurned);
    }
    if tok.owner != who {
        return Err(Refusal::NotOwner);
    }
    if !tok.revealed {
        return Err(Refusal::ArtNotRevealed);
    }
    if is_burn_locked(s, release_id, serial) {
        return Err(Refusal::NotAllowed);
    }
    if tok.listed {
        return Err(Refusal::ArtTokenListed);
    }
    if is_pending_burn(s, release_id, serial) || is_pending_buy(s, release_id, serial) {
        return Err(Refusal::ArtTokenPending);
    }
    let seq = s.art_burn_batch.len() as u32;
    s.art_burn_batch.push(ArtBurnOrder {
        seq,
        burner: who,
        release_id,
        serial,
        min_proceeds,
    });
    Ok(())
}

/// Transfer an owned, live, unlisted, non-pending-burn edition to `to`.
pub(crate) fn transfer(
    s: &mut State,
    who: AccountId,
    release_id: u32,
    serial: u32,
    to: AccountId,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) || s.is_service_key(&to) {
        return Err(Refusal::NotAllowed);
    }
    if who == to {
        return Err(Refusal::SelfTransfer);
    }
    if is_pending_burn(s, release_id, serial) || is_pending_buy(s, release_id, serial) {
        return Err(Refusal::ArtTokenPending);
    }
    if art_is_burned(s, release_id, serial) {
        return Err(Refusal::ArtTokenBurned);
    }
    let tok = s
        .art_tokens
        .get_mut(&(release_id, serial))
        .ok_or(Refusal::ArtNoSuchToken)?;
    if tok.burned {
        return Err(Refusal::ArtTokenBurned);
    }
    if tok.owner != who {
        return Err(Refusal::NotOwner);
    }
    if !tok.revealed {
        return Err(Refusal::ArtNotRevealed);
    }
    if tok.listed {
        return Err(Refusal::ArtTokenListed);
    }
    tok.owner = to;
    fx.push(Effect::ArtTransferred {
        release_id,
        serial,
        from: who,
        to,
    });
    Ok(())
}

/// List an owned live edition at fixed ask price `ask`, pinning secondary fee bps and enforcing
/// the 100-block ask-change cooldown (`ASK_COOLDOWN_BLOCKS`).
pub(crate) fn list(
    s: &mut State,
    who: AccountId,
    release_id: u32,
    serial: u32,
    ask: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if ask == 0 {
        return Err(Refusal::ZeroAmount);
    }
    if is_pending_burn(s, release_id, serial) || is_pending_buy(s, release_id, serial) {
        return Err(Refusal::ArtTokenPending);
    }
    let sec_bps = s
        .art_releases
        .get(&release_id)
        .ok_or(Refusal::ArtNoSuchRelease)?
        .secondary_fee_bps;
    let height = s.height;
    if art_is_burned(s, release_id, serial) {
        return Err(Refusal::ArtTokenBurned);
    }
    let tok = s
        .art_tokens
        .get_mut(&(release_id, serial))
        .ok_or(Refusal::ArtNoSuchToken)?;
    if tok.burned {
        return Err(Refusal::ArtTokenBurned);
    }
    if tok.owner != who {
        return Err(Refusal::NotOwner);
    }
    if !tok.revealed {
        return Err(Refusal::ArtNotRevealed);
    }
    if tok.ask_height > 0 && height < tok.ask_height.saturating_add(ASK_COOLDOWN_BLOCKS) {
        return Err(Refusal::ArtAskCooldown);
    }
    tok.listed = true;
    tok.ask_mode = ASK_MODE_FIXED;
    tok.ask_price = ask;
    tok.ask_height = height.max(1);
    tok.ask_fee_bps = sec_bps;
    fx.push(Effect::ArtListed {
        release_id,
        serial,
        seller: who,
        ask,
        ask_mode: ASK_MODE_FIXED,
    });
    Ok(())
}

/// List an owned live edition at `current_curve_sell_bid(release) + premium`, pinning secondary
/// fee bps and enforcing the 100-block ask-change cooldown (`ASK_COOLDOWN_BLOCKS`).
pub(crate) fn list_curve_plus(
    s: &mut State,
    who: AccountId,
    release_id: u32,
    serial: u32,
    premium: Amount,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if is_pending_burn(s, release_id, serial) || is_pending_buy(s, release_id, serial) {
        return Err(Refusal::ArtTokenPending);
    }
    let rel = *s
        .art_releases
        .get(&release_id)
        .ok_or(Refusal::ArtNoSuchRelease)?;
    current_curve_sell_bid(&rel)
        .and_then(|bid| bid.checked_add(premium))
        .ok_or(Refusal::BadParam)?;
    let sec_bps = rel.secondary_fee_bps;
    let height = s.height;
    let tok = s
        .art_tokens
        .get_mut(&(release_id, serial))
        .ok_or(Refusal::ArtNoSuchToken)?;
    if tok.burned {
        return Err(Refusal::ArtTokenBurned);
    }
    if tok.owner != who {
        return Err(Refusal::NotOwner);
    }
    if !tok.revealed {
        return Err(Refusal::ArtNotRevealed);
    }
    if tok.ask_height > 0 && height < tok.ask_height.saturating_add(ASK_COOLDOWN_BLOCKS) {
        return Err(Refusal::ArtAskCooldown);
    }
    tok.listed = true;
    tok.ask_mode = ASK_MODE_CURVE_PLUS;
    tok.ask_price = premium;
    tok.ask_height = height.max(1);
    tok.ask_fee_bps = sec_bps;
    fx.push(Effect::ArtListed {
        release_id,
        serial,
        seller: who,
        ask: premium,
        ask_mode: ASK_MODE_CURVE_PLUS,
    });
    Ok(())
}

/// Cancel an active P2P listing. Preserves `ask_height` so unlist+relist cannot bypass cooldown.
pub(crate) fn unlist(
    s: &mut State,
    who: AccountId,
    release_id: u32,
    serial: u32,
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if art_is_burned(s, release_id, serial) {
        return Err(Refusal::ArtTokenBurned);
    }
    let tok = s
        .art_tokens
        .get_mut(&(release_id, serial))
        .ok_or(Refusal::ArtNoSuchToken)?;
    if tok.burned {
        return Err(Refusal::ArtTokenBurned);
    }
    if tok.owner != who {
        return Err(Refusal::NotOwner);
    }
    if !tok.listed {
        return Err(Refusal::ArtTokenNotListed);
    }
    tok.listed = false;
    tok.ask_mode = ASK_MODE_FIXED;
    tok.ask_price = 0;
    tok.ask_fee_bps = 0;
    fx.push(Effect::ArtUnlisted {
        release_id,
        serial,
        seller: who,
    });
    Ok(())
}

/// Queue an `ArtBuy` bid into the current block's once-per-block Vickrey clearing batch.
///
/// Enforces `A7` (ordinary MINE only via `State::debit`) and `A8` (no self-match across shared
/// owner keys via [`owners_overlap`]).
pub(crate) fn buy(
    s: &mut State,
    who: AccountId,
    release_id: u32,
    serial: u32,
    max_price: Amount,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if max_price == 0 {
        return Err(Refusal::ZeroAmount);
    }
    let pool = s
        .biz_pools
        .get(&ART_BUSINESS_ID)
        .ok_or(Refusal::NoSuchPool)?;
    if !crate::biz::may_settle(pool.manifest.lifecycle.state) {
        return Err(Refusal::PoolNotActive);
    }
    let rel = *s
        .art_releases
        .get(&release_id)
        .ok_or(Refusal::ArtNoSuchRelease)?;
    if art_is_burned(s, release_id, serial) {
        return Err(Refusal::ArtTokenBurned);
    }
    let tok = *s
        .art_tokens
        .get(&(release_id, serial))
        .ok_or(Refusal::ArtNoSuchToken)?;
    if tok.burned {
        return Err(Refusal::ArtTokenBurned);
    }
    if !tok.listed {
        return Err(Refusal::ArtTokenNotListed);
    }
    // A listing or ask change must stand on-chain for at least 1 block before buys can match it,
    // preventing a seller from front-running a Vickrey `ArtBuy(max_price)` with a same-block
    // `ArtList(ask = max_price)` once the 100-block cooldown has elapsed.
    if tok.ask_height >= s.height {
        return Err(Refusal::ArtAskCooldown);
    }
    if owners_overlap(s, &who, &tok.owner, s.height) {
        return Err(Refusal::ArtSelfMatch);
    }
    let eff_ask = effective_ask_price(&rel, &tok).ok_or(Refusal::ArtTokenNotListed)?;
    if max_price < eff_ask {
        return Err(Refusal::ArtBidTooLow);
    }
    // A7: ordinary MINE only; bound MINE is refused.
    s.debit(who, max_price)?;
    let seq = s.art_buy_batch.len() as u32;
    s.art_buy_batch.push(ArtBuyOrder {
        seq,
        buyer: who,
        release_id,
        serial,
        max_price,
    });
    Ok(())
}

/// Permissionless reveal of a committed ART edition once `s.height >= tok.reveal_height` (`AUD-03`).
///
/// Derives the permanent 256-bit artwork seed via `BLAKE3-256` from `art_entropy` (sourced from a
/// block `>= reveal_height`, which did not exist when the mint committed), marks `revealed = true`,
/// and removes the token from `State::art_unrevealed`.
pub(crate) fn reveal(
    s: &mut State,
    who: AccountId,
    release_id: u32,
    serial: u32,
    art_entropy: &[u8; 32],
    fx: &mut Vec<Effect>,
) -> Result<(), Refusal> {
    if s.is_service_key(&who) {
        return Err(Refusal::NotAllowed);
    }
    if !s.art_releases.contains_key(&release_id) {
        return Err(Refusal::ArtNoSuchRelease);
    }
    let height = s.height;
    if art_is_burned(s, release_id, serial) {
        return Err(Refusal::ArtTokenBurned);
    }
    let tok = s
        .art_tokens
        .get_mut(&(release_id, serial))
        .ok_or(Refusal::ArtNoSuchToken)?;
    if tok.burned {
        return Err(Refusal::ArtTokenBurned);
    }
    if tok.revealed {
        return Err(Refusal::ArtAlreadyRevealed);
    }
    if height < tok.reveal_height {
        return Err(Refusal::ArtRevealTooEarly);
    }
    let scheduled_height = tok.reveal_height;
    let seed = derive_token_seed(art_entropy, release_id, serial);
    let owner = tok.owner;
    tok.seed = seed;
    tok.revealed = true;
    s.art_unrevealed
        .remove(&(scheduled_height, release_id, serial));
    fx.push(Effect::ArtRevealed {
        release_id,
        serial,
        owner,
        seed,
        reveal_height: height,
    });
    Ok(())
}

/// Bounded head-of-block automatic reveal drain (`AUD-03`): reveals up to
/// [`MAX_ART_REVEALS_PER_BLOCK`] committed ART editions whose `reveal_height <= s.height`.
///
/// Runs after `market::beacon` and before `inputs.items` so any edition whose reveal height has
/// arrived becomes immediately listable and burnable in the same block, using entropy that did
/// not exist when the edition committed.
pub(crate) fn reveal_due(s: &mut State, art_entropy: &[u8; 32], fx: &mut Vec<Effect>) {
    if s.art_unrevealed.is_empty() {
        return;
    }
    let height = s.height;
    let due = s
        .art_unrevealed
        .first_up_to(&(height, u32::MAX, u32::MAX), MAX_ART_REVEALS_PER_BLOCK);
    for (scheduled_height, release_id, serial) in due {
        s.art_unrevealed
            .remove(&(scheduled_height, release_id, serial));
        let Some(tok) = s.art_tokens.get_mut(&(release_id, serial)) else {
            continue;
        };
        if tok.burned || tok.revealed || height < tok.reveal_height {
            continue;
        }
        let seed = derive_token_seed(art_entropy, release_id, serial);
        let owner = tok.owner;
        tok.seed = seed;
        tok.revealed = true;
        fx.push(Effect::ArtRevealed {
            release_id,
            serial,
            owner,
            seed,
            reveal_height: height,
        });
    }
}

/// Deterministic once-per-block clearing for all queued ART burns, mints, and secondary P2P buys.
///
/// Runs at the end of `apply::step`, leaving `art_mint_batch`, `art_burn_batch`, and `art_buy_batch`
/// strictly empty between blocks.
pub(crate) fn clear(s: &mut State, block_seed: &[u8; 32], fx: &mut Vec<Effect>) {
    let burns = core::mem::take(&mut s.art_burn_batch);
    let mints = core::mem::take(&mut s.art_mint_batch);
    let buys = core::mem::take(&mut s.art_buy_batch);
    let block_start_bids: BTreeMap<u32, Amount> = if !buys.is_empty() {
        buys.iter()
            .filter_map(|b| {
                let rel = s.art_releases.get(&b.release_id)?;
                let bid = current_curve_sell_bid(rel)?;
                Some((b.release_id, bid))
            })
            .collect()
    } else {
        BTreeMap::new()
    };
    if !burns.is_empty() {
        clear_burns(s, burns, fx);
    }
    if !mints.is_empty() {
        clear_mints(s, mints, block_seed, fx);
    }
    if !buys.is_empty() {
        clear_buys(s, buys, &block_start_bids, block_seed, fx);
    }
}

/// Credits ART venue fees to `ART_BUSINESS_ID` with a guaranteed-conserving fallback so block
/// clearing never panics (V4.2 R8).
fn credit_art_fees_no_panic(
    s: &mut State,
    artist: AccountId,
    artist_fee: Amount,
    pool_fee: Amount,
    fee_payer: AccountId,
    fx: &mut Vec<Effect>,
) {
    if artist_fee == 0 && pool_fee == 0 {
        return;
    }
    if crate::biz::credit_venue_fees(
        s,
        ART_BUSINESS_ID,
        artist,
        artist_fee,
        pool_fee,
        fee_payer,
        fx,
    )
    .is_ok()
    {
        return;
    }
    if artist_fee > 0 {
        s.credit(artist, artist_fee);
    }
    if pool_fee > 0 {
        if s.params.fee_router_enabled {
            let _ = crate::fee_router::route(s, crate::types::StakeToken::Art, pool_fee, fx);
        } else {
            s.revenue.mine_today = add(s.revenue.mine_today, pool_fee);
        }
    }
}

/// Clear all queued burn orders per release at one uniform clearing price per edition.
/// Routes cost-basis burn-cap surplus into the per-release holder accumulator (`surplus_pool` /
/// `surplus_index_scaled`), paying accrued holder dividends on burn and sweeping any final-burn
/// residue through `fee_router` so `0 wei` is ever stranded (V4.2 R8).
fn clear_burns(s: &mut State, burns: Vec<ArtBurnOrder>, fx: &mut Vec<Effect>) {
    let pool_ok = s
        .biz_pools
        .get(&ART_BUSINESS_ID)
        .is_some_and(|p| crate::biz::may_settle(p.manifest.lifecycle.state));
    let mut by_release: BTreeMap<u32, Vec<ArtBurnOrder>> = BTreeMap::new();
    for order in burns {
        by_release.entry(order.release_id).or_default().push(order);
    }
    for (release_id, mut orders) in by_release {
        // Canonical serial order: arrival order in the block has zero effect.
        orders.sort_by_key(|o| o.serial);
        let Some(rel_copy) = s.art_releases.get(&release_id).copied() else {
            for o in orders {
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial: o.serial,
                    account: o.burner,
                    refunded: 0,
                });
            }
            continue;
        };
        if !pool_ok {
            for o in orders {
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial: o.serial,
                    account: o.burner,
                    refunded: 0,
                });
            }
            continue;
        }
        // Filter out any burn whose token is no longer valid (live, revealed, owned, unlisted, unlocked).
        let cap_cost_basis = s.params.art_cost_basis_burn_cap;
        let pre_surplus_idx = rel_copy.surplus_index_scaled;
        let mint_prices: Vec<Amount> = orders
            .iter()
            .map(|o| {
                s.art_tokens
                    .get(&(release_id, o.serial))
                    .map_or(0, |t| t.mint_price)
            })
            .collect();
        let accrued_dividends: Vec<Amount> = orders
            .iter()
            .map(|o| {
                s.art_tokens.get(&(release_id, o.serial)).map_or(0, |t| {
                    pre_surplus_idx.saturating_sub(t.mint_surplus_index_scaled) / SCALE
                })
            })
            .collect();
        let mut live: Vec<bool> = orders
            .iter()
            .map(|o| {
                !is_burn_locked(s, release_id, o.serial)
                    && s.art_tokens.get(&(release_id, o.serial)).is_some_and(|t| {
                        t.revealed && !t.burned && !t.listed && t.owner == o.burner
                    })
            })
            .collect();
        // Fixed-point slippage loop: dropping an unmet burn lowers M, which raises the average
        // burn price `P(s-M..s)` for all remaining burns, so convergence is guaranteed in <= M steps.
        let (m_live, total_base) = loop {
            let m_live = live.iter().filter(|&&b| b).count() as u32;
            if m_live == 0 || m_live > rel_copy.active_supply {
                live.fill(false);
                break (0u32, 0u128);
            }
            let from = rel_copy.active_supply - m_live;
            let total_base = range_sum(&rel_copy, from, m_live).unwrap_or(0);
            let q = total_base / u128::from(m_live);
            let rem = total_base % u128::from(m_live);
            let mut dropped = false;
            let mut idx = 0u128;
            for (i, o) in orders.iter().enumerate() {
                if !live[i] {
                    continue;
                }
                let curve_base_i = q + u128::from(idx < rem);
                let base_i = if cap_cost_basis {
                    curve_base_i.min(mint_prices[i])
                } else {
                    curve_base_i
                };
                idx += 1;
                let net_base_i =
                    fee_split(base_i, rel_copy.burn_fee_bps, rel_copy.artist_burn_bps)
                        .and_then(|(tf, _, _)| base_i.checked_sub(tf))
                        .unwrap_or(0);
                let net_i = add(net_base_i, accrued_dividends[i]);
                if net_i < o.min_proceeds {
                    live[i] = false;
                    dropped = true;
                }
            }
            if !dropped {
                break (m_live, total_base);
            }
        };
        if m_live > 0 {
            let q = total_base / u128::from(m_live);
            let rem = total_base % u128::from(m_live);
            let mut total_paid_base: Amount = 0;
            let mut total_accrued: Amount = 0;
            let mut avail_surplus = rel_copy.surplus_pool;
            let mut paid_accrued: Vec<Amount> = vec![0; orders.len()];
            let mut last_burner = orders[0].burner;
            let mut idx = 0u128;
            for (i, o) in orders.iter().enumerate() {
                if !live[i] {
                    continue;
                }
                let curve_base_i = q + u128::from(idx < rem);
                idx += 1;
                let base_i = if cap_cost_basis {
                    curve_base_i.min(mint_prices[i])
                } else {
                    curve_base_i
                };
                let acc_i = accrued_dividends[i].min(avail_surplus);
                avail_surplus = sub(avail_surplus, acc_i);
                paid_accrued[i] = acc_i;
                total_paid_base = add(total_paid_base, base_i);
                total_accrued = add(total_accrued, acc_i);
                last_burner = o.burner;
            }
            let batch_surplus = sub(total_base, total_paid_base);
            let end_supply = rel_copy.active_supply - m_live;
            let residue_to_route = {
                let Some(rel_mut) = s.art_releases.get_mut(&release_id) else {
                    continue;
                };
                rel_mut.active_supply = end_supply;
                if end_supply > 0 {
                    rel_mut.reserve = sub(rel_mut.reserve, add(total_paid_base, total_accrued));
                    rel_mut.surplus_pool = add(avail_surplus, batch_surplus);
                    if batch_surplus > 0 {
                        let step = checked_mul_div(batch_surplus, SCALE, u128::from(end_supply))
                            .unwrap_or(0);
                        rel_mut.surplus_index_scaled =
                            rel_mut.surplus_index_scaled.saturating_add(step);
                    }
                    0
                } else {
                    // Final edition(s) burned: drain every remaining wei of `surplus_pool` +
                    // `batch_surplus` through `fee_router` so `0 wei` is ever stranded.
                    let residue = add(avail_surplus, batch_surplus);
                    rel_mut.surplus_pool = 0;
                    rel_mut.reserve = 0;
                    residue
                }
            };
            let artist = rel_copy.artist;
            let burn_fee_bps = rel_copy.burn_fee_bps;
            let artist_burn_bps = rel_copy.artist_burn_bps;
            let mut idx = 0u128;
            for (i, o) in orders.iter().enumerate() {
                if !live[i] {
                    fx.push(Effect::ArtOrderUnmet {
                        release_id,
                        serial: o.serial,
                        account: o.burner,
                        refunded: 0,
                    });
                    continue;
                }
                let curve_base_i = q + u128::from(idx < rem);
                let base_i = if cap_cost_basis {
                    curve_base_i.min(mint_prices[i])
                } else {
                    curve_base_i
                };
                idx += 1;
                let (total_fee, artist_fee, pool_fee) =
                    fee_split(base_i, burn_fee_bps, artist_burn_bps).unwrap_or((0, 0, 0));
                let net_proceeds = add(sub(base_i, total_fee), paid_accrued[i]);
                let gross_base = add(base_i, paid_accrued[i]);
                // D-505b: compact permanently burned edition into 1-bit `art_burn_bitmap` and
                // remove the 158-byte token leaf from `art_tokens`.
                s.art_tokens.remove(&(release_id, o.serial));
                set_art_burned(s, release_id, o.serial);
                s.credit(o.burner, net_proceeds);
                credit_art_fees_no_panic(s, artist, artist_fee, pool_fee, o.burner, fx);
                fx.push(Effect::ArtBurned {
                    release_id,
                    serial: o.serial,
                    burner: o.burner,
                    base_price: gross_base,
                    total_fee,
                    artist_fee,
                    pool_fee,
                    net_proceeds,
                });
            }
            if residue_to_route > 0 {
                if s.params.fee_router_enabled {
                    let _ = crate::fee_router::route(
                        s,
                        crate::types::StakeToken::Art,
                        residue_to_route,
                        fx,
                    );
                } else {
                    credit_art_fees_no_panic(s, artist, 0, residue_to_route, last_burner, fx);
                }
            }
        } else {
            for o in orders {
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial: o.serial,
                    account: o.burner,
                    refunded: 0,
                });
            }
        }
    }
}

/// Clear all queued mint orders per release at one uniform clearing price per edition.
fn clear_mints(
    s: &mut State,
    mints: Vec<ArtMintOrder>,
    block_seed: &[u8; 32],
    fx: &mut Vec<Effect>,
) {
    let pool_active = s
        .biz_pools
        .get(&ART_BUSINESS_ID)
        .is_some_and(|p| p.manifest.lifecycle.state == PoolState::Active);
    let mut by_release: BTreeMap<u32, Vec<ArtMintOrder>> = BTreeMap::new();
    for order in mints {
        by_release.entry(order.release_id).or_default().push(order);
    }
    for (release_id, mut orders) in by_release {
        // Order-independent priority: higher per-unit max_cost first, ties broken by BLAKE3 over
        // the canonical batch commitment + block_seed + buyer (`AUD-03`), then buyer, then seq.
        let batch_commit = mint_batch_commit(block_seed, s.height, release_id, &orders);
        orders.sort_by(|a, b| {
            cmp_products(
                b.max_cost,
                u128::from(a.count),
                a.max_cost,
                u128::from(b.count),
            )
            .then_with(|| tie_key(&a.buyer, &batch_commit).cmp(&tie_key(&b.buyer, &batch_commit)))
            .then_with(|| a.buyer.cmp(&b.buyer))
            .then_with(|| a.seq.cmp(&b.seq))
        });
        let Some(rel_copy) = s.art_releases.get(&release_id).copied() else {
            for o in orders {
                s.credit(o.buyer, o.max_cost);
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial: 0,
                    account: o.buyer,
                    refunded: o.max_cost,
                });
            }
            continue;
        };
        if !pool_active || rel_copy.paused || s.height < rel_copy.open_height {
            for o in orders {
                s.credit(o.buyer, o.max_cost);
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial: 0,
                    account: o.buyer,
                    refunded: o.max_cost,
                });
            }
            continue;
        }
        let cap = (rel_copy.max_active - rel_copy.active_supply)
            .min(rel_copy.max_mints - rel_copy.next_serial);
        let mut eligible = vec![true; orders.len()];
        let mut admitted: Vec<usize>;
        let mut k_total: u32;
        let mut total_base: Amount;
        // Fixed-point admission + uniform pricing loop. Each iteration either converges or
        // permanently drops at least one order that failed its `max_cost` slippage guard.
        loop {
            admitted = Vec::new();
            k_total = 0;
            for (i, o) in orders.iter().enumerate() {
                if !eligible[i] {
                    continue;
                }
                let c = u32::from(o.count);
                if k_total.saturating_add(c) <= cap {
                    k_total += c;
                    admitted.push(i);
                }
            }
            if admitted.is_empty() {
                total_base = 0;
                break;
            }
            total_base = match range_sum(&rel_copy, rel_copy.active_supply, k_total) {
                Some(sum) => sum,
                None => {
                    for &i in &admitted {
                        eligible[i] = false;
                    }
                    continue;
                }
            };
            let mut dropped = false;
            if admitted.len() == 1 {
                // Single order in block: exact per-step quote matching `art-phase0-ledger`.
                let i = admitted[0];
                let o = orders[i];
                let mut gross: Amount = 0;
                let mut ok = true;
                for offset in 0..u32::from(o.count) {
                    match quote_mint_one(&rel_copy, rel_copy.active_supply + offset) {
                        Some((_, _, _, _, g)) => match gross.checked_add(g) {
                            Some(sum) => gross = sum,
                            None => {
                                ok = false;
                                break;
                            }
                        },
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok || gross > o.max_cost {
                    eligible[i] = false;
                    dropped = true;
                }
            } else {
                // Multi-order concurrent batch: uniform per-slot base price eliminates MEV.
                let q = total_base / u128::from(k_total);
                let rem = total_base % u128::from(k_total);
                let mut slot = 0u128;
                for &i in &admitted {
                    let o = orders[i];
                    let mut base_i: Amount = 0;
                    for _ in 0..o.count {
                        base_i = add(base_i, q + u128::from(slot < rem));
                        slot += 1;
                    }
                    let gross = fee_split(base_i, rel_copy.mint_fee_bps, rel_copy.artist_mint_bps)
                        .and_then(|(tf, _, _)| base_i.checked_add(tf));
                    if gross.is_none_or(|g| g > o.max_cost) {
                        eligible[i] = false;
                        dropped = true;
                    }
                }
            }
            if !dropped {
                break;
            }
        }

        let mut is_admitted = vec![false; orders.len()];
        for &i in &admitted {
            is_admitted[i] = true;
        }
        // Refund all non-admitted / dropped orders whole.
        for (i, o) in orders.iter().enumerate() {
            if !is_admitted[i] {
                s.credit(o.buyer, o.max_cost);
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial: 0,
                    account: o.buyer,
                    refunded: o.max_cost,
                });
            }
        }
        if admitted.is_empty() {
            continue;
        }

        let start_supply = rel_copy.active_supply;
        let cur_surplus_idx = rel_copy.surplus_index_scaled;
        let artist = rel_copy.artist;
        let mint_fee_bps = rel_copy.mint_fee_bps;
        let artist_mint_bps = rel_copy.artist_mint_bps;
        let height = s.height;
        let reveal_height = height.saturating_add(rel_copy.reveal_delay_blocks.max(1));
        {
            let Some(rel_mut) = s.art_releases.get_mut(&release_id) else {
                continue;
            };
            rel_mut.active_supply += k_total;
            rel_mut.reserve = add(rel_mut.reserve, total_base);
        }

        if admitted.len() == 1 {
            let o = orders[admitted[0]];
            let mut order_base: Amount = 0;
            let mut order_total_fee: Amount = 0;
            let mut order_artist_fee: Amount = 0;
            let mut order_pool_fee: Amount = 0;
            let Some(first_serial) = s
                .art_releases
                .get(&release_id)
                .map(|r| r.next_serial + 1)
            else {
                continue;
            };
            for offset in 0..u32::from(o.count) {
                let (base, tf, af, pf, _) =
                    quote_mint_one(&rel_copy, start_supply + offset).unwrap_or((0, 0, 0, 0, 0));
                order_base = add(order_base, base);
                order_total_fee = add(order_total_fee, tf);
                order_artist_fee = add(order_artist_fee, af);
                order_pool_fee = add(order_pool_fee, pf);
                let Some(serial) = s.art_releases.get_mut(&release_id).map(|rel_mut| {
                    rel_mut.next_serial += 1;
                    rel_mut.next_serial
                }) else {
                    continue;
                };
                // AUD-03 Phase 1 (blind commit): seed remains [0; 32] until reveal_height >= height + 1.
                s.art_tokens.insert(
                    (release_id, serial),
                    ArtToken {
                        release_id,
                        serial,
                        owner: o.buyer,
                        seed: [0u8; 32],
                        mint_height: height,
                        mint_price: base,
                        burned: false,
                        burn_height: 0,
                        burn_payout: 0,
                        listed: false,
                        ask_mode: ASK_MODE_FIXED,
                        ask_price: 0,
                        ask_height: 0,
                        ask_fee_bps: 0,
                        revealed: false,
                        reveal_height,
                        mint_surplus_index_scaled: cur_surplus_idx,
                    },
                );
                s.art_unrevealed.insert((reveal_height, release_id, serial));
            }
            let last_serial = first_serial + u32::from(o.count) - 1;
            record_burn_lockout(s, release_id, first_serial, last_serial);
            let gross = add(order_base, order_total_fee);
            let surplus = sub(o.max_cost, gross);
            if surplus > 0 {
                s.credit(o.buyer, surplus);
            }
            credit_art_fees_no_panic(s, artist, order_artist_fee, order_pool_fee, o.buyer, fx);
            fx.push(Effect::ArtMinted {
                release_id,
                buyer: o.buyer,
                first_serial,
                count: o.count,
                base_price: order_base,
                total_fee: order_total_fee,
                artist_fee: order_artist_fee,
                pool_fee: order_pool_fee,
                gross_cost: gross,
            });
        } else {
            let q = total_base / u128::from(k_total);
            let rem = total_base % u128::from(k_total);
            let mut slot = 0u128;
            for &i in &admitted {
                let o = orders[i];
                let Some(first_serial) = s
                    .art_releases
                    .get(&release_id)
                    .map(|r| r.next_serial + 1)
                else {
                    continue;
                };
                let mut order_base: Amount = 0;
                for _ in 0..o.count {
                    let slot_price = q + u128::from(slot < rem);
                    slot += 1;
                    order_base = add(order_base, slot_price);
                    let Some(serial) = s.art_releases.get_mut(&release_id).map(|rel_mut| {
                        rel_mut.next_serial += 1;
                        rel_mut.next_serial
                    }) else {
                        continue;
                    };
                    // AUD-03 Phase 1 (blind commit): seed remains [0; 32] until reveal_height >= height + 1.
                    s.art_tokens.insert(
                        (release_id, serial),
                        ArtToken {
                            release_id,
                            serial,
                            owner: o.buyer,
                            seed: [0u8; 32],
                            mint_height: height,
                            mint_price: slot_price,
                            burned: false,
                            burn_height: 0,
                            burn_payout: 0,
                            listed: false,
                            ask_mode: ASK_MODE_FIXED,
                            ask_price: 0,
                            ask_height: 0,
                            ask_fee_bps: 0,
                            revealed: false,
                            reveal_height,
                            mint_surplus_index_scaled: cur_surplus_idx,
                        },
                    );
                    s.art_unrevealed.insert((reveal_height, release_id, serial));
                }
                let last_serial = first_serial + u32::from(o.count) - 1;
                record_burn_lockout(s, release_id, first_serial, last_serial);
                let (total_fee, artist_fee, pool_fee) =
                    fee_split(order_base, mint_fee_bps, artist_mint_bps).unwrap_or((0, 0, 0));
                let gross = add(order_base, total_fee);
                let surplus = sub(o.max_cost, gross);
                if surplus > 0 {
                    s.credit(o.buyer, surplus);
                }
                credit_art_fees_no_panic(s, artist, artist_fee, pool_fee, o.buyer, fx);
                fx.push(Effect::ArtMinted {
                    release_id,
                    buyer: o.buyer,
                    first_serial,
                    count: o.count,
                    base_price: order_base,
                    total_fee,
                    artist_fee,
                    pool_fee,
                    gross_cost: gross,
                });
            }
        }
    }
}

/// Clear all queued secondary P2P `ArtBuy` bids once per block using deterministic second-price
/// clearing (MYTH M12 / `ART-VERTICAL.md` §4.2): winner pays `max(ask_price, second_highest_bid)`.
fn clear_buys(
    s: &mut State,
    buys: Vec<ArtBuyOrder>,
    block_start_bids: &BTreeMap<u32, Amount>,
    block_seed: &[u8; 32],
    fx: &mut Vec<Effect>,
) {
    let pool_ok = s
        .biz_pools
        .get(&ART_BUSINESS_ID)
        .is_some_and(|p| crate::biz::may_settle(p.manifest.lifecycle.state));
    let mut by_token: BTreeMap<(u32, u32), Vec<ArtBuyOrder>> = BTreeMap::new();
    for bid in buys {
        by_token
            .entry((bid.release_id, bid.serial))
            .or_default()
            .push(bid);
    }
    let height = s.height;
    for ((release_id, serial), bids) in by_token {
        let Some(rel_copy) = s.art_releases.get(&release_id).copied() else {
            for b in bids {
                s.credit(b.buyer, b.max_price);
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial,
                    account: b.buyer,
                    refunded: b.max_price,
                });
            }
            continue;
        };
        let Some(tok_copy) = s.art_tokens.get(&(release_id, serial)).copied() else {
            for b in bids {
                s.credit(b.buyer, b.max_price);
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial,
                    account: b.buyer,
                    refunded: b.max_price,
                });
            }
            continue;
        };
        if !pool_ok || tok_copy.burned || !tok_copy.listed || tok_copy.ask_height >= height {
            for b in bids {
                s.credit(b.buyer, b.max_price);
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial,
                    account: b.buyer,
                    refunded: b.max_price,
                });
            }
            continue;
        }
        let Some(eff_ask) =
            effective_ask_price_guarded(&rel_copy, &tok_copy, block_start_bids.get(&release_id).copied())
        else {
            for b in bids {
                s.credit(b.buyer, b.max_price);
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial,
                    account: b.buyer,
                    refunded: b.max_price,
                });
            }
            continue;
        };
        let mut valid: Vec<ArtBuyOrder> = Vec::new();
        for b in bids {
            if b.max_price >= eff_ask
                && !owners_overlap(s, &b.buyer, &tok_copy.owner, height)
            {
                valid.push(b);
            } else {
                s.credit(b.buyer, b.max_price);
                fx.push(Effect::ArtOrderUnmet {
                    release_id,
                    serial,
                    account: b.buyer,
                    refunded: b.max_price,
                });
            }
        }
        if valid.is_empty() {
            continue;
        }
        // Deterministic, arrival-order-independent ranking: highest bid first, ties broken by
        // BLAKE3 over the canonical bid-batch commitment + block_seed + buyer (`AUD-03`),
        // then buyer key, then seq.
        let batch_commit = buy_batch_commit(block_seed, height, release_id, serial, &valid);
        valid.sort_by(|a, b| {
            b.max_price
                .cmp(&a.max_price)
                .then_with(|| {
                    tie_key(&a.buyer, &batch_commit).cmp(&tie_key(&b.buyer, &batch_commit))
                })
                .then_with(|| a.buyer.cmp(&b.buyer))
                .then_with(|| a.seq.cmp(&b.seq))
        });
        let winner = valid[0];
        let second_bid = valid
            .iter()
            .skip(1)
            .find(|b| b.buyer != winner.buyer)
            .map_or(0, |b| b.max_price);
        let clearing_price = eff_ask.max(second_bid);
        let fee_bps = tok_copy.ask_fee_bps;
        let artist_bps = rel_copy.artist_secondary_bps.min(fee_bps);
        let (total_fee, artist_fee, protocol_fee) =
            match fee_split(clearing_price, fee_bps, artist_bps) {
                Some(split) => split,
                None => {
                    for b in &valid {
                        s.credit(b.buyer, b.max_price);
                        fx.push(Effect::ArtOrderUnmet {
                            release_id,
                            serial,
                            account: b.buyer,
                            refunded: b.max_price,
                        });
                    }
                    continue;
                }
            };
        let seller_proceeds = sub(clearing_price, total_fee);
        let seller = tok_copy.owner;

        // Refund winning buyer's surplus above clearing_price.
        let surplus = sub(winner.max_price, clearing_price);
        if surplus > 0 {
            s.credit(winner.buyer, surplus);
        }
        // Refund every non-winning bid in full.
        for loser in valid.iter().skip(1) {
            s.credit(loser.buyer, loser.max_price);
            fx.push(Effect::ArtOrderUnmet {
                release_id,
                serial,
                account: loser.buyer,
                refunded: loser.max_price,
            });
        }
        // Settle token transfer, seller payout, and exact fee routing (seller is fee bearer).
        let Some(tok_mut) = s.art_tokens.get_mut(&(release_id, serial)) else {
            continue;
        };
        tok_mut.owner = winner.buyer;
        tok_mut.listed = false;
        tok_mut.ask_mode = ASK_MODE_FIXED;
        tok_mut.ask_price = 0;
        tok_mut.ask_fee_bps = 0;
        tok_mut.ask_height = 0;
        s.credit(seller, seller_proceeds);
        let (art_pool_fee, mine_staker_fee) = if s.params.fee_router_enabled {
            credit_art_fees_no_panic(s, rel_copy.artist, artist_fee, protocol_fee, seller, fx);
            let mine_share = fx
                .iter()
                .rev()
                .find_map(|e| match e {
                    Effect::FeeRouted {
                        product: crate::types::StakeToken::Art,
                        mine_share,
                        ..
                    } => Some(*mine_share),
                    _ => None,
                })
                .unwrap_or(0);
            (sub(protocol_fee, mine_share), mine_share)
        } else {
            let mine_staker_fee = protocol_fee / 2;
            let art_pool_fee = sub(protocol_fee, mine_staker_fee);
            if mine_staker_fee > 0 {
                s.revenue.mine_today = add(s.revenue.mine_today, mine_staker_fee);
            }
            credit_art_fees_no_panic(s, rel_copy.artist, artist_fee, art_pool_fee, seller, fx);
            (art_pool_fee, mine_staker_fee)
        };
        fx.push(Effect::ArtSold {
            release_id,
            serial,
            buyer: winner.buyer,
            seller,
            clearing_price,
            total_fee,
            artist_fee,
            pool_fee: art_pool_fee,
            mine_staker_fee,
            seller_proceeds,
        });
    }
}
