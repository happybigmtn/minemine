//! Signed custody call, authenticated proof and state snapshot round trip.

use commonware_cryptography::Signer as _;
use mine_kernel::custody::{
    Action, Call as CustodyCall, Config, GenesisCustody, Policy, Quorum, Slot,
};
use mine_kernel::{AccountId, AssetId, MINE, TxBody};
use mine_node::custody_codec::read_custody;
use mine_node::exec::{Note, custody_key};
use mine_node::local::Local;
use mine_node::sim::Sim;
use mine_node::types::{Call, Tx, key_of};

#[test]
fn custody_round_trips_through_signed_node_execution_and_snapshot() {
    let local = Local {
        validators: 4,
        players: 3,
        base_port: 0,
        start_ms: 1_800_000_000_000,
        tick_ms: 60_000,
        delay_steps: 300,
        ceremony_blocks: 30,
        takeover_blocks: 10,
        hosts: vec![],
        house_min: false,
        window_ms: None,
    };
    let a = local.player_key(0);
    let b = local.player_key(1);
    let to = AccountId(key_of(&local.player_key(2).public_key()));
    let mut signers = vec![
        AccountId(key_of(&a.public_key())),
        AccountId(key_of(&b.public_key())),
    ];
    signers.sort_unstable();
    let config = Config {
        main: Quorum {
            signers,
            threshold: 2,
        },
        policy: Policy::default(),
        salt: [12; 32],
    };
    let account = config.address();
    let genesis = local.genesis().with_custody(GenesisCustody {
        investors: Some(config),
        ..GenesisCustody::default()
    });
    let chain = genesis.build().unwrap();
    let available = chain.kernel.accounts[&account].mine;
    assert!(available >= MINE);
    let mut sim = Sim::on(local, chain);
    sim.check_root = true;
    let submit = |call| Call::Kernel(TxBody::Custody(call));
    let txs = sim.sign(vec![(
        &a,
        submit(CustodyCall::Propose {
            account,
            slot: Slot::Main,
            nonce: 0,
            expires_ms: sim.time_ms + 1_800_000,
            action: Action::Transfer {
                asset: AssetId::MINE,
                to,
                amount: MINE,
            },
        }),
    )]);
    let tx = Tx::decode(&txs[0].encode()).unwrap();
    let outcome = sim.block(200, vec![tx]);
    assert!(outcome.receipts[0].ok, "{:?}", outcome.receipts[0]);
    let key = custody_key(&account);
    let (leaf, proof) = sim.chain.prove(&key);
    proof
        .verify(&sim.chain.root(), &key, leaf.as_deref())
        .unwrap();
    let vault = read_custody(&leaf.unwrap()).unwrap();
    let id = vault.proposals[0].as_ref().unwrap().id(account, Slot::Main);
    let outcome = sim.block(200, sim.sign(vec![(&a, submit(CustodyCall::Execute(id)))]));
    assert_eq!(outcome.receipts[0].why, "kernel/CustodyNotReady");
    let before = sim.chain.kernel.accounts[&to].mine;
    let outcome = sim.block(
        200,
        sim.sign(vec![
            (&b, submit(CustodyCall::Approve(id))),
            (&a, submit(CustodyCall::Execute(id))),
        ]),
    );
    assert!(
        outcome.receipts.iter().all(|r| r.ok),
        "{:?}",
        outcome.receipts
    );
    assert!(
        outcome
            .notes
            .iter()
            .any(|n| matches!(n, Note::Custody { tx, .. } if *tx == outcome.receipts[1].id))
    );
    assert_eq!(sim.chain.kernel.accounts[&to].mine, before + MINE);
    assert_eq!(sim.chain.kernel.accounts[&account].mine, available - MINE);
    let recovered = genesis
        .build()
        .unwrap()
        .restore(&sim.chain.state_bytes())
        .unwrap();
    assert_eq!(recovered.root(), sim.chain.root());
    assert_eq!(recovered.kernel.custody, sim.chain.kernel.custody);
}
