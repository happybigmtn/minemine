//! A round's randomness, made from the seats' own secrets (GDD 10.5).
//!
//! # The construction
//!
//! 1. **At buy-in** a seat's device picks a secret and commits to a chain of hashes of it
//!    ([`SeatChain`]), one link for each time the heat will open sealed choices. It commits
//!    a second chain, used only for cards. The chain is bound to the chain's identifier,
//!    the table and the seat ([`SeatId`]), so a secret used twice gives unrelated chains.
//! 2. **A sealed choice** is sent as a hash that only that seat's next link opens
//!    ([`sealed`]).
//! 3. **Betting closes** in a finalized block ([`Round::close`]). A device that holds that
//!    block's certificate sends its link and its choices ([`Round::open`]). They are
//!    accepted in blocks after the close block, for the length of the window.
//! 4. **The window ends** with the first block whose time is past it. The round's value
//!    ([`Round::finish`]) mixes every seat's link, or a marker where one is missing; the
//!    actions as they stood at the close; and one seed of the chain's, the **target seed**
//!    (below).
//! 5. At the lower tiers the round's seed is the hash of that value ([`Mix::seed`]). At
//!    the delay tiers the value first goes through the delay function, and the seed is
//!    the hash of the output ([`Mix::delayed_seed`]).
//!
//! # The target seed, exactly
//!
//! The opening block is the last block that may hold openings: the last one finalized
//! with a time inside the window. The target seed is **the seed of the view of the first
//! block finalized after the opening block**, as carried by that block's finalization
//! certificate.
//!
//! The view matters. The library's seed for a view is recovered from the votes cast in
//! that view, whatever they vote for, and the leader of a view with `f` accomplices can
//! recover it from `f + 1` honest votes on blocks it need not keep
//! (`docs/research/commonware/PRIMITIVES.md`, section 4). So the seed of the opening
//! block's own view is known to such a leader while it can still choose what that block
//! holds. The seed of the next view is not: honest validators vote in it only once they
//! hold a certificate for the opening block's view. The chain lane's node carries a
//! view's seed in the following block, so in its terms the target seed is the one carried
//! by the second block after the opening block ("seed delay 2").
//!
//! # Who can know or choose a result
//!
//! "Know early" means before betting closes. "Choose" means bring about one of several
//! results on purpose after seeing what each would be.
//!
//! | Who | Know early | Choose after the close |
//! |---|---|---|
//! | A seat, or several, short of the whole table | No: it lacks the other seats' links, which are preimages of hashes | No. It may leave its own link out, but it does not hold the target seed, so it cannot tell which way that moves the result. It pays the penalty for a missed opening whatever happens |
//! | Any one validator; the leader of the opening block; an agent that holds a place; fewer shares than a quorum | No | No. The leader can leave openings out of its block, blind for the same reason, and each seat whose opening was dropped sees it |
//! | A leader with `f` accomplices | No | No, given the target seed above. With the opening block's own view's seed it could choose among up to `f + 1` blocks |
//! | A quorum: the project at Home and Spread; the project and one outsider at Shared key; 9 of 13 at Minority; 21 of 31 at Open | No, unless every seat at the table is its own. To learn a seat's link before the close it would have to show that seat a certificate for a close block and then finalize another, and the seat's device keeps the first | **Yes at the tiers with no delay**: it knows the target seed ahead and orders the blocks, so it can try each set of openings it might leave out. **At the delay tiers** each set it tries costs one whole delay, on a core of its own, and it must hold the opening block back for the length of one delay while they run. A seat's own clock sees the lateness; nobody can prove it |
//! | Whoever can square much faster than the delay assumes, and holds the target seed | No | As a quorum does at the tiers with no delay |
//!
//! # A missed opening
//!
//! A seat whose link is not in by the end of the window is marked ([`Mix::missed`]). The
//! game scores it the worst result the round allows and spends whatever it committed; two
//! misses in a heat and the seat sits idle for the rest ([`Standing`]). The rule is harsh
//! because a seat can read the other seats' openings before sending its own, and under a
//! mild rule not opening would be a free way out of a choice that turned out badly.

use crate::hash::{tagged, Hash};
use crate::merkle;
use crate::vdf::{hash_to_group, vdf, Elem, ProofPlan, Proved, VdfError};

/// Which of a seat's two chains a link belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainKind {
    /// Links that open sealed choices and feed the round's value.
    Round = 0,
    /// Links that deal hidden cards. Never used as a round's entropy, so showing a card
    /// gives nothing away about a later round.
    Card = 1,
}

/// What a seat's chains are bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeatId {
    /// The chain's identifier.
    pub chain: Hash,
    /// The table, which is one heat.
    pub table: u64,
    /// The seat's number at the table.
    pub seat: u8,
}

impl SeatId {
    /// One step along a chain:
    /// `tagged("draupnir/seat/link/v1", [chain, table as u64, [seat], [kind], link])`.
    fn step(&self, kind: ChainKind, link: &Hash) -> Hash {
        tagged(
            "draupnir/seat/link/v1",
            &[
                &self.chain,
                &self.table.to_be_bytes(),
                &[self.seat],
                &[kind as u8],
                link,
            ],
        )
    }
}

