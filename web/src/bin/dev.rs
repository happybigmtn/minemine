//! Tools for the browser client's tests and its end-to-end run against a local network.
//!
//! `anchor` prints what a phone is built with for a local network. `grant` has the faucet give
//! an address its first MINE, signed with the operator's key from a file when `--key-file` names
//! one (`faucet-key` writes that file, mode 600; the faucet service, docs/build/PHONE.md, uses
//! it). `house` keeps project bots waiting at the lowest tier and playing.
//! `account` asks one gateway for an account. `transcript` plays a heat in one process and
//! writes what the gateway streamed, for the client's tests to replay.
//!
//! The flags before the command are a local network's, as `chain/node/scripts/net.sh` writes
//! them to `<run-dir>/flags`.
#![forbid(unsafe_code)]

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    native::main()
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use clap::{Parser, Subcommand};
    use commonware_codec::Encode as _;
    use mine_core::{hex, parse_hex, Json};
    use mine_gateway::{
        agent::{Agent, Conn},
        light::Light,
    };
    use mine_kernel::{AccountId, TxBody};
    use mine_node::{genesis_file::GenesisFile, local::Local, types::dec};
    use mine_web::harness;
    use std::{net::SocketAddr, path::PathBuf, sync::Arc, thread};

    #[derive(Parser)]
    struct Cli {
        /// Path to a file-backed genesis JSON (`mine-validator --genesis`).
        #[arg(long)]
        genesis: Option<PathBuf>,
        /// Accepted for parity with `net.sh` local test flags.
        #[arg(long)]
        insecure_test_keys: bool,
        /// Accepted for parity with `mine-validator` local test flags.
        #[arg(long)]
        allow_public_test_keys: bool,
        #[arg(long, default_value_t = 4)]
        validators: usize,
        #[arg(long, default_value_t = 256)]
        players: usize,
        #[arg(long, default_value_t = 4300)]
        base_port: u16,
        #[arg(long, default_value_t = 0)]
        start_ms: u64,
        #[arg(long, default_value_t = 60_000)]
        tick_ms: i64,
        #[arg(long, default_value_t = 200_000)]
        delay_steps: u32,
        #[arg(long, default_value_t = 100)]
        ceremony_blocks: u64,
        #[arg(long, default_value_t = 40)]
        takeover_blocks: u64,
        /// Each validator's host, as fleet.sh writes them; every validator is on this machine if
        /// none are given.
        #[arg(long, value_delimiter = ',')]
        hosts: Vec<std::net::IpAddr>,
        /// A network started without the minimum of house seats (`mine-validator --no-house-min`).
        #[arg(long)]
        no_house_min: bool,
        /// The opening and reveal window in milliseconds, if not the settled rules' 750. A rule of
        /// the chain: every process of a network is given the same.
        #[arg(long)]
        window_ms: Option<i64>,
        /// A test network's own figures for mining, as `mine-validator --mining` takes them
        /// (`mine_node::local::Tuning`). They are in the genesis, so in the anchor: every
        /// process of a network is given the same.
        #[arg(long)]
        mining: Option<String>,
        /// The sites whose passkeys this network takes, as `rpId=origin` separated by commas
        /// (`mine_node::wallet::WalletRules::parse`), if not the settled `prrp.fun=https://prrp.fun`.
        /// A rule of the chain: every process of a network is given the same.
        #[arg(long)]
        passkey: Option<String>,
        /// The blocks a change of owners waits on this network, if not the settled day. A rule of
        /// the chain: every process of a network is given the same.
        #[arg(long)]
        owner_wait: Option<u64>,
        #[command(subcommand)]
        command: Command,
    }

    #[derive(Subcommand)]
    enum Command {
        /// Print the anchor a phone is built with for this network, hex.
        Anchor,
        /// The faucet's first grant of bound MINE to an address.
        Grant {
            /// The address, hex.
            #[arg(long)]
            to: String,
            /// A file holding the faucet operator's key, 64 hex digits; by default the local
            /// network's own.
            #[arg(long)]
            key_file: Option<std::path::PathBuf>,
            /// The validator whose gateway is tried first.
            #[arg(long, default_value_t = 0)]
            index: usize,
        },
        /// Send ordinary MINE from one of the local network's funded players to an address:
        /// for a test that needs an account to hold MINE it can trade.
        Pay {
            /// The address, hex.
            #[arg(long)]
            to: String,
            /// How many MINE.
            #[arg(long, default_value_t = 5)]
            mine: u64,
            /// The funded player that pays.
            #[arg(long, default_value_t = 0)]
            from: usize,
            /// The validator whose gateway is tried first.
            #[arg(long, default_value_t = 0)]
            index: usize,
        },
        /// Write the local network's faucet operator key to a new file, mode 600. Nothing is
        /// printed but the path.
        FaucetKey {
            #[arg(long)]
            out: std::path::PathBuf,
        },
        /// Project bots that wait at the lowest tier and play every heat they are seated in.
        House {
            #[arg(long, default_value_t = 7)]
            seats: usize,
            /// Heats each bot plays; 0 is until stopped.
            #[arg(long, default_value_t = 0)]
            heats: u64,
        },
        /// One gateway's word on an account, as JSON.
        Account {
            /// The address, hex.
            #[arg(long)]
            address: String,
            /// The validator whose gateway is asked.
            #[arg(long, default_value_t = 0)]
            index: usize,
        },
        /// Play a heat in one process and write what a replay needs.
        Transcript {
            #[arg(long)]
            out: String,
        },
    }

    fn gateways(local: &Local) -> Vec<SocketAddr> {
        (0..local.validators)
            .map(|i| local.gateway_addr(i))
            .collect()
    }

    fn address(text: &str) -> AccountId {
        let bytes = parse_hex(text)
            .and_then(|b| b.try_into().ok())
            .expect("an address is 32 bytes of hex");
        AccountId(bytes)
    }

    pub fn main() {
        let cli = Cli::parse();
        if let Some(text) = &cli.mining {
            let tuning = mine_node::local::Tuning::parse(text).expect("--mining names figures");
            mine_node::local::tune(tuning);
        }
        let sites = cli.passkey.as_deref().map(|text| {
            mine_node::wallet::WalletRules::parse(text).expect("--passkey names rpId=origin pairs")
        });
        mine_node::local::set_wallet(sites, cli.owner_wait);
        let genesis_file = cli.genesis.as_deref().map(|path| {
            GenesisFile::load(path).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(2);
            })
        });
        let local = Local {
            validators: cli.validators,
            players: cli.players,
            base_port: cli.base_port,
            hosts: cli.hosts,
            house_min: !cli.no_house_min,
            window_ms: cli.window_ms,
            start_ms: cli.start_ms,
            tick_ms: cli.tick_ms,
            delay_steps: cli.delay_steps,
            ceremony_blocks: cli.ceremony_blocks,
            takeover_blocks: cli.takeover_blocks,
        };
        let (genesis, gw_addrs) = match &genesis_file {
            Some(gf) => (
                gf.to_genesis().expect("file-backed genesis builds"),
                gf.gateways(),
            ),
            None => (local.genesis(), gateways(&local)),
        };
        match cli.command {
            Command::Anchor => {
                let anchor = Light::anchor_of(&genesis).expect("the genesis builds");
                println!("{}", hex(&anchor.encode()));
            }
            Command::Grant {
                to,
                key_file,
                index,
            } => {
                let key = match key_file {
                    Some(path) => {
                        let text = std::fs::read_to_string(&path).expect("the key file is read");
                        parse_hex(text.trim())
                            .and_then(|bytes| dec(&bytes))
                            .expect("the key file holds 32 bytes of hex")
                    }
                    None => {
                        if genesis_file.is_some() {
                            eprintln!("error: --key-file is required when --genesis is used");
                            std::process::exit(2);
                        }
                        local.faucet_key()
                    }
                };
                let granted = Agent::new(&genesis, gw_addrs, index, key, false).kernel(
                    TxBody::FaucetGrant {
                        to: address(&to),
                        daily: false,
                    },
                );
                println!("{}", if granted { "granted" } else { "refused" });
                if !granted {
                    std::process::exit(1);
                }
            }
            Command::Pay {
                to,
                mine,
                from,
                index,
            } => {
                if genesis_file.is_some() {
                    eprintln!("error: `pay` uses Local test players and is disabled with --genesis");
                    std::process::exit(2);
                }
                let key = local.player_key(from);
                let paid = Agent::new(&genesis, gw_addrs, index, key, false).kernel(
                    TxBody::Transfer {
                        to: address(&to),
                        asset: mine_kernel::Asset::Mine,
                        amount: u128::from(mine) * mine_kernel::MINE,
                        tag: 0,
                    },
                );
                println!("{}", if paid { "paid" } else { "refused" });
                if !paid {
                    std::process::exit(1);
                }
            }
            Command::FaucetKey { out } => {
                if genesis_file.is_some() {
                    eprintln!("error: `faucet-key` writes Local seed 9001 and is disabled with --genesis; use `mine-validator genesis-keygen`");
                    std::process::exit(2);
                }
                use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&out)
                    .expect("the key file is new");
                writeln!(file, "{}", hex(&local.faucet_key().encode()))
                    .expect("the key is written");
                println!("{}", out.display());
            }
            Command::House { seats, heats } => {
                if genesis_file.is_some() {
                    eprintln!("error: `house` uses Local bot seeds and is disabled with --genesis");
                    std::process::exit(2);
                }
                let genesis = Arc::new(genesis);
                let threads: Vec<_> = (0..seats)
                    .map(|i| {
                        let (local, genesis) = (local.clone(), genesis.clone());
                        thread::spawn(move || {
                            let mut agent =
                                Agent::new(&genesis, gateways(&local), i, local.bot_key(i), false);
                            let mut heat = 0;
                            while heats == 0 || heat < heats {
                                let report = agent.play_heat(0, heat);
                                eprintln!(
                                    "bot {i} heat {heat}: table {} {}",
                                    report.table, report.ended
                                );
                                heat += 1;
                            }
                        })
                    })
                    .collect();
                for t in threads {
                    let _ = t.join();
                }
            }
            Command::Account { address, index } => {
                let mut conn = Conn::open(&gw_addrs[index..=index], 0);
                conn.send(Json::obj([
                    ("t", Json::from("account")),
                    ("address", Json::from(address.as_str())),
                ]));
                let reply = conn.until("account").expect("the gateway answers");
                println!("{}", reply.canonical());
            }
            Command::Transcript { out } => {
                let played = harness::play_heat(5);
                let text = Json::Arr(played.script).canonical();
                std::fs::write(&out, text).expect("the transcript is written");
            }
        }
    }
}
