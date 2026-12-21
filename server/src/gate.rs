//! `roster-server gate`: sshd's forced command for every Caller certificate.
//! The Caller is the certificate's key id (from sshd's ExposeAuthInfo file),
//! the command a JSON list of strings on stdin. Only `ls`, `check`, `run`
//! and `web` are allowed, each with only the options it lists; the gate
//! resolves every target to Hosts itself, refuses the whole command if one
//! is outside the Caller's Scope, and hands roster those Host names in an
//! argv it builds, never the Caller's. roster runs from beside this binary,
//! on the service user's Inventory, with a fixed PATH and nothing else
//! inherited.

use crate::authority;
use crate::log::{self, Entry};
use crate::policy::{self, Caller, Policy};
use serde_json::Value;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const REFUSED: u8 = 77;
pub const MALFORMED: u8 = 65;
/// The most stdin the gate reads; more is malformed.
const MAX_INPUT: u64 = 64 * 1024;
/// The PATH roster and the gate's helpers run with.
const PATH: &str = "/usr/local/bin:/usr/bin:/bin";
/// The commands a Caller may send, as each may be sent. A `[--flag]` here
/// is the only form of that flag the gate takes.
const USAGES: &[(&str, &str)] = &[
    ("ls", "ls [--json] [FILTER]"),
    ("check", "check [--json] [TARGET]"),
    ("run", "run [--json] [--sudo] TARGET -- CMD"),
    (
        "web",
        "web [-d BODY] [-H HEADER]... HOST [SERVICE] METHOD PATH",
    ),
];

/// The PATH for everything roster-server runs; see `test_env`.
pub fn path() -> String {
    test_env("ROSTER_SERVER_TEST_PATH").unwrap_or_else(|| PATH.into())
}

/// A `ROSTER_SERVER_*` override (run dir, service user, host keys, PATH),
/// read only by a debug build (the tests); a release build ignores them all.
pub fn test_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|_| cfg!(debug_assertions))
}

/// The service user's home, as sshd set it from the passwd entry.
pub fn home() -> PathBuf {
    std::env::var_os("HOME").unwrap_or_default().into()
}

pub type Fail = (u8, String);

pub fn refuse(msg: impl std::fmt::Display) -> Fail {
    (REFUSED, format!("refused: {msg}"))
}

fn malformed(why: &str) -> Fail {
    (MALFORMED, format!("malformed input: {why}"))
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
    authority::require_unlocked()?;
    let policy = policy::load().map_err(|e| (1, e))?;
    let caller = policy
        .callers
        .get(&name)
        .ok_or_else(|| refuse(format!("'{name}' is not a Caller")))?;
    let args = input()?;
    entry.cmd = log::redact(&args);
    if !clean(&args[0], false) {
        return Err(malformed("a control character in the command"));
    }
    let hosts = inventory()?;
    not_in_reach(&policy, &hosts)?;
    let req = parse(&args)?;
    match req.cmd {
        "ls" => ls(&req, &hosts, caller, entry),
        "check" => {
            let target = match req.words.first() {
                Some(t) => resolve(t, &hosts, caller)?,
                None => (hosts.iter().map(name_of))
                    .filter(|n| policy::is_name(n))
                    .filter(|n| resolve(n, &hosts, caller).is_ok())
                    .collect(),
            };
            act(&req, &target, entry)
        }
        "run" if req.flags.contains(&"--sudo") && !caller.sudo => {
            Err(refuse("--sudo needs this Caller's sudo grant"))
        }
        "run" => act(&req, &resolve(req.words[0], &hosts, caller)?, entry),
        _ if !caller.web => Err(refuse("web needs this Caller's web grant")),
        _ => {
            let host = req.words[0];
            let found = hosts.iter().find(|h| name_of(h) == host);
            match found.filter(|h| reaches(caller, h)) {
                Some(_) => act(&req, &[host], entry),
                None => Err(refuse(format!("'{host}' is not in your Scope"))),
            }
        }
    }
}

/// A request the gate takes: the command, its flags, `web`'s body and
/// headers, the words (FILTER, TARGET or HOST [SERVICE] METHOD PATH) and
/// `run`'s command after `--`.
#[derive(Default)]
struct Request<'a> {
    cmd: &'a str,
    flags: Vec<&'a str>,
    body: Option<&'a str>,
    headers: Vec<&'a str>,
    words: Vec<&'a str>,
    remote: &'a [String],
}

