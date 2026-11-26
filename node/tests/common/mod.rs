use commonware_cryptography::Signer as _;
use mine_kernel::{AccountId, Item, MinerShare};
use mine_node::{exec::Genesis, local::Local, types::key_of};

pub fn prefund_players(local: &Local, genesis: &mut Genesis) {
    let mut shares: Vec<_> = (0..local.players)
        .map(|i| MinerShare {
            account: AccountId(key_of(&local.player_key(i).public_key())),
            minutes: u64::MAX >> (64 - genesis.params.minutes),
        })
        .collect();
    shares.sort_by_key(|share| share.account);

    // Players mine the first two bootstrap epochs. The last epoch still funds the fleet.
    for item in &mut genesis.bootstrap[..2] {
        let Item::Mining(close) = item else {
            panic!("the bootstrap starts with mining epochs");
        };
        close.shares.clone_from(&shares);
    }
}
