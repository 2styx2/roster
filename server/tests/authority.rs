//! unlock, lock and status: the day's CA in a memory-backed run dir, the
//! vault through the real roster (fake bw and keyctl), real ssh-keygen.
#[path = "../../tests/common/mod.rs"]
mod common;
use common::Sandbox;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

const MASTER: &str = "master-made-up-41c9";

/// The user the tests run as: the service user, as far as roster-server knows.
fn me() -> String {
    let out = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A Sandbox whose PATH has the fake bw and keyctl, the built roster and
/// roster-server, then the real ssh-keygen; the run dir is on tmpfs.
fn sandbox(name: &str) -> (Sandbox, PathBuf) {
    let mut s = Sandbox::new(name);
    let bin = s.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for fake in ["bw", "keyctl"] {
        std::os::unix::fs::symlink(
            common::root().join("tests/fakes").join(fake),
            bin.join(fake),
        )
        .unwrap();
    }
    let built = common::bin("roster");
    let path = format!(
        "{}:{}:/usr/bin:/bin",
        bin.display(),
        built.parent().unwrap().display()
    );
    let run = PathBuf::from("/dev/shm").join(format!("roster-t-{name}"));
    let _ = std::fs::remove_dir_all(&run);
    s.set_env("PATH", &path);
    s.set_env("TZ", "UTC");
    s.set_env("ROSTER_SERVER_RUN", run.to_str().unwrap());
    s.set_env("ROSTER_SERVER_USER", &me());
    s.set_env("FAKE_BW_ITEMS", r#"{"object":"item","name":"x"}"#);
    s.set_env("BW_PASSWORD", MASTER);
    (s, run)
}

fn read(s: &Sandbox, file: &str) -> String {
    std::fs::read_to_string(s.home.join(file)).unwrap_or_default()
}

fn mode(p: &std::path::Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn status_json(s: &Sandbox) -> String {
    let out = s.server(&["status", "--json"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    out.stdout
}

/// The "until" of `status --json`, without its Z.
fn until(s: &Sandbox) -> String {
    let json = status_json(s);
    let at = json.find("\"until\":\"").expect(&json) + 9;
    json[at..at + 19].to_string()
}

/// A Caller key pair in the Sandbox, made with the real ssh-keygen.
fn caller_key(s: &Sandbox, name: &str) -> PathBuf {
    let key = s.home.join(name);
    let ok = Command::new("/usr/bin/ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .status()
        .unwrap();
    assert!(ok.success());
    key.with_extension("pub")
}

#[test]
fn a_fresh_server_is_locked() {
    let (s, _) = sandbox("server-auth-fresh");
    let out = s.server(&["status"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, "locked\n");
    assert_eq!(
        status_json(&s),
        "{\"state\":\"locked\",\"until\":null,\"callers\":0}\n"
    );
}

#[test]
fn admin_commands_refuse_another_user_with_one_line() {
    let (mut s, run) = sandbox("server-auth-not-admin");
    s.set_env("ROSTER_SERVER_USER", "svc-made-up");
    for cmd in ["unlock", "lock", "status", "sign"] {
        let out = s.server(&[cmd]);
        assert_eq!(out.code, 77, "{cmd}: {}", out.stderr);
        assert_eq!(
            out.stderr,
            format!(
                "roster-server: {cmd} is an Admin command: run it as svc-made-up \
                 (sudo -u svc-made-up roster-server {cmd})\n"
            )
        );
    }
    assert_eq!(read(&s, "bw.log"), "", "the vault was never asked");
    assert!(!run.exists());
}

#[test]
fn unlock_makes_the_days_ca_in_memory_only() {
    let (s, run) = sandbox("server-auth-unlock");
    let out = s.server(&["unlock"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("Bitwarden unlocked"), "{}", out.stdout);
    assert!(out.stdout.contains("unlocked until "), "{}", out.stdout);
    assert_eq!(
        read(&s, "bw.log"),
        "unlock --raw --passwordenv ROSTER_BW_MASTER --nointeraction\n"
    );
    assert_eq!(mode(&run), 0o700);
    assert_eq!(mode(&run.join("ca")), 0o600);
    assert!(run.join("ca.pub").is_file());
    // Nothing reached the disk: HOME holds only the fakes' own files.
    let mut home: Vec<_> = std::fs::read_dir(&s.home)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    home.sort();
    assert_eq!(home, [".fake-keyring", "bin", "bw.log", "keyctl.log"]);
    let json = status_json(&s);
    assert!(
        json.starts_with("{\"state\":\"unlocked\",\"until\":\""),
        "{json}"
    );
    assert!(json.ends_with("Z\",\"callers\":0}\n"), "{json}");
    let _ = std::fs::remove_dir_all(&run);
}

#[test]
fn unlock_refuses_a_run_dir_on_disk() {
    let (mut s, _) = sandbox("server-auth-disk");
    let run = s.home.join("run");
    s.set_env("ROSTER_SERVER_RUN", run.to_str().unwrap());
    let out = s.server(&["unlock"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        format!(
            "roster-server: unlock: {} isn't memory-backed (tmpfs), and the CA must never reach a disk\n",
            run.display()
        )
    );
    assert!(!run.exists());
    assert_eq!(read(&s, "bw.log"), "", "the vault was never asked");
}

#[test]
fn a_wrong_master_password_leaves_the_server_locked() {
    let (mut s, run) = sandbox("server-auth-wrong-pw");
    s.set_env("BW_PASSWORD", "wrong-made-up");
    let out = s.server(&["unlock"]);
    assert_eq!(out.code, 1);
    assert!(
        out.stderr
            .ends_with("roster-server: unlock: the vault stayed locked, and so does the Server\n"),
        "{}",
        out.stderr
    );
    assert!(!run.join("ca").exists());
    assert_eq!(s.server(&["status"]).stdout, "locked\n");
    let _ = std::fs::remove_dir_all(&run);
}

#[test]
fn a_certificate_ends_when_the_vault_session_ends() {
    let (s, run) = sandbox("server-auth-sign");
    assert_eq!(s.server(&["unlock"]).code, 0);
    let key = caller_key(&s, "app-dev");
    let out = s.server(&["sign", "app-dev", key.to_str().unwrap()]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let cert = s.home.join("app-dev-cert.pub");
    assert_eq!(out.stdout, format!("{}\n", cert.display()));
    let shown = Command::new("/usr/bin/ssh-keygen")
        .args(["-L", "-f"])
        .arg(&cert)
        .env("TZ", "UTC")
        .output()
        .unwrap();
    let shown = String::from_utf8(shown.stdout).unwrap();
    let exe = common::bin("roster-server");
    assert!(shown.contains("Key ID: \"app-dev\""), "{shown}");
    assert!(
        shown.contains("Principals: \n                app-dev\n"),
        "{shown}"
    );
    assert!(shown.contains(&format!(" to {}\n", until(&s))), "{shown}");
    assert!(
        shown.contains(&format!("force-command {} gate\n", exe.display())),
        "{shown}"
    );
    // No pty, no forwarding of any kind, no user rc.
    assert!(shown.contains("Extensions: (none)"), "{shown}");
    // Today's Callers: app-dev once, however often it's signed.
    let key = caller_key(&s, "box-a");
    assert_eq!(s.server(&["sign", "box-a", key.to_str().unwrap()]).code, 0);
    assert_eq!(s.server(&["sign", "box-a", key.to_str().unwrap()]).code, 0);
    assert!(status_json(&s).ends_with(",\"callers\":2}\n"));
    let out = s.server(&["status"]);
    assert!(
        out.stdout
            .ends_with("\n2 Callers hold a valid certificate\n"),
        "{}",
        out.stdout
    );
    let _ = std::fs::remove_dir_all(&run);
}

#[test]
fn lock_destroys_the_ca_and_locks_the_vault() {
    let (s, run) = sandbox("server-auth-lock");
    assert_eq!(s.server(&["unlock"]).code, 0);
    let out = s.server(&["lock"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("Bitwarden locked"), "{}", out.stdout);
    assert!(!run.exists());
    assert!(read(&s, "bw.log").ends_with("lock --nointeraction\n"));
    assert!(!s.home.join(".fake-keyring/roster:bw-session").exists());
    assert_eq!(s.server(&["status"]).stdout, "locked\n");
    let key = caller_key(&s, "app-dev");
    let out = s.server(&["sign", "app-dev", key.to_str().unwrap()]);
    assert_eq!(out.code, 75);
    assert_eq!(
        out.stderr,
        "roster-server: the Server is locked: an Admin runs `roster-server unlock`\n"
    );
    assert!(!s.home.join("app-dev-cert.pub").exists());
}

#[test]
fn a_cleared_run_dir_or_a_past_expiry_is_locked() {
    let (s, run) = sandbox("server-auth-reboot");
    assert_eq!(s.server(&["unlock"]).code, 0);
    // The session's end has passed: locked, and nothing is signed.
    std::fs::write(run.join("until"), "1000\n").unwrap();
    assert_eq!(s.server(&["status"]).stdout, "locked\n");
    let key = caller_key(&s, "app-dev");
    assert_eq!(
        s.server(&["sign", "app-dev", key.to_str().unwrap()]).code,
        75
    );
    // A reboot clears the tmpfs.
    std::fs::remove_dir_all(&run).unwrap();
    assert_eq!(s.server(&["status"]).stdout, "locked\n");
}

#[test]
fn sign_needs_a_plain_name_and_a_key() {
    let (s, _) = sandbox("server-auth-sign-usage");
    for args in [
        &["sign"][..],
        &["sign", "app-dev"],
        &["sign", "a,b", "k.pub"],
    ] {
        let out = s.server(args);
        assert_eq!(out.code, 2, "{args:?}: {}", out.stderr);
    }
    assert_eq!(s.server(&["status", "--bogus"]).code, 2);
    assert_eq!(s.server(&["unlock", "extra"]).code, 2);
}
