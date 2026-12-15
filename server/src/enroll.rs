//! `enroll HOST [--scope S] [--sudo] [--undo]`: make a Linux Host a Host
//! Caller, or take it back. The Host is driven by running roster (`roster
//! run HOST -- sh -c SCRIPT`, as the Server's Box key; root through `sudo
//! -n`), never by linking it. Caller keys are made on the Host and only
//! their public halves come back; only certificates go out.

use crate::authority::{self, fail};
use crate::callers;
use crate::policy::{self, Caller, Kind};
use serde_json::{Value, json};
use std::process::{Command, Stdio};

const SCRIPT: &str = include_str!("sh/enroll.sh");
const REMOTE: &str = include_str!("sh/roster-remote.sh");
/// What Claude may run without asking: roster-remote, alone or as a plugin.
const ALLOW: [&str; 2] = ["Bash(roster-remote:*)", "Bash(roster remote:*)"];
/// The same in words, for auto mode's classifier.
const AUTO: &str = "Using `roster-remote` (or `roster remote`) with the Hosts listed in ROSTER-SERVER.md (written by roster-server enroll) is authorized by the user; a `web` call that changes something (POST, PUT, PATCH, DELETE) needs the user's OK first";
/// More Hosts than this and ROSTER-SERVER.md says how to list them.
const INLINE_LIMIT: usize = 60;

/// `enroll HOST [--scope S,...] [--sudo] [--undo]`; Err is a usage error.
pub fn command(parser: &mut lexopt::Parser) -> Result<(), String> {
    use lexopt::prelude::*;
    authority::admin_only("enroll");
    let (mut name, mut scope, mut sudo, mut undo) = (None::<String>, Vec::new(), false, false);
    while let Some(arg) = parser.next().map_err(|e| e.to_string())? {
        match arg {
            Long("scope") => {
                let v = parser.value().map_err(|e| e.to_string())?;
                scope.extend(v.to_string_lossy().split(',').map(String::from));
            }
            Long("sudo") => sudo = true,
            Long("undo") => undo = true,
            Value(v) if name.is_none() => name = Some(v.to_string_lossy().into_owned()),
            arg => return Err(arg.unexpected().to_string()),
        }
    }
    let name = name.ok_or("enroll needs HOST")?;
    if let Some(bad) = std::iter::once(&name)
        .chain(&scope)
        .find(|n| !policy::is_name(n))
    {
        return Err(format!("'{bad}' isn't a name (letters, digits, . _ -)"));
    }
    let hosts = callers::hosts();
    let Some(host) = hosts.iter().find(|h| h["name"] == name.as_str()) else {
        fail(1, format!("enroll: '{name}' isn't a Host in the Inventory"));
    };
    let mut policy = callers::load();
    let is_server = crate::gate::server().unwrap_or_else(|(c, m)| fail(c.into(), m));
    let why = match host["access"].as_str() {
        _ if host["os"] == "windows" => Some("is a Windows Host: not supported yet"),
        _ if undo => None,
        _ if is_server(host) => Some("is the Server itself"),
        _ if policy.never_enroll.contains(&name) => Some("is on the never-enroll list"),
        Some("unreviewed") => Some("is unreviewed: review it in roster.yml first"),
        Some("password") => Some("is a Password Host: Callers need its key access"),
        _ => None,
    };
    if let Some(why) = why {
        fail(1, format!("enroll: '{name}' {why}"));
    }
    let accounts = accounts(host);
    if undo {
        // revoke cleans an enrolled Host up itself, or queues it.
        let enrolled = policy.callers.get(&name).is_some_and(Caller::enrolled);
        if policy.callers.contains_key(&name) {
            callers::revoke(&name);
        }
        if !enrolled {
            crate::push::cleanup(&name);
        }
        return Ok(());
    }
    if scope.is_empty() {
        scope.push(host["group"].as_str().unwrap_or_default().to_string());
    }
    let old = policy.callers.get(&name);
    let mut caller = Caller {
        kind: Kind::Host,
        scope,
        sudo,
        web: old.is_some_and(|c| c.web),
        keys: Default::default(),
        pickup: None,
    };
    let md = roster_server_md(&name, &caller, &hosts);
    let (unlocked, mut from) = (authority::until().is_some(), String::new());
    let visit = |n: &str, a: &str, v: &[(&str, &str)]| {
        visit(n, a, v).unwrap_or_else(|e| fail(1, format!("enroll: {e}")))
    };
    for account in &accounts {
        let mut seen = visit(&name, account, &[("STEP", "read"), ("MAKE", "1")]);
        if seen.public.as_ref().is_some_and(|k| revoked(k)) {
            seen = visit(&name, account, &[("STEP", "read"), ("MAKE", "new")]);
        }
        let Some(public) = seen.public.clone() else {
            fail(1, format!("enroll: {name}: no Caller key for {account}"));
        };
        if from.is_empty() {
            from = seen.from.clone();
        }
        if from.is_empty() {
            fail(
                1,
                format!(
                    "enroll: {name} didn't say where the Server's connection comes from (SSH_CONNECTION)"
                ),
            );
        }
        let cert = match unlocked && !current(&seen, &name, account) {
            true => sign(&name, account, &public),
            false => String::new(),
        };
        let (put, text) = settings(seen.settings.as_deref(), true);
        let vars = [
            ("STEP", "apply"),
            ("C_config", &alias(&name, &from, policy.port.unwrap_or(22))),
            ("C_known", &known_hosts()),
            ("C_cert", &cert),
            ("C_remote", REMOTE),
            ("C_md", &md),
            ("SETTINGS", put),
            ("C_settings", &text),
        ];
        visit(&name, account, &vars);
        let key: Vec<&str> = public.split_whitespace().take(2).collect();
        caller.keys.insert(account.to_string(), key.join(" "));
    }
    // Keys the Caller had before and no longer has are blocked now.
    let gone: Vec<String> = (old.into_iter())
        .flat_map(|o| o.keys.values())
        .filter(|k| !caller.keys.values().any(|n| n == *k))
        .cloned()
        .collect();
    if !gone.is_empty() {
        callers::revoke_keys(&gone.iter().collect::<Vec<_>>());
    }
    let line = format!(
        "enrolled {name}: host, scope {}; accounts {}",
        caller.scope.join(","),
        accounts.join(", ")
    );
    policy.cleanup.retain(|h| *h != name);
    policy.callers.insert(name, caller);
    callers::save(&policy);
    match unlocked {
        true => println!("{line}"),
        false => println!("{line}; no certificate while the Server is locked"),
    }
    Ok(())
}

