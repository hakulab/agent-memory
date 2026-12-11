//! CLI entry point for `agent-memory`.

use clap::Parser;

#[derive(Debug, Parser)]
#[command(name = "agent-memory", version, about)]
struct Cli {}

fn main() {
    _ = Cli::parse();
}
