//! `enroll HOST [--scope S] [--sudo] [--undo]`: make a Linux or Windows
//! Host a Host Caller, or take it back. The Host is driven by running roster
//! (`roster run HOST -- sh -c SCRIPT`, as the Server's Box key; root through
//! `sudo -n`; a Windows Host's login only, in PowerShell), never by linking
//! it. Caller keys are made on the Host and only
//! their public halves come back; only certificates go out.

use crate::authority::{self, fail};
use crate::callers;
use crate::policy::{self, Caller, Kind};
use serde_json::{Value, json};
use std::process::{Command, Stdio};

const SCRIPT: &str = include_str!("sh/enroll.sh");
const REMOTE: &str = include_str!("sh/roster-remote.sh");
const PS_SCRIPT: &str = include_str!("win/enroll.ps1");
/// A Windows Host's roster-remote: the script, its cmd launcher, Git Bash's.
const PS_REMOTE: [(&str, &str); 3] = [
    ("C_ps1", include_str!("win/roster-remote.ps1")),
    ("C_cmd", include_str!("win/roster-remote.cmd")),
    ("C_sh", include_str!("win/roster-remote")),
];
/// The longest command for a Windows Host: cmd, OpenSSH's default shell
/// there, takes 8191 characters.
const WIN_LINE: usize = 8000;
/// What Claude may run without asking: roster-remote, alone or as a plugin.
const ALLOW: [&str; 2] = ["Bash(roster-remote:*)", "Bash(roster remote:*)"];
/// The same in words, for auto mode's classifier.
const AUTO: &str = "Using `roster-remote` (or `roster remote`) with the Hosts listed in ROSTER-SERVER.md (written by roster-server enroll) is authorized by the user; a `web` call that changes something (POST, PUT, PATCH, DELETE) needs the user's OK first";
/// More Hosts than this and ROSTER-SERVER.md says how to list them.
const INLINE_LIMIT: usize = 60;

