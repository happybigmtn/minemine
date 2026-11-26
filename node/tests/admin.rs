use mine_kernel::{ArtAdmin, ChainInput, Change, GameId};
use mine_node::{
    admin::{
        Call as Admin, Event, Phase, Proposal, Queue, Release, ADMIN_DELAY_MS, LEAF_KEY,
        RULES_NOTICE_MS,
    },
    exec::{Note, Outcome},
    local::Local,
    sim::Sim,
    types::Call,
};

fn sim() -> Sim {
    let mut sim = Sim::new(Local {
        validators: 4,
        players: 8,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 200,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: Vec::new(),
        house_min: false,
        window_ms: None,
    });
    sim.check_root = true;
    sim
}

fn send(sim: &mut Sim, elapsed: u64, calls: &[(usize, Admin)]) -> Outcome {
    let keys: Vec<_> = calls.iter().map(|(i, _)| sim.local.admin_key(*i)).collect();
    let txs = sim.sign(
        keys.iter()
            .zip(calls)
            .map(|(k, (_, c))| (k, Call::Admin(c.clone())))
            .collect(),
    );
    for tx in &txs {
        assert_eq!(mine_node::types::Tx::decode(&tx.encode()), Some(tx.clone()));
    }
    sim.block(elapsed, txs)
}

fn action(sim: &Sim, action: ChainInput) -> Proposal {
    Proposal {
        serial: sim.chain.admin().next_serial(),
        expires_ms: sim.time_ms + ADMIN_DELAY_MS,
        action,
        release: None,
        emergency_reason: None,
    }
}

fn has(outcome: &Outcome, id: [u8; 32], event: Event) -> bool {
    outcome.notes.contains(&Note::Admin { id, event })
}

#[test]
fn pause_waits_for_distinct_quorum_and_finalized_day_then_executes_once() {
    let mut sim = sim();
    let game = GameId(mine_kernel::house::CASINO_FIRST);
    let bit = mine_kernel::house::game_bit(game).unwrap();
    assert_ne!(sim.chain.kernel.house.games & bit, 0);
    let proposal = action(&sim, ChainInput::HouseGame { game, on: false });
    let id = proposal.id();
    let out = send(
        &mut sim,
        200,
        &[(0, Admin::Propose(Box::new(proposal.clone())))],
    );
    assert!(has(&out, id, Event::Proposed));

    let outsider = sim.local.validator_key(0);
    let txs = sim.sign(vec![(&outsider, Call::Admin(Admin::Approve(id)))]);
    assert_eq!(sim.block(200, txs).receipts[0].why, "admin/not-a-member");
    let out = send(
        &mut sim,
        200,
        &[(0, Admin::Approve(id)), (1, Admin::Approve(id))],
    );
    assert_eq!(out.receipts[0].why, "admin/duplicate-vote");
    assert!(out.receipts[1].ok);
    assert_eq!(sim.chain.admin().entries()[&id].phase, Phase::Voting);

    let out = send(&mut sim, 200, &[(2, Admin::Approve(id))]);
    let ready = sim.time_ms + ADMIN_DELAY_MS;
    assert!(has(&out, id, Event::Queued));
    assert_eq!(
        sim.chain.admin().entries()[&id].phase,
        Phase::Waiting(ready)
    );

    let restored = sim.chain.restore(&sim.chain.state_bytes()).unwrap();
    assert_eq!(restored.root(), sim.chain.root());
    let (leaf, proof) = restored.prove(LEAF_KEY);
    proof
        .verify(&restored.root(), LEAF_KEY, leaf.as_deref())
        .unwrap();
    let leaf = leaf.unwrap();
    assert_eq!(Queue::decode(&leaf).unwrap(), *sim.chain.admin());
    sim.chain = restored;

    let out = sim.block(ADMIN_DELAY_MS - 1, vec![]);
    assert!(!has(&out, id, Event::Executed));
    let out = sim.block(1, vec![]);
    assert!(!has(&out, id, Event::Executed));
    assert_ne!(sim.chain.kernel.house.games & bit, 0);
    let out = sim.block(1, vec![]);
    assert!(has(&out, id, Event::Executed));
    assert_eq!(sim.chain.kernel.house.games & bit, 0);
    assert!(sim.chain.admin().entries().is_empty());

    let out = send(
        &mut sim,
        1,
        &[
            (0, Admin::Propose(Box::new(proposal))),
            (1, Admin::Approve(id)),
        ],
    );
    assert_eq!(out.receipts[0].why, "admin/bad-serial");
    assert_eq!(out.receipts[1].why, "admin/not-pending");
}