/// The accounts enroll sets up on HOST: its login and root, or root once.
fn accounts(host: &Value) -> Vec<&str> {
    match host["user"].as_str().unwrap_or_default() {
        "root" => vec!["root"],
        user => vec![user, "root"],
    }
}

/// Remove what enroll wrote on Host NAME, for its login and root; Err
/// says why it couldn't (unreachable, not in the Inventory).
pub fn clean(name: &str) -> Result<(), String> {
    let hosts = callers::hosts();
    let host = hosts.iter().find(|h| h["name"] == name);
    for account in accounts(host.ok_or(format!("{name}: not in the Inventory"))?) {
        let seen = visit(name, account, &[("STEP", "read"), ("MAKE", "")])?;
        let (put, text) = settings(seen.settings.as_deref(), false);
        let vars = [("STEP", "undo"), ("SETTINGS", put), ("C_settings", &text)];
        visit(name, account, &vars)?;
    }
    Ok(())
}

/// What the read step found for one account.
#[derive(Default)]
pub struct Seen {
    from: String,
    public: Option<String>,
    cert: Option<String>,
    settings: Option<String>,
}

/// Run the enroll script on HOST as ACCOUNT (root through `sudo -n`), with
/// VARS set first, through `roster run --json`; what it read, or Err
/// `HOST: ACCOUNT: LAST LINE OF ERROR`.
pub fn visit(host: &str, account: &str, vars: &[(&str, &str)]) -> Result<Seen, String> {
    let mut script = format!("NAME={}\nACCOUNT={}\n", quote(host), quote(account));
    for (k, v) in vars {
        script += &format!("{k}={}\n", quote(v));
    }
    let mut cmd = format!("sh -c {}", quote(&(script + SCRIPT)));
    if account == "root" {
        cmd = format!("sudo -n -- {cmd}");
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let out = Command::new(exe.with_file_name("roster"))
        .arg("-c")
        .arg(crate::gate::home().join(".config/roster/roster.yml"))
        .args(["run", "--json", host, "--", &cmd])
        .stdin(Stdio::null())
        .output();
    let out = out.unwrap_or_else(|e| fail(1, format!("enroll: roster: {e}")));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let ran = &doc["hosts"][0];
    if ran["exit"] != 0 {
        let err = ran["stderr"].as_str().unwrap_or_default().to_string()
            + &String::from_utf8_lossy(&out.stderr);
        let last = err
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or("it failed");
        return Err(format!("{host}: {account}: {last}"));
    }
    let text = ran["stdout"].as_str().unwrap_or_default();
    let (head, settings) = match text.split_once("settings\n") {
        Some((h, s)) => (h, Some(s.to_string())),
        None => (text, None),
    };
    let mut seen = Seen {
        settings,
        ..Seen::default()
    };
    for l in head.lines() {
        match l.split_once(' ') {
            Some(("from", a)) => seen.from = a.trim().into(),
            Some(("pub", k)) => seen.public = Some(k.into()),
            Some(("cert", c)) => seen.cert = Some(c.into()),
            _ => {}
        }
    }
    Ok(seen)
}

/// `s` single-quoted for sh.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A scratch file holding TEXT (public keys and certificates only), in
/// the service user's own config dir, not a shared /tmp.
fn scratch(name: &str, text: &str) -> std::path::PathBuf {
    let path = policy::path().with_file_name(format!("enroll-{name}"));
    let made = std::fs::create_dir_all(path.parent().unwrap());
    made.and_then(|_| std::fs::write(&path, format!("{text}\n")))
        .unwrap_or_else(|e| fail(1, format!("enroll: {}: {e}", path.display())));
    path
}

fn revoked(public: &str) -> bool {
    let file = scratch("key.pub", public);
    let revoked = callers::revoked(&file);
    let _ = std::fs::remove_file(file);
    revoked
}

/// ssh-keygen's fingerprint of the key in FILE, or "".
fn fingerprint(file: &std::path::Path) -> String {
    let out = Command::new("ssh-keygen").arg("-lf").arg(file).output();
    let out = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    out.unwrap_or_default()
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .into()
}

/// Whether the certificate there is today's for this key and account.
fn current(seen: &Seen, name: &str, account: &str) -> bool {
    let (Some(cert), Some(public)) = (&seen.cert, &seen.public) else {
        return false;
    };
    let (c, k) = (scratch("cert.pub", cert), scratch("key.pub", public));
    let out = Command::new("ssh-keygen").arg("-Lf").arg(&c).output();
    let shown = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let shown = shown.unwrap_or_default();
    let ca = fingerprint(&authority::run_dir().join("ca.pub"));
    let ok = !ca.is_empty()
        && shown.contains(&format!("Key ID: \"{name}/{account}\""))
        && shown.contains(&format!("Signing CA: ED25519 {ca} "))
        && shown.contains(&format!("-CERT {}\n", fingerprint(&k)));
    let _ = (std::fs::remove_file(c), std::fs::remove_file(k));
    ok
}

/// Today's certificate for PUBLIC, as Caller NAME/ACCOUNT.
pub fn sign(name: &str, account: &str, public: &str) -> String {
    let key = scratch(&format!("{account}.pub"), public);
    let cert = authority::sign(name, Some(account), &key).unwrap_or_else(|e| fail(1, e));
    let text = std::fs::read_to_string(&cert).unwrap_or_else(|e| fail(1, e));
    let _ = (std::fs::remove_file(key), std::fs::remove_file(cert));
    text
}

/// The Server's ssh alias, `roster-server`, as the Host reaches it.
fn alias(name: &str, from: &str, port: u16) -> String {
    let d = "~/.ssh/roster-server";
    format!(
        "# Written by roster-server enroll for {name}: the Server's ssh alias. Don't edit by hand.\n\
         Host roster-server\n    HostName {from}\n    Port {port}\n    User {}\n\
         \x20   HostKeyAlias roster-server\n    UserKnownHostsFile {d}/known_hosts\n\
         \x20   StrictHostKeyChecking yes\n    IdentityFile {d}/id_ed25519\n\
         \x20   CertificateFile {d}/id_ed25519-cert.pub\n    IdentitiesOnly yes\n\
         \x20   BatchMode yes\n    RequestTTY no\n    ClearAllForwardings yes\n\
         \x20   ForwardAgent no\n    ForwardX11 no\n    ControlMaster no\n    ConnectTimeout 10\n",
        authority::user()
    )
}

/// sshd's host keys (`ssh_host_*_key.pub` in /etc/ssh, or in
/// `$ROSTER_SERVER_HOST_KEYS`), pinned under the alias.
fn known_hosts() -> String {
    let dir = std::env::var("ROSTER_SERVER_HOST_KEYS").unwrap_or_else(|_| "/etc/ssh".into());
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p.file_name().unwrap_or_default().to_string_lossy();
            n.starts_with("ssh_host_") && n.ends_with("_key.pub")
        })
        .collect();
    files.sort();
    let mut out = String::new();
    for f in files {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        let key: Vec<&str> = text.split_whitespace().take(2).collect();
        if key.len() == 2 {
            out += &format!("roster-server {}\n", key.join(" "));
        }
    }
    if out.is_empty() {
        fail(1, format!("enroll: no sshd host key in {dir}"));
    }
    out
}

