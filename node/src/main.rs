mod app;
mod client;
mod gateway;
mod local;
mod seal;
mod state;
#[cfg(test)]
mod tests;
mod types;
mod validator;

use clap::{Parser, Subcommand};
use std::time::Duration;

#[derive(Parser)]
struct Cli {
    /// How many validators the local network has.
    #[arg(long, default_value_t = 4)]
    validators: usize,
    /// How many funded accounts the genesis has.
    #[arg(long, default_value_t = 64)]
    bots: usize,
    #[arg(long, default_value_t = 4300)]
    base_port: u16,
    /// Views between a round's last input and the view its seed comes from.
    #[arg(long, default_value_t = 2)]
    seed_delay: u64,
    /// The least ms between a block and its child.
    #[arg(long, default_value_t = 200)]
    block_ms: u64,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Validator {
        #[arg(long)]
        index: usize,
        #[arg(long)]
        storage: String,
        #[arg(long, default_value_t = 1000)]
        leader_timeout_ms: u64,
    },
    /// Bots that open tables, buy in and play whole heats through the gateways.
    Bots {
        #[arg(long, default_value_t = 1)]
        tables: usize,
        #[arg(long, default_value_t = 8)]
        seats: usize,
        #[arg(long, default_value_t = 1)]
        heats: usize,
        /// Timelock every action to the phase's reveal view.
        #[arg(long)]
        sealed: bool,
        /// The buy-in in thousandths of a MINE.
        #[arg(long, default_value_t = 1000)]
        buy_in_milli: u128,
        #[arg(long)]
        out: Option<String>,
        #[arg(long, default_value_t = 0)]
        first_bot: usize,
    },
}

fn main() {
    let cli = Cli::parse();
    tracing_subscriber::fmt().with_max_level(tracing::Level::INFO).with_writer(std::io::stderr).init();
    let local = local::Local { validators: cli.validators, bots: cli.bots, base_port: cli.base_port, seed_delay: cli.seed_delay, view_ms: cli.block_ms };
    match cli.command {
        Command::Validator { index, storage, leader_timeout_ms } => validator::run(validator::Args {
            local,
            index,
            storage,
            block_interval: Duration::from_millis(cli.block_ms),
            leader_timeout: Duration::from_millis(leader_timeout_ms),
        }),
        Command::Bots { tables, seats, heats, sealed, buy_in_milli, out, first_bot } => {
            client::run(client::Args { local, tables, seats, heats, sealed, buy_in: buy_in_milli * (types::MINE / 1000), out, first_bot })
        }
    }
}
