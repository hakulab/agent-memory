//! CLI entry point for `agent-memory`.

use std::process::ExitCode;

fn main() -> ExitCode {
    let cli = agent_memory::cli::Cli::parse_validated();
    let json = cli.json;

    match agent_memory::cli::run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if json {
                let payload = serde_json::json!({ "error": err.to_string() });
                eprintln!("{payload}");
            } else {
                eprintln!("error: {err}");
            }
            ExitCode::FAILURE
        }
    }
}