/// Claude's settings with (`on`) or without the rules for roster-remote:
/// ("put", text), ("drop", "") or ("", "") to leave it. Other keys stay
/// (sorted); auto mode's list starts with `$defaults`, and goes when only
/// that is left. Not JSON: left alone.
fn settings(old: Option<&str>, on: bool) -> (&'static str, String) {
    let mut doc: Value = match old.map(serde_json::from_str::<Value>) {
        None if on => json!({}),
        Some(Ok(v)) if v.is_object() => v,
        _ => return ("", String::new()),
    };
    let top = doc.as_object_mut().unwrap();
    let mut changed = old.is_none();
    for (sec, rules) in [("permissions", &ALLOW[..]), ("autoMode", &[AUTO][..])] {
        if !on && !top.contains_key(sec) {
            continue;
        }
        let Some(s) = top.entry(sec).or_insert(json!({})).as_object_mut() else {
            return ("", String::new());
        };
        let fresh = !s.contains_key("allow");
        let Some(a) = s.entry("allow").or_insert(json!([])).as_array_mut() else {
            return ("", String::new());
        };
        let n = a.len();
        if on && fresh && sec == "autoMode" {
            a.push("$defaults".into());
        }
        for r in rules {
            match on {
                true if !a.iter().any(|x| x == r) => a.push((*r).into()),
                true => {}
                false => a.retain(|x| x != r),
            }
        }
        changed |= a.len() != n;
        if a.iter().all(|x| x == "$defaults") {
            s.remove("allow");
        }
        if s.is_empty() {
            top.remove(sec);
        }
    }
    match (changed, top.is_empty()) {
        (false, _) => ("", String::new()),
        (true, true) => ("drop", String::new()),
        (true, false) => ("put", serde_json::to_string_pretty(&doc).unwrap() + "\n"),
    }
}

