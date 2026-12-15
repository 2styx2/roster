//! `roster-server gate`: sshd's forced command for every Caller certificate.
//! The Caller is the certificate's key id (from sshd's ExposeAuthInfo file),
//! the command a JSON list of strings on stdin. Only `ls` is allowed so far;
//! roster runs from beside this binary, on the service user's Inventory,
//! with a fixed PATH and nothing else inherited.

use crate::log::{self, Entry};
use crate::policy::{self, Caller};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const REFUSED: u8 = 77;
pub const MALFORMED: u8 = 65;
/// The most stdin the gate reads; more is malformed.
const MAX_INPUT: u64 = 64 * 1024;
/// The PATH roster and the gate's helpers run with.
const PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// The PATH for everything roster-server runs. Only a debug build (the
/// tests) lets `ROSTER_SERVER_TEST_PATH` replace it; a release build has
/// no way to change it.
pub fn path() -> String {
    match std::env::var("ROSTER_SERVER_TEST_PATH") {
        Ok(p) if cfg!(debug_assertions) => p,
        _ => PATH.into(),
    }
}

/// The service user's home, as sshd set it from the passwd entry.
pub fn home() -> PathBuf {
    std::env::var_os("HOME").unwrap_or_default().into()
}

type Fail = (u8, String);

fn refuse(msg: impl std::fmt::Display) -> Fail {
    (REFUSED, format!("refused: {msg}"))
}

/// Run one request and log it; the exit code is the gate's.
pub fn run() -> u8 {
    let start = std::time::Instant::now();
    let mut entry = Entry::default();
    let code = match serve(&mut entry) {
        Ok(code) => code,
        Err((code, msg)) => {
            eprintln!("roster-server: {msg}");
            entry.reason = msg;
            code
        }
    };
    log::write(&log::line(&entry, code, start.elapsed()));
    code
}

fn serve(entry: &mut Entry) -> Result<u8, Fail> {
    let (name, account) = identity()?;
    entry.caller = name.clone();
    entry.account = account;
    let policy = policy::load().map_err(|e| (1, e))?;
    let caller = policy
        .callers
        .get(&name)
        .ok_or_else(|| refuse(format!("'{name}' is not a Caller")))?;
    let args = input()?;
    entry.cmd = serde_json::Value::from(args.clone()).to_string();
    match args[0].as_str() {
        "ls" => ls(&args[1..], caller, entry),
        cmd => Err(refuse(format!("'{cmd}' is not allowed"))),
    }
}

/// The Caller's name and account from the certificate's key id,
/// `NAME[/ACCOUNT]`, which sshd exposes in the file SSH_USER_AUTH names as
/// `publickey TYPE-cert-v01@openssh.com BASE64`. ssh-keygen reads it.
fn identity() -> Result<(String, String), Fail> {
    let none = || refuse("no Caller certificate");
    let file = std::env::var_os("SSH_USER_AUTH").ok_or_else(none)?;
    let info = std::fs::read_to_string(file).map_err(|_| none())?;
    let keys: Vec<_> = info
        .lines()
        .filter(|l| l.starts_with("publickey "))
        .collect();
    let [key] = keys[..] else { return Err(none()) };
    let mut words = key.split(' ').skip(1);
    let (Some(kind), Some(blob)) = (words.next(), words.next()) else {
        return Err(none());
    };
    if !kind.ends_with("-cert-v01@openssh.com") {
        return Err(none());
    }
    let out = helper(
        "ssh-keygen",
        &["-L", "-f", "-"],
        &format!("{kind} {blob}\n"),
    )?;
    let id = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("Key ID: \"")?.strip_suffix('"'))
        .ok_or_else(none)?;
    let (name, account) = id.split_once('/').unwrap_or((id, "-"));
    if !policy::is_name(name) || (account != "-" && !policy::is_name(account)) {
        return Err(refuse(format!("key id '{id}' is not NAME/ACCOUNT")));
    }
    Ok((name.into(), account.into()))
}