/// A seat's chain of links, as its own device holds it.
///
/// `links[0]` is the commitment sent at buy-in. `links[k]` opens the `k`-th time, and
/// hashes to `links[k - 1]`. The last link is a hash of the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct SeatChain {
    links: Vec<Hash>,
}

impl core::fmt::Debug for SeatChain {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // The links are the seat's secret until opened.
        write!(f, "SeatChain({} openings)", self.links.len() - 1)
    }
}

impl SeatChain {
    /// The chain for `openings` openings from a secret only this device knows.
    ///
    /// The last link is `tagged("draupnir/seat/secret/v1", [secret])`; each earlier link is
    /// one [`SeatId`] step from the one after it.
    pub fn new(id: &SeatId, kind: ChainKind, secret: &Hash, openings: u32) -> Self {
        let mut links = Vec::with_capacity(openings as usize + 1);
        let mut cur = tagged("draupnir/seat/secret/v1", &[secret]);
        links.push(cur);
        for _ in 0..openings {
            cur = id.step(kind, &cur);
            links.push(cur);
        }
        links.reverse();
        SeatChain { links }
    }

    /// What the seat sends at buy-in.
    pub fn commitment(&self) -> Hash {
        self.links[0]
    }

    /// The link for the `opening`-th opening, counted from 1. `None` past the chain's end.
    pub fn link(&self, opening: u32) -> Option<Hash> {
        if opening == 0 {
            return None;
        }
        self.links.get(opening as usize).copied()
    }
}

/// Why an opening was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatError {
    /// Betting has not closed, so nothing may be opened yet.
    NotClosed,
    /// Betting has already closed, so nothing more may be sealed.
    AlreadyClosed,
    /// The opening is not in a block after the close block.
    NotAfterClose,
    /// The opening's block is past the end of the window.
    WindowOver,
    /// The round has been finished; its value is fixed.
    Finished,
    /// There is no such seat at the table.
    NoSuchSeat,
    /// The seat is sitting idle after two missed openings.
    Idle,
    /// The seat has already opened this round.
    AlreadyOpened,
    /// The link does not hash to the seat's last known link.
    WrongLink,
    /// The choices opened are not the ones sealed, in number or in content.
    WrongChoice,
    /// The window has not ended, so the round cannot be finished yet.
    WindowOpen,
}

impl core::fmt::Display for SeatError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s = match self {
            SeatError::NotClosed => "betting has not closed",
            SeatError::AlreadyClosed => "betting has closed",
            SeatError::NotAfterClose => "an opening must be in a block after the close block",
            SeatError::WindowOver => "the opening window is over",
            SeatError::Finished => "the round is finished",
            SeatError::NoSuchSeat => "no such seat",
            SeatError::Idle => "the seat is idle after two missed openings",
            SeatError::AlreadyOpened => "the seat has already opened this round",
            SeatError::WrongLink => "the link does not match the seat's commitment",
            SeatError::WrongChoice => "the choices opened are not the choices sealed",
            SeatError::WindowOpen => "the opening window has not ended",
        };
        f.write_str(s)
    }
}

impl std::error::Error for SeatError {}

/// How many missed openings in one heat make a seat sit idle for the rest of it.
pub const MISSES_TO_IDLE: u8 = 2;

/// What the chain keeps for one seat through a heat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    id: SeatId,
    /// The last link known for the round chain, and the opening it belongs to (0 for the
    /// commitment).
    tip: Hash,
    tip_opening: u32,
    misses: u8,
}

impl Standing {
    /// A seat as it stands at buy-in, from its round chain's commitment.
    pub fn new(id: SeatId, commitment: Hash) -> Self {
        Standing {
            id,
            tip: commitment,
            tip_opening: 0,
            misses: 0,
        }
    }

    /// Openings this seat has missed in the heat.
    pub fn misses(&self) -> u8 {
        self.misses
    }

    /// Whether the seat sits idle for the rest of the heat.
    pub fn idle(&self) -> bool {
        self.misses >= MISSES_TO_IDLE
    }

    /// Whether `link` is this seat's link for `opening`: hashing it once for each opening
    /// since the last known link must give that link. A seat that missed an opening
    /// proves the next one against the link before the gap.
    fn accepts(&self, opening: u32, link: &Hash) -> bool {
        if opening <= self.tip_opening {
            return false;
        }
        let mut cur = *link;
        for _ in self.tip_opening..opening {
            cur = self.id.step(ChainKind::Round, &cur);
        }
        cur == self.tip
    }
}

/// The hash a sealed choice is sent as:
/// `tagged("draupnir/seat/sealed/v1", [chain, table, [seat], opening as u32, index as u32, choice, link])`.
///
/// `link` is the seat's link for this opening, so nobody else can open it or test guesses
/// against it. `index` tells apart a seat's several choices in one round, so two equal
/// choices do not look equal.
pub fn sealed(id: &SeatId, opening: u32, index: u32, choice: &[u8], link: &Hash) -> Hash {
    tagged(
        "draupnir/seat/sealed/v1",
        &[
            &id.chain,
            &id.table.to_be_bytes(),
            &[id.seat],
            &opening.to_be_bytes(),
            &index.to_be_bytes(),
            choice,
            link,
        ],
    )
}