/// Check `args` against USAGES: only the flags a command lists, each alone
/// (no `=VALUE`, no `-dBODY`) and once; words that don't start with `-`;
/// no body or header read from a file (`@`). Control characters are
/// malformed, except tab, CR and newline in a body and in `run`'s command.
fn parse(args: &[String]) -> Result<Request<'_>, Fail> {
    let cmd = args[0].as_str();
    let usage = USAGES.iter().find(|(c, _)| *c == cmd).map(|(_, u)| *u);
    let usage = usage.ok_or_else(|| refuse(format!("'{cmd}' is not allowed")))?;
    let bad = || refuse(format!("the gate takes only `{usage}`"));
    let mut r = Request {
        cmd,
        ..Request::default()
    };
    let mut rest = args[1..].iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--" if cmd == "run" => {
                r.remote = rest.as_slice();
                break;
            }
            f @ ("-d" | "-H") if cmd == "web" => {
                let v = rest.next().ok_or_else(bad)?;
                if v.starts_with('@') {
                    return Err(refuse(format!("{f} @FILE would send the Server's files")));
                }
                match f {
                    "-d" if r.body.replace(v).is_some() => return Err(bad()),
                    "-d" => {}
                    _ => r.headers.push(v),
                }
            }
            f if f.starts_with('-')
                && usage.contains(&format!("[{f}]"))
                && !r.flags.contains(&f) =>
            {
                r.flags.push(f)
            }
            w if !w.is_empty() && !w.starts_with('-') => r.words.push(w),
            _ => return Err(bad()),
        }
    }
    let fits = match cmd {
        "ls" | "check" => r.words.len() <= 1,
        "run" => r.words.len() == 1 && !r.remote.is_empty(),
        _ => (3..=4).contains(&r.words.len()),
    };
    if !fits {
        return Err(bad());
    }
    let mut lines = r
        .body
        .into_iter()
        .chain(r.remote.iter().map(|s| s.as_str()));
    if !(r.words.iter().chain(&r.headers).all(|w| clean(w, false)) && lines.all(|l| clean(l, true)))
    {
        return Err(malformed("a control character where none belongs"));
    }
    Ok(r)
}

/// No control character, but tab, CR and newline when `lines`.
fn clean(s: &str, lines: bool) -> bool {
    !s.chars()
        .any(|c| c.is_control() && !(lines && "\t\r\n".contains(c)))
}

fn name_of(h: &Value) -> &str {
    h["name"].as_str().unwrap_or_default()
}

fn reaches(caller: &Caller, h: &Value) -> bool {
    caller.reaches(name_of(h), h["group"].as_str().unwrap_or_default())
}

/// TARGET's Hosts as roster finds them (per comma-separated word: the Hosts
/// of that name, else of that group), all in the Scope or refused whole.
fn resolve<'h>(target: &str, hosts: &'h [Value], caller: &Caller) -> Result<Vec<&'h str>, Fail> {
    let mut found = Vec::new();
    for word in target.split(',').map(str::trim).filter(|w| !w.is_empty()) {
        let named = |h: &&Value| name_of(h) == word;
        let these: Vec<_> = match hosts.iter().any(|h| named(&h)) {
            true => hosts.iter().filter(named).collect(),
            false => hosts.iter().filter(|h| h["group"] == word).collect(),
        };
        if these.is_empty()
            || !these
                .iter()
                .all(|h| reaches(caller, h) && policy::is_name(name_of(h)))
        {
            return Err(refuse(format!("'{word}' is not in your Scope")));
        }
        for n in these.into_iter().map(name_of) {
            if !found.contains(&n) {
                found.push(n);
            }
        }
    }
    match found.is_empty() {
        true => Err(refuse(format!("'{target}' names no Host"))),
        false => Ok(found),
    }
}

