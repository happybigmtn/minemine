//! `Draws::card` deals uniformly over every position of the shoe, however large it is
//! (the randomness review, item 23): a position is a u32, so a shoe of more than 2^16 cards
//! cannot wrap the dealt position back into range and deal a card twice.

use mine_core::Hash;
use mine_house::draw::Draws;

#[test]
fn a_shoe_past_u16_positions_still_deals_the_pick_itself() {
    let seed: Hash = [7; 32];
    let decks = 2000u16; // 104_000 positions: past what a u16 position can name.
    let size = 52 * u128::from(decks);
    for round in 0..10_000u64 {
        // The first card's pick is the same draw `card` makes on an empty shoe.
        let raw = Draws::new(seed, round, 0).int(size);
        if raw < u128::from(u16::MAX) + 1 {
            continue;
        }
        let mut shown = Vec::new();
        Draws::new(seed, round, 0).card(decks, &mut shown);
        // Nothing was shown yet, so the dealt position is the pick itself.
        assert_eq!(u128::from(shown[0]), raw, "round {round}");
        return;
    }
    panic!("no round in 10_000 drew a position past u16::MAX");
}
