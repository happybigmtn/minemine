# MINE economy V2

> Prior economy design. The V3 specification supersedes this document for final genesis.

**22 November 2026.** One recommended design for the final genesis (D-419), with the parameter table in section 7. Analysis and proposal only: no chain code was changed. The simulation is `docs/economy/sim/mine_econ_sim.py`; every number below that is not a kernel constant comes from `docs/economy/sim/OUTPUT.md`.

Sources: the Grok research at commit `a84b4b36de` (`docs/research/token-economy-sustainability.md`, `sybil-faucet.md`, `legal-map.md`), `docs/build/MINING.md`, D-304 to D-307, and the kernel on `origin/main` at `44e038a31c` (`kernel/src/params.rs`, `mining.rs`, `day.rs`, `house.rs`, `tables.rs`, `art.rs`, `spot.rs`).

## 1. The decision

Adopt V2. It changes six things and keeps the rest.

1. **Mine a quarter as fast.** 62.5 MINE a minute instead of 250, with eras four times as long. The 150M cap stays.
2. **Pay the full pool only to a full crowd.** A minute's pool is split as if at least 36,000 accounts were mining. What a smaller crowd leaves is never minted.
3. **Make one share cost most of a phone-core minute:** 1,000,000 squarings, five and a half times today's work.
4. **Lock most of the treasury's credit.** The builders' liquid part falls from 50% to 10%.
5. **Release insider MINE only behind the burn.** Nothing for twelve months; after that, one investor or team MINE may leave for every two MINE burned.
6. **Burn half of every fee.** Tables already do this. Extend it to EDGE, SWAP, ART, MYTH, ODDS and MEME. The other half goes to holders through receipts that fade and can't be sold.

Kept: 1 billion MINE, the 30/30/30/10 split, the 150M mined cap, the 2% table rake with half burned, the 100M of house and pool backing, and the studio's 0% take.

![MINE circulating: today's schedule against V2](sim/float.svg)

| At month 24 | Thin demand | Base demand | Strong demand |
|---|---|---|---|
| MINE circulating, today as D-304 intends | 784.8M | 551.2M | 552.6M |
| MINE circulating, today's code (insider MINE can't leave) | 259.8M | 137.4M | 109.2M |
| MINE circulating, V2 | **30.0M** | **37.0M** | **30.6M** |
| MINE offered for sale over 24 months, D-304 / code / V2 | 537.4M / 205.3M / 7.1M | 500.2M / 237.6M / 90.2M | 395.4M / 229.6M / 83.9M |
| Outside money needed to hold the opening price, D-304 / code / V2 | $535,159 / $203,024 / $5,253 | $240,458 / $78,598 / $312 | $0 / $0 / $0 |
| Lowest price against the opening price, D-304 / code / V2 | 0.3% / 1.5% / 72% | 12% / 27% / 98% | 100% / 100% / 100% |
| Insider MINE released, D-304 / code / V2 | 543.9M / 0 / 0.3M | 543.9M / 0 / 19.3M | 543.9M / 0 / 17.1M |
| In month 24: MINE burned and locked, per MINE mined, V2 | 4.13 | 1.47 | 1.32 |

"Today as D-304 intends" treats vested investor and team MINE as liquid. "Today's code" is the kernel as it stands, where that MINE has no way out (section 2). The real schedule lies between the two until someone writes the exit rule. V2 writes it.

Circulating starts at 25M: the MINE the exit pools hold at genesis. Dollars are at the forward's opening quotation of 0.001 USDC a MINE, which is a unit of quotation. No USDC exists on chain.

## 2. What the code does today

The research described the schedule from the decision log. The kernel differs in four ways that matter.

- **Something does burn.** Every table pool pays a 2% rake and half of it is destroyed (`rake_burn_bps: 100`, frozen). Nothing else burns.
- **The treasury's credit is half liquid.** It equals what is mined. The eight rule-bound shares add up to 50%; the other 50% goes to the builders' account, "liquid at once" (`mining.rs`, `credit_treasury`).
- **Insider MINE vests but can't leave yet.** Investors and the team vest four MINE for every MINE mined, into `InvestorsVested` and `TeamVested`. No instruction moves MINE out of those accounts. The exit rule is unwritten, so V2 can write it without undoing anything.
- **Only six parameters can change after genesis** (`input.rs`, `Change`): the two faucet counts, the bot budget, the split of the unburned rake, and two staking numbers. Everything else waits for the upgrade path (H3).

