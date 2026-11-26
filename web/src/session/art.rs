//! Curated ART marketplace and curve transaction builders on [`Session`].
use super::{Session, Signed};
use mine_kernel::TxBody;
use mine_node::types::Call;

impl Session {
    /// Sign a primary blind mint (`TxBody::ArtMint`). Uses the session key when scoped for ART,
    /// or the account key when signing directly.
    pub fn art_mint(&self, release: u32, count: u8, max_cost: u128, nonce: u64) -> Signed {
        let body = TxBody::ArtMint {
            release,
            count,
            max_cost,
        };
        self.sign(nonce, Call::Kernel(body), "artMint", nonce)
    }

    /// Sign a curve burn (`TxBody::ArtBurn`). Owner-only per `keys.rs`.
    pub fn art_burn(&self, release: u32, serial: u32, min_proceeds: u128, nonce: u64) -> Signed {
        let body = TxBody::ArtBurn {
            release,
            serial,
            min_proceeds,
        };
        self.sign_owner(nonce, Call::Kernel(body), "artBurn", nonce)
    }

    /// Sign a fixed-price listing (`TxBody::ArtList`). Owner-only per `keys.rs`.
    pub fn art_list_fixed(&self, release: u32, serial: u32, ask: u128, nonce: u64) -> Signed {
        let body = TxBody::ArtList {
            release,
            serial,
            ask,
        };
        self.sign_owner(nonce, Call::Kernel(body), "artList", nonce)
    }

    /// Sign a curve-relative listing (`TxBody::ArtListCurvePlus`). Owner-only per `keys.rs`.
    pub fn art_list_curve_plus(
        &self,
        release: u32,
        serial: u32,
        premium: u128,
        nonce: u64,
    ) -> Signed {
        let body = TxBody::ArtListCurvePlus {
            release,
            serial,
            premium,
        };
        self.sign_owner(nonce, Call::Kernel(body), "artListCurvePlus", nonce)
    }

    /// Sign a listing cancellation (`TxBody::ArtUnlist`). Owner-only per `keys.rs`.
    pub fn art_unlist(&self, release: u32, serial: u32, nonce: u64) -> Signed {
        let body = TxBody::ArtUnlist { release, serial };
        self.sign_owner(nonce, Call::Kernel(body), "artUnlist", nonce)
    }

    /// Sign a secondary P2P buy bid (`TxBody::ArtBuy`).
    pub fn art_buy(&self, release: u32, serial: u32, max_price: u128, nonce: u64) -> Signed {
        let body = TxBody::ArtBuy {
            release,
            serial,
            max_price,
        };
        self.sign(nonce, Call::Kernel(body), "artBuy", nonce)
    }
}
