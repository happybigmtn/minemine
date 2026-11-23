# The money kernel

> Design reference. Code and the genesis rules selected for a network govern its actual transitions.

2026-11-12. Written by the kernel lane with the code, in `kernel`, and brought up to date by the second kernel lane (`lane/kernel2`), which moved the kernel from version 0.5 of the design to decisions 1 to 71. `GDD.md` is the design and rules where this differs; section numbers below are the GDD's. `kernel/LANE-REPORT.md` is the first lane's report and describes the kernel as it was on 2026-11-11. `docs/build/PROOF-TRIAL.md` says how the kernel is to be proven and what has been.

**Section 17 is the forward lane's (`lane/forward`, 2026-11-13):** the kernel now has the forward on MINE's launch price and rewards in MINE, and on the settled parameters no Ember exists. Sections 1 to 16 below still describe the Ember's pool, bank and batch as the kernel has them; on a chain with the forward every one of those paths is refused or does nothing, and section 17 says what replaces each. `docs/build/FORWARD-BUILD.md` is the forward's build record.

Sections 12 to 16 are new: the interface with the mining layer, the bot pool's flows, the guards proposed after a security review, what the node must change, and what this lane decided where the design was silent.

## 1. What it is

One Rust crate, `mine-kernel`, with no dependency, and one function:

```rust
pub fn apply(state: &State, inputs: &BlockInputs) -> (State, Vec<Effect>)
```

- **Pure.** The result depends on the two arguments and nothing else. There is no I/O, no clock but `inputs.time_ms`, no randomness but `inputs.beacon`, no floating point, no unordered collection, no `unsafe`, no hashing and no signature check.
- **Total.** It returns for every input. A block with the wrong height or a time before the last block's is refused whole and the state comes back unchanged. An item that breaks a rule is refused alone, with a typed `Refusal`, and the block goes on.
- **Closed.** Everything that can move MINE or Embers is inside it. The table layer, the mining check and the node reach money only through the four kinds of `Item` below.
- **Checked.** `invariants::check_block` states the kernel invariants of 10.7. Debug builds run it inside `apply` and stop on a breach; the property tests and the fuzz target run it in every build.

`apply_in_place(&mut State, &BlockInputs) -> Vec<Effect>` is the same function without the copy. `apply_tracked(&mut State, &BlockInputs) -> (Vec<Effect>, Vec<Key>)` is the same again and also names the leaves the block changed: exactly the keys whose value after the block is not what it was before (section 15). The node uses it and rehashes those leaves only.

**What a block hands in** (`input.rs`):

| Part | What it is | Who makes it |
|---|---|---|
| `height`, `time_ms` | The block's height and time | Consensus |
| `beacon` | The hour's mining beacon, in the block where it lands: an epoch and 32 bytes | The mining layer (11A) |
| `Item::Tx` | A signed transaction: `signer`, `nonce`, `body` | An account. The node verifies the signature before it orders the transaction; the kernel checks the nonce |
| `Item::Session` | The same, signed by a session key of the account it acts for: `key` and the transaction, whose nonce is the key's own | A session key the account authorised (`docs/build/KEYS.md`). The node verifies the signature; the kernel checks that the key is the account's, its expiry, its nonce, its scope and its limits |
| `Item::Table` | A decision of the table layer: seat, release, settle, fault | The table layer, from the block's play |
| `Item::Minute` | A minute closed: the accounts that did its piece of work | The mining layer (section 12) |
| `Item::Check` | The hour's check: the accounts that passed. The hour is made final | The mining layer |
| `Item::Mining` | A whole hour in one item: every minute's accounts, with every check passed | The mining layer, for an hour none of whose minutes has landed; the local network's bootstrap |
| `Item::Chain` | A decision of the chain's own rules: the Big Bang's notice, a place's holder, accepted evidence, a game's release | The node |

Items are applied in the block's order.

## 2. The state

`state.rs`. Every keyed collection is a `store::Map` or a `store::Set`, and the rest are `Vec`s. `store.rs` is the one ordered-map interface the state sits behind (10.2; decision 54). Beneath it is one of three stores, and the rules cannot tell which: the standard library's B-tree when validators run the kernel; a fixed array of four slots (`store/fixed.rs`) when the kernel is model-checked; and a sorted vector (`store/sorted.rs`) with the `sorted-store` feature. The whole test suite passes over the B-tree and over the sorted vector; the fixed array is held to the B-tree by a test of its own, on 200,000 random operations. `PROOF-TRIAL.md`, section 8, says why there are two stores for the checker and what each cost it.