/// A hidden card for one seat: `tagged("draupnir/seat/card/v1", [round seed, card link])`.
///
/// Only the seat can compute it until it shows the card by publishing the link, and the
/// seat could not choose it, because it committed the link before the seed existed.
pub fn card(round_seed: &Hash, card_link: &Hash) -> Hash {
    tagged("draupnir/seat/card/v1", &[round_seed, card_link])
}

/// Checks a shown card link against the card chain's last known link, `steps` openings
/// back, as [`Standing`] does for the round chain.
pub fn card_link_follows(id: &SeatId, last_known: &Hash, steps: u32, link: &Hash) -> bool {
    if steps == 0 {
        return false;
    }
    let mut cur = *link;
    for _ in 0..steps {
        cur = id.step(ChainKind::Card, &cur);
    }
    cur == *last_known
}

/// The block that closed betting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Close {
    height: u64,
    time_ms: u64,
    block: Hash,
    actions_root: Hash,
}

/// One round's sealed choices and openings, as the table layer drives it.
///
/// Every time is a block's time and every height a block's height, handed in by the
/// caller. Nothing here reads a clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    chain: Hash,
    table: u64,
    /// Which opening of the heat this round is, counted from 1.
    opening: u32,
    window_ms: u64,
    /// For each seat, the hashes of its sealed choices in the order sent.
    sealed: Vec<Vec<Hash>>,
    /// Plain actions as they stood at the close, in the order the chain took them.
    plain: Vec<Hash>,
    close: Option<Close>,
    links: Vec<Option<Hash>>,
    finished: bool,
}

impl Round {
    /// A round for `seats` seats that will be the heat's `opening`-th opening, with an
    /// opening window of `window_ms`.
    pub fn new(chain: Hash, table: u64, opening: u32, seats: u8, window_ms: u64) -> Self {
        Round {
            chain,
            table,
            opening,
            window_ms,
            sealed: vec![Vec::new(); seats as usize],
            plain: Vec::new(),
            close: None,
            links: vec![None; seats as usize],
            finished: false,
        }
    }

    /// Records a sealed choice's hash for a seat, before the close.
    pub fn seal(&mut self, seat: u8, hash: Hash) -> Result<(), SeatError> {
        if self.close.is_some() {
            return Err(SeatError::AlreadyClosed);
        }
        self.sealed
            .get_mut(seat as usize)
            .ok_or(SeatError::NoSuchSeat)?
            .push(hash);
        Ok(())
    }

    /// Records the digest of an action taken in the open, before the close, so that the
    /// round's value is bound to it.
    pub fn act(&mut self, action_digest: Hash) -> Result<(), SeatError> {
        if self.close.is_some() {
            return Err(SeatError::AlreadyClosed);
        }
        self.plain.push(action_digest);
        Ok(())
    }

    /// Closes betting in the block at `height` with time `time_ms` and digest `block`.
    /// The actions are fixed from here: nothing added or reordered later changes the
    /// round's value.
    pub fn close(&mut self, height: u64, time_ms: u64, block: Hash) -> Result<(), SeatError> {
        if self.close.is_some() {
            return Err(SeatError::AlreadyClosed);
        }
        let mut leaves = Vec::new();
        for (seat, hashes) in self.sealed.iter().enumerate() {
            for (index, h) in hashes.iter().enumerate() {
                let mut data = vec![0u8, seat as u8];
                data.extend_from_slice(&(index as u32).to_be_bytes());
                data.extend_from_slice(h);
                leaves.push(merkle::leaf(&data));
            }
        }
        for h in &self.plain {
            let mut data = vec![1u8];
            data.extend_from_slice(h);
            leaves.push(merkle::leaf(&data));
        }
        self.close = Some(Close {
            height,
            time_ms,
            block,
            actions_root: merkle::root(&leaves),
        });
        Ok(())
    }

    /// Whether a block at `time_ms` is past the end of the window. The first such block
    /// is the one after the opening block.
    pub fn window_over(&self, time_ms: u64) -> bool {
        match &self.close {
            Some(c) => time_ms > c.time_ms.saturating_add(self.window_ms),
            None => false,
        }
    }

    /// Takes a seat's opening from a block at `height` with time `time_ms`: its link, and
    /// the choices it sealed, in the order it sealed them.
    ///
    /// On success the seat's standing moves to the new link. A refused opening changes
    /// nothing.
    pub fn open(
        &mut self,
        standing: &mut Standing,
        height: u64,
        time_ms: u64,
        link: &Hash,
        choices: &[&[u8]],
    ) -> Result<(), SeatError> {
        let close = self.close.as_ref().ok_or(SeatError::NotClosed)?;
        if self.finished {
            return Err(SeatError::Finished);
        }
        if height <= close.height {
            return Err(SeatError::NotAfterClose);
        }
        if self.window_over(time_ms) {
            return Err(SeatError::WindowOver);
        }
        let seat = standing.id.seat as usize;
        if seat >= self.links.len()
            || standing.id.chain != self.chain
            || standing.id.table != self.table
        {
            return Err(SeatError::NoSuchSeat);
        }
        if standing.idle() {
            return Err(SeatError::Idle);
        }
        if self.links[seat].is_some() {
            return Err(SeatError::AlreadyOpened);
        }
        if !standing.accepts(self.opening, link) {
            return Err(SeatError::WrongLink);
        }
        let hashes = &self.sealed[seat];
        if hashes.len() != choices.len() {
            return Err(SeatError::WrongChoice);
        }
        for (index, (h, choice)) in hashes.iter().zip(choices.iter()).enumerate() {
            if sealed(&standing.id, self.opening, index as u32, choice, link) != *h {
                return Err(SeatError::WrongChoice);
            }
        }
        self.links[seat] = Some(*link);
        standing.tip = *link;
        standing.tip_opening = self.opening;
        Ok(())
    }

