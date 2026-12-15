//! Authority: the day's CA. `unlock` opens the vault through roster and makes
//! a CA in the run dir (tmpfs, owner-only); `sign` certifies a Caller's key
//! until the vault session ends; `lock` destroys the CA and locks the vault;
//! `status` reports it. "Locked" means the CA is absent or its day is over.
//!
//! Run dir: `ca`, `ca.pub` (the CA), `until` (the session's end, Unix
//! seconds), `issued` (one Caller name per certificate signed today).

use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// The Admin commands this module runs.
pub const COMMANDS: &[&str] = &["unlock", "lock", "status", "sign"];
/// How long `roster vault unlock` keeps the session: 12 h.
const SESSION: u64 = 12 * 3600;
/// The exit code for "the Server is locked".
pub const LOCKED: i32 = 75;

/// Print `roster-server: MSG` and exit with `code`.
pub fn fail(code: i32, msg: impl std::fmt::Display) -> ! {
    eprintln!("roster-server: {msg}");
    std::process::exit(code)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `$ROSTER_SERVER_RUN` (tests), else `/run/user/UID/roster-server`.
pub fn run_dir() -> PathBuf {
    match std::env::var_os("ROSTER_SERVER_RUN") {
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

/// Unix seconds as `YYYY-MM-DDTHH:MM:SSZ` (days to a civil date, per
/// Howard Hinnant's algorithm).
fn utc(t: u64) -> String {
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

/// Admin commands run only as the service user: `roster-server`, or
/// `$ROSTER_SERVER_USER` (tests; sshd never passes it from a Caller).
fn admin_only(cmd: &str) {
    let user = std::env::var("ROSTER_SERVER_USER").unwrap_or_else(|_| "roster-server".into());
    if run("id", &["-un"]).as_deref().map(str::trim) != Some(user.as_str()) {
        fail(
            77,
            format!(
                "{cmd} is an Admin command: run it as {user} (sudo -u {user} roster-server {cmd})"
            ),
        );
    }
}

/// `unlock|lock|status|sign ...`; Err is a usage error.
pub fn command(cmd: &str, parser: &mut lexopt::Parser) -> Result<(), String> {
    use lexopt::prelude::*;
    admin_only(cmd);
    let (mut json, mut args) = (false, Vec::<String>::new());
    while let Some(arg) = parser.next().map_err(|e| e.to_string())? {
        match arg {
            Long("json") if cmd == "status" => json = true,
            Value(v) if cmd == "sign" && args.len() < 2 => {
                args.push(v.to_string_lossy().into_owned())
            }
            arg => return Err(arg.unexpected().to_string()),
        }
    }
    match cmd {
        "unlock" => unlock(),
        "lock" => lock(),
        "status" => status(json),
        _ => match args.as_slice() {
            [name, key] => println!("{}", sign(name, Path::new(key))?.display()),
            _ => return Err("sign needs NAME KEY".into()),
        },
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
    let ca = format!("{dirs}/ca");
    let made = run(
        "ssh-keygen",
        &[
            "-q",
            "-t",
            "ed25519",
            "-N",
            "",
            "-C",
            "roster-server day CA",
            "-f",
            &ca,
        ],
    );
    if made.is_none() || std::fs::write(dir.join("until"), format!("{until}\n")).is_err() {
        let _ = std::fs::remove_dir_all(&dir);
        fail(
            1,
            "unlock: can't make the day's CA; the Server stays locked",
        );
    }
    println!("roster-server: unlocked until {}", utc(until));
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

/// The Callers signed today, each once; none while locked.
fn callers() -> usize {
    if until().is_none() {
        return 0;
    }
    let issued = std::fs::read_to_string(run_dir().join("issued")).unwrap_or_default();
    let mut names: Vec<&str> = issued.lines().collect();
    names.sort_unstable();
    names.dedup();
    names.len()
}

fn status(json: bool) {
    let (until, n) = (until().map(utc), callers());
    match (json, until) {
        (true, Some(u)) => println!("{{\"state\":\"unlocked\",\"until\":\"{u}\",\"callers\":{n}}}"),
        (true, None) => println!("{{\"state\":\"locked\",\"until\":null,\"callers\":0}}"),
        (false, Some(u)) => println!("unlocked until {u}\n{n} Callers hold a valid certificate"),
        (false, None) => println!("locked"),
    }
}

/// Certify the public key KEY as Caller NAME until the vault session ends:
/// principal and key id NAME, forced command `roster-server gate`, no pty,
/// no forwarding. ssh-keygen writes KEY's `-cert.pub` beside it; its path.
pub fn sign(name: &str, key: &Path) -> Result<PathBuf, String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    if name.is_empty() || !name.chars().all(plain) {
        return Err(format!(
            "'{name}' isn't a Caller name (letters, digits, . _ -)"
        ));
    }
    let Some(until) = until() else {
        fail(
            LOCKED,
            "the Server is locked: an Admin runs `roster-server unlock`",
        );
    };
    let dir = run_dir();
    let gate = std::env::current_exe().map_err(|e| e.to_string())?;
    let (ca, valid) = (dir.join("ca"), format!("-5m:0x{until:x}"));
    let force = format!("force-command={} gate", gate.display());
    let args = [
        "-q",
        "-s",
        &ca.to_string_lossy(),
        "-I",
        name,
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
        fail(1, format!("sign: ssh-keygen can't sign {}", key.display()));
    }
    let mut issued = std::fs::read_to_string(dir.join("issued")).unwrap_or_default();
    issued += &format!("{name}\n");
    if let Err(e) = std::fs::write(dir.join("issued"), issued) {
        fail(1, format!("sign: can't record the certificate: {e}"));
    }
    let stem = key.to_string_lossy();
    Ok(format!("{}-cert.pub", stem.strip_suffix(".pub").unwrap_or(&stem)).into())
}
