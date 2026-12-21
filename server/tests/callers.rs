//! allow, revoke, revoke --all, ls and log: Callers in the policy, their
//! certificates from the day's CA (real ssh-keygen), the revocation list
//! sshd reads, the real roster for the Inventory, fake bw, keyctl, journal.
#[path = "../../tests/common/mod.rs"]
mod common;
use common::Sandbox;
use std::path::{Path, PathBuf};
use std::process::Command;

const INVENTORY: &str = "\
groups:
  dev:
    hosts:
      box-a: {ip: 10.0.0.5, user: admin}
  hypervisors:
    hosts:
      esx-02: {ip: 10.0.0.12, user: root, type: esxi}
";

fn me() -> String {
    let out = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A Server's service user with an Inventory; PATH: the fake bw, keyctl and
/// journalctl, the built roster, then the real ssh-keygen. Run dir on tmpfs.
fn sandbox(name: &str) -> (Sandbox, PathBuf) {
    let mut s = Sandbox::new(name);
    s.write(".config/roster/roster.yml", INVENTORY);
    let bin = s.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for fake in [
        "tests/fakes/bw",
        "tests/fakes/keyctl",
        "server/tests/fakes/journalctl",
    ] {
        let to = bin.join(Path::new(fake).file_name().unwrap());
        std::os::unix::fs::symlink(common::root().join(fake), to).unwrap();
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
    s.set_env("BW_PASSWORD", "master-made-up-41c9");
    (s, run)
}

fn unlocked(name: &str) -> (Sandbox, PathBuf) {
    let (s, run) = sandbox(name);
    let out = s.server(&["unlock"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    (s, run)
}

/// A key pair in the Sandbox (real ssh-keygen); the public key's path.
fn key(s: &Sandbox, name: &str) -> String {
    let key = s.home.join(name);
    let ok = Command::new("/usr/bin/ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "pat@laptop", "-f"])
        .arg(&key)
        .status()
        .unwrap();
    assert!(ok.success());
    format!("{}.pub", key.display())
}

fn keygen(args: &[&str]) -> String {
    let out = Command::new("/usr/bin/ssh-keygen")
        .args(args)
        .env("TZ", "UTC")
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn read(s: &Sandbox, file: &str) -> String {
    std::fs::read_to_string(s.home.join(file)).unwrap_or_default()
}

fn policy(s: &Sandbox) -> serde_json::Value {
    let text = std::fs::read_to_string(s.home.join(".config/roster-server/policy.json"))
        .unwrap_or_else(|_| "{}".into());
    serde_json::from_str(&text).unwrap()
}

fn until(s: &Sandbox) -> String {
    let json = s.server(&["status", "--json"]).stdout;
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    v["until"].as_str().unwrap_or_default().to_string()
}

fn krl(s: &Sandbox) -> String {
    s.home
        .join(".config/roster-server/revoked.krl")
        .display()
        .to_string()
}

#[test]
fn allow_makes_a_person_caller_with_todays_certificate() {
    let (s, run) = unlocked("server-callers-allow");
    let pubkey = key(&s, "pat");
    let out = s.server(&["allow", "pat", "--key", &pubkey, "--scope", "dev,esx-02"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let cert = s.home.join("pat-cert.pub");
    assert_eq!(
        out.stdout,
        format!(
            "allowed pat: person, scope dev,esx-02\n{}\n",
            cert.display()
        )
    );
    let p = policy(&s);
    let caller = &p["callers"]["pat"];
    assert_eq!(caller["kind"], "person");
    assert_eq!(caller["scope"], serde_json::json!(["dev", "esx-02"]));
    assert_eq!(caller["sudo"], false);
    // The public key, without its comment (no names in the policy).
    let text = std::fs::read_to_string(&pubkey).unwrap();
    let plain: Vec<&str> = text.split(' ').take(2).collect();
    assert_eq!(caller["keys"]["-"], plain.join(" "));
    let shown = keygen(&["-L", "-f", cert.to_str().unwrap()]);
    assert!(shown.contains("Key ID: \"pat\""), "{shown}");
    assert!(
        shown.contains("Principals: \n                pat\n"),
        "{shown}"
    );
    assert!(
        shown.contains(&format!(" to {}\n", until(&s).trim_end_matches('Z'))),
        "{shown}"
    );
    let exe = common::bin("roster-server");
    assert!(
        shown.contains(&format!("force-command {} gate\n", exe.display())),
        "{shown}"
    );
    assert!(shown.contains("Extensions: (none)"), "{shown}");
    let _ = std::fs::remove_dir_all(&run);
}

#[test]
fn a_host_whose_group_reaches_further_needs_an_explicit_scope() {
    let (s, _) = sandbox("server-callers-wide");
    s.write(
        ".config/roster/roster.yml",
        &format!(
            "{INVENTORY}  all:\n    hosts:\n      wide-1: {{ip: 10.0.0.71, user: admin}}\n  \
             box-a:\n    hosts:\n      odd-1: {{ip: 10.0.0.72, user: admin}}\n"
        ),
    );
    let k = key(&s, "k1");
    for (name, group) in [("wide-1", "all"), ("odd-1", "box-a")] {
        let out = s.server(&["allow", name, "--key", &k]);
        assert_eq!(out.code, 1, "{name}: {}", out.stderr);
        assert_eq!(
            out.stderr,
            format!(
                "roster-server: allow: '{name}' is in group '{group}', which reaches more than its own Hosts: give --scope\n"
            )
        );
        assert!(policy(&s)["callers"].get(name).is_none());
    }
}

#[test]
fn web_is_granted_only_with_web() {
    let (s, _) = sandbox("server-callers-web");
    let k = key(&s, "k1");
    let out = s.server(&["allow", "pat", "--key", &k, "--scope", "dev", "--web"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(policy(&s)["callers"]["pat"]["web"], true);
    assert!(s.server(&["ls"]).stdout.contains("  web  "));
    // allow says the whole Caller: without --web, no web.
    let out = s.server(&["allow", "pat", "--key", &k, "--scope", "dev"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(policy(&s)["callers"]["pat"]["web"], false);
}

#[test]
fn scope_defaults_to_a_hosts_group_and_a_person_must_give_one() {
    let (s, _) = sandbox("server-callers-scope");
    let k = key(&s, "k1");
    // box-a is a Host in the Inventory: its own group, nothing wider.
    let out = s.server(&["allow", "box-a", "--key", &k]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "allowed box-a: host, scope dev; no certificate while the Server is locked\n"
    );
    assert_eq!(policy(&s)["callers"]["box-a"]["kind"], "host");
    assert_eq!(
        policy(&s)["callers"]["box-a"]["scope"],
        serde_json::json!(["dev"])
    );
    // A person has no group: the Scope must be given.
    let k2 = key(&s, "k2");
    let out = s.server(&["allow", "pat", "--key", &k2]);
    assert_eq!(out.code, 2);
    assert!(
        out.stderr
            .starts_with("roster-server: 'pat' is a Person Caller: give --scope GROUPS\n"),
        "{}",
        out.stderr
    );
    assert!(policy(&s)["callers"]["pat"].is_null());
    // `all` only when given, and --sudo only when given.
    let out = s.server(&["allow", "pat", "--key", &k2, "--scope", "all", "--sudo"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        policy(&s)["callers"]["pat"]["scope"],
        serde_json::json!(["all"])
    );
    assert_eq!(policy(&s)["callers"]["pat"]["sudo"], true);
    assert_eq!(policy(&s)["callers"]["box-a"]["sudo"], false);
}

#[test]
fn revoke_blocks_a_callers_keys_at_once_and_drops_it() {
    let (s, run) = unlocked("server-callers-revoke");
    let k = key(&s, "pat");
    assert_eq!(
        s.server(&["allow", "pat", "--key", &k, "--scope", "dev"])
            .code,
        0
    );
    let k2 = key(&s, "box-a");
    assert_eq!(s.server(&["allow", "box-a", "--key", &k2]).code, 0);
    let cert = s.home.join("pat-cert.pub");
    assert!(keygen(&["-Qf", &krl(&s), &k]).is_empty(), "no list yet");
    let out = s.server(&["revoke", "pat"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        format!("roster-server: revoked pat: its keys are in {}\n", krl(&s))
    );
    // sshd's RevokedKeys file blocks the key and today's certificate for it.
    let q = keygen(&["-Qf", &krl(&s), &k, cert.to_str().unwrap(), &k2]);
    assert!(q.contains("pat.pub (pat@laptop): REVOKED\n"), "{q}");
    assert!(q.contains("pat-cert.pub (pat@laptop): REVOKED\n"), "{q}");
    assert!(q.contains("box-a.pub (pat@laptop): ok\n"), "{q}");
    assert!(policy(&s)["callers"]["pat"].is_null());
    assert!(
        s.server(&["status"])
            .stdout
            .ends_with("\n1 Callers hold a valid certificate\n")
    );
    // A revoked key can't come back; an unknown Caller can't be revoked.
    let out = s.server(&["allow", "pat", "--key", &k, "--scope", "dev"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        format!("roster-server: allow: the key in {k} is revoked: ask for a new one\n")
    );
    let out = s.server(&["revoke", "pat"]);
    assert_eq!(out.code, 1);
    assert_eq!(out.stderr, "roster-server: revoke: 'pat' is not a Caller\n");
    // Allowed again with a new key, the old one stays out; changing a
    // Caller's key blocks the key it replaces.
    let k3 = key(&s, "pat2");
    assert_eq!(
        s.server(&["allow", "pat", "--key", &k3, "--scope", "dev"])
            .code,
        0
    );
    let k4 = key(&s, "box-a2");
    assert_eq!(s.server(&["allow", "box-a", "--key", &k4]).code, 0);
    let q = keygen(&["-Qf", &krl(&s), &k, &k2, &k3, &k4]);
    assert!(q.contains("box-a.pub (pat@laptop): REVOKED\n"), "{q}");
    assert!(q.contains("pat2.pub (pat@laptop): ok\n"), "{q}");
    assert!(q.contains("box-a2.pub (pat@laptop): ok\n"), "{q}");
    let _ = std::fs::remove_dir_all(&run);
}

#[test]
fn sshds_principals_file_is_the_policys_caller_names() {
    let (s, _run) = sandbox("server-callers-principals");
    let principals = || read(&s, ".config/roster-server/principals");
    let k = key(&s, "pat");
    assert_eq!(
        s.server(&["allow", "pat", "--key", &k, "--scope", "dev"])
            .code,
        0
    );
    let k2 = key(&s, "box-a");
    assert_eq!(s.server(&["allow", "box-a", "--key", &k2]).code, 0);
    assert_eq!(principals(), "box-a\npat\n");
    assert_eq!(s.server(&["revoke", "pat"]).code, 0);
    assert_eq!(principals(), "box-a\n");
}

#[test]
fn revoke_all_replaces_the_ca_and_keeps_the_vault_session() {
    let (s, run) = unlocked("server-callers-revoke-all");
    let k = key(&s, "pat");
    assert_eq!(
        s.server(&["allow", "pat", "--key", &k, "--scope", "dev"])
            .code,
        0
    );
    let before = until(&s);
    let old_ca = std::fs::read_to_string(run.join("ca.pub")).unwrap();
    let out = s.server(&["revoke", "--all"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        format!(
            "roster-server: every certificate is dead; the vault stays unlocked and a new CA signs until {before}\n"
        )
    );
    // sshd trusts only RUN/ca.pub: a new CA, so today's certificates are dead.
    let new_ca = std::fs::read_to_string(run.join("ca.pub")).unwrap();
    assert_ne!(old_ca, new_ca);
    let fp = |f: &Path| {
        keygen(&["-lf", f.to_str().unwrap()])
            .split(' ')
            .nth(1)
            .unwrap()
            .to_string()
    };
    let signer = |cert: &Path| keygen(&["-Lf", cert.to_str().unwrap()]);
    let cert = s.home.join("pat-cert.pub");
    assert!(signer(&cert).contains(&fp(&s.write("old-ca.pub", &old_ca))));
    assert_eq!(until(&s), before);
    assert!(
        s.server(&["status"])
            .stdout
            .ends_with("\n0 Callers hold a valid certificate\n")
    );
    // The vault was never locked, and a reissue needs no unlock.
    let bw = std::fs::read_to_string(s.home.join("bw.log")).unwrap();
    assert!(!bw.contains("lock --nointeraction"), "{bw}");
    assert!(s.home.join(".fake-keyring/roster:bw-session").exists());
    let out = s.server(&["allow", "pat", "--key", &k, "--scope", "dev"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(signer(&cert).contains(&fp(&run.join("ca.pub"))));
    assert!(
        s.server(&["status"])
            .stdout
            .ends_with("\n1 Callers hold a valid certificate\n")
    );
    assert_eq!(bw.matches("unlock").count(), 1, "{bw}");
    let _ = std::fs::remove_dir_all(&run);
}

#[test]
fn revoke_all_while_locked_leaves_it_locked() {
    let (s, run) = sandbox("server-callers-revoke-all-locked");
    let out = s.server(&["revoke", "--all"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "roster-server: every certificate is dead; the Server is locked\n"
    );
    assert!(!run.join("ca").exists());
}

#[test]
fn ls_shows_every_caller() {
    let (s, run) = unlocked("server-callers-ls");
    assert_eq!(s.server(&["ls"]).stdout, "");
    let k = key(&s, "pat");
    assert_eq!(
        s.server(&[
            "allow",
            "pat",
            "--key",
            &k,
            "--scope",
            "dev,esx-02",
            "--sudo"
        ])
        .code,
        0
    );
    s.write(".config/roster-server/policy.json", &{
        let mut p = policy(&s);
        p["callers"]["box-a"] = serde_json::json!({"kind": "host", "scope": ["dev"], "web": true});
        p.to_string()
    });
    let u = until(&s);
    let out = s.server(&["ls"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        format!("box-a  host  dev  web  none\npat  person  dev,esx-02  sudo  until {u}\n")
    );
    let out = s.server(&["ls", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"v": 1, "callers": [
            {"name": "box-a", "kind": "host", "scope": ["dev"], "sudo": false, "web": true, "certificate": null},
            {"name": "pat", "kind": "person", "scope": ["dev", "esx-02"], "sudo": true, "web": false, "certificate": u},
        ], "cleanup": []})
    );
    let _ = std::fs::remove_dir_all(&run);
}

#[test]
fn log_shows_the_journal_and_filters_by_caller() {
    let (s, _) = sandbox("server-callers-log");
    let lines = "\
time=2026-01-02T03:04:05Z caller=pat account=- cmd=[\"ls\"] hosts=box-a exit=0 ms=3
time=2026-01-02T03:04:06Z caller=pat2 account=- cmd=[\"ls\"] hosts=- exit=77 ms=1 reason=\"x\"
time=2026-01-02T03:04:07Z caller=box-a account=root cmd=[\"ls\"] hosts=box-a exit=0 ms=2
";
    s.write("journal", lines);
    let out = s.server(&["log"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, lines);
    let out = s.server(&["log", "pat"]);
    assert_eq!(out.stdout, lines.lines().next().unwrap().to_string() + "\n");
    let args = std::fs::read_to_string(s.home.join("journalctl.args")).unwrap();
    assert_eq!(args, "-t roster-server -o cat --no-pager\n".repeat(2));
}

#[test]
fn caller_commands_are_admin_only_and_check_their_arguments() {
    let (mut s, _) = sandbox("server-callers-usage");
    for args in [
        &["allow"][..],
        &["allow", "pat"],
        &["allow", "pat", "--key"],
        &["allow", "a,b", "--key", "k.pub", "--scope", "dev"],
        &["allow", "pat", "--key", "k.pub", "--scope", "dev;x"],
        &["revoke"],
        &["revoke", "a", "b"],
        &["revoke", "--all", "pat"],
        &["ls", "pat"],
        &["log", "a", "b"],
        &["log", "--json"],
    ] {
        let out = s.server(args);
        assert_eq!(out.code, 2, "{args:?}: {}", out.stderr);
    }
    let junk = s.write("junk.pub", "not a key\n");
    let out = s.server(&[
        "allow",
        "pat",
        "--key",
        junk.to_str().unwrap(),
        "--scope",
        "dev",
    ]);
    assert_eq!(out.code, 2, "{}", out.stderr);
    assert!(policy(&s)["callers"].is_null());
    s.set_env("ROSTER_SERVER_USER", "svc-made-up");
    for cmd in ["allow", "revoke", "ls", "log"] {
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
}
