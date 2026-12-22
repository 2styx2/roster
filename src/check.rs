//! `roster check [TARGET...]`: for each Host, does its name resolve, does its
//! port answer, and does a login work with no prompt: with the Box key alone
//! on a fresh connection, or for a Password Host, does its vault reference
//! resolve? A Host that would ask for a password fails. One line per Host,
//! or one JSON document. `--vault` checks the `bw:` references instead.

use crate::inventory::{Host, Inventory};
use crate::{Fail, bw, errors, vault};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::Stdio;
use std::time::Duration;

/// Seconds ssh waits to connect.
const CONNECT_TIMEOUT: u32 = 10;
/// How long the port gets to answer.
const PORT_TIMEOUT: Duration = Duration::from_secs(5);
/// Why a `prompt` Password Host fails: every login would ask for a password.
const PROMPT: &str =
    "asks for a password (auth: prompt): enroll a key or put the password in the vault";
/// A Password Host passes, but says it has no key.
const VAULT: &str = "no key: password from the vault";

/// How a Host's login is checked.
enum Auth {
    /// `ssh HOST exit` with the key alone, no prompt, no shared connection.
    Login,
    /// A Password Host's vault reference, already resolved (or not).
    Vault(Result<(), String>),
    /// A Password Host that would ask on the terminal: fails.
    Prompt,
}

/// What one Host's check found.
struct Report {
    /// The first stage that failed, and why.
    failed: Option<(&'static str, String)>,
    note: Option<&'static str>,
}

fn auth(host: &Host, memo: &mut vault::Memo) -> Auth {
    if host.enroll {
        return Auth::Login;
    }
    if host.auth == "prompt" {
        return Auth::Prompt;
    }
    match memo.resolve(&host.auth, &host.name) {
        Ok(Some(_)) => Auth::Vault(Ok(())),
        Ok(None) => Auth::Login,
        Err(fail) => {
            let prefix = format!("{}: ", host.name);
            let msg = fail.msg.strip_prefix(&prefix).unwrap_or(&fail.msg);
            Auth::Vault(Err(first_line(msg)))
        }
    }
}

fn one(host: &Host, auth: &Auth) -> Report {
    let fail = |stage, why| Report {
        failed: Some((stage, why)),
        note: None,
    };
    let addr = match (host.ip.as_str(), host.port).to_socket_addrs() {
        Ok(mut addrs) => addrs.next(),
        Err(_) => return fail("dns", format!("can't resolve {}", host.ip)),
    };
    let Some(addr) = addr else {
        return fail("dns", format!("{} has no address", host.ip));
    };
    if let Err(e) = TcpStream::connect_timeout(&addr, PORT_TIMEOUT) {
        return fail("port", errors::connect(host, &e));
    }
    let (failed, note) = match auth {
        Auth::Login => (login(host).err().map(|e| ("login", e)), None),
        Auth::Vault(Ok(())) => (None, Some(VAULT)),
        Auth::Vault(Err(e)) => (Some(("vault", e.clone())), None),
        Auth::Prompt => (Some(("auth", PROMPT.to_string())), None),
    };
    Report { failed, note }
}

/// The first line of a message: `check` gives one line per Host, no hint.
fn first_line(msg: &str) -> String {
    msg.lines().next().unwrap_or_default().to_string()
}

/// Log in with the key alone and no prompt, and run `exit 0`, which sh, cmd
/// and PowerShell all have; on failure, why, in one line. `ControlPath=none`:
/// a shared connection left open by an earlier password login would pass
/// without proving the key works.
fn login(host: &Host) -> Result<(), String> {
    let out = crate::remote::command("ssh")
        .args(["-o", "BatchMode=yes"])
        .args(["-o", "ControlPath=none"])
        .args(["-o", "PreferredAuthentications=publickey"])
        .args(["-o", &format!("ConnectTimeout={CONNECT_TIMEOUT}")])
        .args([&host.name, "exit 0"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| errors::spawn("ssh", &e))?;
    match out.status.success() {
        true => Ok(()),
        false => Err(first_line(&errors::ssh(
            host,
            None,
            &String::from_utf8_lossy(&out.stderr),
        ))),
    }
}

/// The Hosts `targets` name, all of them with none, in Inventory order.
fn chosen<'a>(inv: &'a Inventory, targets: &[String]) -> Result<Vec<&'a Host>, Fail> {
    let mut hosts: Vec<_> = inv.hosts.iter().collect();
    if !targets.is_empty() {
        let named = inv.targets(&targets.join(","))?;
        hosts.retain(|h| named.iter().any(|n| n.name == h.name));
    }
    Ok(hosts)
}

