//! roster-server: share roster from one Server. See roster-server(1).

mod authority;
mod callers;
mod enroll;
mod gate;
mod log;
mod pickup;
mod policy;
mod push;

use std::process::ExitCode;

const USAGE: &str = "\
usage: roster-server COMMAND [ARGS]

commands (Admin: run as the service user):
  unlock         unlock the vault for 12 h and make the day's CA
  lock           destroy the day's CA and lock the vault
  status [--json]  locked or unlocked, until when, Callers today
  allow NAME --key FILE [--pickup FILE] [--scope S,...] [--sudo] [--web]
                 add or change a Caller and certify its key for today;
                 --pickup: a Person Caller's pickup key, which fetches
                 its certificate itself (roster-remote setup makes both)
  revoke NAME    block a Caller's keys at once and drop it from the policy;
                 an enrolled Host's files go (queued if it's unreachable)
  revoke --all   replace the day's CA: every certificate dies, the vault
                 stays unlocked; pickup stays shut until push NAME or unlock
  enroll HOST [--scope S,...] [--sudo] [--web]
                 make a Linux Host a Host Caller over the Server's ssh:
                 Caller keys for its login and root, the pinned alias,
                 roster-remote, ROSTER-SERVER.md and Claude's rules
  enroll HOST --undo
                 revoke it and remove only what enroll wrote there
  push HOST      give an enrolled Host today's certificates (unlock pushes
                 to every one), and run the queued cleanups
  push NAME      after revoke --all: let Person Caller NAME pick up again
  ls [--json]    Callers: kind, Scope, flags, certificate
  log [NAME]     the gate's log, only NAME's requests when given
  version        print roster-server's version (also -V, --version)
  gate           not an Admin command: sshd runs it for a Caller; reads
                 the command as a JSON list of strings on stdin (ls, check,
                 run or web), runs roster for the Hosts in the Caller's
                 Scope, logs it
  pickup         not an Admin command: sshd runs it for a pickup key;
                 prints today's certificate for that Person Caller

options:
  -h, --help     print this help
  -V, --version  print roster-server's version

exit codes: 0 ok, 1 error, 2 usage error, 65 malformed input (gate), 75
locked, 77 refused; gate passes roster's own code through.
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
        Some(Value(cmd)) if authority::COMMANDS.iter().any(|c| cmd == *c) => {
            authority::command(&cmd.to_string_lossy(), &mut parser)?
        }
        Some(Value(cmd)) if callers::COMMANDS.iter().any(|c| cmd == *c) => {
            callers::command(&cmd.to_string_lossy(), &mut parser)?
        }
        Some(Value(cmd)) if cmd == "enroll" => enroll::command(&mut parser)?,
        Some(Value(cmd)) if cmd == "push" => push::command(&mut parser)?,
        Some(Value(cmd)) if cmd == "gate" => std::process::exit(gate::run().into()),
        Some(Value(cmd)) if cmd == "pickup" => std::process::exit(pickup::run().into()),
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