/// `enroll HOST [--scope S,...] [--sudo] [--web] [--undo]`; Err is a usage
/// error. `--web` grants web; without it a re-enroll keeps the grant.
pub fn command(parser: &mut lexopt::Parser) -> Result<(), String> {
    use lexopt::prelude::*;
    authority::admin_only("enroll");
    let (mut name, mut scope, mut undo) = (None::<String>, Vec::new(), false);
    let (mut sudo, mut web) = (false, false);
    while let Some(arg) = parser.next().map_err(|e| e.to_string())? {
        match arg {
            Long("scope") => {
                let v = parser.value().map_err(|e| e.to_string())?;
                scope.extend(v.to_string_lossy().split(',').map(String::from));
            }
            Long("sudo") => sudo = true,
            Long("web") => web = true,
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
    // A re-run keeps what isn't given again: Scope, sudo and web grants.
    let old = policy.callers.get(&name);
    if scope.is_empty() {
        match old {
            Some(c) => scope.clone_from(&c.scope),
            None => scope.push(callers::own_group("enroll", host, &hosts)),
        }
    }
    let mut caller = Caller {
        kind: Kind::Host,
        scope,
        sudo: sudo || old.is_some_and(|c| c.sudo),
        web: web || old.is_some_and(|c| c.web),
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
            true => authority::certify(&name, Some(account), &public)
                .unwrap_or_else(|(c, m)| fail(c.into(), m)),
            false => String::new(),
        };
        let (put, text) = settings(seen.settings.as_deref(), true);
        let (config, known) = (
            alias(&name, &from, policy.port.unwrap_or(22)),
            known_hosts(),
        );
        let mut vars = vec![
            ("STEP", "apply"),
            ("C_config", &config),
            ("C_known", &known),
            ("C_cert", &cert),
            ("C_md", &md),
            ("SETTINGS", put),
            ("C_settings", &text),
        ];
        match host["os"] == "windows" {
            true => vars.extend(PS_REMOTE),
            false => vars.push(("C_remote", REMOTE)),
        }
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

/// The accounts enroll sets up on HOST: its login and root, or root once;
/// a Windows Host's login only.
fn accounts(host: &Value) -> Vec<&str> {
    match host["user"].as_str().unwrap_or_default() {
        user if host["os"] == "windows" => vec![user],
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
/// VARS set first, through `roster run --json` (enroll.ps1 on a Windows
/// Host); what it read, or Err `HOST: ACCOUNT: LAST LINE OF ERROR`.
pub fn visit(host: &str, account: &str, vars: &[(&str, &str)]) -> Result<Seen, String> {
    let all = [&[("NAME", host), ("ACCOUNT", account)][..], vars].concat();
    let windows = callers::hosts()
        .iter()
        .any(|h| h["name"] == host && h["os"] == "windows");
    if windows {
        let mut text = String::new();
        for cmd in powershell(&all) {
            text = run(host, account, &cmd)?;
        }
        return Ok(seen(&text.replace("\r\n", "\n")));
    }
    let script: String = all
        .iter()
        .map(|(k, v)| format!("{k}={}\n", quote(v)))
        .collect();
    let mut cmd = format!("sh -c {}", quote(&(script + SCRIPT)));
    if account == "root" {
        cmd = format!("sudo -n -- {cmd}");
    }
    Ok(seen(&run(host, account, &cmd)?))
}

/// PowerShell code for a Windows Host, VARS then enroll.ps1, as commands
/// that each fit cmd's line: `powershell -EncodedCommand BASE64`, which cmd
/// and PowerShell (either may be OpenSSH's shell there) leave alone. Too
/// long for one, the code goes in pieces into a file in the user's temp
/// dir, and the last command removes it and runs its text.
fn powershell(vars: &[(&str, &str)]) -> Vec<String> {
    // A PowerShell literal: '...', with each kind of single quote doubled.
    let quote = |c: char| "'\u{2018}\u{2019}\u{201a}\u{201b}".contains(c);
    let lit = |s: &str| {
        let s: String = (s.chars())
            .flat_map(|c| [Some(c), quote(c).then_some(c)])
            .flatten()
            .collect();
        format!("'{s}'")
    };
    let code = (vars.iter())
        .map(|(k, v)| format!("${k} = {}\n", lit(v)))
        .collect::<String>()
        + PS_SCRIPT;
    let encoded = |code: &str| {
        // No progress records (CLIXML on stderr) from loading modules.
        let code = format!("$ProgressPreference = 'SilentlyContinue'\n{code}");
        let bytes: Vec<u8> = code.encode_utf16().flat_map(u16::to_le_bytes).collect();
        format!(
            "powershell -NoProfile -NonInteractive -EncodedCommand {}",
            base64(&bytes)
        )
    };
    if encoded(&code).len() <= WIN_LINE {
        return vec![encoded(&code)];
    }
    let file = format!(
        "(Join-Path ([IO.Path]::GetTempPath()) 'roster-server-enroll-{}.ps1')",
        std::process::id()
    );
    let (mut cmds, mut piece) = (Vec::new(), String::new());
    let mut chars = code.chars().peekable();
    while chars.peek().is_some() {
        piece.clear();
        // The UTF-16 length of the piece as a literal; 2800 + the wrapper
        // encode to under WIN_LINE.
        let mut size = 0;
        while let Some(c) = chars.next_if(|_| size < 2800) {
            size += c.len_utf16() * (1 + usize::from(quote(c)));
            piece.push(c);
        }
        let how = if cmds.is_empty() { "Write" } else { "Append" };
        cmds.push(encoded(&format!(
            "[IO.File]::{how}AllText({file}, {})",
            lit(&piece)
        )));
    }
    cmds.push(encoded(&format!(
        "$f = {file}; $s = [IO.File]::ReadAllText($f); Remove-Item $f; iex $s"
    )));
    cmds
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(match i <= c.len() {
                true => ABC[(n >> (18 - 6 * i) & 63) as usize] as char,
                false => '=',
            });
        }
    }
    out
}

/// `roster run --json HOST -- CMD`: its stdout, or Err `HOST: ACCOUNT:
/// LAST LINE OF ERROR`.
fn run(host: &str, account: &str, cmd: &str) -> Result<String, String> {
    let exe = std::env::current_exe().unwrap_or_default();
    let out = Command::new(exe.with_file_name("roster"))
        .arg("-c")
        .arg(crate::gate::home().join(".config/roster/roster.yml"))
        .args(["run", "--json", host, "--", cmd])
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
    Ok(ran["stdout"].as_str().unwrap_or_default().to_string())
}

/// What the read step printed.
fn seen(text: &str) -> Seen {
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
    seen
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
    let dir = crate::gate::test_env("ROSTER_SERVER_HOST_KEYS").unwrap_or_else(|| "/etc/ssh".into());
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
/// ("put", text), ("drop", "") or ("", "") to leave it. The rules go on top
/// of their lists, other keys stay (sorted, as roster writes them); a new
/// auto mode list gets `$defaults`, and goes when only that is left. Not
/// JSON: left alone. Undo puts back the file as it was before enroll when
/// nothing else changed it since (enroll.sh keeps that copy); this is for
/// a file that changed.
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
        // On top, so every line of the file's own stays as it was.
        let mut at = 0;
        for r in rules {
            match on {
                true if !a.iter().any(|x| x == r) => {
                    a.insert(at, (*r).into());
                    at += 1;
                }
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
    // Inventory text stays inside its cell: no control character (a line
    // break would start new Markdown), `\` and `|` escaped.
    let s = |h: &Value, k: &str| {
        let text = h[k].as_str().unwrap_or_default();
        let text: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        text.replace('\\', "\\\\").replace('|', "\\|")
    };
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