    /// Finishes the round once the window is over, with the target seed (see the module
    /// documentation for which seed that is). `standings` are the table's seats in seat
    /// order; each seat that was not idle and did not open gains a miss.
    ///
    /// `time_ms` is the time of the block doing this, which must be past the window.
    pub fn finish(
        &mut self,
        standings: &mut [Standing],
        time_ms: u64,
        target_seed: &Hash,
    ) -> Result<Mix, SeatError> {
        let close = self.close.as_ref().ok_or(SeatError::NotClosed)?;
        if self.finished {
            return Err(SeatError::Finished);
        }
        if !self.window_over(time_ms) {
            return Err(SeatError::WindowOpen);
        }
        if standings.len() != self.links.len() {
            return Err(SeatError::NoSuchSeat);
        }
        let mut missed = Vec::new();
        let mut links = Vec::with_capacity(self.links.len() * 33);
        for (seat, link) in self.links.iter().enumerate() {
            match link {
                Some(l) => {
                    links.push(1u8);
                    links.extend_from_slice(l);
                }
                None => {
                    // The marker for a missing link: a zero flag and 32 zero bytes.
                    links.extend_from_slice(&[0u8; 33]);
                    if !standings[seat].idle() {
                        missed.push(seat as u8);
                    }
                }
            }
        }
        for &seat in &missed {
            standings[seat as usize].misses += 1;
        }
        let value = tagged(
            "draupnir/round/mix/v1",
            &[
                &self.chain,
                &self.table.to_be_bytes(),
                &self.opening.to_be_bytes(),
                &close.block,
                &close.actions_root,
                target_seed,
                &links,
            ],
        );
        self.finished = true;
        Ok(Mix { value, missed })
    }
}

/// A finished round's value, and who missed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mix {
    /// The mix of every link or its marker, the actions at the close, and the target seed.
    pub value: Hash,
    /// The seats that were expected to open and did not, in seat order. The game scores
    /// each the worst result the round allows and spends what it committed.
    pub missed: Vec<u8>,
}

impl Mix {
    /// The round's seed at a tier with no delay: `tagged("draupnir/round/seed/v1", [value])`.
    pub fn seed(&self) -> Hash {
        tagged("draupnir/round/seed/v1", &[&self.value])
    }

    /// The 32 bytes that go through the delay at a delay tier:
    /// `tagged("draupnir/round/delay/v1", [value])`.
    pub fn delay_input(&self) -> Hash {
        tagged("draupnir/round/delay/v1", &[&self.value])
    }

    /// Runs the round's delay and proves it. A validator's standby machine does this;
    /// anyone else may, and the first valid proof in a block is the one used.
    pub fn compute_delay(&self, squarings: u64, memory: u64) -> Proved {
        vdf().prove(
            &hash_to_group(&self.delay_input()),
            squarings,
            ProofPlan::for_memory(squarings, memory),
        )
    }

