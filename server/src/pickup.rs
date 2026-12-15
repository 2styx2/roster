//! `roster-server pickup`: sshd's forced command for a Person Caller's
//! pickup key (a plain key in `pickup_keys`). It prints today's certificate
//! for that Caller's Caller key while the Server is unlocked, and nothing
//! else: the pickup key itself is never certified, so whoever holds only it
//! gets a certificate for a key they don't have.

use crate::authority::{self, LOCKED};
use crate::gate::{self, Fail};
use crate::log::{self, Entry};
use crate::policy;

/// Hand out one certificate and log it; the exit code is pickup's.
pub fn run() -> u8 {
    let start = std::time::Instant::now();
    let mut entry = Entry {
        cmd: r#"["pickup"]"#.into(),
        ..Entry::default()
    };
    let code = match serve(&mut entry) {
        Ok(cert) => {
            print!("{cert}");
            0
        }
        Err((code, msg)) => {
            eprintln!("roster-server: {msg}");
            entry.reason = msg;
            code
        }
    };
    log::write(&log::line(&entry, code, start.elapsed()));
    code
}

fn serve(entry: &mut Entry) -> Result<String, Fail> {
    let command = std::env::var("SSH_ORIGINAL_COMMAND").unwrap_or_default();
    if !command.trim().is_empty() {
        return Err(gate::refuse("a pickup key only fetches the certificate"));
    }
    // An unknown key learns no more than a locked Server would tell it.
    let unknown = || (LOCKED as u8, "no certificate for this key".to_string());
    let (kind, blob) = gate::offered().ok_or_else(unknown)?;
    let policy = policy::load().map_err(|e| (1, e))?;
    let key = format!("{kind} {blob}");
    let (name, caller) = (policy.callers.iter())
        .find(|(_, c)| c.pickup.as_ref() == Some(&key))
        .ok_or_else(unknown)?;
    entry.caller = name.clone();
    let caller_key = caller.keys.get("-").ok_or_else(unknown)?;
    if authority::until().is_none() {
        let msg = "the Server is locked: an Admin runs `roster-server unlock`";
        return Err((LOCKED as u8, msg.into()));
    }
    let file = authority::run_dir().join(format!("pickup-{}.pub", std::process::id()));
    let cert = std::fs::write(&file, format!("{caller_key}\n"))
        .map_err(|e| e.to_string())
        .and_then(|_| authority::sign(name, None, &file))
        .and_then(|c| {
            let text = std::fs::read_to_string(&c).map_err(|e| e.to_string());
            let _ = std::fs::remove_file(c);
            text
        });
    let _ = std::fs::remove_file(&file);
    cert.map_err(|e| (1, format!("pickup: {e}")))
}
