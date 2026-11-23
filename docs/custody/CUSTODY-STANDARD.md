# MINE custody standard

Protocol integration reference for a custody provider. The proposed native quorum account and protocol administration queue require a release that implements those rules. Confirm the supported features against the pinned source and network manifest before accepting deposits.

| Area | What a custodian checks |
| --- | --- |
| Network | Anchor, chain ID, network precision and address type |
| Signing | Exact chain-framed transaction bytes, inclusive expiry, nonce and signing authority |
| Finality | Term handoffs, threshold certificate, accepted block digest and state root |
| Settlement | Execution receipt, verified movement, expected denomination and destination |
| Recovery | Continuity from the last accepted height and an auditable recovery or rotation procedure |

## Addresses and authority

A direct Ed25519 account address is the 32-byte public key. Sign the full chain-framed message with pure Ed25519. A P-256 passkey account derives its address from the protocol tag and compressed public key. It checks the full WebAuthn assertion, including the challenge, relying party and origin.

The proposed custody account derives an address from its initial quorum configuration. It keeps that address through quorum rotation. Independent members approve exact proposal digests. A transfer or configuration change requires its declared threshold and can execute only within its approved window. Keep the initial configuration, current quorum and proposal history in the audit record. Read the certified custody state before authorizing an operation on a network with native quorum support.

## Deposit and withdrawal evidence

1. Obtain the network's genesis anchor through a trusted release channel.
2. Decode the exact transaction and verify network, destination, asset, amount, nonce and expiry before signing.
3. Treat the gateway's submission reply as intake. Record a movement only after verifying its successful execution and certified state.
4. Deduplicate posting by network, transaction ID and movement position.
5. Keep the transaction, accepted height, block digest, certificate and state proof. If a gateway can no longer fill a gap, resume crediting after continuity is verified against an archive.

Decode with the released codecs in `node/src/types.rs`, `node/src/codec.rs` and `node/src/wallet.rs`. Reconcile transfers against verified balances and keep signing keys separate from the watcher. Test signing and recovery on an isolated network before use with funds. See the [verification guide](../../site/operate.html#verify) and [token escrow specification](../economy/MINE-TOKEN-STANDARD.md).