    /// The round's seed at a delay tier, from a posted output and proof:
    /// `tagged("draupnir/round/seed-delayed/v1", [output])`.
    pub fn delayed_seed(
        &self,
        squarings: u64,
        output: &Elem,
        proof: &Elem,
    ) -> Result<Hash, VdfError> {
        vdf().verify(
            &hash_to_group(&self.delay_input()),
            squarings,
            output,
            proof,
        )?;
        Ok(tagged(
            "draupnir/round/seed-delayed/v1",
            &[output.as_bytes()],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAIN: Hash = [0xC4; 32];
    const TABLE: u64 = 77;
    const WINDOW: u64 = 750;
    const SEATS: u8 = 8;

    fn id(seat: u8) -> SeatId {
        SeatId {
            chain: CHAIN,
            table: TABLE,
            seat,
        }
    }

    fn secret(seat: u8, salt: u64) -> Hash {
        tagged("test/secret", &[&[seat], &salt.to_be_bytes()])
    }

    /// A table of eight devices and the chain's standings for them.
    struct Table {
        chains: Vec<SeatChain>,
        standings: Vec<Standing>,
    }

    fn table(salt: u64) -> Table {
        let chains: Vec<SeatChain> = (0..SEATS)
            .map(|s| SeatChain::new(&id(s), ChainKind::Round, &secret(s, salt), 6))
            .collect();
        let standings = (0..SEATS)
            .map(|s| Standing::new(id(s), chains[s as usize].commitment()))
            .collect();
        Table { chains, standings }
    }

    /// A round in which every seat sealed one choice and betting closed at height 10, time
    /// 10,000.
    fn closed_round(t: &Table, opening: u32) -> Round {
        let mut r = Round::new(CHAIN, TABLE, opening, SEATS, WINDOW);
        for s in 0..SEATS {
            let link = t.chains[s as usize].link(opening).unwrap();
            r.seal(s, sealed(&id(s), opening, 0, &[s], &link)).unwrap();
        }
        r.close(10, 10_000, [0xB1; 32]).unwrap();
        r
    }

    fn open_seat(r: &mut Round, t: &mut Table, opening: u32, s: u8) -> Result<(), SeatError> {
        let link = t.chains[s as usize].link(opening).unwrap();
        r.open(&mut t.standings[s as usize], 11, 10_200, &link, &[&[s]])
    }

    /// The round's result as a game might read it: one bit of the seed.
    fn wins(seed: &Hash) -> bool {
        seed[0] & 1 == 0
    }

    #[test]
    fn a_chain_commits_and_opens_link_by_link() {
        let c = SeatChain::new(&id(0), ChainKind::Round, &secret(0, 0), 6);
        let mut s = Standing::new(id(0), c.commitment());
        assert!(c.link(0).is_none() && c.link(7).is_none());
        for k in 1..=6 {
            let link = c.link(k).unwrap();
            assert!(s.accepts(k, &link));
            assert!(!s.accepts(k, &c.link(k % 6 + 1).unwrap()) || k % 6 + 1 == k);
            s.tip = link;
            s.tip_opening = k;
        }
        // The two chains of one seat, and the chains of two seats with one secret, share
        // nothing.
        let card = SeatChain::new(&id(0), ChainKind::Card, &secret(0, 0), 6);
        let other = SeatChain::new(&id(1), ChainKind::Round, &secret(0, 0), 6);
        assert_ne!(c.commitment(), card.commitment());
        assert_ne!(c.commitment(), other.commitment());
        assert!(
            format!("{c:?}").len() < 40,
            "a chain does not print its links"
        );
    }

    #[test]
    fn a_round_with_every_seat_open_has_one_value() {
        let mut t = table(1);
        let mut r = closed_round(&t, 1);
        for s in 0..SEATS {
            open_seat(&mut r, &mut t, 1, s).unwrap();
        }
        let mix = r
            .clone()
            .finish(&mut t.standings.clone(), 10_751, &[9; 32])
            .unwrap();
        assert!(mix.missed.is_empty());
        // The same openings in another order give the same value: it is by seat, not by
        // arrival.
        let mut t2 = table(1);
        let mut r2 = closed_round(&t2, 1);
        for s in (0..SEATS).rev() {
            open_seat(&mut r2, &mut t2, 1, s).unwrap();
        }
        assert_eq!(r2.finish(&mut t2.standings, 10_751, &[9; 32]).unwrap(), mix);
        // Another target seed, another value.
        assert_ne!(
            r.finish(&mut t.standings, 10_751, &[8; 32]).unwrap().value,
            mix.value
        );
    }

    #[test]
    fn every_refusal() {
        let mut t = table(2);
        let mut r = Round::new(CHAIN, TABLE, 1, SEATS, WINDOW);
        let link0 = t.chains[0].link(1).unwrap();
        r.seal(0, sealed(&id(0), 1, 0, b"red", &link0)).unwrap();
        assert_eq!(r.seal(SEATS, [0; 32]), Err(SeatError::NoSuchSeat));
        // Nothing opens before the close, and the round cannot be finished.
        assert_eq!(
            r.open(&mut t.standings[0], 11, 10_200, &link0, &[b"red"]),
            Err(SeatError::NotClosed)
        );
        assert_eq!(
            r.finish(&mut t.standings, 99_999, &[0; 32]),
            Err(SeatError::NotClosed)
        );
        assert!(!r.window_over(u64::MAX));
        r.close(10, 10_000, [0xB1; 32]).unwrap();
        // Nothing is sealed, acted or closed again after the close.
        assert_eq!(r.seal(0, [0; 32]), Err(SeatError::AlreadyClosed));
        assert_eq!(r.act([0; 32]), Err(SeatError::AlreadyClosed));
        assert_eq!(r.close(11, 10_100, [0; 32]), Err(SeatError::AlreadyClosed));
        // Not in the close block itself or before it.
        assert_eq!(
            r.open(&mut t.standings[0], 10, 10_000, &link0, &[b"red"]),
            Err(SeatError::NotAfterClose)
        );
        // Not past the window: 750 ms after the close is in, 751 is out.
        assert_eq!(
            r.open(&mut t.standings[0], 14, 10_751, &link0, &[b"red"]),
            Err(SeatError::WindowOver)
        );
        // Not with a link that is not the seat's: a guess, another seat's, or the seat's
        // own link for a later opening.
        assert_eq!(
            r.open(&mut t.standings[0], 11, 10_200, &[5; 32], &[b"red"]),
            Err(SeatError::WrongLink)
        );
        let theirs = t.chains[1].link(1).unwrap();
        assert_eq!(
            r.open(&mut t.standings[0], 11, 10_200, &theirs, &[b"red"]),
            Err(SeatError::WrongLink)
        );
        let later = t.chains[0].link(2).unwrap();
        assert_eq!(
            r.open(&mut t.standings[0], 11, 10_200, &later, &[b"red"]),
            Err(SeatError::WrongLink)
        );
        // Not with a choice other than the one sealed, nor more or fewer choices.
        assert_eq!(
            r.open(&mut t.standings[0], 11, 10_200, &link0, &[b"black"]),
            Err(SeatError::WrongChoice)
        );
        assert_eq!(
            r.open(&mut t.standings[0], 11, 10_200, &link0, &[]),
            Err(SeatError::WrongChoice)
        );
        assert_eq!(
            r.open(&mut t.standings[0], 11, 10_200, &link0, &[b"red", b"red"]),
            Err(SeatError::WrongChoice)
        );
        // A refused opening left the standing untouched; the right one is taken at the
        // last moment of the window, once.
        assert_eq!(
            t.standings[0],
            Standing::new(id(0), t.chains[0].commitment())
        );
        r.open(&mut t.standings[0], 13, 10_750, &link0, &[b"red"])
            .unwrap();
        assert_eq!(
            r.open(&mut t.standings[0], 13, 10_750, &link0, &[b"red"]),
            Err(SeatError::AlreadyOpened)
        );
        // A seat of another table.
        let mut stranger = Standing::new(
            SeatId {
                chain: CHAIN,
                table: TABLE + 1,
                seat: 1,
            },
            [0; 32],
        );
        assert_eq!(
            r.open(&mut stranger, 11, 10_200, &[0; 32], &[]),
            Err(SeatError::NoSuchSeat)
        );
        // Not finished while the window is open, nor with the wrong number of seats, nor
        // twice; and nothing opens once it is finished.
        assert_eq!(
            r.finish(&mut t.standings, 10_750, &[0; 32]),
            Err(SeatError::WindowOpen)
        );
        assert_eq!(
            r.finish(&mut t.standings[..3], 10_751, &[0; 32]),
            Err(SeatError::NoSuchSeat)
        );
        r.finish(&mut t.standings, 10_751, &[0; 32]).unwrap();
        assert_eq!(
            r.finish(&mut t.standings, 10_751, &[0; 32]),
            Err(SeatError::Finished)
        );
        let link1 = t.chains[1].link(1).unwrap();
        assert_eq!(
            r.open(&mut t.standings[1], 11, 10_200, &link1, &[]),
            Err(SeatError::Finished)
        );
    }

    #[test]
    fn a_missed_opening_is_marked_and_two_make_a_seat_idle() {
        let mut t = table(3);
        // Round 1: seat 3 does not open.
        let mut r = closed_round(&t, 1);
        for s in (0..SEATS).filter(|&s| s != 3) {
            open_seat(&mut r, &mut t, 1, s).unwrap();
        }
        let mix = r.finish(&mut t.standings, 10_751, &[1; 32]).unwrap();
        assert_eq!(mix.missed, vec![3]);
        assert_eq!((t.standings[3].misses(), t.standings[3].idle()), (1, false));
        // Round 2: seat 3 opens with its second link, proven against its commitment across
        // the gap.
        let mut r = closed_round(&t, 2);
        for s in 0..SEATS {
            open_seat(&mut r, &mut t, 2, s).unwrap();
        }
        assert!(r
            .finish(&mut t.standings, 10_751, &[1; 32])
            .unwrap()
            .missed
            .is_empty());
        // Round 3: it misses again and is idle from then on.
        let mut r = closed_round(&t, 3);
        let mix = r.finish(&mut t.standings, 10_751, &[1; 32]).unwrap();
        assert_eq!(mix.missed, (0..SEATS).collect::<Vec<_>>());
        assert!(t.standings[3].idle());
        // Round 4: an idle seat cannot open, and is not marked as missing again.
        let mut r = closed_round(&t, 4);
        assert_eq!(open_seat(&mut r, &mut t, 4, 3), Err(SeatError::Idle));
        let mix = r.finish(&mut t.standings, 10_751, &[1; 32]).unwrap();
        assert!(!mix.missed.contains(&3));
        assert_eq!(t.standings[3].misses(), 2);
    }

    #[test]
    fn the_value_is_bound_to_the_actions_as_they_stood_at_the_close() {
        let build = |extra_plain: bool, sealed_choice: &[u8]| {
            let t = table(4);
            let mut r = Round::new(CHAIN, TABLE, 1, SEATS, WINDOW);
            let link = t.chains[0].link(1).unwrap();
            r.seal(0, sealed(&id(0), 1, 0, sealed_choice, &link))
                .unwrap();
            r.act([1; 32]).unwrap();
            if extra_plain {
                r.act([2; 32]).unwrap();
            }
            r.close(10, 10_000, [0xB1; 32]).unwrap();
            let mut standings = t.standings.clone();
            r.finish(&mut standings, 10_751, &[1; 32]).unwrap().value
        };
        let base = build(false, b"red");
        assert_eq!(base, build(false, b"red"));
        assert_ne!(base, build(true, b"red"));
        assert_ne!(base, build(false, b"black"));
    }

    /// Finishes a round in which the seats in `withheld` did not open, under `seed`.
    fn result_with(salt: u64, withheld: &[u8], seed: &Hash) -> Hash {
        let mut t = table(salt);
        let mut r = closed_round(&t, 1);
        for s in (0..SEATS).filter(|s| !withheld.contains(s)) {
            open_seat(&mut r, &mut t, 1, s).unwrap();
        }
        r.finish(&mut t.standings, 10_751, seed).unwrap().seed()
    }

    /// The first attack the review found (Q26): a seat reads the others' openings, then
    /// decides whether to send its own.
    ///
    /// It holds every link, its own included, and every sealed choice. It does not hold
    /// the target seed. So it can work out what each of its two moves gives under any seed
    /// it guesses, and the guess tells it nothing about the real one: over 4,000 rounds a
    /// seat that withholds whenever its guess says withholding wins does no better than a
    /// coin. And it is marked as having missed every time it withholds.
    #[test]
    fn attack_a_seat_that_reads_the_others_and_withholds_is_blind() {
        let rounds = 4_000u64;
        let mut won = 0u32;
        let mut withheld = 0u32;
        for i in 0..rounds {
            let real = tagged("test/target-seed", &[&i.to_be_bytes()]);
            let guess = tagged("test/guessed-seed", &[&i.to_be_bytes()]);
            let withhold =
                wins(&result_with(i, &[7], &guess)) && !wins(&result_with(i, &[], &guess));
            let seats: &[u8] = if withhold { &[7] } else { &[] };
            won += wins(&result_with(i, seats, &real)) as u32;
            withheld += withhold as u32;
        }
        // 2,000 expected with a standard deviation of 32.
        assert!((1840..2160).contains(&won), "won {won} of {rounds}");
        assert!(withheld > 800, "the strategy did withhold: {withheld}");
        // What it would get with the seed in hand, for comparison: three rounds in four.
        let mut informed = 0u32;
        for i in 0..rounds {
            let real = tagged("test/target-seed", &[&i.to_be_bytes()]);
            informed +=
                (wins(&result_with(i, &[], &real)) || wins(&result_with(i, &[7], &real))) as u32;
        }
        assert!((2880..3120).contains(&informed), "informed {informed}");
    }

    /// The second attack (Q25): the leader of the opening block chooses which openings its
    /// block holds.
    ///
    /// It can leave any set of openings out. It cannot put in a link a seat did not send,
    /// or change a choice. And it does not hold the target seed, which is the seed of a
    /// view that starts only after its block is certified, so choosing among the eight
    /// blocks it could build with three openings it controls gains nothing.
    #[test]
    fn attack_the_opening_blocks_leader_is_blind_and_cannot_forge() {
        // It cannot forge: a link of its own making is refused for any seat.
        let mut t = table(5);
        let mut r = closed_round(&t, 1);
        for s in 0..SEATS {
            let forged = tagged("test/forged", &[&[s]]);
            assert_eq!(
                r.open(&mut t.standings[s as usize], 11, 10_200, &forged, &[&[s]]),
                Err(SeatError::WrongLink)
            );
            // Nor can it open a seat's real link with another choice.
            let link = t.chains[s as usize].link(1).unwrap();
            assert_eq!(
                r.open(&mut t.standings[s as usize], 11, 10_200, &link, &[&[s ^ 1]]),
                Err(SeatError::WrongChoice)
            );
        }
        // It is blind: picking, among the 8 subsets of seats 0 to 2 to drop, one that
        // wins under a guessed seed, wins half the time under the real one.
        let subsets: Vec<Vec<u8>> = (0..8u8)
            .map(|m| (0..3).filter(|b| m >> b & 1 == 1).collect())
            .collect();
        let rounds = 1_500u64;
        let mut won = 0u32;
        for i in 0..rounds {
            let real = tagged("test/target-seed", &[&i.to_be_bytes()]);
            let guess = tagged("test/guessed-seed", &[&i.to_be_bytes()]);
            let pick = subsets
                .iter()
                .find(|s| wins(&result_with(i, s, &guess)))
                .unwrap_or(&subsets[0]);
            won += wins(&result_with(i, pick, &real)) as u32;
        }
        // 750 expected with a standard deviation of 19.
        assert!((650..850).contains(&won), "won {won} of {rounds}");
    }

    /// The third attack (Q25): a quorum, after the close.
    ///
    /// This one works at the tiers with no delay, and the design says so. A quorum holds
    /// the target seed ahead of time and orders the blocks, so it can try every set of
    /// openings it might drop and keep one that wins: with three openings to play with it
    /// wins 255 rounds in 256, where chance is one in two.
    #[test]
    fn attack_a_quorum_after_the_close_chooses_at_a_tier_with_no_delay() {
        let subsets: Vec<Vec<u8>> = (0..8u8)
            .map(|m| (0..3).filter(|b| m >> b & 1 == 1).collect())
            .collect();
        let rounds = 600u64;
        let mut won = 0u32;
        for i in 0..rounds {
            let real = tagged("test/target-seed", &[&i.to_be_bytes()]);
            won += subsets.iter().any(|s| wins(&result_with(i, s, &real))) as u32;
        }
        assert!(
            won > 585,
            "a quorum that drops openings wins nearly always: {won} of {rounds}"
        );
    }

    /// The same quorum at a delay tier. Each set of openings it considers has its own
    /// value, and a value's seed cannot be had without the delay on that value: the output
    /// of one does not serve another, and no output is accepted without its proof. So
    /// choosing among `k` sets costs `k` delays, during which the opening block is late.
    #[test]
    fn attack_a_quorum_after_the_close_pays_one_delay_for_each_result_it_tries() {
        let squarings = 400;
        let mix_for = |withheld: &[u8]| {
            let mut t = table(6);
            let mut r = closed_round(&t, 1);
            for s in (0..SEATS).filter(|s| !withheld.contains(s)) {
                open_seat(&mut r, &mut t, 1, s).unwrap();
            }
            r.finish(&mut t.standings, 10_751, &[7; 32]).unwrap()
        };
        let (all, dropped) = (mix_for(&[]), mix_for(&[2]));
        assert_ne!(all.delay_input(), dropped.delay_input());
        let (pa, pd) = (
            all.compute_delay(squarings, 1 << 20),
            dropped.compute_delay(squarings, 1 << 20),
        );
        let seed_all = all.delayed_seed(squarings, &pa.y, &pa.proof).unwrap();
        let seed_dropped = dropped.delayed_seed(squarings, &pd.y, &pd.proof).unwrap();
        assert_ne!(seed_all, seed_dropped);
        // The work done for one candidate is refused for the other, and a shorter delay is
        // refused for either.
        assert_eq!(
            dropped.delayed_seed(squarings, &pa.y, &pa.proof),
            Err(VdfError::Mismatch)
        );
        assert_eq!(
            all.delayed_seed(squarings, &pd.y, &pd.proof),
            Err(VdfError::Mismatch)
        );
        let short = all.compute_delay(squarings - 1, 1 << 20);
        assert_eq!(
            all.delayed_seed(squarings, &short.y, &short.proof),
            Err(VdfError::Mismatch)
        );
        // The delayed seed is not the plain seed: a delay tier's result cannot be read off
        // the value.
        assert_ne!(seed_all, all.seed());
    }

    /// What even a quorum cannot do: know a result before betting closes, unless every
    /// seat is its own. One honest seat's link is a preimage nobody else holds, and the
    /// round's value moves with it.
    #[test]
    fn one_honest_seat_keeps_the_result_unknown_before_the_close() {
        let seed = [3; 32];
        let finish_with_honest_secret = |salt: u64| {
            // Seats 0 to 6 are the attacker's, with secrets it knows; seat 7 is honest.
            let mut chains: Vec<SeatChain> = (0..7)
                .map(|s| SeatChain::new(&id(s), ChainKind::Round, &secret(s, 0), 6))
                .collect();
            chains.push(SeatChain::new(
                &id(7),
                ChainKind::Round,
                &secret(7, salt),
                6,
            ));
            let mut standings: Vec<Standing> = (0..SEATS)
                .map(|s| Standing::new(id(s), chains[s as usize].commitment()))
                .collect();
            let mut r = Round::new(CHAIN, TABLE, 1, SEATS, WINDOW);
            r.close(10, 10_000, [0xB1; 32]).unwrap();
            for s in 0..SEATS {
                let link = chains[s as usize].link(1).unwrap();
                r.open(&mut standings[s as usize], 11, 10_100, &link, &[])
                    .unwrap();
            }
            r.finish(&mut standings, 10_751, &seed).unwrap().seed()
        };
        let results: std::collections::BTreeSet<Hash> =
            (0..50).map(finish_with_honest_secret).collect();
        assert_eq!(
            results.len(),
            50,
            "every honest secret gives its own result"
        );
    }

    #[test]
    fn a_card_is_the_seats_alone_and_not_its_choice() {
        let cards = SeatChain::new(&id(2), ChainKind::Card, &secret(2, 9), 4);
        let seed = [6; 32];
        let link = cards.link(1).unwrap();
        // The seat can compute its card; showing it means publishing the link, which
        // anyone checks against the card commitment.
        let dealt = card(&seed, &link);
        assert!(card_link_follows(&id(2), &cards.commitment(), 1, &link));
        assert!(!card_link_follows(&id(2), &cards.commitment(), 1, &[1; 32]));
        assert!(!card_link_follows(&id(3), &cards.commitment(), 1, &link));
        assert!(!card_link_follows(
            &id(2),
            &cards.commitment(),
            0,
            &cards.commitment()
        ));
        // A second card two openings on, checked across the gap.
        assert!(card_link_follows(&id(2), &link, 2, &cards.link(3).unwrap()));
        // Another round seed deals another card from the same link, and a round-chain link
        // is not a card link.
        assert_ne!(dealt, card(&[7; 32], &link));
        let round_chain = SeatChain::new(&id(2), ChainKind::Round, &secret(2, 9), 4);
        assert!(!card_link_follows(
            &id(2),
            &cards.commitment(),
            1,
            &round_chain.link(1).unwrap()
        ));
    }
}