#[test]
fn emergency_is_published_and_waits_for_24h() {
    let mut sim = sim();
    let mut proposal = action(
        &sim,
        ChainInput::Notice {
            change: Change::RulesUpgrade {
                rules_version: 2,
                height: sim.chain.head.height + 3,
            },
            epoch: 0,
        },
    );
    proposal.release = Some(Release {
        source_commit: [1; 20],
        binary_sha256: [2; 32],
    });
    proposal.emergency_reason = Some("Repair a consensus fault".into());
    let id = proposal.id();
    assert!(has(
        &send(&mut sim, 200, &[(0, Admin::Propose(Box::new(proposal)))]),
        id,
        Event::Proposed
    ));
    assert!(has(
        &send(
            &mut sim,
            200,
            &[(1, Admin::Approve(id)), (2, Admin::Approve(id))]
        ),
        id,
        Event::EmergencyQueued
    ));
    let pending = sim.chain.kernel.pending_upgrade.unwrap();
    assert_eq!(pending.not_before_ms, sim.time_ms + ADMIN_DELAY_MS);
    assert_eq!(
        sim.chain.admin().entries()[&id]
            .proposal
            .emergency_reason
            .as_deref(),
        Some("Repair a consensus fault")
    );
    sim.block(ADMIN_DELAY_MS - 1, vec![]);
    assert!(sim
        .chain
        .kernel
        .unsupported_upgrade_at_next_height_for(1)
        .is_none());
    let out = send(
        &mut sim,
        1,
        &[
            (0, Admin::Cancel(id)),
            (0, Admin::Cancel(id)),
            (1, Admin::Cancel(id)),
        ],
    );
    assert_eq!(out.receipts[1].why, "admin/duplicate-vote");
    assert!(!has(&out, id, Event::Cancelled));
    assert!(sim
        .chain
        .kernel
        .unsupported_upgrade_at_next_height_for(1)
        .is_some());
    assert!(sim
        .chain
        .kernel
        .unsupported_upgrade_at_next_height()
        .is_none());
    // Because this binary supports `rules_version = 2`, the next block activates it cleanly.
    sim.block(200, vec![]);
    assert_eq!(sim.chain.kernel.rules_version, 2);
    assert_eq!(sim.chain.kernel.pending_upgrade, None);
}

#[test]
fn cancellation_is_terminal_and_approvals_expire() {
    let mut sim = sim();
    let proposal = action(
        &sim,
        ChainInput::ArtAdmin {
            call: ArtAdmin::SetReleasePaused {
                release_id: 1,
                paused: true,
            },
        },
    );
    let id = proposal.id();
    send(&mut sim, 200, &[(0, Admin::Propose(Box::new(proposal)))]);
    send(
        &mut sim,
        200,
        &[(1, Admin::Approve(id)), (2, Admin::Approve(id))],
    );
    let out = send(
        &mut sim,
        200,
        &[
            (0, Admin::Cancel(id)),
            (1, Admin::Cancel(id)),
            (2, Admin::Cancel(id)),
        ],
    );
    assert!(has(&out, id, Event::Cancelled));
    assert!(sim.chain.admin().entries().is_empty());
    assert!(!has(
        &sim.block(ADMIN_DELAY_MS, vec![]),
        id,
        Event::Executed
    ));

    let proposal = action(&sim, ChainInput::HouseWindDown);
    let id = proposal.id();
    send(&mut sim, 1, &[(0, Admin::Propose(Box::new(proposal)))]);
    let out = send(&mut sim, ADMIN_DELAY_MS - 1, &[(1, Admin::Approve(id))]);
    assert!(has(&out, id, Event::Expired));
    assert_eq!(out.receipts[0].why, "admin/not-pending");
}

#[test]
fn normal_upgrade_uses_the_existing_height_notice_and_quorum_can_cancel() {
    let mut sim = sim();
    let mut proposal = action(
        &sim,
        ChainInput::Notice {
            change: Change::RulesUpgrade {
                rules_version: 2,
                height: sim.chain.head.height + 3,
            },
            epoch: 0,
        },
    );
    proposal.release = Some(Release {
        source_commit: [1; 20],
        binary_sha256: [2; 32],
    });
    let id = proposal.id();
    send(
        &mut sim,
        1,
        &[(0, Admin::Propose(Box::new(proposal.clone())))],
    );
    let out = send(
        &mut sim,
        1,
        &[(1, Admin::Approve(id)), (2, Admin::Approve(id))],
    );
    assert!(has(&out, id, Event::Refused));
    assert_eq!(out.receipts[1].why, "kernel/BadNotice");

    proposal.serial += 1;
    let height = sim.chain.head.height + 2 + sim.chain.kernel.params.upgrade_lead_blocks;
    proposal.action = ChainInput::Notice {
        change: Change::RulesUpgrade {
            rules_version: 2,
            height,
        },
        epoch: 0,
    };
    let id = proposal.id();
    send(&mut sim, 1, &[(0, Admin::Propose(Box::new(proposal)))]);
    assert!(has(
        &send(
            &mut sim,
            1,
            &[(1, Admin::Approve(id)), (2, Admin::Approve(id))]
        ),
        id,
        Event::Queued
    ));
    let pending = sim.chain.kernel.pending_upgrade.unwrap();
    assert_eq!(pending.not_before_ms, sim.time_ms + RULES_NOTICE_MS);
    assert_eq!(pending.height, height);
    let out = send(
        &mut sim,
        1,
        &[
            (0, Admin::Cancel(id)),
            (1, Admin::Cancel(id)),
            (2, Admin::Cancel(id)),
        ],
    );
    assert!(has(&out, id, Event::Cancelled));
    assert!(sim.chain.kernel.pending_upgrade.is_none());
}

#[test]
fn genesis_requires_independent_non_degenerate_keys() {
    let sim = sim();
    let mut genesis = sim.local.genesis();
    let original = genesis.chain_id();
    genesis.params.admin_keys.reverse();
    assert_eq!(genesis.chain_id(), original);
    genesis.params.admin_keys.truncate(1);
    assert!(genesis.build().is_err());
    genesis.params.admin_keys.push(genesis.params.admin_keys[0]);
    assert!(genesis.build().is_err());
    genesis.params.admin_keys[1] = [0; 32];
    assert!(genesis.build().is_err());
    genesis.params.admin_keys[1] = sim.local.genesis().params.admin_keys[0];
    assert!(genesis.build().is_ok());
    assert_ne!(genesis.chain_id(), original);
}