pub fn run(inv: &Inventory, targets: &[String], json: bool) -> Result<(), Fail> {
    let hosts = chosen(inv, targets)?;
    // Vault references one at a time, so a `cmd:` unlock never races another.
    let mut memo = vault::Memo::default();
    let jobs: Vec<_> = hosts.iter().map(|h| (*h, auth(h, &mut memo))).collect();
    let reports = crate::run::parallel(&jobs, |(h, auth)| one(h, auth));
    let failed = reports.iter().filter(|r| r.failed.is_some()).count();
    if json {
        let docs = hosts.iter().zip(&reports).map(|(h, r)| {
            let (stage, error) = r.failed.as_ref().map(|(s, e)| (s, e)).unzip();
            serde_json::json!({"host": h.name, "ok": stage.is_none(), "failed": stage,
                "error": error, "note": r.note})
        });
        let docs: Vec<_> = docs.collect();
        println!("{}", serde_json::json!({"v": 1, "hosts": docs}));
    } else {
        for (h, r) in hosts.iter().zip(&reports) {
            match (&r.failed, r.note) {
                (Some((stage, why)), _) => println!("{}: {stage}: {why}", h.name),
                (None, Some(note)) => println!("{}: ok ({note})", h.name),
                (None, None) => println!("{}: ok", h.name),
            }
        }
        let n = hosts.len();
        let s = if n == 1 { "" } else { "s" };
        println!("{n} Host{s}: {} ok, {failed} failed", n - failed);
    }
    done(failed)
}

fn done(failed: usize) -> Result<(), Fail> {
    let msg = String::new();
    match failed {
        0 => Ok(()),
        _ => Err(Fail { code: 1, msg }),
    }
}

/// `check --vault`: is each `bw:` item the Hosts name in the vault, once, by
/// its exact name or id? One line per item that isn't, with who names it.
pub fn vault(inv: &Inventory, targets: &[String]) -> Result<(), Fail> {
    let mut items: Vec<(&str, Vec<String>)> = Vec::new();
    for h in chosen(inv, targets)? {
        for (at, reference) in h.refs() {
            let Some(item) = reference.strip_prefix("bw:") else {
                continue;
            };
            let item = item.split('#').next().unwrap_or_default();
            let user = format!("{} {at}", h.name);
            match items.iter_mut().find(|(i, _)| *i == item) {
                Some((_, users)) => users.push(user),
                None => items.push((item, vec![user])),
            }
        }
    }
    let known = match items.is_empty() {
        true => Vec::new(),
        false => bw::names().map_err(|e| Fail {
            code: 1,
            msg: format!("check: {e}"),
        })?,
    };
    let mut failed = 0;
    for (item, users) in &items {
        let named = known.iter().filter(|k| k.name == *item);
        let ids: Vec<_> = named.map(|k| k.id.as_str()).collect();
        let why = match ids.len() {
            1 => continue,
            0 if known.iter().any(|k| k.id == *item) => continue,
            0 => format!("no vault item named \"{item}\""),
            n => format!("{n} vault items are named \"{item}\" ({})", ids.join(", ")),
        };
        failed += 1;
        println!("{why}: {}", users.join(", "));
    }
    let n = items.len();
    let s = if n == 1 { "" } else { "s" };
    println!("{n} vault item{s}: {} ok, {failed} failed", n - failed);
    done(failed)
}
