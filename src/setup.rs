//! `roster setup`: make this Box ready to reach the Hosts.

use crate::inventory::Inventory;
use crate::{Fail, atomic, claude, errors, hosts, mesh, sshconf, undo};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

/// `--dry-run`: say what would change, change nothing.
static DRY: AtomicBool = AtomicBool::new(false);

pub fn dry() -> bool {
    DRY.load(Ordering::Relaxed)
}

/// `--verbose`: one line per skipped Host, not a summary.
static VERBOSE: AtomicBool = AtomicBool::new(false);

pub fn set_verbose(on: bool) {
    VERBOSE.store(on, Ordering::Relaxed);
}

/// Routine skips (unreviewed, Password and Windows Hosts) counted for one
/// summary line, unless `--verbose` asks for one line each.
#[derive(Default)]
pub struct Tally(Vec<(&'static str, usize)>);

/// The kind of a routine skip reason, or None for one that's always shown.
fn routine(why: &str) -> Option<&'static str> {
    if why.starts_with("unreviewed") {
        Some("unreviewed")
    } else if why.starts_with("a Password Host") {
        Some("Password Host")
    } else if why.starts_with("os: windows") {
        Some("Windows Host")
    } else {
        None
    }
}

impl Tally {
    /// Print `line` now when it's unusual or `--verbose`; else count it.
    pub fn note(&mut self, why: &str, line: &str) {
        match routine(why).filter(|_| !VERBOSE.load(Ordering::Relaxed)) {
            Some(kind) => match self.0.iter_mut().find(|(k, _)| *k == kind) {
                Some((_, n)) => *n += 1,
                None => self.0.push((kind, 1)),
            },
            None => eprintln!("{line}"),
        }
    }

    /// `roster: WHAT 71 unreviewed, 7 Password Hosts (--verbose lists them)`.
    pub fn summary(&self, what: &str) {
        if self.0.is_empty() {
            return;
        }
        let parts: Vec<String> = self
            .0
            .iter()
            .map(|(kind, n)| {
                let plural = if *n == 1 || kind.ends_with("reviewed") {
                    ""
                } else {
                    "s"
                };
                format!("{n} {kind}{plural}")
            })
            .collect();
        eprintln!("roster: {what} {} (--verbose lists them)", parts.join(", "));
    }
}

/// Run every setup step in order; each is idempotent and prints what it changed.
/// A new step is one more line here.
/// With `undo`, remove what these steps made instead (`undo::run`).
/// With `no_mesh`, no Mesh step runs on any Host, made or undone.
pub fn run(inv: &Inventory, dry_run: bool, undo: bool, no_mesh: bool) -> Result<(), Fail> {
    DRY.store(dry_run, Ordering::Relaxed);
    if undo {
        return undo::run(inv, no_mesh);
    }
    box_keys(inv)?;
    box_files(inv)?;
    let (ready, undone) = hosts::run(inv, dry_run)?;
    let mesh = if no_mesh {
        0
    } else {
        mesh::run(inv, &ready, dry_run)
    };
    match undone + mesh {
        0 => Ok(()),
        n => Err(failed(crate::errors::hint(
            format!("setup: {n} Host{} not done", if n == 1 { "" } else { "s" }),
            "run `roster setup` again to finish",
        ))),
    }
}

/// `roster sync`: the Box files only (ssh config, Include, ROSTER.md and the
/// Claude files). No Host is contacted and no key is made.
pub fn box_files(inv: &Inventory) -> Result<(), Fail> {
    warn_duplicates(inv);
    ssh_config(inv)?;
    claude_files(inv)
}

/// Say so when several Hosts are one login (the same address, port and
/// user), say from a hand edit: `add` and the vault import refuse them, but
/// roster.yml is still the user's file. Another user is another login.
fn warn_duplicates(inv: &Inventory) {
    /// One login: address (lowercase), port, user.
    type Login<'a> = (String, u16, &'a str);
    let mut seen: Vec<(Login, Vec<&str>)> = Vec::new();
    for h in &inv.hosts {
        let login = (h.ip.to_lowercase(), h.port, h.user.as_str());
        match seen.iter_mut().find(|(l, _)| *l == login) {
            Some((_, names)) => names.push(&h.name),
            None => seen.push((login, vec![&h.name])),
        }
    }
    for ((ip, port, user), names) in seen.iter().filter(|(_, n)| n.len() > 1) {
        eprintln!(
            "roster: duplicate Hosts: {} are all {ip}:{port} as {user}; keep one",
            names.join(", ")
        );
    }
}