So for each MINE a player mines, one more is credited to the treasury, with 78% of that liquid or paid out (builders 50%, validators 24%, faucet 4%), and four vest to insiders. The simulation runs today's schedule twice: with vested insider MINE liquid, as D-304 intends, and with it stuck, as the code stands.

**Checks on the model** (all pass): the first era mines exactly 75M in 208.3 days; month 24 reaches 135.975M mined and 543.9M vested; the V2 schedule sums to the 150M cap.

## 3. The model and its assumptions

A daily ledger of MINE over 730 days. It counts what is created, destroyed, locked and put up for sale. It doesn't forecast a price. The price column is only what one constant-product pool holding the genesis 25M would show.

Three demand cases. These are assumptions about people, chosen to bracket the outcomes.

| | Thin | Base | Strong |
|---|---|---|---|
| People mining and playing | 300, falling to 100 | 500, rising to 10,000 | 2,000, rising to 100,000 |
| Outside money buying MINE each month | $300, falling to $0 | $3,000, rising to $30,000 | $30,000, rising to $300,000 |
| Player-held MINE through tables each day | 5% | 25% | 50% |
| Player-held MINE through EDGE each day | 10% | 50% | 100% |
| Player-held MINE spent on MYTH, ART, ODDS, MEME each day | 0.5% | 2% | 5% |
| Share sold: miners / insiders / builders / validators | 60 / 60 / 60 / 80% | 30 / 40 / 50 / 70% | 20 / 25 / 40 / 60% |

