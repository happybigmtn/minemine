# Validator sets and term changes

Public edition of the validator design. The stage names describe intended changes in set composition. This document specifies protocol roles and verification evidence.

## Consensus and randomness

Simplex uses a threshold BLS scheme with a verifiable randomness output. Ed25519 identifies each participant and authenticates network traffic. The group key belongs to a validator term. An individual share stays with its validator.

For a set of seven, a five-validator quorum can certify a block and two validators can be unavailable. A larger set changes the number of seats required to form and withhold a quorum. Operator independence matters even when the quorum ratio stays the same.

| Step | Artifact | What a verifier checks |
| --- | --- | --- |
| Genesis | Chain identity, initial set and group public key | Pin the manifest and initial anchor independently |
| Ceremony | Dealer or distributed key generation transcript, as applicable | Recompute the public output for the selected ceremony |
| Handoff | Old term certificate and new quorum attestations | Verify both sides and the effective height, in order |
| Live term | Finalized blocks and state roots | Check the certificate under the accepted term key |
| Restart | Certified snapshot and finalized suffix | Check the snapshot and replay the suffix |

## Operator independence

The design progresses from an initial known set through Spread, SharedKey, Minority and Open. A transition can change the number and independence of operators or where custody for shares sits. Publish composition and concentration as aggregate properties. Validate every handoff from the pinned genesis and keep the address ownership of protocol participants private.

Separate each share's signing process and encryption key from the other shares. Rehearse loss and recovery with a new term where the network can still reach quorum. Treat backups as sensitive because they contain key shares. Record release hashes and chain checkpoints for reproducible audits.

## What a watcher verifies

A watcher uses the initial anchor and the handoff sequence to learn each term's public key. It accepts a state root from a certified block, then checks a leaf or absence proof against that root. It can check messages, certificates and the declared set. Administrative independence needs its own evidence because a key proves signing authority, not who operates a machine.

The extracted local node uses generated test identities and test shares. See the [local network and verification guide](../../site/operate.html) and the code in `registry/src/handoff.rs`, `node/src/dkg.rs` and `light/src/light.rs`.
