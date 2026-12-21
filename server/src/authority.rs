//! Authority: the day's CA. `unlock` opens the vault through roster and makes
//! a CA in the run dir (tmpfs, owner-only); `sign` (for allow, enroll, push
//! and pickup) certifies a Caller's key until the vault session ends; `lock`
//! destroys the CA and locks the vault; `status` reports it. "Locked" means the CA is absent or its day is over.
//!
//! Run dir: `ca`, `ca.pub` (the CA), `until` (the session's end, Unix
//! seconds), `issued` (one Caller name per certificate signed today, and
//! `-NAME` when NAME is revoked; only ever appended to).

use crate::gate::Fail;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// The Admin commands this module runs.
pub const COMMANDS: &[&str] = &["unlock", "lock", "status"];
/// How long `roster vault unlock` keeps the session: 12 h.
const SESSION: u64 = 12 * 3600;
/// The exit code for "the Server is locked".
pub const LOCKED: i32 = 75;

/// Print `roster-server: MSG` and exit with `code`.
pub fn fail(code: i32, msg: impl std::fmt::Display) -> ! {
    eprintln!("roster-server: {msg}");
    std::process::exit(code)
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `$ROSTER_SERVER_RUN` (tests), else `/run/user/UID/roster-server`.
pub fn run_dir() -> PathBuf {
    match crate::gate::test_env("ROSTER_SERVER_RUN") {
        Some(dir) => dir.into(),
        None => {
            let uid = std::fs::metadata("/proc/self").map_or(0, |m| m.uid());
            format!("/run/user/{uid}/roster-server").into()
        }
    }
}

/// The vault session's end while unlocked, else None.
pub fn until() -> Option<u64> {
    let dir = run_dir();
    let until = std::fs::read_to_string(dir.join("until")).ok()?;
    let until: u64 = until.trim().parse().ok()?;
    (dir.join("ca").is_file() && until > now()).then_some(until)
}

/// The vault session's end, or Err (75) with the locked line.
pub fn require_unlocked() -> Result<u64, Fail> {
    let msg = "the Server is locked: an Admin runs `roster-server unlock`";
    until().ok_or_else(|| (LOCKED as u8, msg.into()))
}

/// Unix seconds as `YYYY-MM-DDTHH:MM:SSZ` (days to a civil date, per
/// Howard Hinnant's algorithm).
pub fn utc(t: u64) -> String {
    let (z, s) = (t / 86400 + 719468, t % 86400);
    let (era, doe) = (z / 146097, z % 146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    format!(
        "{y}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// Run PROGRAM ARGS with stdin and stderr inherited; its stdout if it worked.
fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stderr(std::process::Stdio::inherit())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The service user's name: `roster-server`, or `$ROSTER_SERVER_USER`.
pub fn user() -> String {
    crate::gate::test_env("ROSTER_SERVER_USER").unwrap_or_else(|| "roster-server".into())
}

/// Admin commands run only as the service user: `roster-server`, or
/// `$ROSTER_SERVER_USER` (tests; sshd never passes it from a Caller).
pub fn admin_only(cmd: &str) {
    let user = user();
    if run("id", &["-un"]).as_deref().map(str::trim) != Some(user.as_str()) {
        fail(
            77,
            format!(
                "{cmd} is an Admin command: run it as {user} (sudo -u {user} roster-server {cmd})"
            ),
        );
    }
}

/// `unlock|lock|status ...`; Err is a usage error.
pub fn command(cmd: &str, parser: &mut lexopt::Parser) -> Result<(), String> {
    use lexopt::prelude::*;
    admin_only(cmd);
    let mut json = false;
    while let Some(arg) = parser.next().map_err(|e| e.to_string())? {
        match arg {
            Long("json") if cmd == "status" => json = true,
            arg => return Err(arg.unexpected().to_string()),
        }
    }
    match cmd {
        "unlock" => unlock(),
        "lock" => lock(),
        _ => status(json),
    }
    Ok(())
}

fn unlock() {
    let dir = run_dir();
    let _ = std::fs::remove_dir_all(&dir); // a new day: no old CA survives
    if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        fail(1, format!("unlock: can't make {}: {e}", dir.display()));
    }
    let dirs = dir.to_string_lossy();
    let fs = run("stat", &["-f", "-c", "%T", &dirs]).unwrap_or_default();
    if !matches!(fs.trim(), "tmpfs" | "ramfs") {
        let _ = std::fs::remove_dir_all(&dir);
        fail(
            1,
            format!(
                "unlock: {dirs} isn't memory-backed (tmpfs), and the CA must never reach a disk"
            ),
        );
    }
    // Taken before the session starts, so no certificate outlives it.
    let until = now() + SESSION;
    let vault = Command::new("roster").args(["vault", "unlock"]).status();
    if !vault.is_ok_and(|s| s.success()) {
        let _ = std::fs::remove_dir_all(&dir);
        fail(1, "unlock: the vault stayed locked, and so does the Server");
    }
    if !make_ca(&dir, until) {
        let _ = std::fs::remove_dir_all(&dir);
        fail(
            1,
            "unlock: can't make the day's CA; the Server stays locked",
        );
    }
    println!("roster-server: unlocked until {}", utc(until));
    crate::push::all(None);
}

/// Make the day's CA in DIR, good until UNTIL; false if it can't.
fn make_ca(dir: &Path, until: u64) -> bool {
    let ca = dir.join("ca");
    let args = [
        "-q",
        "-t",
        "ed25519",
        "-N",
        "",
        "-C",
        "roster-server day CA",
        "-f",
    ];
    let made = Command::new("ssh-keygen").args(args).arg(&ca).status();
    made.is_ok_and(|s| s.success())
        && std::fs::write(dir.join("until"), format!("{until}\n")).is_ok()
}

/// `revoke --all`: destroy the day's CA, so every certificate dies at once,
/// and make a new one for the rest of the same vault session, so
/// certificates can be reissued without the master password. Pickup stays
/// shut (`closed`) until `unlock`, or `push NAME` opens it for one Person.
pub fn revoke_all() {
    let dir = run_dir();
    let until = until();
    for file in ["ca", "ca.pub", "issued", "closed"] {
        let _ = std::fs::remove_file(dir.join(file));
    }
    if until.is_some() && std::fs::write(dir.join("closed"), "").is_err() {
        fail(
            1,
            "revoke --all: can't shut pickup: run `roster-server lock`",
        );
    }
    match until {
        None => println!("roster-server: every certificate is dead; the Server is locked"),
        Some(u) if make_ca(&dir, u) => println!(
            "roster-server: every certificate is dead; the vault stays unlocked and a new CA signs until {}",
            utc(u)
        ),
        Some(_) => fail(
            1,
            "revoke --all: every certificate is dead, but no new CA could be made: run `roster-server unlock`",
        ),
    }
}

/// One line onto `issued`, in one append, so writers at once lose none:
/// NAME when it is certified, `-NAME` when it is revoked.
fn record(line: &str) -> std::io::Result<()> {
    append("issued", line)
}

/// LINE onto run dir FILE in one write.
fn append(file: &str, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(run_dir().join(file))?;
    f.write_all(format!("{line}\n").as_bytes())
}

/// Whether Person NAME's pickup is shut: after `revoke --all`, until
/// `push NAME` (a line in `closed`) or the next unlock.
pub fn shut(name: &str) -> bool {
    std::fs::read_to_string(run_dir().join("closed")).is_ok_and(|t| !t.lines().any(|l| l == name))
}

/// `push NAME` for a Person Caller: open its pickup again after
/// `revoke --all`.
pub fn reopen(name: &str) -> Result<(), Fail> {
    let until = require_unlocked()?;
    if shut(name) {
        append("closed", name).map_err(|e| (1, format!("push: {e}")))?;
    }
    println!("reopened {name}: its pickup works until {}", utc(until));
    Ok(())
}

/// Drop NAME from today's certified Callers.
pub fn forget(name: &str) {
    if until().is_some() {
        let _ = record(&format!("-{name}"));
    }
}

/// The Callers certified today and not revoked since, each once; none
/// while locked.
pub fn issued() -> Vec<String> {
    if until().is_none() {
        return Vec::new();
    }
    let issued = std::fs::read_to_string(run_dir().join("issued")).unwrap_or_default();
    let mut names = std::collections::BTreeSet::new();
    for line in issued.lines() {
        match line.strip_prefix('-') {
            Some(gone) => names.remove(gone),
            None => names.insert(line),
        };
    }
    names.into_iter().map(String::from).collect()
}

fn lock() {
    // The CA first: whatever happens to the vault, every certificate is dead.
    let _ = std::fs::remove_dir_all(run_dir());
    if !Command::new("roster")
        .args(["vault", "lock"])
        .status()
        .is_ok_and(|s| s.success())
    {
        fail(1, "lock: the CA is gone, but the vault didn't lock");
    }
    println!("roster-server: locked");
}

fn status(json: bool) {
    let (until, n) = (until().map(utc), issued().len());
    let state = if until.is_some() {
        "unlocked"
    } else {
        "locked"
    };
    match (json, until) {
        (true, until) => println!(
            "{}",
            serde_json::json!({"v": 1, "state": state, "until": until, "callers": n})
        ),
        (false, Some(u)) => println!("unlocked until {u}\n{n} Callers hold a valid certificate"),
        (false, None) => println!("locked"),
    }
}

/// Certify the public key KEY as Caller NAME until the vault session ends:
/// principal NAME, key id NAME or NAME/ACCOUNT, forced command
/// `roster-server gate`, no pty, no forwarding. ssh-keygen writes KEY's
/// `-cert.pub` beside it; its path. NAME and ACCOUNT are names already
/// (`policy::is_name`).
pub fn sign(name: &str, account: Option<&str>, key: &Path) -> Result<PathBuf, Fail> {
    let until = require_unlocked()?;
    let dir = run_dir();
    let gate = std::env::current_exe().map_err(|e| (1, e.to_string()))?;
    let (ca, valid) = (dir.join("ca"), format!("-5m:0x{until:x}"));
    let id = account.map_or(name.to_string(), |a| format!("{name}/{a}"));
    let force = format!("force-command={} gate", gate.display());
    let args = [
        "-q",
        "-s",
        &ca.to_string_lossy(),
        "-I",
        &id,
        "-n",
        name,
        "-V",
        &valid,
        "-O",
        "clear",
        "-O",
        &force,
        &key.to_string_lossy(),
    ];
    if run("ssh-keygen", &args).is_none() {
        return Err((1, format!("sign: ssh-keygen can't sign {}", key.display())));
    }
    record(name).map_err(|e| (1, format!("sign: can't record the certificate: {e}")))?;
    let stem = key.to_string_lossy();
    Ok(format!("{}-cert.pub", stem.strip_suffix(".pub").unwrap_or(&stem)).into())
}

/// Today's certificate text for the public key PUBLIC (`TYPE BASE64`), as
/// `sign` makes it, through a scratch file in the run dir.
pub fn certify(name: &str, account: Option<&str>, public: &str) -> Result<String, Fail> {
    require_unlocked()?;
    let key = run_dir().join(format!("key-{}-{name}.pub", std::process::id()));
    let cert = std::fs::write(&key, format!("{public}\n"))
        .map_err(|e| (1, format!("sign: {e}")))
        .and_then(|_| sign(name, account, &key))
        .and_then(|c| {
            let text = std::fs::read_to_string(&c).map_err(|e| (1, format!("sign: {e}")));
            let _ = std::fs::remove_file(c);
            text
        });
    let _ = std::fs::remove_file(&key);
    cert
}
