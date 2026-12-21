//! Push: today's certificates out to the Host Callers (at `unlock`, or
//! `push HOST`), and enroll's files off revoked Hosts, queued in the policy
//! (`cleanup`) while a Host can't be reached. Both run enroll's own Host
//! script; only certificates go out.

use crate::authority::{self, fail};
use crate::policy::Caller;
use crate::{callers, enroll};

/// `push HOST`; Err is a usage error.
pub fn command(parser: &mut lexopt::Parser) -> Result<(), String> {
    use lexopt::prelude::*;
    authority::admin_only("push");
    let mut name = None::<String>;
    while let Some(arg) = parser.next().map_err(|e| e.to_string())? {
        match arg {
            Value(v) if name.is_none() => name = Some(v.to_string_lossy().into_owned()),
            arg => return Err(arg.unexpected().to_string()),
        }
    }
    let name = name.ok_or("push needs HOST")?;
    let policy = callers::load();
    if policy
        .callers
        .get(&name)
        .is_some_and(|c| c.pickup.is_some())
    {
        authority::reopen(&name).unwrap_or_else(|(c, m)| fail(c.into(), m));
        return Ok(());
    }
    if !policy.callers.get(&name).is_some_and(Caller::enrolled) && !policy.cleanup.contains(&name) {
        fail(1, format!("push: '{name}' isn't an enrolled Host"));
    }
    if let Err((code, msg)) = authority::require_unlocked() {
        fail(code.into(), msg);
    }
    if all(Some(&name)) > 0 {
        std::process::exit(1);
    }
    Ok(())
}

/// Run the queued cleanups, then give each enrolled Host Caller (ONLY, or
/// every one) a certificate per account; one line per Host; how many of
/// them weren't done.
pub fn all(only: Option<&str>) -> usize {
    let mine = |n: &str| only.is_none_or(|o| o == n);
    let queued = callers::load().cleanup;
    let mut missed = queued.iter().filter(|n| !cleanup(n) && mine(n)).count();
    let until = authority::until().map(authority::utc).unwrap_or_default();
    for (name, caller) in &callers::load().callers {
        if !caller.enrolled() || !mine(name) {
            continue;
        }
        let keys = caller.keys.iter().filter(|(a, _)| *a != "-");
        let sent = keys.into_iter().try_for_each(|(account, key)| {
            let cert = authority::certify(name, Some(account), key);
            let cert = cert.map_err(|(_, e)| format!("{name}: {account}: {e}"))?;
            enroll::visit(name, account, &[("STEP", "cert"), ("C_cert", &cert)]).map(drop)
        });
        match sent {
            Ok(()) => println!("pushed {name}: certificates until {until}"),
            Err(e) => {
                missed += 1;
                eprintln!("roster-server: push: {e}");
            }
        }
    }
    missed
}

/// Remove enroll's files from Host NAME now, or queue that for the next
/// push or unlock; whether it was done.
pub fn cleanup(name: &str) -> bool {
    let done = enroll::clean(name);
    let mut policy = callers::load();
    policy.cleanup.retain(|h| h != name);
    match &done {
        Ok(()) => println!("roster-server: {name}: enroll's files are gone from it"),
        Err(e) => {
            eprintln!("roster-server: cleanup: {e}; queued for the next push or unlock");
            policy.cleanup.push(name.into());
        }
    }
    callers::save(&policy);
    done.is_ok()
}
