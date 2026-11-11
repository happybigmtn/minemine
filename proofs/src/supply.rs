//! Invariant 1 of GDD 10.7, conservation of supply, on the real `apply`.
//!
//! The statement: if MINE in existence equals what the mint rule issued less what was burned
//! before a block, it does after. `total_mine` and `issued_mine` are the kernel's own, the ones
//! its debug builds and property tests use.
//!
//! These harnesses run `mine_kernel::apply_in_place` itself, over the standard library's ordered
//! maps. Amounts are arbitrary; the shape of the state (which accounts exist) and of the block
//! (which item it carries) is fixed by each harness. `README.md` records what that cost.

use mine_kernel::invariants::{issued_mine, total_mine};
use mine_kernel::*;

fn id(n: u8) -> AccountId {
    AccountId([n; 32])
}

/// The smallest chain: a treasury, a faucet operator, one tier, one place.
pub fn small() -> State {
    let keys = ProjectKeys {
        treasury: id(100),
        faucet_operator: id(101),
        bots: vec![],
        fleet: vec![],
    };
    let mut params = Params::settled(keys, 0);
    params.tiers = vec![MINE];
    params.target_places = 1;
    State::genesis(params).unwrap()
}

/// A transfer of any amount, from an account holding any amount, to an account that may or may
/// not exist: supply is conserved whether the transfer is carried out or refused.
#[kani::proof]
#[kani::unwind(12)]
fn supply_is_conserved_by_a_transfer() {
    let mut s = small();
    let held: u128 = kani::any();
    kani::assume(held <= crate::ALL_MINE);
    // The treasury holds `held`, issued by the mint rule: half mined, half the treasury's credit.
    kani::assume(held % 2 == 0);
    s.accounts.get_mut(&id(100)).unwrap().mine = held;
    s.supply.mined = held / 2;
    s.supply.treasury_credit = held / 2;
    assert!(total_mine(&s) == issued_mine(&s));
    let amount: u128 = kani::any();
    let block = BlockInputs {
        height: 1,
        time_ms: 0,
        beacon: None,
        items: vec![Item::Tx(Tx {
            signer: id(100),
            nonce: 0,
            body: TxBody::Transfer {
                to: id(7),
                asset: Asset::Mine,
                amount,
                tag: 0,
            },
        })],
    };
    let _effects = apply_in_place(&mut s, &block);
    assert!(total_mine(&s) == issued_mine(&s));
}

/// The cost of the frame around any item: a block with no items, on the smallest chain, with the
/// pool's reserves arbitrary. If this is slow, every harness on `apply` is.
#[kani::proof]
#[kani::unwind(12)]
fn supply_is_conserved_by_an_empty_block() {
    let mut s = small();
    let block = BlockInputs {
        height: 1,
        time_ms: kani::any(),
        beacon: None,
        items: vec![],
    };
    kani::assume(block.time_ms < 1_000);
    let _effects = apply_in_place(&mut s, &block);
    assert!(total_mine(&s) == issued_mine(&s));
}