| Field | Holds | Money in it |
|---|---|---|
| `params` | The parameters of genesis (section 6) | |
| `height`, `time_ms`, `epoch`, `day` | The last block applied. An epoch is an hour and a day is 24 epochs, counted from `genesis_ms` | |
| `supply` | `genesis` (the genesis shares under D-304 revised: 35M NDF/TRADE pool, 25M spot AMM liquidity, 40M EDGE house, 300M investors and 300M team = 700M), `mined` (shares whose check passed), `treasury_credit`, `unchecked` (shares that have landed and are not yet final), `owed` (voided shares that could not be taken back), `burned`, `embers`, `embers_destroyed` | The supply invariant is stated on these |
| `accounts` | For each key: `nonce`; `mine`; `bound` (a grant's); `mined` and `fresh` (mined MINE that is bound, checked and not yet checked); `in_play`, `checked`, `debt`, `open_shares` (section 12); `embers`; `credits`; `inviter`, `born_day`; the faucet's marks; the weeks and heats played, `rake_paid`, `newcomer_drawn`, `active_day` (the incentive Embers); `lost_to_pool`, `won_from_pool`, `repaid` (the bot pool's payout); `instructions`; the allowance counters | MINE of four kinds, Embers |
| `shares` | Mining shares of hours not yet final, by epoch and account: what landed, what waits, what was kept back against a debt, and what was won with unchecked MINE and is kept until the hour is final | MINE (the kept winnings) |
| `rule` | The eleven rule-bound accounts: places' pot, places' store, bench, evidence, held back, faucet, the bot pool, market's reserve, protocol liquidity, investors' share, team's share | MINE |
| `holds` | Buy-ins held in lobbies, by lobby and seat key: payee, amount, and the parts that were a grant's bound MINE, checked mined MINE and unchecked mined MINE | MINE |
| `tables` | Seated tables: game, lobby, kind, buy-in, seats (key, payee, the same three parts), pool, the time it was seated | MINE |
| `sessions` | Delegations (`TxBody::Delegate`): keys that buy in as themselves from a budget set aside, and mandates, by key: owner, escrow, what was funded, expiry, the agent's share, open buy-ins | MINE |
| `keys` | Session keys, by the account they sign for: who may change them, and each key's scope, daily limit, tip allowance, expiry, nonce and counts (`docs/build/KEYS.md`, section 2) | None: a session key holds nothing |
| `stakes` | By account: `staked`, `leaving`, `leave_day`, `months`, `lock_end_day`, and `bound`, the part that was mined MINE and goes back bound | MINE |
| `pool` | The Ember's pool: `embers`, `mine` | Both |
| `bank` | `embers`, `mine`, its mood, the last beacon it traded on | Both |
| `incentives` | Embers not yet paid out for growth | Embers |
| `revenue` | What stakers are owed for today and for closed days, in MINE and in Embers; what each account bought in for in heats finished at public tables, today and on closed days (`played_today`, `played_closed`: who the bot pool's excess may be paid to); the pool's reserves summed over time, for the day's average price; whether a closed day waits, and its hour | Both |
| `waiting`, two indexes | One waiting swap an account, with its funds, and its place by price | Both |
| `batch` | The swaps of the block being applied. Empty between blocks | Both |
| `mining` | The first epoch not yet final; the minutes that have landed of each epoch not yet final; shares that wait without having landed; the fleet's count toward stopping | |
| `ladder`, `notices`, `born` | Where the ladder of tiers stands and the period it is measuring; changes of parameters announced and not yet in force; an index of accounts young enough to be newcomers | |
| `opened`, `budgets` | The prologue's latches; the day's counts for the faucet and the bots | |
| `suspended` | Games suspended by a fault | |
| `ending` | An announced Big Bang; whether the last batch has run; the crossing day | |
| `places`, `barred` | Who holds each validator's place; accounts that earn and hold no Embers | |

**Where MINE can be.** Accounts (ordinary, a grant's bound, mined and checked, mined and unchecked), winnings kept with an hour's shares, rule-bound accounts, held buy-ins, table pools, delegations' escrows, stakes (staked and leaving), the pool, the bank, the stakers' revenue, waiting swaps and the block's batch. `invariants::total_mine` adds exactly these, and invariant 1 says the sum is `genesis + mined + treasury_credit + unchecked + owed - burned`, and never more than `all_mine` plus the house's genesis allocation, one billion. **Where Embers can be:** accounts, the pool, the bank, the unpaid incentives, the stakers' revenue, waiting swaps and the batch.

**Two kinds of account.** A key's account is in `accounts`. A rule-bound account (9.9) is a variant of `RuleAccount` and has no key at all: there is no transaction that could spend, stake or sell from it, which is how "cannot be staked, transferred or sold" is enforced. The project's named keys are held to one job each: the faucet's operator signs grants, a bot key enters the lowest tier with the bots' account's money, a fleet account's mined shares go to the faucet and the bots. None of them can hold money, and the treasury is the one named key that can.

## 3. A block, step by step

`apply.rs`, in this order:

1. **Header.** `height` must be the state's plus one and `time_ms` not before the state's, or the block is refused whole.
2. **Clock.** The pool's reserves, as the last block left them, are added to the day's price sums for the milliseconds they stood. Epoch and day are recomputed. If a new day began: the day's budgets reset; today's revenue and players become "closed" and wait for payment; rake credits fade; stakes that are due go back to their accounts; validators' places are paid; accounts past their 120th day leave the index of newcomers; and every thirty days the ladder is looked at (section 5). Then every announced change of a parameter whose epoch has come holds.
3. **Tables that may not stay open.** If more than `gap_ms` (an hour) passed since the last block, every open table returns its buy-ins in full. Otherwise any table open longer than `table_max_ms` does.
4. **The end of incubation.** At the announced epoch or the backstop, once: the last batch (section 5).
5. **The beacon**, if the block carries one: it draws the hour of the closed day's payment and the bank's trade.
6. **Items**, in order. Each transaction first passes its lane and its allowance.
7. **The prologue's latches** (section 7).
8. **The closed day's payment**, if its hour has come and staking is open (section 5).
9. **The batch.** Waiting swaps the pool's price has reached join; every swap in the block clears at one price.

## 4. Every item, with its preconditions and effects

A transaction is refused with `NoAccount` if the signer has no account and `BadNonce` if the nonce is not the signer's next; neither changes anything. Past that point the nonce and the allowance are spent whether or not the transaction's own rule then refuses it: that is what stands in for a fee. Every refusal leaves all money where it was.

### Transactions (`TxBody`)

| Transaction | Preconditions (refusal otherwise) | Effect |
|---|---|---|
| `Transfer { to, asset, amount, tag }` | `amount > 0` (`ZeroAmount`); `to` is not the signer (`SelfTransfer`); neither is a service key (`NotAllowed`); the signer holds it (`Insufficient`). MINE: a receiver that does not exist is left at least `min_new_account` (`NewAccountTooSmall`). Embers: not after the last batch (`EmberEnded`); neither side barred (`NotAllowed`); the receiver exists (`NoSuchReceiver`) | Exactly `amount` moves. A transfer of MINE creates the receiver if needed. `tag` is ignored: a tip carries its heat's number there (9.13). Only ordinary MINE moves: a grant's bound MINE and mined MINE that has not been through a public table are not "held" for this, or for an invite, a swap, a waiting swap or a delegation (9.1, decision 67; invariant 4) |
| `Invite { to, amount }` | `to` does not exist (`AccountExists`); `amount >= min_new_account`; the signer holds it | A transfer that creates `to` and records the signer as its inviter (9.3, 9.5) |
| `FaucetGrant { to, daily }` | Signed by the faucet's operator, to an account that is not a project key (`NotAllowed`); the faucet has opened; the day's count is not used up; the faucet's account holds the grant (`FaucetShut`). First grant: `to` has had none. Daily light: `to` has had a first grant and no light today (`AlreadyGranted`) | 20 lowest buy-ins or 2, which is 20 MINE or 2 MINE on the opening ladder and moves with the ladder, moves from the faucet's account to `to` as **bound** MINE (9.3; invariant 16). A grant does not halve with the era: the faucet's budget does, because it is 4% of the treasury's credit |
| `Enter { lobby }` | Tables have opened (`TablesShut`); the tier exists (`NoSuchTier`); the key has no buy-in held there (`AlreadyHeld`); under 6 entries this minute (`AllowanceSpent`). A bot key (a house seat): a public lobby of any tier, never a private room, within the day's loss budget and the bot pool (`BotsOut`). A delegated key: not expired, budget enough, and a mandate only at a batched tier (`SessionRefused`). Otherwise the account holds the buy-in | The tier's buy-in, as the ladder stands, is **held** under (lobby, key). It is taken in this order: a grant's bound MINE, only at the lowest tier's public lobby; checked mined MINE and then unchecked mined MINE, only at a public lobby, and of unchecked MINE no more than the account has had checked less what it already has in play (9.1, proposed); ordinary MINE for the rest. A house seat's comes from the bot pool, a delegated key's from its escrow |
| `Leave { lobby }` | A buy-in is held there (`NotHeld`); under 3 leavings in ten minutes | The buy-in returns in full to where it came from, bound MINE as bound MINE |
| `Delegate { key, budget, expires_epoch, agent_bps }` | The key is not the signer, the treasury or a service key (`NotAllowed`); neither is already delegated (`SessionState`); `budget > 0`; the signer holds it | `budget` moves into an escrow for `key`. `agent_bps = 0` makes a **session key**: it can only buy in, at most its budget, and its winnings go to the owner (invariant 9). Above zero it is a **mandate** (11A): valid only at batched tiers, winnings return to the escrow |
| `Revoke { key }` | A delegation exists; the signer is its owner, or it has expired; no buy-in of the key is still held (`SessionState`) | The escrow returns to the owner. For a mandate with a net gain (escrow above what was funded), the agent's key first receives `agent_bps` of the gain |
| `Stake { amount, months }` | Staking has opened (`StakingShut`); not a service key; the signer holds it. Before the crossing `months` must be 0 outside the window (`BadTerm`), and in the window may not be under a term already chosen (`LockShortened`). After the crossing a new stake needs 1 to 48 months, and adding to a stake may only keep or extend its lock | MINE moves into the stake: checked mined MINE first, and ordinary MINE for the rest; never unchecked mined MINE, since a void does not reach a stake (review of decision 138: a fresh key's unworked shares, staked, were a debt nobody pays). A mining instruction stakes a share when its hour passes. The stake remembers the mined part and gives it back as mined MINE, still bound: a stake earns but does not free (9.1, proposed) |
| `Unstake { amount }` | Before the crossing (`Locked` after); that much is staked (`NoStake`) | It moves to `leaving`, stops earning, and returns by itself `notice_days` later |
| `ChooseTerm { months }` | In the window (`NotInWindow`); 1 to 48; a stake exists; not under a term already chosen | The term the stake is locked for at the crossing |
| `ExtendLock { months }` | After the crossing; a stake exists; the new end is not before the old (`LockShortened`) | The lock ends `months` from today |
| `Swap { sell, amount, min_out }` | Before the last batch; not barred; the signer holds it | The funds are held in the block's batch. If the batch's price gives less than `min_out`, nothing moves and they return whole |
| `SetWaiting { sell, amount, min_out, then_stake }` | Before the last batch; not barred; no waiting swap already (`WaitingState`); both amounts above zero | The funds are held. The swap joins a block's batch once the pool's price reaches `min_out / amount`, and stays waiting if the batch does not meet it |
| `CancelWaiting` | A waiting swap exists | Its funds return |
| `Instruct(Instructions)` | Not barred; each group of parts at most 10,000 basis points; the allowance does not go to the signer (`BadInstructions`) | Replaces the account's standing instructions |
| `Authorise { by, grant }` | Signed by the account's own key (`NotOwner`); not a project key (`NotAllowed`); the key is not the account, the scope is not empty and names only bits that exist, the expiry is after this block and at most `key_life_blocks` ahead (`BadKey`); the ring has room once expired keys are dropped (`KeysFull`) | The key may sign for the account on the grant's terms. The same key again takes new terms and keeps its nonce and its day's counts. `docs/build/KEYS.md` |
| `RevokeKey { by, key }` | Signed by the account's own key (`NotOwner`); the ring has the key (`NoSuchKey`) | The key signs nothing from this item on |

### The table layer (`TableInput`)

This type is the wall (invariant 5). It can name a lobby, a seat key and a table, and divide a table's pool among that table's seats by position. It has no field that could name an account to pay or an amount outside a pool.

| Input | Preconditions | Effect |
|---|---|---|
| `Open { table, game, lobby, seats }` | The number is at least `next_table` (`NoSuchTable`); the game is not suspended (`GameSuspended`); 2 to 8 distinct seats, each with a buy-in held in that lobby (`BadSeats`) | All the holds become the table's pool, or nothing changes (invariant 6). A table with more house seats than `house_seats_most` (3) is a table kept waiting: it is seated only at the lowest tier and only if every other seat bought in with a grant's bound MINE (`BadSeats` otherwise) |
| `Release { lobby, key }` | A buy-in is held | It returns in full |
| `Settle { table, split }` | The table is open; one amount a seat; `split` adds up to the pool less the rake, less at most `dust_per_seat` units a seat (`SplitDoesNotAddUp`) | Seat `i`'s payee is paid `split[i]`. 1% of the pool and the dust are burned, 0.5% goes to the places' pot, 0.5% to the stakers' revenue for the day (invariant 7). At a batched tier each seat's account earns rake credits equal to its buy-in, and the heat counts toward its week as a kept newcomer, with the rake its seat paid (9.7, 9.5); nothing is paid back for rake. At a public table each account is recorded as having played today, with what the bot pool won from it or lost to it (section 13). What a seat is paid is ordinary MINE, and passes through the payee's standing instruction; but the part won with unchecked mined MINE first pays the account's debt, if it has one, and is then kept with the hour's shares until the hour is final (section 12) |
| `Fault { table, standings }` | The table is open | With standings: divided as a settle, by the standings at the last completed round, with no rake credits. With none: every buy-in returns in full. Either way the game is suspended until `GameReleased` (invariant 8) |

### Mining (`MinuteShares`, `HourCheck`, `MiningClose`)

Section 12 gives the interface and the rules whole. In short:

| Input | Preconditions | Effect |
|---|---|---|
| `Minute(MinuteShares { epoch, minute, accounts })` | The epoch is not final and not in the future; the minute has closed and has not landed before; accounts strictly rise (`BadMinute`) | The minute's pool (a sixtieth of the epoch's: 250 MINE in the first era, halving every 5,000 epochs) is divided equally among the accounts. An account that has passed a check is credited at once, in bound MINE that is provisional; one that has not, and a fleet account, waits for the hour's check. A share of an account in debt for a voided hour pays the debt first. A minute nobody mined mints nothing, and neither does a remainder |
| `Check(HourCheck { epoch, passed })` | The epoch is not final; the close of the second hour after it has come (`epoch + 3 <=` the current epoch); accounts strictly rise (`BadCheck`) | The hour is final. What passed is mined by work: provisional MINE becomes checked, waiting shares are credited as bound MINE, and the treasury is credited exactly that total, its fixed shares passing to the rule-bound accounts. What did not pass is void: what had landed is taken back from the account's bound mined MINE and from what it won with unchecked MINE that hour, and the rest is owed. Every earlier hour that never had its check is void too. A fleet account's shares go to the faucet and the bot pool, 2 to 1. The treasury's key, the faucet's operator, bot keys and a stopped fleet earn nothing |
| `Mining(MiningClose { epoch, shares })` | As a check, and no minute of the epoch has landed; shares strictly rise, each names a minute and none past the sixtieth (`BadMiningClose`) | Every minute lands and every account passes, in one item |

The kernel holds the schedule (invariant 2), the one-for-one credit (invariant 15) and the half of invariant 3 that is about money: a share is provisional until its hour's check, a voided hour is taken back, and nothing provisional or won with it is sent or traded. The check itself (the claim, the lot, the three proofs) is the mining layer's, and the kernel takes its result as given.

### The chain's own rules (`ChainInput`)

| Input | Preconditions | Effect |
|---|---|---|
| `AnnounceBigBang { epoch }` | None announced yet; at least `window_days` ahead; at least `big_bang_min_days` after the first block; before the backstop (`BadAnnouncement`) | The last batch will run at `epoch`. The other conditions of 9.10 are the node's to check |
| `SetPlace { index, holder }` | The place exists; an outside holder is not a project key | Sets who is paid for the place. An outside operator's account is barred from Embers while it holds a place (9.5) |
| `Evidence { reporter }` | The evidence account holds the bounty (`EvidenceShort`) | Pays `evidence_bounty` to the reporter. The node has checked the two certificates; the kernel cannot |
| `GameReleased { game }` | | Lifts a suspension |
| `Notice { change, epoch }` | The change is in range; `epoch` is at least its notice ahead, seven days for the counts of grants a day and the house seats' daily budget, thirty for the split of the unburned rake, the rake credits' fading and the play boost; at most sixteen wait (`BadNotice`) | The parameter changes at `epoch` (10.6). Nothing else can change: the swap fee, the rake and its burn, the schedule and the lock curve have no `Change`. The season's boundary is the node's to hold to |

### The beacon

One for each epoch, and none from the future (`BadBeacon`). Bytes 17 and 18 draw the hour of the closed day's payment. Byte 0 flips the bank's mood with one chance in eight. Bytes 1 to 16 draw the bank's direction. Each draw reads its own bytes, so the kernel needs no hash.

**A transaction signed by an owner** (`Item::Owner`, with the owner the node verified and the account that owner names by itself) is refused with `NotOwner` and changes nothing if that owner is not one of the account's; it counts on the account's nonce. A passkey is refused with `NeedsKey` for anything but what is bounded or delayed, and with `OverCeiling` for a session key over the prompt's ceilings. A change of owners waits `owner_wait_blocks`. `docs/build/WALLET.md`, sections 3, 5 and 6, has the order of the checks, the ceilings and the order of strength among owners.

**A transaction signed by a session key** (`Item::Session`) is refused with `NoSuchKey` or `KeyExpired` and changes nothing if the key is not the account's or is past its expiry; with `BadNonce` if the nonce is not the key's own next. Past that the key's own nonce is spent, never the account's, and one of the account's allowance, which its owners and all its keys share (`docs/build/KEYS.md`, section 4A); and it is refused with `OutOfScope`, `OverLimit` or `OverTips` if it is outside the key's scope, its daily limit or its daily tips. `docs/build/KEYS.md`, sections 4 to 6, has the order of the checks, the scope table and what counts as spent.

## 5. What happens with no item

| Rule | When | What |
|---|---|---|
| **The batch** (9.8, invariant 13) | The end of every block | With `M` MINE and `E` Embers sold after fees into a pool of `x` Embers and `y` MINE, one Ember is worth `(y + M) / (x + E)` MINE for everyone. A seller of `m` MINE receives `m (x + E) / (y + M)` Embers and a seller of `e` Embers `e (y + M) / (x + E)` MINE, rounded down, so the pool keeps the dust and `x y` cannot fall. A swap whose least is not met is taken out and the price found again, until every swap left is met. The fee, 0.25% of what is sold in the asset sold, goes to the stakers' revenue |
| **The bank** (9.5) | The block with the hour's beacon | One trade: 0.1% of the pool's Embers when calm, 0.4% when busy, and never more than 0.5% or 2% of what the bank itself holds, counted in Embers at the pool's price (line 5), or what it holds if less. It sells Embers with a chance equal to the share of its holdings that is Embers at the pool's price, and sells MINE otherwise. Its order goes into the batch like anyone's and pays the fee |
| **The day's payment** (9.5, 9.6, invariant 11) | In the closed day's drawn hour, or the day's last hour if no beacon came; only once staking is open | **The bot pool** (section 13): what it holds above its band's top is paid to the players of the closed days by the payout rule; then its band takes its first call on the closed days' revenue in MINE. **MINE:** the rest of that revenue is divided by weight. The treasury's stake takes its share by weight or 20%, whichever is less; the rest is divided among the other stakes. What rounding leaves, or what nobody was there to receive, is carried to the next day. **Embers:** one part in 365 of those unpaid. First, to each kept newcomer, Embers worth up to 50 lowest buy-ins at the day's average pool price, and to whoever invited it a quarter as much again, under the proposed guards of section 14; all scaled down alike if they pass the budget. Nothing is paid for rake. The rest, with the swap fees taken in Embers, to stakes by weight. Barred accounts receive none. Embers paid pass through the receiver's standing instruction |
| **A kept newcomer** (9.5) | At the day's payment | An account between its 30th and its 120th day with play at a batched tier in at least three of the last four weeks of seven days counted from genesis |
| **The ladder** (9.3, invariant 16) | Every thirty days, at a day's start | A person's day is 100 minutes at the average share one account was credited for a mined minute over the period. Under three lowest buy-ins, every buy-in is divided by ten, every buy-in waiting in a lobby goes back in full, and grants shrink with it. It never moves up, and stops where the rake would no longer divide a buy-in exactly |
| **Weight** (9.6, 9.7) | At the moment of payment | `staked + min(credits, staked)` during incubation; times the months left on the lock (1 to 48, a month being 30 days) after the crossing |
| **Rake credits fading** (9.7) | Each new day | Every account's credits are multiplied by 998,102,795 / 10^9, which is a half every 365 days |
| **Stakes due back** | Each new day | `leaving` whose notice has run, and after the crossing a stake whose lock has ended, return to the account |
| **Places' pay** (9.9) | Each new day | The places' pot is divided by 31. An outside operator's place is paid to its account; the project is paid for one place however many it holds; the rest goes to the store |
| **Standing instructions** (9.12) | When a mining share is credited, a heat pays, or Embers are paid | Parts of what arrived are staked, put into the block's batch, or sent to another account. Never more than arrived; a part that cannot be carried out stays in the account. A mining share arrives bound, so its part to be swapped stays: only its part to be staked acts |
| **The last batch** (9.5, invariant 12) | Once, at the announced epoch or the backstop | Waiting swaps are cancelled. Holders of `H` Embers together receive `y H / (x + H)` MINE, each in proportion. The pool's, the bank's, the unpaid and the stakers' unpaid Embers are destroyed: no Ember exists. The pool's remaining MINE and the bank's become the protocol's liquidity. Chosen terms begin to count down, and a stake with no term returns to its account |

## 6. The parameters of genesis

`params.rs`; `Params::settled` gives these values. A number the design tags [H] is a hypothesis, and is a parameter so that a measurement can replace it without touching a rule. "Frozen" and "on notice" are 10.6's.

| Parameter | Value | From | Status |
|---|---|---|---|
| `epoch_ms`, `day_epochs` | One hour; 24 | 9, "Two words are used exactly" | Frozen |
| `all_mine` | 960 million MINE; with the EDGE house's 40 million allocation it is the one billion of D-304 revised. Genesis requires `pool_mine + spot_liquidity_mine + 2 * mined_cap + investors_mine + team_mine` to be exactly this | 9.1; D-304 revised | Frozen |
| `pool_mine` | 35 million MINE — the NDF/TRADE house backing (10.5M maker, 1.75M bank, 1.75M rewards, 21M market reserve; `depth_least = 350,000`, `depth_most = 1,750,000`) | 9.1, 9.5; D-304 revised | Frozen |
| `spot_liquidity_mine` | 25 million MINE — spot AMM liquidity seeding EDGE/MINE, RAKE/MINE and MYTH/MINE, credited at genesis to `RuleAccount::Liquidity` | 9.1; D-304 revised | Frozen |
| `investors_mine`, `team_mine` | 300 million and 300 million (30% each), starting unvested in `RuleAccount::Investors` and `RuleAccount::Team` and vesting in exact lockstep (`floor(total × supply.mined / mined_cap)`) into `RuleAccount::InvestorsVested` and `RuleAccount::TeamVested` as each mining epoch finalises (exact integer carry, zero rounding drift; `Effect::Vested`) | 9.1; D-304 revised | Frozen |
| `mined_cap` | 150 million — the public's mined half (paired with 150 million treasury equal credit = 300 million / 30%) | 9.1; D-304 revised | Frozen |
| `epoch_pool`, `halving_epochs`, `minutes` | 15,000 MINE; 5,000; 60 | 9.1, "The schedule" | Frozen |
| `credit_after_epochs` | 3: an hour is made final at the close of the second hour after it | 9.1, "Crediting"; decision 55 | Frozen |
| `treasury_shares` | Places 20%, bench 4%, funded seats 8%, evidence 5%, held back 3%, faucet 4%, bots 2%, market's reserve 4%; builders the rest | 9.9 | [H] |
| `fleet_stop_bps`, `fleet_stop_epochs` | 5%; 720 epochs | 9.2 | Settled |
| `fleet_faucet_parts`, `fleet_bots_parts` | 2; 1 | 9.2 | Settled |
| `faucet_opens_at`, `tables_open_at`, `staking_after_days` | 144,000 MINE; 72,000 MINE; 7 | 9.2 | [H] |
| `first_grant`, `daily_light`, their counts a day | 20 MINE and 2 MINE on the opening ladder, which genesis requires to be whole lowest buy-ins; 500, 2,200 | 9.3; invariant 16 | [H]; the counts on seven days' notice |
| `bots_daily_budget` | 7,200 MINE, halving: what the house seats may lose in a day | 9.3 leaves the bound open | [H], on seven days' notice |
| `pool_floor_bps`, `pool_top_bps` | 50; 100: the bot pool's band, 0.5% and 1% of MINE in existence. A top of zero switches the band off | 9.3; decisions 65 and 69 | **Proposed**, not the owner's |
| `pool_payout` | `Faucet`; the other is `NetLosers` | 9.3; decision 69 | **Proposed**, not the owner's |
| `net_loss_repaid_bps` | 4,000: two fifths | 9.3, the table of rules | [H] |
| `house_seats_most` | 5 | 9.3; section 7's minimums; invariant 6 | [H]. It was 3 until the join lane switched each game's minimum on: section 7 gives Roulette four and Lightning Roulette five (`docs/build/JOIN.md`, section 5) |
| `ladder_days`, `ladder_minutes`, `ladder_floor_buy_ins` | 30; 100; 3 | 9.3 | [H] |
| `notice_short_days`, `notice_long_days` | 7; 30 | 10.6 | Settled |
| `min_new_account` | 1 MINE | 9.3; Economics | Settled |
| `evidence_bounty` | 1,000 MINE | 9.9 gives no figure | This lane's [H] |
| `tiers` | 1, 10, 100, 1,000 MINE on the opening ladder; genesis requires each to be ten times the one below | 9.3; invariant 16 | Moves by formula |
| `min_seats`, `max_seats` | 2; 8 | 5, 11, 9.13 | Settled |
| `rake_burn_bps`, `rake_places_bps`, `rake_stakers_bps` | 100; 50; 50 | 9.3 | The 2% and the burn frozen; the split of the rest on thirty days' notice |
| `dust_per_seat` | 2 units | 9.3; the engine's rounding | This lane's |
| `gap_ms` | One hour | 10.7, invariant 6 | Settled |
| `table_max_ms` | One hour | The design is silent | This lane's [H] |
| `notice_days`, `month_days`, `max_months` | 30; 30; 48 | 9.6 | The curve frozen |
| `credit_keep_ppb`, `boost_extra_bps` | 998,102,795; 10,000 | 9.7 | On notice |
| `treasury_cap_bps` | 2,000 | 9.9 | Frozen |
| `pool_embers`, `bank_embers`, `incentive_embers` | 100,000; 20,000; 80,000 | 9.5 | Frozen; the bank's size [H] |
| `swap_fee_bps` | 25 | 9.5, 9.8 | Fixed through incubation: no notice can change it |
| `bank_calm_bps`, `bank_busy_bps`, `bank_flip_one_in` | 10; 40; 8 | 9.5 | [H] |
| `bank_own_calm_bps`, `bank_own_busy_bps` | 50; 200 | 9.5, the bank's line 5 | [H] |
| `incentive_days` | 365 | 9.5 | [H] |
| `newcomer_cap_buy_ins`, `invite_reward_bps`, `invite_from_day`, `invite_to_day`, `newcomer_weeks` | 50; 2,500; 30; 120; 3 | 9.5 | Settled; the cap [H] |
| `newcomer_rake_cap_bps`, `newcomer_week_heats`, `inviter_active_first`, `inviter_cap_buy_ins` | 8,000; 3; true; 200 | Section 14 | **Proposed** by this lane, not the owner's |
| `backstop_epoch` | 35,040 | 9.5 | Frozen |
| `window_days`, `big_bang_min_days` | 30; 180 | 9.6, 9.10 | Settled |
| `target_places` | 31 | 9.9 | Settled |
| `general_lane`, `play_lane`, `mining_lane` | 2,000; 2,000; 4 in a block | Economics | This lane's [H] |
| `general_allowance`, `allowance_step`, `allowance_extra_most` | 60 in an epoch for every account, one more for each 10 MINE of ordinary and staked MINE as the epoch began, at most 540 more | `docs/build/KEYS.md`, section 4A | The passkey lane's [H], on the owner's decision of 2026-11-12 |
| `enters_a_minute`, `leaves_in_ten_minutes` | 6; 3 | Economics | [H] |
| `waiting_per_block` | 64 | The design is silent | This lane's [H] |
| `keys_most`, `key_day_blocks`, `key_life_blocks` | 4; 432,000; 12,960,000 | GDD 11, "Keys"; `docs/build/KEYS.md` | The keys lane's [H] |
| The unit | 10^18 to one MINE and to one Ember | The design is silent; the prototype's | This lane's |

`Params::check` refuses parameters that cannot begin a chain: parts that do not add up to all MINE, shares past the whole, a schedule whose sum passes the cap, no tiers or tiers out of ratio, a grant that is not whole buy-ins, a band whose floor is not under its top, more than ten fleet accounts.

## 7. The order things open, and the invariant that gates each

From 9.2 and 9.13. "Proven" means in the sense `PROOF-TRIAL.md` settles; today each is held by tests only.

| Order | What opens | The kernel's rule | Invariants that gate it (10.7) |
|---|---|---|---|
| 0 | Mining, transfers, the Ember's pool with its batch, the bank | Live from the first block | 1 supply, 2 the schedule, 4 balances, 5 the wall, 12 the Ember, 13 the pool, 15 the treasury. Invariant 3 is the mining layer's |
| 1 | The faucet | The latch `opened.faucet`: the faucet's account first holds 144,000 MINE | 4, for bound MINE |
| 2 | Tables at every tier, with their house seats | The latch `opened.tables_day`: the bot pool first holds 72,000 MINE. On the settled numbers, with one fleet account mining alone, that is the fleet's twelfth hour, and the faucet opens in its fourteenth | 6 held buy-ins, 7 the table pool, 8 a fault, 9 session keys, 16 the ladder |
| 3 | Staking, standing instructions that stake, the day's payment of revenue and Embers | The latch `opened.staking`: seven days after tables. Until then rake and fees gather and no Embers are paid | 10 rake credits, 11 staking, 12 for the daily rule |
| The window | Terms of 1 to 48 months | The last 30 days before the announced epoch or the backstop | 11 |
| The crossing | The last batch | The announced epoch or the backstop | 12 for the last batch |
| Later | The bridge and its caps; the pool of MINE against a bridged asset; the opening auction; everything else in 9.13 | Not in this kernel | 14, the auction's half of 13, and each new primitive's own |

Each latch is set by rule in the block where its balance is first reached and is never unset.

## 8. The invariants, and where each is held

| # | Invariant | In `check_state` or `check_block` | Tests | Proof |
|---|---|---|---|---|
| 1 | Supply | `Breach::Supply`, `Breach::Unruly`: the sum over every place MINE can be equals what was issued less what was burned, is never more than one billion, and every change in what was mined or burned is accounted for by an effect of the rule that made it | `rules_supply.rs`, `properties.rs` | Proven on the real transition function for a block with no item, on the smallest chain, and for nothing else (`PROOF-TRIAL.md`, section 8) |
| 2 | The schedule | `Breach::Schedule`: no epoch credits more than its schedule; what is mined, landed, owed and waiting never passes the cap | `rules_supply.rs`, `rules_mining.rs` | |
| 3 | The mining check | The check is the mining layer's. The kernel's half is `Breach::Provisional` and `Breach::Schedule`: unchecked, owed and waiting MINE are exactly what the hours not yet final hold; an account's count of open hours is exact; it has in play, unchecked, no more than it has had checked; with no hour open nothing it holds is provisional | `rules_credits.rs` | |
| 4 | Balances | Unsigned amounts; every debit is checked and takes ordinary MINE only; `Breach::Balances` for accounts that may hold nothing, and for an account removed; `Breach::Held` for mined MINE held anywhere but a public lobby | `rules_accounts.rs`, `rules_credits.rs`, `rules_tables.rs` | |
| 5 | The wall | `Breach::Wall`: a table the block did not pay or return is exactly as it was | `wall.rs` | Types; the frame not proven |
| 6 | Held buy-ins | `Breach::Held`: every hold is its tier's buy-in as the ladder stands; a pool is its seats' buy-ins; a house seat is never in a private room; a table with more house seats than a game's minimum is at the lowest tier beside a grant's bound MINE | `rules_tables.rs`, `rules_pool.rs` | |
| 7 | The table pool | `Breach::TablePayment`: paid, burned, places' and stakers' parts add up to the pool; each part of the rake is the ratio rounded down; dust is at most two units a seat of that table | `rules_tables.rs` | Proven for every input at up to eight seats, on `rules::divide` |
| 8 | A fault | By construction in `tables::fault` | `rules_tables.rs` | |
| 9 | Session keys | `Breach::Session` | `rules_tables.rs` | |
| 10 | Rake credits | No transaction moves credits; earned only in `tables::settle` at a batched tier | `rules_tables.rs` | |
| 11 | Staking | `Breach::Lock`, `Breach::Stake`, `Breach::DayPayment`: what stakers, the treasury's stake and the bot pool's first call are paid, with what is carried, is what the day took in | `rules_staking.rs`, `rules_pool.rs` | |
| 12 | The Ember | `Breach::Embers`, `Breach::EmberRule` (newcomers and inviters within the day's budget; the bank within both of its bounds), `Breach::LastBatch` | `rules_market.rs`, `rules_staking.rs` | |
| 13 | The pool and a block's batch | `Breach::Pool` | `rules_market.rs` | |
| 14 | The bridge | Not built | | |
| 15 | The treasury & lockstep vesting | `Breach::Schedule`: the treasury's credit equals what was mined by work, and only that; `RuleAccount::InvestorsVested` and `RuleAccount::TeamVested` match `floor(total × supply.mined / mined_cap)` with zero insider lead and zero drift at the cap | `rules_supply.rs`, `rules_credits.rs` | |
| 16 | The ladder | `Breach::Ladder`: it moves only down, one power of ten at a time, only with its effect; the opening buy-ins and grants never change. `Params::check`: the ratio, and grants in whole buy-ins | `rules_ladder.rs` | |
| | Standing instructions move no more than arrived | `Breach::Instruction` | `rules_instructions.rs` | |
| | Session keys: a ring is within its bound and well formed, no project key has one, a ring is never removed and its floor never falls, a nonce never goes back, and a key added begins at or over the ring's floor | `Breach::Keys` | `rules_keys.rs`, `properties_keys.rs` | |
| | The changed leaves are exactly the leaves that differ | | `changed.rs` | |

## 9. Where two passages of the design disagree

The later decision in section 21 wins. The first seven were found by the first lane and stand as they were. The rest were found by this lane, each between the body of the design and a decision made after the body's passage was written.

| Passages | The disagreement | What the kernel does |
|---|---|---|
| 10.7 invariant 11 against 9.5, 9.9, 10.6 and decision 26 | The invariant says stakes from the treasury receive at most 20% "of that day's Embers"; the others say no Embers | No Embers |
| Section 4, last line, against 9.2, 9.13 and decision 35 | "the swap pool's late opening" is listed as a friction; the pool exists from the first block | The pool is live from the first block |
| Section 1 and the README against 9.5 and invariant 12 | "half in a pool, the rest earned" leaves out the bank's 20,000 | 100,000 in the pool, 20,000 with the bank, 80,000 to be paid |
| 9.10 step 2 against 9.5 and invariant 12 | Step 2 destroys "the pool's Embers and the unpaid part"; the others add the bank's | All three are destroyed, and the stakers' unpaid Ember fees with them |
| 9.3 against 9.9 | The rake's 0.5% goes "to validators, equally by place"; the treasury's share for places pays the project for one place however many it runs, and stores unfilled places' pay | One pot and one rule for both flows |
| 10.2 and invariant 13 against 9.10 | "The batch" lists the auction at the crossing as a kernel primitive; 9.10 runs that auction on the far chain | No auction in the kernel |
| 9.3 "A removed account" against 9.1 and section 4 | Closed by decision 52 | No account is removed |
| 9.1 "Mined MINE arrives bound" and 10.7 invariant 4 against the rule proposed with decision 71 | The body and the invariant, on decision 67's wording, let a stake free mined MINE ("after it has been through a table or a stake", "so is a stake that has been withdrawn on its notice"). The later proposal: "only a public table frees mined MINE; a stake earns but does not free" | The later proposal: a stake gives mined MINE back bound |
| 9.1 "When it may be done" and decision 55 ("Catch-up is kept") against decision 68 | A piece may be done until the end of the following hour; a share lands "as soon as the minute closes". A piece done late cannot be in a list fixed when the minute closes | One list a minute, which the mining layer may send at any time from the minute's close to the hour's check. When it sends it is the mining layer's choice between the two (section 12) |
| 9.3 "House seats, and the bot pool" ("until it is inside its band") and its bullet ("stops while the pool is at or over its floor") against decision 69 ("stops while the pool is inside its band") | Over the top the pool is not inside its band, so decision 69's words alone would start the credit again there | The credit stops at or over the floor, as the body's bullet has it: over the top is where the pool is already paying out |
| Decision 65 against decision 69 | 65 sends the excess above the top "100% to stakers" | 69 amends it: to players, by the payout rule |
| 9.2 "the same as their shares of the treasury's credit (4% and 2%)" against 9.3, 9.9 and decisions 65 and 69 | The fleet's MINE is divided 2 : 1 between the faucet and the project bots "the same as their shares"; the bot pool is now credited 10% (funded seats' 8% and project bots' 2%), so the shares are 4 to 10 | 2 : 1, the ratio 9.2 states |
| 9.2's balances ("each set at ten days of that account's first-era budget") against 9.3 | 72,000 MINE was ten days of the project bots' 7,200 a day; the bot pool is credited 36,000 a day, so it is two days | 72,000, the number 9.2 states |
| 9.10 step 3 and 9.9's row for funded seats against decisions 65 and 69 | "whatever is unspent of the funded seats' budget" joins the protocol's MINE at the crossing; funded seats have no budget of their own any more: their 8% is the bot pool's, or is stored with what is held back | Nothing of the bot pool or of what is held back moves at the last batch |
| 9.3 "What moves each term", row L ("Bots that sit only with bound MINE"), against decisions 62 and 64 and invariant 6 | House seats sit at every staked public table | Any public tier; only a table kept waiting needs a grant's bound MINE beside it |
| 9.5, the table "What could be paid for" ("about 221 accounts a server core") against decisions 67 and 70 | The piece is now sized so that a core serves about 8 | Nothing: the kernel has no such number |
| Section 17's list against 9.3 | The list says grants are stated in lowest buy-ins; the kernel had grants that halved with each era. 9.3 halves the faucet's budget, not a grant | A grant is a fixed number of lowest buy-ins and does not halve |

## 10. Its size, and what that implies for proving it

Counted with `grep -cvE '^\s*(//|$)'` (lines that are neither blank nor only a comment), after `cargo fmt`, on 2026-11-12:

| Part | Files | Lines |
|---|---|---|
| The rules: what `apply` does | `tables.rs` 533, `apply.rs` 508, `day.rs` 379, `mining.rs` 372, `market.rs` 370, `staking.rs` 190, `instruct.rs` 126, `payout.rs` 107, `ledger.rs` 104 | 2,689 |
| Arithmetic over plain numbers | `num.rs` 108, `rules.rs` 107 | 215 |
| The state, the inputs, the effects, the parameters | `state.rs` 366, `params.rs` 340, `effect.rs` 163, `input.rs` 162, `types.rs` 140, `lib.rs` 36 | 1,207 |
| The store beneath the state, and the record of what a block changed | `store.rs` 247, and the two stores validators do not run: `store/fixed.rs` 252, `store/sorted.rs` 225 | 724 |
| **The kernel crate, without its checks and tests** | | **4,835** |
| The invariants as checks | `invariants.rs` | 525 |
| The generator for tests and fuzzing, behind a feature | `testkit.rs` | 582 |
| Tests | `tests/` | 6,896 |

The crate grew by 1,767 lines over the first lane's 3,068: provisional mining credits (about 450), the bot pool with its band and payout rules (about 300), the three files of the store (724), the ladder, the notice and the guards on the incentive Embers. `num.rs`, `types.rs` and the store's files include about 270 lines of unit tests between them. 249 tests run, and pass over the B-tree and over the sorted store.

**What that implies.**

- **What must be proven is about 2,900 lines**: the rules and the arithmetic. (The first lane counted 2,060, and the figures of this paragraph scale with it: 5,800 to 14,500 lines of proof on the same guess.) The rest is data. How many lines of proof a line of such code costs in a deductive tool is not something this lane measured; reports for verified systems code in Rust range widely, and two to five lines of proof for each line of code is this lane's working guess [H]. On that guess, proving all of it for every state is 4,000 to 10,000 lines of proof: months for one person, not weeks. That is the cost of "formally proven" as section 10.2 states it, and the trial exists to replace the guess with a measurement.
- **It does not all need the same proof.** About 200 lines are already arithmetic over plain numbers (`num.rs`, `rules.rs`), and roughly 250 more are arithmetic still sitting inside `market.rs`, `day.rs` and `mining.rs`. Bounded model checking is complete for these where their only bound is one the design sets, and the trial proved the first of them in a day. The rest is bookkeeping over ordered maps, where the supply invariant is a sum over a map of any size: that needs induction, which a model checker does not do, and on day 0 the model checker could not finish even one block over the standard library's maps.
- **Shape matters more than size.** The trial found that the kernel is provable in proportion to how much of each rule is a pure function of numbers. Moving the division of a pool out of `tables.rs` into `rules::divide`, and its three ratios out of that, turned a harness that was stopped unfinished after ten minutes into four proofs of two to four minutes each. The same move is open for the batch's clearing, the day's payment, the mint and the last batch, and it is the first thing the next kernel lane should do.
- **Proof gates what opens, in order.** The first block needs invariants 1, 2, 4, 5, 12, 13 and 15 over transfers, mining, the pool, the bank and the batch: about 900 lines of rules and arithmetic. Tables add 6 to 9 (about 400 lines), and staking with the day's payment adds 10 and 11 (about 400). So the first block waits on a little under half of what must be proven.

## 11. The rest of the rewrite, as it looks from the kernel

What each neighbour needs from the kernel, in the order it is needed, with the kernel's own work sized in lane-days (one lane, one working day). The neighbours' own work is theirs to size.

| Order | Who | What it needs from the kernel | Kernel work | Lane-days |
|---|---|---|---|---|
| 1 | **The node** | A byte encoding of `Tx`, `BlockInputs`, `State` and `Effect`, with a decoder that refuses bytes that do not encode back to themselves, and the bytes a signature is over. A state root: today the state is plain maps with no commitment. A storage adapter, or a kernel generic over a small store trait, so that the node does not hold all accounts in memory or copy the state (`apply_in_place` avoids the copy, not the memory). The split between a block that is invalid and an item that is refused, which the kernel now leaves to the node | Encoding and root: 3. Store trait and the lazy forms it forces (below): 5 | 8 |
| 2 | **Mining** | `MiningClose` is the whole interface: per epoch, each account's minutes as a 60-bit mask, sorted by account. The mining lane owns the claim, the lot, the proofs and the newcomers' part of its lane, and must produce at most `mining_lane` closings a block. It also supplies the beacon. The kernel must stop trusting the close blindly once the two are in one binary: the natural form is that the mining layer's verified claims live in kernel state and the close is computed, not handed in | Joining the two, and a paged close for an hour with hundreds of thousands of miners: 3 | 3 |
| 3 | **The table layer** | `TableInput` is the whole interface. It must: call `Open` with keys that have buy-ins held, `Release` after three ticks, `Settle` with the engine's `payouts` on the pool less the rake (the kernel accepts the engine's dust: under two units a seat), and `Fault` with the standings at the last completed round. `node/src/state.rs` today computes the rake itself and pays a "house" account: that code goes, and the node calls the kernel. Private rooms, mandates' lists of games, and pinned buy-ins (11A) need small additions | Rooms' rules (host, invite), pinned buy-ins, the fault cover: 3 | 3 |
| 4 | **The gateway** | Read-only: a quote for a swap before it is sent (the batch's price given the orders already seen), an account's weight and expected share, the refusal codes as data, and the parameters as the "machine-readable constitution" of section 11. All of these are pure functions of `State`, and none exists as a public function yet | Quotes, views and the constitution: 3 | 3 |
| 5 | **Proofs** | The first block's set (section 10 above), in the tool the trial chooses | The trial's remaining six days, then the first block's proofs | 6 + 20 to 30 |
| 6 | **The registry and places** | The store's release over four years of service, the bench's pay, a place drawn by lot against one admitted by vote: today the kernel only stores | | 3 |
| 7 | **The crossing** | The bridge's record and caps, the treasury's fifth of a day's cap, the pool of MINE against the bridged asset, positions after the last batch | | 10, not before the trial's result |

**Three things the node lane will meet first, and should not be surprised by.**

1. **Work that grows with the number of accounts runs inside one block.** The day's payment walks every stake and every newcomer of the last 120 days, the fading of credits walks every account that has credits, and the last batch walks every account. Each has a standard lazy form, and each lazy form changes what must be proven. With `apply_tracked` a block now costs the node what it changes, except in these blocks.
2. **`Enter` holds money that only the table layer can seat.** A buy-in held in a lobby stays held until the table layer seats or releases it, the account leaves, or the ladder moves.
3. **The units.** `node` has `MINE = 10^18`, and so does the kernel. Nothing needs converting.

## 12. The interface with the mining layer

The mining crate (`mining`) decides who did the work: the claim, the lot, the three proofs, the beacon. The kernel decides what that is worth and where it goes. The whole interface is two inputs, in `input.rs`, and one rule about each.

```rust
pub struct MinuteShares { pub epoch: u64, pub minute: u8, pub accounts: Vec<AccountId> }
pub struct HourCheck    { pub epoch: u64, pub passed: Vec<AccountId> }
```

**What the mining layer promises.**

- `MinuteShares`: one item for each minute of each hour, at most. `accounts` are the accounts credited for that minute's piece, in strictly rising order, each once. The item may come at any time from the minute's close until the hour's check; a share lands when the item does. An account not named in a minute's item cannot be added to that minute later.
- `HourCheck`: one item for each hour, in order of hour, no earlier than the close of the second hour after it. `passed` are the accounts whose check was accepted, in strictly rising order. Every account credited in the hour and not named is void. An hour that is skipped is void whole.
- At most `mining_lane` (4) mining items a block.

**What the kernel does with them** (decisions 66 to 68, 70 and 71, and the two rules proposed with 71).

| Rule | Where | Source |
|---|---|---|
| A minute's pool is divided equally among its accounts, rounded down; what rounding leaves is not minted | `mining::land` | 9.1; invariant 2 |
| An account that has passed a check is credited at once, in mined MINE that is bound and provisional (`Account::fresh`) | `mining::land` | Decision 68 |
| An account that has not passed a check waits: its share is credited when its hour's check passes, as bound mined MINE (`Account::mined`), and the account is made then | `mining::land`, `mining::settle` | Decision 71 |
| A passed check makes the hour's shares mined by work: `supply.mined` rises by them and the treasury is credited the same at that moment | `mining::finalize` | 9.1, 9.9; invariant 15 |
| A failed or missing check voids the hour: what had landed is taken back, first from the account's unchecked mined MINE, then from its checked mined MINE, then from what it won with unchecked MINE that hour. What is taken back is destroyed. What cannot be is the account's debt | `mining::settle` | Decision 68 |
| A debt is paid from the account's later shares before any lands, from bound mined MINE as it returns to the account (a buy-in given back, a stake coming home), and from winnings won with unchecked MINE | `mining::land`, `State::credit_mined`, `State::collect_debt`, `tables::pay` | Decision 68, "and its later shares" |
| Mined MINE, checked or not, is not ordinary MINE: no transfer, invite, swap, waiting swap or delegation can take it. It can be a buy-in at a public table and it can be staked | `ledger.rs`, `tables::enter`, `State::take_for_stake` | Decision 67; invariant 4 |
| What a public table pays is ordinary MINE. A private room takes no mined MINE | `tables::enter`, `tables::pay` | 9.1, "the table must be a public one" (proposed) |
| A stake gives mined MINE back as mined MINE | `staking.rs`, `Stake::bound` | Proposed with decision 71 |
| An account has in play, unchecked, no more MINE than it has had checked | `tables::enter`, `Account::in_play` against `Account::checked` | Proposed with decision 71 |
| What is won with unchecked MINE is kept with the hour's shares and becomes ordinary MINE when the hour in which it was won is final | `tables::pay`, `Share::held` | Decision 68, "nor anything won with it" |
| A fleet account's shares wait for the check and then go to the faucet and the bot pool, 2 to 1 | `mining::settle` | 9.2 |

**Supply through all of it.** `supply.unchecked` is what has landed and is not final; `supply.owed` is what voided shares could not give back, with what is kept back from later shares against it. `issued = genesis + mined + treasury_credit + unchecked + owed - burned`, and it equals the sum of every place MINE can be after every block. A false share adds nothing to the schedule: it came out of its minute's fixed pool, which is divided among whoever was named. The treasury is credited for what passed and for nothing else, so a voided share that got away exists without a counterpart in the treasury until an honest share pays for it.

**When a minute's list is fixed: settled by the node** (`docs/build/MINING-CHAIN.md`, section 2). An account claims each minute as a transaction, and the minute's list is the claims finalized before the minute's closing block, the first block at least five seconds after the minute's end. Execution hands the kernel the list in that block, and the hour's check in the first block of the third hour after, from the answers to the lot. Neither item is a transaction, and the kernel's interface did not change. Catch-up is gone, as decision 80 says.

## 13. The bot pool: every way MINE enters or leaves it, and in what order

One rule-bound account, `RuleAccount::Bots` (9.3; decisions 62, 64, 65 and 69).

| Flow | Direction | When | Bound |
|---|---|---|---|
| The treasury's shares for funded seats (8%) and project bots (2%) | In | When an hour is made final, while the pool is under its floor. At or over the floor the same MINE goes to what is held back | 10% of the hour's credit |
| A third of what the fleet mines | In | When an hour is made final | Decision 69 stops the treasury's credit only; the fleet's part is not stopped |
| A house seat's buy-in | Out | `Enter` by a bot key, into the held buy-in | The day's loss budget; the pool's balance |
| A house seat's buy-in given back, or its payment from a table's pool | In | `Leave`, a release, a table returned, a table paid | What the table held |
| The excess above the band's top | Out, to players | The day's payment, first | The pool's balance less its top, as the pool stood before the day's revenue |
| The band's first call on the closed days' staking revenue in MINE | In | The day's payment, second | All of the revenue under the floor, a part on a straight line inside the band, none at or over the top; never more than brings the pool to its top |

**The order within the day's payment** is the excess first and the first call second. The other order let revenue taken from stakers be paid out the same day; a security review found it and it is fixed, with `first_call` also capped at the gap to the top. So nothing taken from stakers is ever what the pool pays out: the excess is made only of what house seats won, what the fleet mined and what the treasury credited.

**Conservation.** Every flow moves MINE between the pool and one other place the supply invariant counts, and `check_block` holds the sum after every block. `Effect::PoolPaid { excess, paid }` is checked for `paid <= excess`, and `pay_excess` clamps whatever a rule returns to the excess and never pays a project key.

**The payout rule** is behind `payout::PayoutRule`, with two implementations, and `Params::pool_payout` picks one. The owner has not chosen.

| Rule | Who is paid | As | What one owner of many accounts draws (tests in `rules_pool.rs`) |
|---|---|---|---|
| `FaucetRule` (proposed by the island model) | The accounts the faucet's check has passed (the kernel sees the first grant) that finished a heat at a public table in the days paid, equally | A grant's bound MINE | Nothing for accounts that never passed the check. An equal part for each account it gets past it: six accounts beside two people drew six eighths of the excess, 39,700 MINE, for six heats that cost 0.12 MINE of rake. The rule is exactly as strong as the faucet's check, which is off the chain |
| `NetLosers` (the model's fallback) | The players of the days paid, each up to two fifths of what the pool has won from it net, scaled down alike if that passes the excess | Ordinary MINE | Never more than two fifths of what the pool took from them. A loss counts only as the account's share of what the house seats won at that table, less what it has won from them; what one account lost to another counts for nothing, with or without a house seat at the table |

**Two faults a security review found in this lane's first form of the pool, both fixed, each with tests that fail on the commit before the fix** (`rules_pool.rs`).

1. The rule for net losers counted a seat's whole loss whenever a house seat was at the table. A house seat being there does not show the loss went to the house: one account could lose to another of the same owner beside a house seat, be repaid two fifths by the pool, and the other keep the winnings. Now only what the pool itself won from an account counts, less what the account has won from the pool, and a repayment is capped at two fifths of that. `two_accounts_of_one_owner_are_never_repaid_more_than_the_pool_took_from_them`: a pair that passes 100 MINE between its accounts beside a house seat is repaid nothing if the house seat won nothing, and 20 MINE if the house seat won 50 from it.
2. The band's first call was added to the pool before the excess was paid out, so revenue taken from stakers could pass through to the payout in the same day. Now the excess is paid from the pool as it stood, and the first call is capped at the gap to the top. `the_pools_first_call_never_takes_more_than_brings_it_to_its_top` and `revenue_taken_from_stakers_is_never_paid_out_as_the_pools_excess`.

What the fix to the first cannot do: two accounts of one owner cannot choose which of them a house seat beats, but the pool repays the one that lost to it and not the one that won from it. Over many heats against a house seat that plays to win, a pair's repayments are two fifths of the losing account's net loss while the winning account's net gain is not set against them. The kernel cannot see that two accounts are one owner's. It is the same limit the design names for every rule that pays by account.

**What the table layer does not need to report.** The kernel attributes a loss to the house seats from what it already has: every seat's payee, buy-in and payment. Nothing new is asked of the table layer.

**Open, and said so in the design** (9.3): whether a public table may run without its house seats when the pool is low; what a house seat may lose in a day. The kernel keeps the daily budget as a parameter.

## 14. Guards proposed after a security review

None of these is the owner's. Each is a parameter with a value that switches it off, and each is marked proposed where it is defined.

**The incentive Embers.** GDD 9.5 defines the rule: "A kept newcomer is an account between its 30th and its 120th day that paid rake at a batched tier in at least three of the last four weeks. Its inviter is the account whose invite carried its first MINE... Each is paid Embers worth up to 50 buy-ins of the lowest tier for the day, at the pool's average price for the day, and its inviter a quarter as much again." The gap: nothing in it is in proportion to what the account paid, and the inviter may be the same owner. The design says as much in "What an owner of many accounts can still do", and the model's farms do not try it.

Measured in `rules_staking.rs`, on a window shortened to days 1 to 20 and one week of play: one owner's hub and eight accounts it invited, three heats each at the 10 MINE tier, once, 4.8 MINE of rake in all.

| | Drawn in eighteen days, in MINE at the pool's price | Against the rake paid |
|---|---|---|
| The rule as worded | 9,000 | 1,875 times |
| With the four guards | 4.8 | Exactly the rake |

| Guard | Parameter | Default |
|---|---|---|
| A newcomer is paid, over its life, at most a part of the rake it has itself paid | `newcomer_rake_cap_bps` | 8,000: with the inviter's quarter, an owner of both draws no more than the rake |
| A week counts toward "kept" only with a minimum of heats in it | `newcomer_week_heats` | 3 |
| An inviter is paid only if it played at a public table or staked on a day before the newcomer existed | `inviter_active_first` | true |
| The newcomers one account invited ask for at most a cap a day between them | `inviter_cap_buy_ins` | 200 lowest buy-ins |

What the guards cost an honest newcomer: at the default cap it is paid 0.8 of its rake, not 50 buy-ins a day. That is a rebate on rake under another name, which 9.5 rejects for a different reason (it pays whoever plays most). The owner has to choose between the two; the kernel has both, one parameter apart.

**The bot pool.** The two findings of section 13.

## 15. What the node must change

`node`, `table` and `gateway` are other lanes'. This lane did not edit them. `docs/build/patches/kernel2-node.patch` is the smallest change with which the workspace builds; it was applied to a copy and built there.

**All of this section is done**, by the join lane (`docs/build/JOIN.md`, sections 3 and 4): the patch is applied, every field below is under the state root with a test that holds it there, the node calls `apply_tracked`, the table layer reads `kernel.buy_in(tier)`, the eight tests are fixed, and blocks feed `Item::Minute`, `Item::Check` and `ChainInput::Notice`, the first two on a project operator's word and gated for it. The tables below are kept as the record of what was asked.

**Does not compile without the patch.**

| Site | Why | The patch |
|---|---|---|
| `node/src/describe.rs:108` | `Params::play_reward_bps` is gone: nothing is paid for rake | Describes `newcomer_cap_buy_ins` |
| `node/src/exec.rs:590-593`, `662-665`, `722-725` | `Revenue::play_today`, `play_closed`, `invite_today`, `invite_closed` are gone; `played_today` and `played_closed` are the day's keyed leaves now | Two maps where there were four |
| `node/src/exec.rs:301-327`, `chain_input` | `ChainInput::Notice` is a new variant | Encodes it |
| `node/src/local.rs:129` | An hour is final three epochs after it, not two: a bootstrap that closes epochs 0 to 2 needs genesis five hours back | `4 * HOUR` becomes `5 * HOUR` |

**Compiles, and is wrong until changed.**

| Site | What |
|---|---|
| `node/src/kcodec.rs`, `account` (268) | Does not write the new fields of `Account`: `mined`, `fresh`, `in_play`, `checked`, `debt`, `open_shares`, `play_week`, `play_weeks`, `week_heats`, `rake_paid`, `newcomer_drawn`, `active_day`, `lost_to_pool`, `won_from_pool`, `repaid`. They are not under the state root |
| `node/src/kcodec.rs`, `stake` (305), `hold` (316), `table` (325) | `Stake::bound`; `Hold::mined`, `Hold::fresh`; `Seat::mined`, `Seat::fresh` |
| `node/src/kcodec.rs`, `globals` (373) | `supply.unchecked`, `supply.owed`; `mining.landed`, `mining.pending`; `ladder`; `notices`; and the parameters a notice can change (`first_grants_a_day`, `daily_lights_a_day`, `bots_daily_budget`, `rake_places_bps`, `rake_stakers_bps`, `credit_keep_ppb`, `boost_extra_bps`), which are state now. `born` is an index of `accounts` and needs no leaf |
| `node/src/exec.rs`, `leaves` (555) and `leaf` (642) | `State::shares` is a new keyed collection and needs a leaf for each entry |
| `node/src/exec.rs:406`, `1159` and `update_root` (694) | Call `apply_tracked` and set the leaves it names; the walk of both states goes |
| `table/src/state.rs:875` | Reads `kernel.params.tiers`. After the ladder moves that is the opening buy-in: use `kernel.buy_in(tier)` |
| `node/src/exec.rs` and the mining lane | Nothing feeds `Item::Minute`, `Item::Check` or `ChainInput::Notice` yet |

**Tests of other lanes that fail with the patch applied, each because a rule changed.** Eight, in three files.

| Test | Why |
|---|---|
| `node/tests/exec.rs`: `eight_seats_play_a_heat_and_only_the_kernel_moves_money`, `a_buy_in_that_gets_no_seat_is_released_in_full`. `table/tests/smoke.rs`: `eight_ordinary_seats_play_a_whole_heat_of_roulette_and_the_pool_is_divided`. `table/tests/rules.rs`: `a_buy_in_that_waits_three_minutes_at_the_lowest_tier_is_released_in_full`, `a_division_the_kernel_refuses_returns_every_buy_in_in_the_next_block`, `a_stalled_chain_pauses_the_heat_and_a_gap_of_more_than_an_hour_returns_every_buy_in`, `a_fault_in_a_later_round_pays_by_the_standings_at_the_last_completed_round` | They fund players by mining and then read `Account::mine`. Mined MINE is now in `Account::mined` and a buy-in takes it from there; what a table pays is in `mine`. The tests must add the two |
| `table/tests/rules.rs`: `a_bot_is_never_seated_with_ordinary_mine` | Decisions 62 and 64: up to `house_seats_most` house seats sit beside anyone. Only a table kept waiting needs a grant's bound MINE beside it |

**Not breaking.** `apply` and `apply_in_place` are as they were. `Item::Mining(MiningClose)` is as it was, and credits bound MINE. The state's maps are `store::Map` and `store::Set` and read as the B-tree did: `get`, `iter`, `keys`, `values`, `len`, `contains_key`, indexing, and a `&Map` where a `&BTreeMap` is asked for. `RuleAccount::FundedSeats` is gone and `State::rule` has eleven entries; the node walks the array and names no account. `Effect::DayPaid` has `embers_newcomers` where it had `embers_play`, and `mine_pool`; `Refusal` has `BadNotice`, `BadMinute` and `BadCheck`; `Effect` has `MinuteLanded`, `Voided`, `PoolPaid`, `LadderMoved` and `Changed`. The node matches none of these by name.

## 16. What this lane decided where the design was silent

Each is marked in the code where it is defined. Any can be reversed.

1. **One list of accounts a minute**, sent at any time from the minute's close to the hour's check (section 12).
2. **A failed check takes back in this order**: unchecked mined MINE, checked mined MINE, winnings kept that hour. It does not reach into a stake: a stake leaves only by its notice or its lock (invariant 11). The debt waits for the stake to come home.
3. **What was won with unchecked MINE** is the part of the payment in proportion to the unchecked part of the buy-in, rounded up, and it is released when the hour in which it was won is final, since every hour that could have funded it is final by then.
4. **A buy-in takes** a grant's bound MINE first, then checked mined MINE, then unchecked, then ordinary. A stake takes mined MINE first, and gives its mined part back first.
5. **A mining share's standing instruction** can stake and cannot swap: the share is bound.
6. **The fleet's third is not stopped** when the treasury's credit to the pool is; and what the treasury does not credit is stored with what is held back, as 9.3 proposes.
7. **Inside the band** the first call falls on a straight line, as 9.3 proposes, and is capped at the gap to the top.
8. **A table kept waiting** is one with more than five house seats (`house_seats_most`), the largest minimum section 7 gives a game with a public table. The kernel does not know a game's own minimum. (This lane had it at three; the join lane found section 7 gives Roulette four and Lightning Roulette five.)
9. **The house seats' daily budget stays** as a parameter, at every tier. 9.3 leaves the bound open.
10. **The rule for net losers** looks only at accounts that played in the days paid, and counts as a loss only what the pool itself won from the account.
11. **The ladder**: the average is over mined minutes; a period with none moves nothing; it stops where the rake would not divide a buy-in exactly (fifteen moves from 1 MINE); buy-ins waiting in a lobby go back when it moves; a table seated before a move is paid at the buy-in it was seated at.
12. **A week** is seven days counted from genesis. A kept newcomer is judged at the moment of payment.
13. **A notice** is at most sixteen changes waiting, and the season's boundary is the node's to hold to. The parameters a notice can change are those of 10.6 that the kernel has: the counts of grants, the house seats' budget, the split of the unburned rake, the rake credits' fading and the play boost.
14. **The changed leaves** are found by keeping a copy of each value at its first change in a block. Under the model checker nothing is recorded.

## 17. The forward, and what it changed in the kernel

`forward.rs` (1,113 lines), GDD 9.5 and decisions 91 to 125. `docs/build/FORWARD-BUILD.md` has the rules whole, each safety property with its test, and each attack's figures; this section is what a reader of the sections above needs to correct them.

**The parameters choose the chain.** `Params::settled` is the forward and no Ember: the pool's, the bank's and the incentive Embers are zero, and `ForwardParams` has the maker's 30 million, the bank's 5 million and the rewards' 5 million of the first block's 100 million; the other 60 million go to `RuleAccount::MarketReserve`. Genesis also credits `RuleAccount::Investors` (300 million) and `RuleAccount::Team` (200 million); like every rule-bound account they have no key and no rule spends them yet. `Params::with_ember` is the chain of versions 0.3 to 0.8, kept so that the Ember's rules stay under their tests until they are deleted. `Params::check` refuses a chain with both or neither.

**What a block hands in** (section 1): `BlockInputs::seed`, 32 bytes that the node derives from the seed of the parent block's own view (`node/src/exec.rs`, `bank_draw`). The forward's bank draws its trade from it. All zero is no draw.

**The state** (section 2): `forward` (the open contract, its pot, the maker's pool and MINE, the bank, the day's sums, the last daily prices), `positions` (an account's shares), `settled` (contracts settled and not yet paid out), `rewards`. MINE can also be in the forward's pot, with the maker, with the bank, in a settled contract's reserve and in the rewards; `invariants::total_mine` adds them.

**A block, step by step** (section 3), with the forward:

| Step | What is new |
|---|---|
| 2, the clock | After the day's roll, `forward::clock`: the forward's days that closed (a day's price, then a staged settlement and the next listing, or a step of the floor, and the depth), then the bank's trade if this is the block after a multiple of `bank_blocks`. All of it before any item |
| 4, the end of incubation | After the last batch (which now moves nothing), `forward::end`: the open contract settles, and the maker's, the bank's and the rewards' MINE join the protocol's liquidity |
| 5, the beacon | Draws the hour of the day's payment and nothing else: the Ember's bank does not exist and the forward's bank is not on the beacon |
| 6, the items | `FwdOpen`, `FwdClose`, `FwdClaim` (below). `Swap`, `SetWaiting` and a transfer of Embers are refused with `EmberEnded` |
| 8, the day's payment | Rewards in MINE (`day::pay_rewards`): one part in 365 of what is unpaid, to kept newcomers and their inviters under the rake bound, nothing by stake. No Embers |
| 9, the batch | Nothing to clear |

**Items** (section 4):

| Transaction | Preconditions (refusal otherwise) | Effect |
|---|---|---|
| `FwdOpen { side, mine, least }` | A contract is open with a pool (`FwdShut`); not a project key (`NotAllowed`); `mine > 0` (`ZeroAmount`); it mints at least one set and a tenth of a MINE of them (`FwdTooSmall`); it gives at least `least` shares (`FwdUnmet`); the account holds the sets and the fee in ordinary MINE (`Insufficient`) | The fee (0.25% of the offer, rounded down) to the stakers' revenue; whole sets into the pot; the shares of the other side into the pool, and shares of `side` out of it so that its product does not fall; pairs the account then holds come back as MINE |
| `FwdClose { side, shares, least }` | As above; the account has the shares in the open contract (`FwdNoPosition`); the close takes out a tenth of a MINE or is the whole position (`FwdTooSmall`); it gives at least `least` MINE (`FwdUnmet`) | The most sets the pool's product allows come out of the pot; their MINE less the fee to the account |
| `FwdClaim` | The account has a position (`FwdNoPosition`) | What the forward owes it: a settled contract's payout, or the MINE between the floors after a step |

A session key needs the `trade` scope for all three; an opening counts the MINE offered, a close what the shares are worth at the better of the pool's price and the last day's, a claim nothing (`keys::price`). A passkey may send none (`owners::may_prompt`).

**Invariants** (section 8): `Breach::Forward`, from `invariants::check_forward` and `check_block`: the pot is the sets outstanding and what is owed; one Buy and one Sell share a set; the positions add up to the accounts' shares; a settled contract holds at least what it will pay; the pool has both sides or neither; the pool's product does not fall across a block but where the maker remade or deepened it; the floor does not fall within a contract; the rewards fall only by a day's payment. Tests: `rules_forward.rs`, `properties_forward.rs`, `forward_attacks.rs`, and the scripts of `properties.rs`, which now trade the forward. Proof: two harnesses on the payouts (`proofs/src/forward.rs`); conservation of the forward is not proven.

**After the review of 2026-11-13** (`FORWARD-BUILD.md`, sections 4 and 6.8). Section 4 above says a refusal changes nothing because every rule checks before it changes; the kernel still does not apply a transaction atomically. The forward alone does not rely on that: each of its steps runs inside `forward::guarded`, which keeps what the step may change, runs it with checked arithmetic (`Refusal::FwdFault` where a sum does not fit or goes below nothing), checks the forward's cheap invariants in every build, and puts everything back if the step refused or left one broken. A part of the clock that fails so is reported (`Effect::FwdFaulted`) and tried again in the next block. Other changes: a fourth transaction, `FwdPayOut { account }`, by which anyone has an account paid what the forward owes it; the fee goes to `forward.maker`, not to the day's revenue; depth is added a slice a block and a step is carried out only near the last closed day's price, after its mean has held 30 closes; `ForwardParams::open_ms` begins a test network's first contract at its start.

**The leaves** (`apply_tracked`, section 15): `Key::Forward` (the forward and the rewards), `Key::Position(account)`, `Key::Settled(contract)`.

**What remains of the Ember** is listed in `FORWARD-BUILD.md`, section 7: all of `market.rs`, the Ember's state, transactions, effects and invariants, none of which can hold or move an Ember on the settled parameters.