/// ssh-keygen's `-t TYPE [-b BITS]` for a canonical key type.
pub fn keygen_args(key_type: &str) -> Vec<&str> {
    let (alg, bits) = match key_type.split_once('-') {
        Some((alg, bits)) => (alg, Some(bits)),
        None if key_type == "ecdsa" => ("ecdsa", Some("384")),
        None if key_type == "rsa" => ("rsa", Some("3072")),
        None => (key_type, None),
    };
    let mut args = vec!["-t", alg];
    if let Some(bits) = bits {
        args.extend(["-b", bits]);
    }
    args
}

/// `~/...` made absolute with $HOME.
pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(path),
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn failed(what: impl std::fmt::Display) -> Fail {
    Fail {
        code: 1,
        msg: what.to_string(),
    }
}

/// Make the Box key of each key type an Enrolled Host uses, unless it exists.
fn box_keys(inv: &Inventory) -> Result<(), Fail> {
    let mut made = Vec::new();
    for h in inv.hosts.iter().filter(|h| h.enroll) {
        if !made.contains(&&h.key_type) {
            made.push(&h.key_type);
            box_key(&expand(&inv.key_of(h)), &h.key_type, &inv.box_name)?;
        }
    }
    Ok(())
}

/// Make the Box key `key` of type `key_type` with ssh-keygen unless it exists.
fn box_key(key: &std::path::Path, key_type: &str, box_name: &str) -> Result<(), Fail> {
    if key.exists() {
        return Ok(());
    }
    if dry() {
        println!("would make the Box key {}", key.display());
        return Ok(());
    }
    if let Some(dir) = key.parent() {
        mkdir_private(dir)?;
    }
    let mut cmd = Command::new("ssh-keygen");
    cmd.arg("-q").args(keygen_args(key_type));
    let comment = format!("roster-managed:{box_name}");
    cmd.args(["-N", "", "-C", &comment, "-f"]).arg(key);
    match cmd.output() {
        Ok(out) if out.status.success() => {
            println!("made the Box key {}", key.display());
            Ok(())
        }
        Ok(out) => Err(failed(format!(
            "setup: can't make the Box key {}: {}",
            key.display(),
            errors::last_line(&String::from_utf8_lossy(&out.stderr))
        ))),
        Err(e) => Err(failed(format!(
            "setup: {}",
            errors::hint(errors::spawn("ssh-keygen", &e), "install OpenSSH's client")
        ))),
    }
}

/// Write `~/.ssh/config.d/roster` and include it from `~/.ssh/config`.
fn ssh_config(inv: &Inventory) -> Result<(), Fail> {
    let dir = home().join(".ssh/config.d");
    mkdir_private(&dir)?;
    let path = dir.join("roster");
    let from = std::fs::canonicalize(&inv.path).unwrap_or(inv.path.clone());
    save(&path, &sshconf::render(inv, &from), 0o600)?;
    let config = home().join(".ssh/config");
    let old = read(&config)?.unwrap_or_default();
    if let Some(new) = sshconf::with_include(&old, &path) {
        save(&config, &new, 0o600)?;
    }
    Ok(())
}

