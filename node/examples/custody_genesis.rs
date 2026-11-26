use commonware_cryptography::Signer as _;
use mine_core::{hex, parse_hex};
use mine_kernel::AccountId;
use mine_kernel::custody::{Config, GenesisCustody, Policy, Quorum};
use mine_node::custody_codec::read_config;
use mine_node::exec::custody_key;
use mine_node::local::Local;
use mine_node::types::key_of;

fn main() -> Result<(), String> {
    let local = Local {
        validators: 1,
        players: 0,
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
    let args: Vec<_> = std::env::args().skip(1).collect();
    let configs = match args.as_slice() {
        [demo] if demo == "--demo" => [0, 1, 2].map(|role| {
            let mut signers: Vec<_> = (0..3)
                .map(|i| AccountId(key_of(&local.player_key(role * 3 + i).public_key())))
                .collect();
            signers.sort_unstable();
            Config {
                main: Quorum {
                    signers,
                    threshold: 2,
                },
                policy: Policy::default(),
                salt: [role as u8; 32],
            }
        }),
        [investors, team, treasury] => [
            parse_role("investors", investors)?,
            parse_role("team", team)?,
            parse_role("treasury", treasury)?,
        ],
        _ => {
            return Err(
                "usage: custody-genesis.sh --demo | INVESTOR_HEX TEAM_HEX TREASURY_HEX".into(),
            );
        }
    };
    let [investors, team, treasury] = configs;
    let addresses = [&investors, &team, &treasury].map(Config::address);
    let mut genesis = local.genesis().with_custody(GenesisCustody {
        investors: Some(investors),
        team: Some(team),
        treasury: Some(treasury),
    });
    genesis.bootstrap.clear();
    let chain = genesis.build()?;
    if chain.head.height != 0 {
        return Err("custody must start at block zero".into());
    }
    for (role, address) in ["investors", "team", "treasury"].into_iter().zip(addresses) {
        let key = custody_key(&address);
        let (leaf, proof) = chain.prove(&key);
        let leaf = leaf.ok_or_else(|| format!("missing {role} custody leaf"))?;
        proof
            .verify(&chain.root(), &key, Some(&leaf))
            .map_err(|e| format!("{role} custody proof: {e:?}"))?;
        println!("{role} {}", hex(&address.0));
    }
    println!("chain_id {}", hex(&genesis.chain_id()));
    println!("genesis_root {}", hex(&chain.root()));
    Ok(())
}

fn parse_role(role: &str, input: &str) -> Result<Config, String> {
    parse_hex(input)
        .as_deref()
        .and_then(read_config)
        .ok_or_else(|| format!("{role} must be a canonical public custody configuration in hex"))
}
