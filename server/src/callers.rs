//! Callers: `allow` adds one and certifies its key, `revoke` blocks one at
//! once through sshd's revocation list (a KRL beside the policy), `revoke
//! --all` replaces the day's CA, `ls` lists them, `log` shows the gate's log.

use crate::authority::{self, fail};
use crate::policy::{self, Caller, Kind};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The Admin commands this module runs.
pub const COMMANDS: &[&str] = &["allow", "revoke", "ls", "log"];

/// sshd's `RevokedKeys` file: `~/.config/roster-server/revoked.krl`.
pub fn krl() -> PathBuf {
    policy::path().with_file_name("revoked.krl")
}

/// `allow|revoke|ls|log ...`; Err is a usage error.
pub fn command(cmd: &str, parser: &mut lexopt::Parser) -> Result<(), String> {
    use lexopt::prelude::*;
    authority::admin_only(cmd);
    let (mut name, mut key, mut pickup, mut scope) = (None::<String>, None, None, Vec::new());
    let (mut sudo, mut web, mut json, mut all) = (false, false, false, false);
    while let Some(arg) = parser.next().map_err(|e| e.to_string())? {
        match arg {
            Long("key") if cmd == "allow" => {
                key = Some(PathBuf::from(parser.value().map_err(|e| e.to_string())?))
            }
            Long("pickup") if cmd == "allow" => {
                pickup = Some(PathBuf::from(parser.value().map_err(|e| e.to_string())?))
            }
            Long("scope") if cmd == "allow" => {
                let v = parser
                    .value()
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .into_owned();
                scope.extend(v.split(',').map(String::from));
            }
            Long("sudo") if cmd == "allow" => sudo = true,
            Long("web") if cmd == "allow" => web = true,
            Long("json") if cmd == "ls" => json = true,
            Long("all") if cmd == "revoke" && name.is_none() => all = true,
            Value(v) if cmd != "ls" && name.is_none() && !all => {
                name = Some(v.to_string_lossy().into_owned())
            }
            arg => return Err(arg.unexpected().to_string()),
        }
    }
    if let Some(bad) = name.iter().chain(&scope).find(|n| !policy::is_name(n)) {
        return Err(format!("'{bad}' isn't a name (letters, digits, . _ -)"));
    }
    match (cmd, name) {
        ("allow", Some(name)) => {
            let key = key.ok_or("allow needs --key FILE")?;
            allow(&name, &key, pickup.as_deref(), scope, [sudo, web])?
        }
        ("allow", None) => return Err("allow needs NAME --key FILE".into()),
        ("revoke", _) if all => authority::revoke_all(),
        ("revoke", Some(name)) => revoke(&name),
        ("revoke", None) => return Err("revoke needs NAME or --all".into()),
        ("ls", _) => ls(json),
        (_, name) => log(name.as_deref()),
    }
    Ok(())
}

pub fn load() -> policy::Policy {
    policy::load().unwrap_or_else(|e| match std::fs::exists(policy::path()) {
        Ok(false) => policy::Policy::default(),
        _ => fail(1, e),
    })
}

pub fn save(policy: &policy::Policy) {
    if let Err(e) = policy::save(policy) {
        fail(1, e)
    }
}

/// Every Host, from `roster ls --json` on the service user's Inventory.
pub fn hosts() -> Vec<serde_json::Value> {
    let exe = std::env::current_exe().unwrap_or_default();
    let inventory = crate::gate::home().join(".config/roster/roster.yml");
    let out = Command::new(exe.with_file_name("roster"))
        .arg("-c")
        .arg(inventory)
        .args(["ls", "--json"])
        .stderr(Stdio::inherit())
        .output();
    let doc: serde_json::Value = match out {
        Ok(o) if o.status.success() => serde_json::from_slice(&o.stdout).unwrap_or_default(),
        _ => fail(1, "can't read the Inventory with `roster ls --json`"),
    };
    doc["hosts"].as_array().cloned().unwrap_or_default()
}

/// A Host Caller's Scope when none is given: its own group. Refused (for
/// CMD) when that reaches more than the group's Hosts: `all`, no group, or
/// a group named as a Host.
pub fn own_group(cmd: &str, host: &serde_json::Value, hosts: &[serde_json::Value]) -> String {
    let group = host["group"].as_str().unwrap_or_default();
    if group == "all" || !policy::is_name(group) || hosts.iter().any(|h| h["name"] == group) {
        fail(
            1,
            format!(
                "{cmd}: '{}' is in group '{group}', which reaches more than its own Hosts: give --scope",
                host["name"].as_str().unwrap_or_default()
            ),
        );
    }
    group.into()
}

/// Whether ssh-keygen finds the key in FILE in the revocation list.
pub fn revoked(file: &Path) -> bool {
    let krl = krl();
    krl.exists()
        && Command::new("ssh-keygen")
            .arg("-Qf")
            .args([&krl, file])
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| !s.success())
}

/// Add KEYS (`TYPE BASE64` lines) to the revocation list, making it if new.
pub fn revoke_keys(keys: &[&String]) {
    let krl = krl();
    let _ = std::fs::create_dir_all(krl.parent().unwrap());
    let mut cmd = Command::new("ssh-keygen");
    cmd.arg("-k").arg("-q");
    if krl.exists() {
        cmd.arg("-u");
    }
    let child = cmd
        .arg("-f")
        .arg(&krl)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn();
    let ok = child.is_ok_and(|mut c| {
        let text: String = keys.iter().map(|k| format!("{k}\n")).collect();
        let _ = c.stdin.take().unwrap().write_all(text.as_bytes());
        c.wait().is_ok_and(|s| s.success())
    });
    if !ok {
        fail(1, format!("revoke: can't update {}", krl.display()));
    }
}