/// Run roster's `check`, `run` or `web` on `hosts`, from an argv built
/// here, its output going straight to the Caller; its exit code.
fn act(r: &Request, hosts: &[&str], entry: &mut Entry) -> Result<u8, Fail> {
    if hosts.is_empty() {
        return Err(refuse("no Host in your Scope"));
    }
    entry.hosts = hosts.iter().map(|h| h.to_string()).collect();
    let target = hosts.join(",");
    let mut argv: Vec<&str> = vec![r.cmd];
    argv.extend(&r.flags);
    match r.cmd {
        "web" => {
            argv.extend(["--stdin", "--"]);
            argv.extend(&r.words);
        }
        _ => argv.push(&target),
    }
    if r.cmd == "run" {
        argv.push("--");
        argv.extend(r.remote.iter().map(String::as_str));
    }
    let mut cmd = roster(&argv);
    let status = match r.cmd {
        // The body and headers go to roster on stdin, never in an argv.
        "web" => cmd.stdin(Stdio::piped()).spawn().and_then(|mut child| {
            use std::io::Write;
            let input = serde_json::json!({ "body": r.body, "headers": r.headers });
            let _ = (child.stdin.take().unwrap()).write_all(input.to_string().as_bytes());
            child.wait()
        }),
        _ => cmd.status(),
    };
    let status = status.map_err(|e| (1, format!("roster: {e}")))?;
    Ok(status.code().unwrap_or(1) as u8)
}

/// The one public key sshd accepted, from the file SSH_USER_AUTH names
/// (ExposeAuthInfo): `(TYPE, BASE64)`.
pub fn offered() -> Option<(String, String)> {
    let info = std::fs::read_to_string(std::env::var_os("SSH_USER_AUTH")?).ok()?;
    let keys: Vec<_> = info
        .lines()
        .filter(|l| l.starts_with("publickey "))
        .collect();
    let [key] = keys[..] else { return None };
    let mut words = key.split(' ').skip(1);
    Some((words.next()?.into(), words.next()?.into()))
}

/// The Caller's name and account from the certificate's key id,
/// `NAME[/ACCOUNT]`, which sshd exposes in the file SSH_USER_AUTH names as
/// `publickey TYPE-cert-v01@openssh.com BASE64`. ssh-keygen reads it.
fn identity() -> Result<(String, String), Fail> {
    let none = || refuse("no Caller certificate");
    let (kind, blob) = offered().ok_or_else(none)?;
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
/// Empty stdin with an ssh command (`ssh -n SERVER ls --json`): that
/// command split at spaces, without a shell, and no quotes or backslashes.
fn input() -> Result<Vec<String>, Fail> {
    let mut raw = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut raw)
        .map_err(|e| malformed(&e.to_string()))?;
    if raw.len() as u64 > MAX_INPUT {
        return Err(malformed("longer than 64 KiB"));
    }
    let line = std::env::var("SSH_ORIGINAL_COMMAND").unwrap_or_default();
    if raw.trim_ascii().is_empty() && !line.trim().is_empty() {
        if line.len() as u64 > MAX_INPUT || line.contains(['\'', '"', '\\']) {
            return Err(malformed("quoted arguments need the JSON form"));
        }
        return Ok(line.split_ascii_whitespace().map(String::from).collect());
    }
    match serde_json::from_slice::<Vec<String>>(&raw) {
        Ok(args) if !args.is_empty() => Ok(args),
        _ => Err(malformed("send one JSON list of strings, e.g. [\"ls\"]")),
    }
}

/// Every Host, from `roster ls --json`.
fn inventory() -> Result<Vec<Value>, Fail> {
    let out = roster(&["ls", "--json"]).output();
    let out = out.map_err(|e| (1, format!("roster: {e}")))?;
    if !out.status.success() {
        return Err((1, "roster ls --json failed".into()));
    }
    let doc: Value =
        serde_json::from_slice(&out.stdout).map_err(|e| (1, format!("roster ls --json: {e}")))?;
    Ok(doc["hosts"].as_array().cloned().unwrap_or_default())
}

/// Refuse everything while the Server is itself a Host in a Mesh group or
/// in any Caller's Scope.
fn not_in_reach(policy: &Policy, hosts: &[Value]) -> Result<(), Fail> {
    let server = server()?;
    for h in hosts.iter().filter(|h| server(h)) {
        let why = match policy.callers.iter().find(|(_, c)| reaches(c, h)) {
            _ if h["mesh"] == true => "in a Mesh group".to_string(),
            Some((c, _)) => format!("in {c}'s Scope"),
            None => continue,
        };
        let n = name_of(h);
        return Err(refuse(format!(
            "the Server is Host '{n}', {why}; the gate runs nothing until an Admin takes it out"
        )));
    }
    Ok(())
}

