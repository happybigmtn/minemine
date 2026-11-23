# MINE genesis economy V3

> Final-genesis specification. The standalone workspace predates this policy. Read these figures as launch rules to implement and verify.

D-495 governs final genesis. This document specifies the proposed launch rules. Spend-proportional emission remains deferred. The [V2 economy](MINE-ECONOMY-V2.md) describes the prior design.

## Supply and allocations

Keep MINE capped at **1 billion**. Use the following genesis split.

| Allocation | Share | MINE | Release |
|---|---:|---:|---|
| Mining and faucet | 15% | 150,000,000 | Verified mining and bound grants |
| Investors | 30% | 300,000,000 | Cumulative release as public MINE is paid |
| Team | 30% | 300,000,000 | Same rule as investors |
| Ecosystem | 15% | 150,000,000 | Accrues in protocol custody as public MINE is paid |
| Market and game backing | 10% | 100,000,000 | Ring-fenced capital with the market genesis limits |

V2 assigned 30% to public mining plus its matching treasury credit. Keep the treasury's half as an explicit ecosystem allocation with separate accounting. Preserve the investor and team terms and the backing the launch markets need. Keep the ecosystem allocation in protocol custody until its disbursement rules are approved.

Record `public_paid` from finalized mining and faucet payments. Count a faucet payment once, when the recipient is credited. The prepaid faucet balance belongs to the public allocation. For each insider group and the ecosystem allocation, the cumulative release ceiling is `floor(allocation × public_paid / 150,000,000 MINE)`. Subtract the cumulative amount already released to find the next release. A payout from a released vault has no effect on that counter. Locked insider allocations, ecosystem custody and market backing have zero eligible stake.

## Mining and the faucet

Reserve **4.86 million MINE** for the faucet and **145.14 million MINE** for mining. Use the existing 20-minute epoch and 62.5 MINE per minute opening ceiling. Halve the ceiling every 60,000 epochs. Unused minute capacity expires. At full use, clip the last payout to the mining allocation still available. Never recalculate the ceiling upward when participation is low.

Use verified mining once per account per minute and divide by the greater of 36,000 and the total eligible weight that minute. Use weight 1 at first and 1.10 after verified mining on at least seven distinct UTC days in the previous 30 days. Faucet claims and trade volume confer zero activity weight. Cap verified mining at **1.75 MINE per account per UTC day**, with the cap applied as a uniform per-minute maximum so that 1,440 qualifying minutes cannot exceed it. Use integer ledger units and round account payouts down. Apply the cap before crediting the account. Unchecked and replayed work grant zero activity credit.

A qualifying new account receives 20 bound MINE. An eligible account can claim again 24 hours after its last successful grant or refill. The payment is `max(0, 20 MINE − eligible spendable balance)`, including unspent bound MINE. Keep the existing caps of 500 starter grants and 2,200 refills per UTC day. At the maximum payment these require 54,000 MINE per day. The reserve guarantees funding for **90 days at those caps**. Eligibility and graduation follow the sybil-hardening lane. A successful grant exhausts that account's slot for 24 hours. An empty claim consumes neither a slot nor funds. Publish the reserve left and aggregate caps. Continued refills after the first 90 days depend on the reserve remaining.

With sustained activity, one account earns up to 10% more per qualified minute before the cap. The cap limits a farm's revenue per account. Splitting work among accounts can still raise aggregate proceeds when the cap binds, and mature accounts can earn the same boost as other miners. Faucet checks and the cost of verified work still matter. The simulation reports the compute margin at a reference quote and its break-even price.

## Fees and vote escrow

Every fee routes 50% to the token for the originating product and 50% to MINE. Keep the buckets keyed by fee asset and product. Net trading proceeds, returning collateral, and principal redemptions are distinct from fees. Match fees from every source, including RAKE, EDGE, MYTH, ODDS, MEME, ART, SPOT, PERP and NDF. Shared markets need an explicit asset-to-product assignment at genesis. A route without a product assignment must refuse fee-bearing operations before debiting the payer.

Use one escrow implementation for every eligible token. A position carries its owner, token, principal and either an expiry or auto-extend. Lock from 1 to 60 months, with a 30-day month. Measure weight as principal times remaining consensus time, with a shared unit for every position in the pool. Divide by one month only for display. This gives exact decay and a fresh 60-month position has 60 times the weight of a fresh 1-month position with equal principal. Auto-extend gives 60 months of weight. Turning it off sets expiry to 60 months from that boundary. Unlock principal only on or after expiry. Apply new locks and lock changes to the next epoch snapshot. Tokens return to their original owner, and product tokens remain account-bound and non-buyable.

Settle using deterministic epoch boundaries and the eligible positions at the opening snapshot. Keep a bucket pending when it has zero eligible weight. For each bucket calculate `floor(bucket × position_weight / total_weight)` with wide checked arithmetic. Keep the undistributed whole units in that bucket for the next epoch. Alternate which side receives an odd unit for each product and fee asset so cumulative allocations stay within one ledger unit of each other. Use a claimable balance so retries cannot pay one epoch twice. No fee is destroyed. Separate token redemption and fee accounting so removing fee burns never changes ownership semantics.

For example, with 120 MINE of fees and two equal deposits in each pool at 1 and 60 months, each pool receives 60 MINE. At the opening snapshot the 1-month lock earns about 0.984 MINE and the 60-month lock earns about 59.016 MINE. The shorter lock's weight falls over time.

## Genesis implementation gates

- Commit the allocation, mining schedule, faucet reserve and fee routing to the genesis rules and network identity. Replay earlier networks under their original rules.
- Reconcile each kernel fee payer with its product bucket, MINE bucket and final claim. Verify both zero-weight queues and remainder conservation.
- Verify the node, gateway and indexer agree on finalized stake positions, pending fees and claims. Confirm neither the faucet prepayment nor an insider withdrawal advances the release counter twice.
- Verify product escrow preserves the bound transfer rules. Reject unreleased allocations and enforce the earliest unlock at consensus time.
- Show the same fee split and lock data in each client surface. A reference calculation needs a preview mark until the live route supplies epoch weights.
