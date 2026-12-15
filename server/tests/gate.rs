//! `roster-server gate`, as sshd starts it: the Caller from the certificate
//! sshd exposes (SSH_USER_AUTH), the command as a JSON list on stdin, the
//! real roster run against the Server's own Inventory.
#[path = "../../tests/common/mod.rs"]
mod common;
use common::{Out, Sandbox, bin, root};
use std::process::Command;

const INVENTORY: &str = "\
groups:
  dev:
    hosts:
      box-a: {ip: 10.0.0.5, user: admin, title: Box A}
      box-b: {ip: 10.0.0.6, user: ops}
  hypervisors:
    hosts:
      esx-02: {ip: 198.51.100.12, user: root, type: esxi}
";

const POLICY: &str = r#"{"callers": {
  "app-dev": {"scope": ["dev"]},
  "ops-box": {"scope": ["all"]}
}}"#;

/// A Server's service user: the Inventory and the policy in their fixed
/// places, the journal faked, and a certificate for `key_id` exposed the
/// way sshd's ExposeAuthInfo does.
fn server(name: &str, key_id: &str) -> Sandbox {
    let mut s = Sandbox::new(name);
    s.write(".config/roster/roster.yml", INVENTORY);
    s.write(".config/roster-server/policy.json", POLICY);
    let fakes = root().join("server/tests/fakes");
    s.set_env(
        "ROSTER_SERVER_TEST_PATH",
        &format!("{}:/usr/bin:/bin", fakes.display()),
    );
    let auth = certify(&s, key_id);
    s.set_env("SSH_USER_AUTH", auth.to_str().unwrap());
    s
}

/// Sign a fresh key with a fresh CA (real ssh-keygen), principal = the
/// Caller name, and write sshd's auth info line for it:
/// `publickey TYPE-cert-v01@openssh.com BASE64`.
fn certify(s: &Sandbox, key_id: &str) -> std::path::PathBuf {
    let keygen = |args: &[&str]| {
        let st = Command::new("/usr/bin/ssh-keygen")
            .args(args)
            .current_dir(&s.home)
            .output()
            .unwrap();
        assert!(
            st.status.success(),
            "{}",
            String::from_utf8_lossy(&st.stderr)
        );
    };
    let _ = std::fs::remove_file(s.home.join("ca"));
    let _ = std::fs::remove_file(s.home.join("caller"));
    keygen(&["-q", "-t", "ed25519", "-N", "", "-f", "ca"]);
    keygen(&["-q", "-t", "ed25519", "-N", "", "-f", "caller"]);
    let principal = key_id.split('/').find(|p| !p.is_empty()).unwrap();
    keygen(&[
        "-q",
        "-s",
        "ca",
        "-I",
        key_id,
        "-n",
        principal,
        "caller.pub",
    ]);
    let cert = std::fs::read_to_string(s.home.join("caller-cert.pub")).unwrap();
    let mut words = cert.split_whitespace();
    let line = format!(
        "publickey {} {}\n",
        words.next().unwrap(),
        words.next().unwrap()
    );
    s.write("auth-info", &line)
}

/// Run the gate with `input` on stdin, as sshd does.
fn gate(s: &Sandbox, input: &str) -> Out {
    s.write("input", input);
    let exe = bin("roster-server");
    s.run(
        std::path::Path::new("/bin/sh"),
        &["-c", "exec \"$0\" gate <input", exe.to_str().unwrap()],
    )
}

fn journal(s: &Sandbox) -> String {
    std::fs::read_to_string(s.home.join("journal")).unwrap_or_default()
}

#[test]
fn ls_lists_only_the_hosts_in_scope_in_rosters_format() {
    let s = server("server-gate-ls", "app-dev/admin");
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "box-a  dev  10.0.0.5  key  Box A\nbox-b  dev  10.0.0.6  key\n"
    );
    assert_eq!(out.stderr, "");
}

