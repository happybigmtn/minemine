//! Post-mainnet external snapshot anchoring gate and cost-checked encoder (D-505c).
//!
//! **D-505c invariant:** External anchoring is **disabled before mainnet** (`AnchorTarget::Disabled`,
//! `enabled: false`). After mainnet launch, anchoring may be enabled on the cheapest viable
//! external chain (Solana Memo/PDA primary, optional Base L2 mirror) strictly subject to a
//! configured per-anchor USD cost ceiling (`max_cost_usd_micros`).
use mine_core::Hash;

/// Supported external anchoring targets for post-mainnet fork-safety checkpoints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnchorTarget {
    /// Pre-mainnet default: internal `DRPSNAP3` + `CSMT` roots only, zero external transactions.
    #[default]
    Disabled,
    /// Solana Memo v2 / PDA checkpoint (~$0.00025–$0.001/anchor; cheapest viable post-mainnet L1).
    Solana,
    /// Base L2 calldata / EIP-2537 contract checkpoint (~$0.005–$0.01/anchor).
    Base,
    /// Ethereum L1 EIP-2537 contract checkpoint (~$0.25–$2.00/anchor).
    Ethereum,
}

/// Network phase guard enforcing D-505c (no external anchoring before mainnet).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetworkPhase {
    /// Testnet / pre-mainnet rehearsal: external anchoring is unconditionally refused.
    #[default]
    Testnet,
    /// Post-mainnet production: external anchoring allowed if enabled and within cost ceiling.
    Mainnet,
}

/// Configuration for the gated, cost-checked external snapshot anchor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnchorConfig {
    /// Current network lifecycle phase.
    pub phase: NetworkPhase,
    /// Whether external anchoring is enabled (must be `false` pre-mainnet).
    pub enabled: bool,
    /// Target external chain.
    pub target: AnchorTarget,
    /// Maximum allowable USD cost per anchor submission in micro-USD (`1_000_000` = $1.00).
    /// Default: `50_000` ($0.05/anchor), cleanly admitting Solana and Base while refusing fee spikes.
    pub max_cost_usd_micros: u64,
    /// Minimum interval between external anchors in milliseconds (default: 24h = `86_400_000`).
    pub min_interval_ms: u64,
}

impl Default for AnchorConfig {
    fn default() -> Self {
        Self::pre_mainnet_disabled()
    }
}

impl AnchorConfig {
    /// Canonical pre-mainnet configuration (D-505c): external anchoring disabled.
    #[must_use]
    pub const fn pre_mainnet_disabled() -> Self {
        Self {
            phase: NetworkPhase::Testnet,
            enabled: false,
            target: AnchorTarget::Disabled,
            max_cost_usd_micros: 50_000, // $0.05
            min_interval_ms: 86_400_000, // 24 hours
        }
    }

    /// Recommended post-mainnet Solana Memo/PDA anchor configuration with a $0.01/anchor ceiling.
    #[must_use]
    pub const fn post_mainnet_solana(max_cost_usd_micros: u64) -> Self {
        Self {
            phase: NetworkPhase::Mainnet,
            enabled: true,
            target: AnchorTarget::Solana,
            max_cost_usd_micros,
            min_interval_ms: 86_400_000,
        }
    }

    /// Evaluate whether an anchor submission with estimated fee `estimated_cost_usd_micros` is
    /// permitted right now.
    ///
    /// # Errors
    ///
    /// Returns [`AnchorRefusal`] if pre-mainnet, disabled, cadence not elapsed, or cost exceeds
    /// [`Self::max_cost_usd_micros`].
    pub fn check_dispatch(
        &self,
        now_ms: u64,
        last_anchor_ms: Option<u64>,
        estimated_cost_usd_micros: u64,
    ) -> Result<AnchorTarget, AnchorRefusal> {
        if self.phase != NetworkPhase::Mainnet {
            return Err(AnchorRefusal::PreMainnetDisabled);
        }
        if !self.enabled || self.target == AnchorTarget::Disabled {
            return Err(AnchorRefusal::Disabled);
        }
        if let Some(last) = last_anchor_ms {
            if now_ms.saturating_sub(last) < self.min_interval_ms {
                return Err(AnchorRefusal::CadenceNotElapsed);
            }
        }
        if estimated_cost_usd_micros > self.max_cost_usd_micros {
            return Err(AnchorRefusal::CostExceedsCeiling {
                estimated_usd_micros: estimated_cost_usd_micros,
                ceiling_usd_micros: self.max_cost_usd_micros,
            });
        }
        Ok(self.target)
    }
}

/// Reasons an external anchor submission is gated off or skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorRefusal {
    /// D-505c hard guard: external anchoring is forbidden before mainnet.
    PreMainnetDisabled,
    /// Anchor feature flag is disabled.
    Disabled,
    /// Minimum anchor interval has not elapsed since the previous submission.
    CadenceNotElapsed,
    /// Live fee quote exceeded the configured cost ceiling.
    CostExceedsCeiling {
        /// Quoted fee in micro-USD.
        estimated_usd_micros: u64,
        /// Configured ceiling in micro-USD.
        ceiling_usd_micros: u64,
    },
}