/// The public key in FILE as `TYPE BASE64`, refused if it's revoked.
fn read_key(file: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let fingerprint = Command::new("ssh-keygen").arg("-lf").arg(file).output();
    if !fingerprint.is_ok_and(|o| o.status.success()) || text.lines().count() != 1 {
        return Err(format!("{} isn't one public key", file.display()));
    }
    if revoked(file) {
        fail(
            1,
            format!(
                "allow: the key in {} is revoked: ask for a new one",
                file.display()
            ),
        );
    }
    Ok(text
        .split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" "))
}

fn allow(
    name: &str,
    file: &Path,
    pickup: Option<&Path>,
    mut scope: Vec<String>,
    [sudo, web]: [bool; 2],
) -> Result<(), String> {
    let key = read_key(file).map_err(|e| format!("--key {e}"))?;
    let pickup = pickup
        .map(read_key)
        .transpose()
        .map_err(|e| format!("--pickup {e}"))?;
    if pickup.as_ref() == Some(&key) {
        return Err("--pickup must be a key of its own, not the --key one".into());
    }
    let hosts = hosts();
    let kind = match hosts.iter().find(|h| h["name"] == name) {
        Some(host) => {
            if scope.is_empty() {
                scope.push(own_group("allow", host, &hosts));
            }
            Kind::Host
        }
        None => Kind::Person,
    };
    if scope.is_empty() {
        return Err(format!("'{name}' is a Person Caller: give --scope GROUPS"));
    }
    if kind == Kind::Host && pickup.is_some() {
        return Err(format!(
            "'{name}' is a Host: only a Person Caller has a pickup key"
        ));
    }
    let mut policy = load();
    let keys = [("-".to_string(), key)].into();
    let caller = Caller {
        kind,
        scope,
        sudo,
        web,
        keys,
        pickup,
    };
    // Keys the Caller had before and no longer has are blocked now.
    if let Some(old) = policy.callers.get(name) {
        let new: Vec<_> = caller.keys.values().chain(&caller.pickup).collect();
        let gone: Vec<_> = (old.keys.values().chain(&old.pickup))
            .filter(|k| !new.contains(k))
            .collect();
        if !gone.is_empty() {
            revoke_keys(&gone);
        }
    }
    let kind = if kind == Kind::Host { "host" } else { "person" };
    let line = format!("allowed {name}: {kind}, scope {}", caller.scope.join(","));
    policy.callers.insert(name.into(), caller);
    save(&policy);
    if authority::until().is_none() {
        println!("{line}; no certificate while the Server is locked");
        return Ok(());
    }
    println!("{line}");
    let cert = authority::sign(name, None, file).unwrap_or_else(|(c, m)| fail(c.into(), m));
    println!("{}", cert.display());
    Ok(())
}

pub fn revoke(name: &str) {
    let mut policy = load();
    let Some(caller) = policy.callers.remove(name) else {
        fail(1, format!("revoke: '{name}' is not a Caller"));
    };
    let keys: Vec<_> = caller.keys.values().chain(&caller.pickup).collect();
    if !keys.is_empty() {
        revoke_keys(&keys);
    }
    save(&policy);
    authority::forget(name);
    println!(
        "roster-server: revoked {name}: its keys are in {}",
        krl().display()
    );
    if caller.enrolled() {
        crate::push::cleanup(name);
    }
}

fn ls(json: bool) {
    let policy = load();
    let (issued, until) = (authority::issued(), authority::until().map(authority::utc));
    let cert = |name: &String| until.clone().filter(|_| issued.contains(name));
    if json {
        let callers: Vec<_> = policy
            .callers
            .iter()
            .map(|(name, c)| {
                serde_json::json!({"name": name, "kind": c.kind, "scope": c.scope,
                    "sudo": c.sudo, "web": c.web, "certificate": cert(name)})
            })
            .collect();
        let doc = serde_json::json!({ "v": 1, "callers": callers, "cleanup": policy.cleanup });
        println!("{doc}");
        return;
    }
    for (name, c) in &policy.callers {
        let kind = if c.kind == Kind::Host {
            "host"
        } else {
            "person"
        };
        let flags: Vec<_> = [("sudo", c.sudo), ("web", c.web)]
            .iter()
            .filter(|f| f.1)
            .map(|f| f.0)
            .collect();
        let flags = if flags.is_empty() {
            "-".into()
        } else {
            flags.join(",")
        };
        let cert = cert(name).map_or("none".into(), |u| format!("until {u}"));
        println!("{name}  {kind}  {}  {flags}  {cert}", c.scope.join(","));
    }
    if !policy.cleanup.is_empty() {
        println!("cleanup queued: {}", policy.cleanup.join(","));
    }
}

/// The gate's log lines from the journal, only NAME's when given.
fn log(name: Option<&str>) {
    let out = Command::new("journalctl")
        .args(["-t", "roster-server", "-o", "cat", "--no-pager"])
        .stderr(Stdio::inherit())
        .output();
    let out = match out {
        Ok(o) if o.status.success() => o.stdout,
        _ => fail(1, "log: journalctl -t roster-server failed"),
    };
    let want = name.map(|n| format!(" caller={n} "));
    for line in String::from_utf8_lossy(&out).lines() {
        if want.as_ref().is_none_or(|w| line.contains(w.as_str())) {
            println!("{line}");
        }
    }
}