Rented server farms are not an assumption. They enter while one more account pays for its core, at the costs measured in `MINING.md` section 8 (a 48-core machine at 15 cents an hour; 221 accounts a core at today's piece size). They sell everything they mine.

**A design passes if it holds in the thin case.** The base and strong cases show what happens when it works. Section 5 ends with break-even thresholds instead of forecasts.

## 4. Today's schedule, simulated

In the thin case the schedule puts 44.6M insider MINE and 11.2M mined MINE into circulation in the first month, against 25M of pool liquidity. Holding the opening price needs about $43,000 a month for seven months, then $21,000 a month to month 13. Without it the price falls to 0.3% of the opening price. Farms take 96% of what is mined.

In the base case play burns 259.7M MINE over two years, which is more than is mined. That doesn't save it: circulating MINE still reaches 551.2M, the price falls to 12% of the opening price on the way, and holding the price needs $240,458.

A holder-revenue chart would look healthy the whole time. In month 12 of the base case holders are paid at a 423% annual rate on circulating MINE while 16.9M net new MINE arrives that month. This is the error the research warns about.

The code as it stands is better only because insiders can't sell: 259.8M circulating in the thin case, a price at 1.5% of the opening, and $203,024 to hold it. Mining and the treasury's liquid credit are enough to break it without any insider MINE.

Today's schedule does burn more than it mines in the base and strong cases (1.9 times over two years). That figure misleads. The MINE being burned is the MINE insiders sold, bought cheaply by players. The measures that separate the designs are how much circulates and how far the price falls on the way.

## 5. Options, and what each is worth

Each option was simulated alone against today's schedule, and then removed alone from V2. MINE circulating at month 24:

| Change, applied alone to today's schedule | Thin | Base | Strong |
|---|---|---|---|
| Today, as D-304 intends | 784.8M | 551.2M | 552.6M |
| Today's code: insider MINE has no exit | 259.8M | 137.4M | 109.2M |
| Half of every fee burns | 711.5M | 398.6M | 475.4M |
| Tables burn 1.5% of the pool, not 1% | 773.1M | 486.9M | 507.7M |
| House keeps half its earnings until 80M | 750.5M | 539.6M | 545.3M |
| Quarter-speed emission | 400.6M | 297.9M | 286.7M |
| Full pool needs 36,000 miners | 241.8M | 551.2M | 552.6M |
| Builders' liquid credit 50% to 10% | 732.7M | 513.2M | 514.3M |
| One share costs 1,000,000 squarings | 783.6M | 551.1M | 552.6M |
| 12-month cliff, then 48 months linear | 409.4M | 269.6M | 241.1M |
| 12-month cliff, then one insider MINE per MINE burned | 264.3M | 214.7M | 176.7M |
| 12-month cliff, then one per two burned | 262.0M | 173.6M | 140.6M |

| V2 with one part changed | Thin | Base | Strong | What breaks |
|---|---|---|---|---|
| **V2, whole** | **30.0M** | **37.0M** | **30.6M** | |
| without the fee burn | 30.9M | 54.7M | 47.1M | Burn falls below half of mining in base (0.45) |
| without the house tiers | 30.2M | 43.5M | 35.4M | |
| without slower emission | 61.6M | 51.3M | 44.2M | Thin price falls to 17%; base needs $59,021 |
| without the full crowd | 110.1M | 37.1M | 30.6M | Thin price falls to 6%; needs $80,456 |
| without the builders' cut | 30.8M | 53.7M | 48.7M | |
| without the longer piece | 74.0M | 37.1M | 30.6M | Thin price falls to 13%; needs $47,469 |
| without the burn gate (cliff only) | 51.7M | 194.8M | 217.7M | 261M insider MINE released; base price falls to 18% |
| without the cliff | 30.5M | 49.3M | 49.3M | Insiders sell from day one |
| with tables burning 1.5% | 30.1M | 36.0M | 29.7M | Gains 1M; not adopted (section 6.4) |

**What the evidence picks.**

- **Vesting is the largest lever.** Insider MINE is two thirds of everything today's schedule creates. A plain cliff-and-linear schedule still releases 149.6M by month 24 whether or not anyone is playing. The burn gate ties release to the economy working: 0.3M in the thin case, 19.3M in the base case.
- **One for two, not one for one.** At one for one, insiders take back all the burn and circulating MINE reaches 54.4M in the base case. At one for two, half of every burn stays destroyed. One for four gives 29.9M and was not chosen: it releases 9.1M of 600M in two good years, which stops being a holding at all.
- **The full crowd and the longer piece only matter when demand is thin,** and that is the case that has to pass. Together they set a floor: a rented core can't mine at a profit below about 0.00075 USDC a MINE, three quarters of the opening price. Below that the farms switch off and minting falls to what real phones do. In the thin case V2 mints 5.5M in two years, not 136M.
- **Slower emission matters in every case.** It also slows insider vesting, because vesting follows mining.
- **The house tiers are the weakest part** (6.5M in the base case). They stay because they cost nothing, need no code, and follow the research's third point: refill the house before anyone is paid.

**Break-even, base demand.** The grid in `OUTPUT.md` section 5 scales play against the base case. V2's net issuance turns to zero or below by month 8 once play is at least half the base case: an eighth of player-held MINE through tables and a quarter through EDGE each day. Below that it never turns, but circulating MINE stays under 79M even at a tenth of base play with insiders selling everything they may. Today's schedule turns in month 22 at full base play and holds 518M by then.

## 6. V2 in detail

### 6.1 Emission

`epoch_pool` 1,250 MINE and `halving_epochs` 60,000. That is 62.5 MINE a minute, 90,000 a day at most, halving every 833 days. Twice the first pool times the era is still exactly 150M, which `Params::check` requires. Month 24 has mined at most 65.7M, against 136.0M today.

**Full crowd, 36,000.** Each account's share of a minute is `pool / max(accounts, 36,000)`. With 1,000 accounts mining, the minute mints 2.8% of its pool. The rest is never minted, and the era clock runs on. This extends a rule the kernel already has: "a minute nobody mined mints nothing… supply can only fall short." Insider vesting shrinks with it, because vesting is a share of what was mined.

An account that mines every minute of a day earns at most 2.5 MINE in the first era. Today 500 beta accounts would split 360,000 MINE a day, 720 each. That early windfall is what Hamster Kombat and Axie paid, and it goes mostly to whoever runs the most accounts.

**The piece.** 1,000,000 squarings, against 180,000 today. On the `MINING.md` stand-ins that is 33 seconds of a mid-range phone core and 50 seconds of a low-end one, so the slowest phone can still finish one piece a minute. A full minute on the mid-range phone would lock the low-end phone out. A server core then serves about 40 accounts, not 221. The sybil lane must remeasure on real phones and size the piece so the slowest supported phone needs about 50 seconds. The cost to players is real: mining takes most of a core while the app is open, and ten minutes of catch-up covers 18 minutes, not 100.

**The crowd size follows from the piece.** 36,000 is the crowd at which one share (0.001736 MINE) pays for a rented core only above 0.00075 USDC a MINE. If the phone measurement changes the cost of an account-minute, set `full_crowd = pool a minute × 0.75 × opening price ÷ cost of an account-minute`. The simulation's sweep (`OUTPUT.md` section 6) shows what the size buys in the thin case: 110.1M circulating with no rule, 84.4M at 5,000, 41.2M at 20,000, 30.0M at 36,000.

### 6.2 The treasury's credit

The credit still equals what is mined; the kernel's invariant is untouched. `held_back` rises from 3% to 43%, so the builders' liquid remainder falls from 50% to 10%. Nothing in the kernel pays out of `HeldBack`, so it is a lock until an upgrade gives it a rule. Validators, the bench, evidence, the faucet, the bots and the market reserve keep their shares.

### 6.3 Investors and team

The allocations stay at 300M each and keep vesting in lockstep with mining. V2 adds the missing exit rule:

- no MINE leaves `InvestorsVested` or `TeamVested` for the first 26,280 epochs (365 days);
- after that, the total that has ever left both accounts is at most half of the MINE burned since that day;
- the two groups share each release equally.

![V2: MINE burned against insider MINE released](sim/burn-gate.svg)

**It can't be gamed.** An insider can push fees through a book to raise the burn. Each MINE of fee burns half a MINE and unlocks at most a quarter. The simulation checks the worst case, an insider who owns the whole insider class and every holder receipt in the book: half a MINE unlocked for each MINE it costs. The gate counts burns only. Locks are not counted, because a lock can be released.

**What is never released stays locked.** In the base case 19.3M of 600M has left after two years. That is the intent. The research's fifth point stands: a team paid in MINE gets paid only if MINE has outside buyers, and this rule lets it sell only behind them.

### 6.4 Sinks

**Half of every fee burns.** Tables already work this way, and the rule is frozen: "the rake is 2% with half burned." V2 makes it the rule for every book.

| Book | Fee today | Today it goes to | V2 |
|---|---|---|---|
| Tables (RAKE) | 2% of the pool | 1% burned, 0.5% validators, 0.5% stakers | unchanged |
| EDGE | the house's daily earnings, by tier | the house, then EDGE holders | the house, then half burned, half to receipts |
| ART | 5% of a mint, a burn or a resale | ART holders | half burned, half to receipts |
| SWAP spot | the holders' part of the swap fee | the drop's holders | half burned, half to receipts |
| NDF and PERP | 0.25% and the house's fee income | the pool, PERP holders | half burned, half to the pool or receipts |
| MYTH, ODDS, MEME | all digital revenue | holders | half burned, half to receipts |

**The EDGE house keeps more.** `tier2_from` 40M and `tier3_from` 80M. At its 40M backing the house keeps half of what it earns until it holds 80M, and that capital is locked by rule. Today it pays everything out from the first day. The 40M EDGE backing and 35M PERP backing are already rule-bound; they need no further lock.

**Not chosen:** a higher table burn. Burning 1.5% of the pool and halving the validators' and stakers' parts was simulated: it takes 1M off V2's circulating MINE in the base case. That is not worth unfreezing the rake rule or cutting what pays for places and rewards locking.

### 6.5 Holder payouts

Paying holders in MINE mints nothing. The fee was already paid in MINE. What mints is the unit that carries the claim: one EDGE per MINE of expected take, PERP on a loss, MYTH on a spend, each sellable in a spot pool (D-307). The research and the legal map agree on this point: a sellable claim on a shared flow is a wage token, and it is the securities fact.

V2 turns each book's units into **receipts**:

- earned only by paying that book's fees;
- bound to the account, with no spot pool and no transfer;
- fading by half every 365 days, the rule rake credits already follow (`credit_keep_ppb: 998,102,795`);
- weighting the holders' half of that book's fees.

A receipt pays the people who play now. It can't be bought, so nobody is sold a share of the house. Fading keeps the count level, so new play is not paid less each year. This revisits D-307's EDGE, RAKE, MYTH and PERP spot pools: they don't open. The 10M of `spot_liquidity_mine` stays in the `Liquidity` account for pairs that are not claims on a fee. Counsel still has to classify a receipt; non-transferable is the safer starting fact, and the simulation doesn't depend on the answer.

**Show net, never gross.** The CHAIN book should draw one instrument: MINE created each day (mined, credit, insider release) against MINE burned and locked. In the V2 base case the gross payout rate at month 24 is 90% a year and the rate net of new MINE is 48%. Both come from the play assumptions and neither is a promise. No page should call either a yield.

### 6.6 Starter grant and the cost of a share

The sybil research is followed as written: one small capped gift per account, no identity gate, and the work as the price.

- **Grant:** 1 MINE, 500 a day. Daily light: 0.1 MINE, 2,200 a day. That is twenty times smaller than today, because a full day's mining is now worth at most 2.5 MINE and a 20 MINE gift would be eight days of it. With the lowest table at 0.1 MINE the grant is ten buy-ins.
- **Share cost:** section 6.1.
- **Bound winnings** (for the sybil lane to settle): winnings from a bound buy-in stay bound until the account has one checked hour of its own mining.

**The faucet now fills from the crowd, not the fleet.** Today the project's fleet (ten accounts at most) mines most of the early pool and seeds the faucet and the bot pool. Under the full-crowd rule ten accounts earn 25 MINE a day, so the opening thresholds have to come down and the faucet lives on its 4% share.

| Accounts mining | Minted a day | Faucet receives a day | Bot pool receives a day | Faucet opens (200 MINE) | Tables open (250 MINE) | 1 MINE grants it can fund a day |
|---|---|---|---|---|---|---|
| 300 | 750 MINE | 30 MINE | 75 MINE | day 7 | day 4 | 30 |
| 1,000 | 2,500 MINE | 100 MINE | 250 MINE | day 2 | day 1 | 100 |
| 36,000 or more | 90,000 MINE | 3,600 MINE | 9,000 MINE | within two hours | within an hour | 500 (the cap) |

A beta that invites more than a tenth of its crowd each day outruns the faucet. If the rehearsal wants more room, move share from `held_back` to `faucet`: each 100 bps adds 0.025 MINE a day for every account mining.

### 6.7 What V2 doesn't fix

- **Farms still take most of the mining whenever MINE is worth more than a core.** In the model they take more than 90% in every case under either design. An open door has this property. V2 makes it cost them five and a half times more, stops them below the floor price, and keeps emission small against the burn so that what they sell is absorbed.
- **Nothing holds a price with no buyers.** In the thin case V2 still falls to 72% of the opening price. It doesn't fall to 0.3%.
- **Circulating MINE still grows a little in the good cases:** 1.25M a month at month 24 in the base case, on 37.0M. Burned and locked MINE is 1.47 times what is mined that month, but mining is not the only source: the liquid credit and the insider release add to it. With no insider release at all it would still grow by 0.36M a month. The first halving falls in month 28.
- **The 0% take leaves the studio without a chain income.** The builders' 10% is at most 9,000 MINE a day, about nine dollars at the opening price. The studio's costs are met off chain, as the owner has said they are. No take is added.

## 7. Genesis parameter table

**When** is one of:
- **Genesis**: fixed in the genesis file or the kernel build; changing it later takes something from someone, or the kernel has no way to change it.
- **Change**: one of the six on-chain changes that exist today.
- **Upgrade**: can ship through the upgrade path (H3) after genesis without harm, for the reason given.

### 7.1 Existing fields, new values (`Params::settled`, no code change)

| Field | Today | V2 | When |
|---|---|---|---|
| `epoch_pool` | 5,000 MINE | **1,250 MINE** | Genesis |
| `halving_epochs` | 15,000 (208.3 days) | **60,000 (833.3 days)** | Genesis |
| `treasury_shares.held_back` | 300 bps | **4,300 bps** | Genesis |
| builders' remainder (implied) | 5,000 bps | 1,000 bps | Genesis |
| `house.tier2_from` | 13,333,334 MINE | **40,000,000 MINE** | Genesis |
| `house.tier3_from` | 40,000,000 MINE | **80,000,000 MINE** | Genesis |
| `first_grant` | 20 MINE | **1 MINE** | Genesis |
| `daily_light` | 2 MINE | **0.1 MINE** | Genesis |
| `tiers` | 1, 10, 100, 1,000 MINE | **0.1, 1, 10, 100 MINE** † | Genesis; the ladder moves it by formula after |
| `faucet_opens_at` | 144,000 MINE | **200 MINE** † | Genesis |
| `tables_open_at` | 72,000 MINE | **250 MINE** † | Genesis |
| `min_new_account` | 1 MINE | **0.1 MINE** † | Genesis |
| `allowance_step` | 30 MINE | **3 MINE** † | Genesis |
| `bots_daily_budget` | 7,200 MINE | **1,800 MINE** † | Change |

Every value above was read against `Params::check` and passes: the house tiers are in order; the treasury's shares total 9,000 bps; twice the pool times the era equals the cap; each tier is ten times the one below; both grants are whole multiples of the lowest tier.

† Not simulated. These follow from the smaller emission by the arithmetic in section 6.6 and from a person's day of mining falling to 2.5 MINE at most. The genesis rehearsal must confirm each on a running chain.

### 7.2 New rules (kernel code)

| Rule | Value | Where | When |
|---|---|---|---|
| `full_crowd` | **36,000 accounts** | `mining::land`: divide the minute's pool by `max(n, full_crowd)` | **Genesis.** Without it the first weeks mint the whole pool to a handful of accounts. |
| Mining piece | **1,000,000 squarings** (50 s of a low-end phone core; remeasure) | the delay and mining crates, the browser and Android miners | **Genesis.** Owned by the sybil lane. |
| `fee_burn_bps` | **5,000** | `house.rs` close (holders' part), `art.rs` pool fees, `spot.rs` holder fee, `forward.rs` and `perp.rs` fees, `biz.rs` holder revenue | **Genesis** if the rehearsal can carry it. Otherwise the first upgrade, before any book pays real value. Cutting a holder's share later is a taking. |
| `insider_cliff_epochs` | **26,280** (365 days) | a new claim instruction for `InvestorsVested` and `TeamVested` | **Upgrade**, before month 12. Until it ships nothing can leave those accounts, which is the safe state. Publish the rule at genesis. |
| `insider_release_bps` | **5,000** of MINE burned after the cliff | the same instruction; snapshot `supply.burned` at the cliff epoch | **Upgrade**, with the line above. |
| Receipts | EDGE, PERP, MYTH and RAKE units not transferable; fade by `credit_keep_ppb`; no drop-token spot pools | `spot.rs` (don't seed), `house.rs`, `biz.rs` | Not seeding the pools: **Genesis.** Fading: **Upgrade.** |
| Bound winnings | bound until one checked hour of the account's own mining | `tables.rs` (revises decision 150 for grants) | **Upgrade.** Owned by the sybil lane. |

### 7.3 Confirmed unchanged

| Field | Value |
|---|---|
| `all_mine` + `house.allocation` | 960,000,000 + 40,000,000 MINE |
| `investors_mine`, `team_mine` | 300,000,000 MINE each, lockstep vesting |
| `mined_cap` | 150,000,000 MINE, with an equal treasury credit |
| `perp_house_mine`, `pool_mine`, `spot_liquidity_mine`, `mm_guard_mine` | 35M, 10M, 10M, 5M |
| `rake_burn_bps`, `rake_places_bps`, `rake_stakers_bps` | 100, 50, 50 |
| `swap_fee_bps` | 25 |
| ART mint, burn and resale fees | 500 bps each |
| `first_grants_a_day`, `daily_lights_a_day` | 500, 2,200 |
| `credit_keep_ppb` | 998,102,795 (half in 365 days) |
| `epoch_ms`, `minutes`, `day_epochs`, `credit_after_epochs` | 1,200,000, 20, 72, 2 |
| the other treasury shares | places 2,000, bench 400, funded seats 800, evidence 500, faucet 400, bots 200, market reserve 400 |
| studio take | 0% |

## 8. The studio's holding: 20% or 30%

The brief says the studio holds 20%. That was the owner's line of 19 November. D-304, revised on 20 November, sets the team at 30%, and the kernel has `team_mine` at 300M. V2 uses 30%.

The evidence doesn't ask for a smaller holding or a studio take. Its warning is against release that outruns demand, and the size of the allocation was never the issue. V2 keeps the holding, keeps 0%, and changes only when the MINE can leave.

## 9. Work this hands on

- **Genesis lanes (C1, H3, rehearsal):** apply 7.1; build `full_crowd`; carry `fee_burn_bps` if it fits; update the checks in `ops/health/post_regenesis_check.py` that assert today's numbers.
- **Sybil lane:** measure real phones, set the piece and confirm `full_crowd` by the formula in 6.1; settle bound winnings.
- **Legal pack:** put the receipt (non-transferable, fading, paid in MINE from half of a book's fees) to counsel alongside the transferable token it replaces.
- **Copy and brand:** "250 MINE a minute" becomes "up to 62.5 MINE a minute"; the CHAIN book gets the created-against-burned instrument.
- **Decision log:** this revisits D-304 (release rule and treasury split only) and D-307 (drop-token spot pools).

## 10. Reproducing

```
fleet-run --light -- python3 -I docs/economy/sim/mine_econ_sim.py --check
```

The script is deterministic. `--check` recomputes and compares with the committed `OUTPUT.md`, and prints its SHA-256.
