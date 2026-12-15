//! roster-server: share roster from one Server. See roster-server(1).

mod gate;
mod log;
mod policy;

use std::process::ExitCode;

const USAGE: &str = "\
usage: roster-server COMMAND [ARGS]

commands:
  version        print roster-server's version (also -V, --version)
  gate           run by sshd for a Caller's certificate: reads the command
                 as a JSON list of strings on stdin (only ls so far), runs
                 roster for the Hosts in the Caller's Scope, logs it

options:
  -h, --help     print this help
  -V, --version  print roster-server's version

exit codes: 0 ok, 1 error, 2 usage error; gate: roster's own code, 65
malformed input, 77 refused.
See roster-server(1) for details.
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!(
                "roster-server: {msg}\n  hint: `roster-server -h` lists the commands and their options"
            );
            ExitCode::from(2)
        }
    }
}

/// Parse the command line and run the command; Err is a usage error.
fn run() -> Result<(), String> {
    use lexopt::prelude::*;
    let mut parser = lexopt::Parser::from_env();
    match parser.next().map_err(|e| e.to_string())? {
        None | Some(Short('h') | Long("help")) => print!("{USAGE}"),
        Some(Value(cmd)) if cmd == "gate" => std::process::exit(gate::run().into()),
        Some(Value(cmd)) if cmd != "version" => {
            return Err(format!("unknown command '{}'", cmd.to_string_lossy()));
        }
        Some(Short('V') | Long("version") | Value(_)) => {
            println!("roster-server {}", env!("CARGO_PKG_VERSION"))
        }
        Some(arg) => return Err(arg.unexpected().to_string()),
    }
    Ok(())
}