/// Whether a Host is the Server: named as this machine, or at one of its
/// addresses (`ip -o addr`; loopback ones cover 127/8 and ::1), its
/// hostname, `localhost` or an unspecified address; a DNS name counts by
/// what it resolves to. An address the Server is reached at through NAT or
/// a port forward can't be told apart: never_enroll covers those.
pub fn server() -> Result<impl Fn(&Value) -> bool, Fail> {
    let addrs = helper("ip", &["-o", "addr", "show"], "")?;
    let addrs: Vec<std::net::IpAddr> = (addrs.split_whitespace().collect::<Vec<_>>())
        .windows(2)
        .filter(|w| w[0].starts_with("inet"))
        .filter_map(|w| w[1].split('/').next()?.parse().ok())
        .collect();
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let short = |s: &str| {
        s.trim()
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let me = move |n: &str| {
        !short(n).is_empty() && (short(n) == short(&host) || short(n) == "localhost")
    };
    let local = move |a: &std::net::IpAddr| {
        addrs.contains(a)
            || a.is_unspecified()
            || (a.is_loopback() && addrs.iter().any(|m| m.is_loopback()))
    };
    Ok(move |h: &Value| {
        let ip = h["ip"].as_str().unwrap_or_default();
        let ip = if ip.is_empty() { name_of(h) } else { ip };
        me(name_of(h))
            || match ip.parse::<std::net::IpAddr>() {
                Ok(a) => local(&a),
                // A DNS name: where it resolves (`getent ahosts`) now.
                Err(_) => {
                    me(ip)
                        || (helper("getent", &["ahosts", "--", ip], "").unwrap_or_default())
                            .lines()
                            .filter_map(|l| l.split_whitespace().next()?.parse().ok())
                            .any(|a| local(&a))
                }
            }
    })
}

/// `ls [--json] [FILTER]`: roster's own listing, cut to the Scope. A Host
/// outside the Scope is reported as roster reports a Host that isn't there.
/// FILTER matches as roster's: a comma-separated word equal to a Host's
/// name, group, type or product.
fn ls(r: &Request, hosts: &[Value], caller: &Caller, entry: &mut Entry) -> Result<u8, Fail> {
    let filter = r.words.first();
    let field = |h: &Value, k: &str| h[k].as_str().unwrap_or_default().to_string();
    let matches = |h: &Value| match filter {
        None => true,
        Some(f) => (f.split(',').map(str::trim)).any(|w| {
            !w.is_empty()
                && ["name", "group", "type", "product"]
                    .iter()
                    .any(|k| field(h, k) == w)
        }),
    };
    let hosts: Vec<_> = (hosts.iter())
        .filter(|h| matches(h) && reaches(caller, h))
        .cloned()
        .collect();
    if let (Some(f), true) = (filter, hosts.is_empty()) {
        eprintln!("roster: '{f}' matched no Host name, group, type or product");
        return Ok(1);
    }
    entry.hosts = hosts.iter().map(|h| field(h, "name")).collect();
    if r.flags.contains(&"--json") {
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
/// (`~/.config/roster/roster.yml`), with only HOME, the fixed PATH and the
/// run dir as XDG_RUNTIME_DIR (askpass sockets and web sessions live there
/// and die with the CA). stdin is closed; stderr goes to the Caller.
fn roster(args: &[&str]) -> Command {
    let exe = std::env::current_exe().unwrap_or_default();
    let home = home();
    let mut cmd = Command::new(exe.with_file_name("roster"));
    cmd.arg("-c")
        .arg(home.join(".config/roster/roster.yml"))
        .args(args)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", path())
        .env("XDG_RUNTIME_DIR", authority::run_dir())
        .current_dir(&home)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit());
    cmd
}

/// Run a helper (ssh-keygen, ip) with `input` on stdin; its stdout.
fn helper(program: &str, args: &[&str], input: &str) -> Result<String, Fail> {
    use std::io::Write;
    let mut child = Command::new(program)
        .args(args)
        .env_clear()
        .env("HOME", home())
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