/// ROSTER.md, the CLAUDE.md import and the deny rules, beside roster.yml;
/// then the user's own `~/.claude`: an import of that ROSTER.md and the
/// rules that let Claude ssh to the Hosts, or neither with `claude: false`.
fn claude_files(inv: &Inventory) -> Result<(), Fail> {
    let dir = &beside_inventory(inv);
    save(&dir.join("ROSTER.md"), &claude::roster_md(inv), 0o644)?;
    import(&dir.join("CLAUDE.md"), true, "@ROSTER.md")?;
    settings(&dir.join(".claude/settings.json"), true, &claude::LOCAL)?;
    let user = home().join(".claude");
    let line = format!("@{}", dir.join("ROSTER.md").display());
    import(&user.join("CLAUDE.md"), inv.claude, &line)?;
    settings(&user.join("settings.json"), inv.claude, &claude::USER)
}

/// The import `line` added to CLAUDE.md `path` (`on`) or taken out; an
/// emptied file goes.
pub fn import(path: &std::path::Path, on: bool, line: &str) -> Result<(), Fail> {
    let old = read(path)?;
    let new = match (on, old.as_deref()) {
        (true, old) => claude::with_import(old.unwrap_or_default(), line),
        (false, Some(old)) => claude::without_import(old, line),
        (false, None) => None,
    };
    write_or_remove(path, new)
}

/// The settings.json at `path` with (`on`) or without `lists`' rules; an
/// emptied file goes, and one that isn't JSON is left alone with a warning.
pub fn settings(path: &std::path::Path, on: bool, lists: &[claude::Rules]) -> Result<(), Fail> {
    match claude::rules(read(path)?.as_deref(), on, lists) {
        Ok(new) => write_or_remove(path, new),
        Err(()) => {
            eprintln!(
                "roster: warning: {} isn't valid JSON; left it alone",
                path.display()
            );
            Ok(())
        }
    }
}

/// None: leave `path`; "" (or blank): remove it; else write it, making its
/// directory first.
fn write_or_remove(path: &std::path::Path, new: Option<String>) -> Result<(), Fail> {
    let Some(text) = new else { return Ok(()) };
    if text.trim().is_empty() {
        if !dry() && path.exists() {
            std::fs::remove_file(path)
                .map_err(|e| failed(format!("{}: {}", path.display(), errors::io(&e))))?;
            println!("removed {}", path.display());
        } else if dry() && path.exists() {
            println!("would remove {}", path.display());
        }
        return Ok(());
    }
    if let Some(dir) = path.parent().filter(|_| !dry()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| failed(format!("{}: {}", dir.display(), errors::io(&e))))?;
    }
    save(path, &text, 0o644)
}

/// The directory roster.yml is in, where ROSTER.md and the Claude files go.
pub fn beside_inventory(inv: &Inventory) -> PathBuf {
    let yml = std::fs::canonicalize(&inv.path).unwrap_or(inv.path.clone());
    yml.parent()
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf()
}

/// A file's text, or None when it's missing.
pub fn read(path: &std::path::Path) -> Result<Option<String>, Fail> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed(format!("{}: {}", path.display(), errors::io(&e)))),
    }
}

/// Atomically write `path` if its contents differ, and say so.
pub fn save(path: &std::path::Path, contents: &str, mode: u32) -> Result<(), Fail> {
    if dry() {
        if read(path)?.as_deref() != Some(contents) {
            println!("would write {}", path.display());
        }
        return Ok(());
    }
    match atomic::update(path, contents, mode) {
        Ok(true) => {
            println!("wrote {}", path.display());
            Ok(())
        }
        Ok(false) => Ok(()),
        Err(e) => Err(failed(format!("{}: {}", path.display(), errors::io(&e)))),
    }
}

/// Create `dir` (and its parents) with mode 0700 if it's missing.
fn mkdir_private(dir: &std::path::Path) -> Result<(), Fail> {
    if dry() {
        return Ok(());
    }
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| failed(format!("{}: {}", dir.display(), errors::io(&e))))
}