/// stdin: one JSON array of strings, not empty, at most MAX_INPUT bytes.
fn input() -> Result<Vec<String>, Fail> {
    let malformed = |why: &str| (MALFORMED, format!("malformed input: {why}"));
    let mut raw = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut raw)
        .map_err(|e| malformed(&e.to_string()))?;
    if raw.len() as u64 > MAX_INPUT {
        return Err(malformed("longer than 64 KiB"));
    }
    match serde_json::from_slice::<Vec<String>>(&raw) {
        Ok(args) if !args.is_empty() => Ok(args),
        _ => Err(malformed("send one JSON list of strings, e.g. [\"ls\"]")),
    }
}

/// `ls [--json] [FILTER]`: roster's own listing, cut to the Scope. A Host
/// outside the Scope is reported as roster reports a Host that isn't there.
fn ls(args: &[String], caller: &Caller, entry: &mut Entry) -> Result<u8, Fail> {
    let (mut json, mut filter) = (false, None);
    for a in args {
        match a.as_str() {
            "--json" if !json => json = true,
            f if !f.starts_with('-') && filter.is_none() => filter = Some(f),
            _ => return Err(refuse(format!("ls takes --json and one FILTER, not '{a}'"))),
        }
    }
    let mut roster_args = vec!["ls", "--json"];
    roster_args.extend(filter);
    let out = roster(&roster_args)?;
    if !out.status.success() {
        return Ok(out.status.code().unwrap_or(1) as u8);
    }
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| (1, format!("roster ls --json: {e}")))?;
    let field = |h: &serde_json::Value, k: &str| h[k].as_str().unwrap_or_default().to_string();
    let hosts: Vec<_> = doc["hosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|h| caller.reaches(&field(h, "name"), &field(h, "group")))
        .cloned()
        .collect();
    if let (Some(f), true) = (filter, hosts.is_empty()) {
        eprintln!("roster: '{f}' matched no Host name, group, type or product");
        return Ok(1);
    }
    entry.hosts = hosts.iter().map(|h| field(h, "name")).collect();
    if json {
        println!("{}", serde_json::json!({ "v": 1, "hosts": hosts }));
        return Ok(0);
    }
    // roster's text columns: name, group, address, access, title.
    let rows: Vec<[String; 5]> = hosts
        .iter()
        .map(|h| ["name", "group", "ip", "access", "title"].map(|k| field(h, k)))
        .collect();
    let mut width = [0; 5];
    for row in &rows {
        for (w, cell) in width.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    for row in &rows {
        let line: String = row
            .iter()
            .zip(width)
            .map(|(c, w)| format!("{c:w$}  "))
            .collect();
        println!("{}", line.trim_end());
    }
    Ok(0)
}

/// The roster beside this binary, on the service user's Inventory
/// (`~/.config/roster/roster.yml`), with only HOME and the fixed PATH.
/// stderr goes to the Caller as roster wrote it.
fn roster(args: &[&str]) -> Result<std::process::Output, Fail> {
    let exe = std::env::current_exe().map_err(|e| (1, e.to_string()))?;
    let home = home();
    let inventory = home.join(".config/roster/roster.yml");
    Command::new(exe.with_file_name("roster"))
        .arg("-c")
        .arg(inventory)
        .args(args)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", path())
        .current_dir(&home)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| (1, format!("roster: {e}")))
}

/// Run a helper (ssh-keygen) with `input` on stdin; its stdout.
fn helper(program: &str, args: &[&str], input: &str) -> Result<String, Fail> {
    use std::io::Write;
    let mut child = Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| (1, format!("{program}: {e}")))?;
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child
        .wait_with_output()
        .map_err(|e| (1, format!("{program}: {e}")))?;
    Ok(String::from_utf8_lossy(&out.stdout).into())
}
