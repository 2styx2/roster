//! `roster run TARGET -- CMD`: run CMD on every Host TARGET names, in
//! parallel, each output line labelled `host: `; or one JSON document.

use crate::inventory::{Host, Inventory};
use crate::vault::{self, Secret};
use crate::{Fail, askpass, errors};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// At most this many Hosts run at once.
const WORKERS: usize = 32;
/// Seconds ssh waits to connect, so a down Host can't hold up the rest.
const CONNECT_TIMEOUT: u32 = 10;

/// What one Host gave back; stdout and stderr are kept only for `--json`.
struct Outcome {
    exit: Option<i32>,
    stdout: String,
    stderr: String,
}

pub fn run(
    inv: &Inventory,
    target: &str,
    cmd: Vec<OsString>,
    json: bool,
    sudo: bool,
) -> Result<(), Fail> {
    if cmd.is_empty() {
        return Err(crate::usage_error("run needs a command after TARGET"));
    }
    let mut hosts = inv.targets(target)?;
    hosts.retain(|h| {
        let keep = h.reviewed;
        if !keep {
            eprintln!("roster: {}: skipped: unreviewed", h.name);
        }
        keep
    });
    if hosts.is_empty() {
        let msg = format!("'{target}' left no reviewed Host to run on");
        return Err(Fail { code: 1, msg });
    }
    // Every password first, one prompt at a time, before any thread starts.
    let (mut memo, mut jobs) = (vault::Memo::default(), Vec::with_capacity(hosts.len()));
    for h in &hosts {
        let login = match h.enroll {
            true => None,
            false => memo.resolve(&h.auth, &h.name)?,
        };
        let root = match sudo {
            true => Some(memo.resolve(h.sudo.as_deref().unwrap_or(&h.auth), &h.name)?),
            false => None,
        };
        jobs.push((*h, login, root));
    }
    let outcomes = parallel(&jobs, |(host, login, root)| {
        let remote = match root {
            Some(password) => as_root(&cmd, password.is_some()),
            None => cmd.clone(),
        };
        let password = root.as_ref().and_then(Option::as_deref);
        one(host, login.as_deref(), &remote, password, json, sudo)
    });
    if json {
        let docs = hosts.iter().zip(&outcomes).map(|(h, o)| {
            serde_json::json!({"host": h.name, "exit": o.exit, "stdout": o.stdout, "stderr": o.stderr})
        });
        let docs: Vec<_> = docs.collect();
        println!("{}", serde_json::json!({"v": 1, "hosts": docs}));
    }
    let failed = hosts
        .iter()
        .zip(&outcomes)
        .filter(|(_, o)| o.exit != Some(0));
    let failed: Vec<_> = failed.map(|(h, _)| h.name.as_str()).collect();
    // One Host named (not a group): its exit code, unless ssh itself failed.
    let code = match outcomes[0].exit {
        Some(c @ 1..=254) if hosts[0].name == target => c as u8,
        _ => 1,
    };
    match failed.is_empty() {
        true => Ok(()),
        false => Err(Fail {
            code,
            msg: format!("run: failed on {}", failed.join(", ")),
        }),
    }
}

/// `f` on every item, at most WORKERS at once; the results in item order.
pub fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..WORKERS.min(items.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    *results[i].lock().unwrap() = Some(f(item));
                }
            });
        }
    });
    let results = results.into_iter().map(|m| m.into_inner().unwrap());
    results.map(|r| r.expect("every item ran")).collect()
}

/// `sudo -S -p '' -- sh -c 'exec </dev/null; CMD'`, the password read from
/// stdin; without one, `sudo -n` (for NOPASSWD). A CMD of one word is a shell
/// line, as ssh takes it; of several, each arrives as it was given.
fn as_root(cmd: &[OsString], password: bool) -> Vec<OsString> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let flags: &[u8] = if password { b"-S -p ''" } else { b"-n" };
    let mut inner = b"exec </dev/null;".to_vec();
    for word in cmd {
        inner.push(b' ');
        match cmd.len() {
            1 => inner.extend(word.as_bytes()),
            _ => inner.extend(quoted(word.as_bytes())),
        }
    }
    let line = [b"sudo ", flags, b" -- sh -c ", &quoted(&inner)].concat();
    vec![OsString::from_vec(line)]
}

/// `word` single-quoted for sh.
fn quoted(word: &[u8]) -> Vec<u8> {
    let parts: Vec<_> = word.split(|&b| b == b'\'').collect();
    [b"'", &parts.join(&b"'\\''"[..])[..], b"'"].concat()
}

