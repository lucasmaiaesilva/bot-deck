mod collector;
mod config;
mod model;
mod server;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "A read-only deck for coding agents")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the dashboard and ingestion API.
    Serve {
        #[arg(long)]
        demo: bool,
    },
    /// Report local agent activity.
    Collect {
        #[arg(long)]
        once: bool,
        #[arg(long)]
        dry_run: bool,
        /// Replace observed daily totals once for enabled providers.
        #[arg(long)]
        recount: bool,
        /// UTC dates to recount, including today (default: 14).
        #[arg(long, requires = "recount", value_parser = clap::value_parser!(u64).range(1..=model::MAX_RECOUNT_DAYS))]
        recount_days: Option<u64>,
    },
}

fn main() {
    let result = match Cli::parse().command {
        Command::Serve { demo } => server::run(demo),
        Command::Collect {
            once,
            dry_run,
            recount,
            recount_days,
        } => collector::run(
            once,
            dry_run,
            recount.then_some(recount_days.unwrap_or(model::DEFAULT_RECOUNT_DAYS)),
        ),
    };
    if let Err(error) = result {
        eprintln!("bot-deck: {error}");
        std::process::exit(1);
    }
}
