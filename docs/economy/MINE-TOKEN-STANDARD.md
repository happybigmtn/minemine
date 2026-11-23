# MINE token standard for final genesis

> Final-genesis specification for token escrow. The standalone workspace predates this policy.

D-495 specifies a one billion MINE cap and one vote-escrow interface for MINE and account-bound product tokens. The table below describes the intended consensus behavior. See the [MINE genesis economy](MINE-EMISSION-V3.md) for supply and issuance.

| Operation | Consensus behavior |
|---|---|
| Lock | Move released, eligible principal into escrow for 1–60 months. One month is 30 days. Start earning at the next epoch. |
| Extend | Move expiry later, within 60 months from the effective time. |
| Start auto-extend | Hold the expiry 60 months ahead of consensus time and keep full weight. |
| Stop auto-extend | Set expiry 60 months from the effective time and let the weight decay. |
| Withdraw | Return principal to its owner on or after expiry. Product tokens remain account-bound. |
| Claim | Move settled fee proceeds to the position owner. This leaves the principal and its expiry intact. |

Weight is principal times remaining consensus time. For example, at equal principal a new 60-month lock starts with 60 times the weight of a new 1-month lock. Unreleased insider balances have zero eligible principal.

Every fee funds two pools. One half goes to owners who lock the originating product's token. One half goes to owners who lock MINE. Each epoch pays according to the opening weight snapshot. A pool with no weight carries its outstanding fees forward. Fee accounting retains the fee asset. Token locks neither absorb fees nor change their denomination.

Clients need the finalized epoch, the position's principal and expiry (or auto-extend), the epoch's total eligible weight, and the owner's claimable balances by fee asset. An expected share is position weight divided by total weight including that position. With no weights available, show the share as unavailable or use a labeled illustrative comparison.