/// Run CMD on one Host, streaming its lines (or collecting them for JSON).
/// A sudo `password` goes to ssh's stdin and is masked in every line. Its
/// stderr is held back until its stdout starts, or it ends: what ssh or
/// sudo say when they fail is then told in roster's words.
fn one(
    host: &Host,
    secret: Option<&Secret>,
    cmd: &[OsString],
    password: Option<&Secret>,
    json: bool,
    sudo: bool,
) -> Outcome {
    let mut ssh = crate::remote::command("ssh");
    if secret.is_none() {
        ssh.args(["-o", "BatchMode=yes"]);
    }
    ssh.args(["-o", &format!("ConnectTimeout={CONNECT_TIMEOUT}")])
        .arg(&host.name)
        .arg("--")
        .args(cmd)
        .stdin(match password {
            Some(_) => Stdio::piped(),
            None => Stdio::null(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let name = host.name.as_str();
    let mask = password.map(Secret::expose);
    let (mut stdout, mut stderr, mut held) = (String::new(), String::new(), Vec::new());
    let (keep_out, keep_err, hold) = (&mut stdout, &mut stderr, &mut held);
    let begun = &AtomicBool::new(false);
    let status = std::thread::scope(|s| {
        let started = move |child: &mut Child| {
            if let (Some(mut i), Some(p)) = (child.stdin.take(), mask) {
                let _ = i.write_all(p.as_bytes()).and_then(|()| i.write_all(b"\n"));
            }
            let copy = |hold| Lines {
                host: name,
                json,
                mask,
                begun,
                hold,
            };
            if let Some(o) = child.stdout.take() {
                let mut out = copy(None);
                s.spawn(move || out.copy(o, keep_out, &mut io::stdout()));
            }
            if let Some(e) = child.stderr.take() {
                let mut err = copy(Some(hold));
                s.spawn(move || err.copy(e, keep_err, &mut io::stderr()));
            }
        };
        match secret {
            Some(secret) => askpass::run_with(ssh, secret, started),
            None => ssh.spawn().and_then(|mut child| {
                started(&mut child);
                child.wait()
            }),
        }
    });
    let exit = status.as_ref().ok().and_then(ExitStatus::code);
    let auth = secret.map(|_| host.auth.as_str());
    let why = match (&status, exit) {
        (Err(e), _) => Some(errors::spawn("ssh", e)),
        (_, Some(255)) => Some(errors::ssh(host, auth, &held.join("\n"))),
        (_, Some(c)) if sudo && c != 0 => errors::sudo(host, &held.join("\n")),
        _ => None,
    };
    match why {
        _ if json => {}
        Some(why) => eprintln!("roster: {name}: {why}"),
        None => held.iter().for_each(|l| eprintln!("{name}: {l}")),
    }
    Outcome {
        exit,
        stdout,
        stderr,
    }
}

/// How one of a Host's streams is copied: labelled `host: `, `mask` shown
/// as `********`; stderr is held back (`hold`) until stdout has `begun`.
struct Lines<'a> {
    host: &'a str,
    json: bool,
    mask: Option<&'a str>,
    begun: &'a AtomicBool,
    hold: Option<&'a mut Vec<String>>,
}

impl Lines<'_> {
    /// Copy `from` line by line: into `keep` for JSON, else to `to`, a whole
    /// line per write so Hosts never interleave mid-line.
    fn copy(&mut self, from: impl Read, keep: &mut String, to: &mut impl Write) {
        let mut from = BufReader::new(from);
        let mut line = Vec::new();
        while matches!(from.read_until(b'\n', &mut line), Ok(n) if n > 0) {
            let mut text = String::from_utf8_lossy(&line).into_owned();
            if let Some(m) = self.mask.filter(|m| text.contains(m)) {
                text = text.replace(m, "********");
            }
            line.clear();
            if self.json {
                keep.push_str(&text);
            }
            let text = text.strip_suffix('\n').unwrap_or(&text).to_string();
            match self.hold.as_mut() {
                Some(hold) if self.json || !self.begun.load(Ordering::Relaxed) => {
                    hold.push(text);
                    continue;
                }
                Some(hold) => {
                    for held in hold.drain(..) {
                        let _ = writeln!(to, "{}: {held}", self.host);
                    }
                }
                None if self.json => continue,
                None => self.begun.store(true, Ordering::Relaxed),
            }
            let _ = writeln!(to, "{}: {text}", self.host);
        }
    }
}