/// Compact 164-byte canonical checkpoint payload anchored post-mainnet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnchorPayload {
    /// Draupnir chain identifier.
    pub chain_id: Hash,
    /// Fork epoch (0 at mainnet genesis, +1 per regenesis fork).
    pub fork_epoch: u32,
    /// Finalized block height `H`.
    pub height: u64,
    /// Finalized block digest at `H`.
    pub block_hash: Hash,
    /// 2-level Keccak-256 Canonical Snapshot Merkle Tree (`CSMT`) root at `H`.
    pub canonical_snapshot_root: Hash,
    /// Exact total MINE supply (wei) committed at `H`.
    pub total_mine_wei: u128,
    /// Exact total bridged USDC (micro-USDC) committed at `H`.
    pub total_bridged_usdc: u128,
}

/// Fixed byte length of [`AnchorPayload::encode`] (`8 + 32 + 4 + 8 + 32 + 32 + 16 + 16 = 148 B`).
pub const ANCHOR_PAYLOAD_BYTES: usize = 148;
const ANCHOR_MAGIC: &[u8; 8] = b"DRPANCH1";

impl AnchorPayload {
    /// Encode as a deterministic 148-byte binary payload suitable for Solana Memo/PDA or Base/ETH
    /// calldata.
    #[must_use]
    pub fn encode(&self) -> [u8; ANCHOR_PAYLOAD_BYTES] {
        let mut out = [0u8; ANCHOR_PAYLOAD_BYTES];
        out[0..8].copy_from_slice(ANCHOR_MAGIC);
        out[8..40].copy_from_slice(&self.chain_id);
        out[40..44].copy_from_slice(&self.fork_epoch.to_be_bytes());
        out[44..52].copy_from_slice(&self.height.to_be_bytes());
        out[52..84].copy_from_slice(&self.block_hash);
        out[84..116].copy_from_slice(&self.canonical_snapshot_root);
        out[116..132].copy_from_slice(&self.total_mine_wei.to_be_bytes());
        out[132..148].copy_from_slice(&self.total_bridged_usdc.to_be_bytes());
        out
    }

    /// Decode a canonical 148-byte anchor payload.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != ANCHOR_PAYLOAD_BYTES || &bytes[0..8] != ANCHOR_MAGIC {
            return None;
        }
        Some(Self {
            chain_id: bytes[8..40].try_into().ok()?,
            fork_epoch: u32::from_be_bytes(bytes[40..44].try_into().ok()?),
            height: u64::from_be_bytes(bytes[44..52].try_into().ok()?),
            block_hash: bytes[52..84].try_into().ok()?,
            canonical_snapshot_root: bytes[84..116].try_into().ok()?,
            total_mine_wei: u128::from_be_bytes(bytes[116..132].try_into().ok()?),
            total_bridged_usdc: u128::from_be_bytes(bytes[132..148].try_into().ok()?),
        })
    }

    /// Format as a UTF-8 Solana Memo v2 instruction string (`drp3:<hex>`, 301 bytes, well within
    /// Solana's 566-byte memo / 1,232-byte transaction MTU).
    #[must_use]
    pub fn to_solana_memo(&self) -> String {
        format!("drp3:{}", mine_core::hex(&self.encode()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_mainnet_always_refuses_external_anchoring() {
        let mut cfg = AnchorConfig::pre_mainnet_disabled();
        assert_eq!(
            cfg.check_dispatch(100_000_000, None, 250),
            Err(AnchorRefusal::PreMainnetDisabled)
        );
        // Even if someone flips enabled=true on Testnet, phase guard still blocks!
        cfg.enabled = true;
        cfg.target = AnchorTarget::Solana;
        assert_eq!(
            cfg.check_dispatch(100_000_000, None, 250),
            Err(AnchorRefusal::PreMainnetDisabled)
        );
    }

    #[test]
    fn post_mainnet_solana_enforces_cost_ceiling_and_cadence() {
        let cfg = AnchorConfig::post_mainnet_solana(10_000); // $0.01 ceiling
        // Typical Solana memo ~$0.00025 (250 micro-USD) passes.
        assert_eq!(
            cfg.check_dispatch(100_000_000, None, 250),
            Ok(AnchorTarget::Solana)
        );
        // Fee spike ($0.05 = 50_000 micro-USD) is refused.
        assert_eq!(
            cfg.check_dispatch(200_000_000, Some(100_000_000), 50_000),
            Err(AnchorRefusal::CostExceedsCeiling {
                estimated_usd_micros: 50_000,
                ceiling_usd_micros: 10_000,
            })
        );
        // Cadence guard blocks before 24h elapsed.
        assert_eq!(
            cfg.check_dispatch(100_001_000, Some(100_000_000), 250),
            Err(AnchorRefusal::CadenceNotElapsed)
        );
    }

    #[test]
    fn anchor_payload_round_trips_and_fits_solana_memo() {
        let p = AnchorPayload {
            chain_id: [0x11; 32],
            fork_epoch: 2,
            height: 1_234_567,
            block_hash: [0x22; 32],
            canonical_snapshot_root: [0x33; 32],
            total_mine_wei: 1_000_000_000 * 10u128.pow(18),
            total_bridged_usdc: 0,
        };
        let bytes = p.encode();
        assert_eq!(bytes.len(), ANCHOR_PAYLOAD_BYTES);
        assert_eq!(AnchorPayload::decode(&bytes), Some(p));
        let memo = p.to_solana_memo();
        assert!(memo.len() < 400);
        assert!(memo.starts_with("drp3:"));
    }
}