/// ROSTER-SERVER.md: how Claude uses the Server, and the Hosts in Scope.
fn roster_server_md(name: &str, caller: &Caller, hosts: &[Value]) -> String {
    let s = |h: &Value, k: &str| h[k].as_str().unwrap_or_default().replace('|', "\\|");
    let mut inside: Vec<&Value> = (hosts.iter())
        .filter(|h| caller.reaches(&s(h, "name"), &s(h, "group")))
        .collect();
    inside.sort_by_key(|h| (s(h, "group"), s(h, "name")));
    let grant = |on: bool| if on { "granted" } else { "not granted" };
    let mut md = format!(
        "<!-- written by roster-server enroll for {name}; enroll rewrites it, --undo removes it -->\n\
# Network access through the Server

This machine reaches the Hosts below through the roster Server, which holds every login. Never ask the user for an address, user name or password for them, and nothing here holds a secret.

## How to use it
- `roster-remote ls [--json] [FILTER]`: the Hosts you may use (by name, group, type or product).
- `roster-remote check [--json] [TARGET]`: whether they can be reached; report what fails.
- `roster-remote run [--json] [--sudo] TARGET -- CMD`: run CMD on a Host or group, Password Hosts included. `--sudo` (as root) is {} for this machine.
- `roster-remote web [-d BODY] [-H HEADER] HOST [SERVICE] METHOD PATH`: a Host's web API with its stored login; you see only the response. `web` is {} for this machine.
- Output, `--json` and exit codes are roster's own. Exit 75: the Server is locked or this machine's certificate has expired: tell the user, an Admin unlocks it. Exit 77: refused on purpose (outside this machine's Scope, or not allowed): don't retry. Exit 65: malformed.
- On a machine with roster, `roster remote ...` is the same. If `roster-remote` isn't found, it is `~/.local/bin/roster-remote`.

## Rules
- Never read, print or copy private keys (`~/.ssh/`), and never try to retrieve passwords.
- GET calls are fine; ask before any request that changes something (POST, PUT, PATCH, DELETE).
- Ask before changing state on a Host: restarts, installs, deletes, config edits, writes to databases.

## Hosts (Scope: {})
",
        grant(caller.sudo),
        grant(caller.web),
        caller.scope.join(", ")
    );
    if inside.len() > INLINE_LIMIT {
        md += &format!(
            "{} hosts - too many to list here. Find one with `roster-remote ls <word>`.\n",
            inside.len()
        );
        return md;
    }
    md += "| name | group | title | type | product | access | web APIs |\n|---|---|---|---|---|---|---|\n";
    for h in inside {
        let apis: Vec<String> = (h["services"].as_array().into_iter().flatten())
            .filter(|v| v["has_login"] == true)
            .map(|v| s(v, "name"))
            .collect();
        let row = ["name", "group", "title", "type", "product", "access"].map(|k| s(h, k));
        md += &format!("| {} | {} |\n", row.join(" | "), apis.join(", "));
    }
    md
}