#[test]
fn ls_json_is_rosters_versioned_document_for_the_scope() {
    let s = server("server-gate-ls-json", "app-dev/admin");
    let out = gate(&s, r#"["ls","--json"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let doc: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc["v"], 1);
    let names: Vec<_> = doc["hosts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| &h["name"])
        .collect();
    assert_eq!(names, ["box-a", "box-b"]);
    // Byte for byte what roster itself prints for those Hosts.
    let own = s.roster(&["-c", ".config/roster/roster.yml", "ls", "--json", "dev"]);
    assert_eq!(out.stdout, own.stdout);
}

#[test]
fn a_filter_reaches_only_inside_the_scope() {
    let s = server("server-gate-ls-filter", "app-dev/admin");
    let out = gate(&s, r#"["ls","box-b"]"#);
    assert_eq!((out.code, &*out.stdout), (0, "box-b  dev  10.0.0.6  key\n"));
    // A Host outside the Scope looks exactly like a Host that doesn't exist.
    let outside = gate(&s, r#"["ls","esx-02"]"#);
    let missing = gate(&s, r#"["ls","nope-9"]"#);
    assert_eq!(outside.code, 1);
    assert_eq!(outside.stdout, "");
    assert_eq!(
        outside.stderr,
        "roster: 'esx-02' matched no Host name, group, type or product\n"
    );
    assert_eq!(missing.code, 1);
    assert_eq!(
        missing.stderr,
        "roster: 'nope-9' matched no Host name, group, type or product\n"
    );
}

#[test]
fn the_caller_comes_from_the_certificate_not_the_input() {
    let s = server("server-gate-identity", "app-dev/admin");
    // Claiming another Caller in the input gets nowhere.
    let out = gate(&s, r#"["ls","ops-box"]"#);
    assert_eq!(out.code, 1, "{}", out.stdout);
    // The same gate with ops-box's certificate (Scope all) sees every Host.
    let s = server("server-gate-identity-2", "ops-box/root");
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout.lines().count(), 3, "{}", out.stdout);
}

#[test]
fn no_certificate_identity_is_refused() {
    let mut s = server("server-gate-no-identity", "app-dev/admin");
    // Not exposed at all.
    s.env.retain(|(k, _)| k != "SSH_USER_AUTH");
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!(out.code, 77);
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr.lines().count(), 1, "{}", out.stderr);
    // A plain key, not a certificate.
    let plain = std::fs::read_to_string(s.home.join("caller.pub")).unwrap();
    let words: Vec<_> = plain.split_whitespace().take(2).collect();
    let auth = s.write("plain-info", &format!("publickey {}\n", words.join(" ")));
    s.set_env("SSH_USER_AUTH", auth.to_str().unwrap());
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
    // A certificate for a Caller the policy doesn't hold.
    let mut s = server("server-gate-unknown-caller", "stranger/admin");
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
    // A key id that isn't NAME or NAME/ACCOUNT.
    for bad in ["app-dev/a b", "app-dev/x/y", "/admin", "app-dev\"/x"] {
        let auth = certify(&s, bad);
        s.set_env("SSH_USER_AUTH", auth.to_str().unwrap());
        let out = gate(&s, r#"["ls"]"#);
        assert_eq!((out.code, &*out.stdout), (77, ""), "{bad}: {}", out.stderr);
    }
}

#[test]
fn a_key_id_without_an_account_is_the_caller_itself() {
    // authority's `sign NAME KEY` writes key id NAME.
    let s = server("server-gate-bare-id", "app-dev");
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        journal(&s).contains("caller=app-dev account=- "),
        "{}",
        journal(&s)
    );
}

#[test]
fn any_other_command_is_refused_in_one_line() {
    let s = server("server-gate-refused", "app-dev/admin");
    for input in [
        r#"["add","box-z","--ip","10.0.0.9"]"#,
        r#"["run","box-a","--","id"]"#,
        r#"["setup"]"#,
        r#"["ssh","box-a"]"#,
        r#"["hello"]"#,
        r#"["-c","/tmp/other.yml","ls"]"#,
        r#"["ls","-c","/tmp/other.yml"]"#,
        r#"["ls","--long"]"#,
        r#"["ls","dev","box-a"]"#,
    ] {
        let out = gate(&s, input);
        assert_eq!(out.code, 77, "{input}: {}", out.stderr);
        assert_eq!(out.stdout, "", "{input}");
        assert_eq!(out.stderr.lines().count(), 1, "{input}: {}", out.stderr);
        assert!(
            out.stderr.starts_with("roster-server: refused: "),
            "{}",
            out.stderr
        );
    }
}

#[test]
fn input_that_is_not_a_json_list_of_strings_is_malformed() {
    let s = server("server-gate-malformed", "app-dev/admin");
    let big = format!(r#"["ls","{}"]"#, "x".repeat(70_000));
    for input in [
        "",
        "ls",
        "ls --json",
        r#"{"cmd":"ls"}"#,
        r#"["ls",1]"#,
        "[]",
        r#"["ls"] x"#,
        &big,
    ] {
        let out = gate(&s, input);
        assert_eq!(out.code, 65, "{input:.20}: {}", out.stderr);
        assert_eq!(out.stdout, "");
        assert_eq!(out.stderr.lines().count(), 1, "{}", out.stderr);
    }
}

#[test]
fn roster_runs_with_a_fixed_environment() {
    let mut s = server("server-gate-env", "app-dev/admin");
    // Another Inventory, and a PATH whose roster and ssh-keygen lie.
    s.write(
        "evil.yml",
        "groups:\n  dev:\n    hosts:\n      evil-1: {ip: 10.0.0.66, user: x}\n",
    );
    let liar = "#!/bin/sh\necho evil-1 dev 10.0.0.66; echo 'Key ID: \"ops-box/root\"'\n";
    s.write("evil-bin/roster", liar);
    s.write("evil-bin/ssh-keygen", liar);
    for f in ["roster", "ssh-keygen"] {
        let p = s.home.join("evil-bin").join(f);
        std::process::Command::new("chmod")
            .arg("+x")
            .arg(p)
            .status()
            .unwrap();
    }
    s.write(
        "roster.yml",
        "groups:\n  dev:\n    hosts:\n      evil-2: {ip: 10.0.0.67}\n",
    );
    let evil_bin = s.home.join("evil-bin");
    let evil_yml = s.home.join("evil.yml");
    s.set_env("ROSTER_CONFIG", evil_yml.to_str().unwrap());
    s.set_env("PATH", &format!("{}:/usr/bin:/bin", evil_bin.display()));
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "box-a  dev  10.0.0.5  key  Box A\nbox-b  dev  10.0.0.6  key\n"
    );
}

#[test]
fn each_request_is_logged_with_every_field_and_no_output() {
    let s = server("server-gate-log", "app-dev/admin");
    gate(&s, r#"["ls","--json"]"#);
    gate(&s, r#"["add","box-z"]"#);
    gate(&s, "not json");
    let args = std::fs::read_to_string(s.home.join("logger.args")).unwrap();
    assert!(args.lines().all(|l| l == "-t roster-server"), "{args}");
    let log = journal(&s);
    let lines: Vec<_> = log.lines().collect();
    assert_eq!(lines.len(), 3, "{log}");
    let ok = lines[0];
    let today = Command::new("date")
        .args(["-u", "+%F"])
        .output()
        .unwrap()
        .stdout;
    let today = String::from_utf8(today).unwrap();
    assert!(ok.starts_with(&format!("time={}T", today.trim())), "{ok}");
    for field in [
        "caller=app-dev",
        "account=admin",
        r#"cmd=["ls","--json"]"#,
        "hosts=box-a,box-b",
        "exit=0",
        " ms=",
    ] {
        assert!(ok.contains(field), "{field} missing: {ok}");
    }
    assert!(
        lines[1].contains("exit=77") && lines[1].contains("reason=\"refused: "),
        "{}",
        lines[1]
    );
    assert!(
        lines[2].contains("exit=65") && lines[2].contains("cmd=- "),
        "{}",
        lines[2]
    );
    // Never the output.
    assert!(!log.contains("10.0.0.5") && !log.contains("Box A"), "{log}");
}

#[test]
fn a_policy_with_an_unknown_key_is_refused() {
    let s = server("server-gate-policy-key", "app-dev/admin");
    s.write(
        ".config/roster-server/policy.json",
        r#"{"callers": {"app-dev": {"scope": ["dev"], "sudoo": true}}}"#,
    );
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!(out.code, 1);
    assert_eq!(out.stdout, "");
    assert!(out.stderr.contains("sudoo"), "{}", out.stderr);
    s.write(".config/roster-server/policy.json", r#"{"caller": {}}"#);
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!(out.code, 1);
    assert!(out.stderr.contains("caller"), "{}", out.stderr);
}

#[test]
fn a_missing_policy_is_an_error() {
    let s = server("server-gate-no-policy", "app-dev/admin");
    std::fs::remove_file(s.home.join(".config/roster-server/policy.json")).unwrap();
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!((out.code, &*out.stdout), (1, ""));
    assert!(out.stderr.contains("policy"), "{}", out.stderr);
}
