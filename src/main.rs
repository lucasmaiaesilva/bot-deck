mod collector;
mod config;
mod looks;
mod model;
mod server;
mod statusline;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "A dashboard for coding agents")]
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
    /// Render a Claude Code status line and cache observed usage limits.
    Statusline {
        /// Run an existing status-line command with the same JSON input.
        #[arg(long, value_name = "COMMAND")]
        wrap: Option<String>,
        /// Milliseconds to wait for the wrapped command before using the built-in line.
        #[arg(long, default_value_t = statusline::DEFAULT_WRAP_TIMEOUT_MS, value_parser = clap::value_parser!(u64).range(1..=60000))]
        wrap_timeout_ms: u64,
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
        Command::Statusline {
            wrap,
            wrap_timeout_ms,
        } => {
            statusline::run(
                wrap.as_deref(),
                std::time::Duration::from_millis(wrap_timeout_ms),
            );
            Ok(())
        }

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
