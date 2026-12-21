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
      box-a:
        ip: 10.0.0.5
        user: admin
        title: Box A
        services:
          api: {port: 8443, user: ops, auth: bw:api-a}
      box-b: {ip: 10.0.0.6, user: ops}
  net:
    hosts:
      sw-01: {ip: 10.0.0.9, user: netops, enroll: false, auth: bw:sw-01}
  hypervisors:
    hosts:
      esx-02: {ip: 198.51.100.12, user: root, type: esxi}
";

const POLICY: &str = r#"{"callers": {
  "app-dev": {"scope": ["dev"]},
  "ops-box": {"scope": ["all"]},
  "one-box": {"scope": ["box-a"]},
  "lead": {"scope": ["dev", "net"], "sudo": true, "web": true}
}}"#;

/// The fake vault: sw-01's ssh password and box-a's api Login.
const ITEMS: &str = concat!(
    r#"{"object":"item","name":"sw-01","login":{"username":"netops","password":"pw-sw01-made-up"}}"#,
    "\n",
    r#"{"object":"item","name":"api-a","login":{"username":"ops","password":"pw-api-made-up"}}"#,
);

/// What the gate gives roster is HOME and PATH only, so the fakes take
/// their settings from `$HOME/fake.env`: wrappers in HOME/bin source it
/// and run roster's fakes (the real ssh-keygen stays on PATH).
const FAKES: &[&str] = &["ssh", "curl", "bw", "keyctl", "sudo", "getent"];

/// A Server's service user: the Inventory and the policy in their fixed
/// places, unlocked (a CA and an `until` in the run dir), the vault session
/// in the fake keyring, the journal faked, and a certificate for `key_id`
/// exposed the way sshd's ExposeAuthInfo does.
fn server(name: &str, key_id: &str) -> Sandbox {
    let mut s = Sandbox::new(name);
    s.write(".config/roster/roster.yml", INVENTORY);
    s.write(".config/roster-server/policy.json", POLICY);
    s.write(".fake-keyring/roster:bw-session", "session-made-up-77e2");
    s.write(
        "fake.env",
        &format!("FAKE_SSH_RUN=1\nFAKE_SSH_ASKPASS=\"netops@10.0.0.9's password: \"\nFAKE_BW_ITEMS='{ITEMS}'\n"),
    );
    for fake in FAKES {
        let real = root().join("tests/fakes").join(fake);
        let path = s.write(
            &format!("bin/{fake}"),
            &format!(
                "#!/bin/sh\nset -a\n. \"$HOME/fake.env\"\nexec {} \"$@\"\n",
                real.display()
            ),
        );
        std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }
    let until = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    // Short: roster's askpass socket goes in it (XDG_RUNTIME_DIR).
    let run = std::env::temp_dir().join(format!("rst-{name}"));
    let _ = std::fs::remove_dir_all(&run);
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(run.join("ca"), "made-up CA\n").unwrap();
    std::fs::write(run.join("until"), format!("{until}\n")).unwrap();
    s.set_env("ROSTER_SERVER_RUN", run.to_str().unwrap());
    let fakes = root().join("server/tests/fakes");
    let bin = s.home.join("bin");
    s.set_env(
        "ROSTER_SERVER_TEST_PATH",
        &format!("{}:{}:/usr/bin:/bin", bin.display(), fakes.display()),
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
    assert_eq!(out.stdout.lines().count(), 4, "{}", out.stdout);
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

fn read(s: &Sandbox, file: &str) -> String {
    std::fs::read_to_string(s.home.join(file)).unwrap_or_default()
}

fn sorted(text: &str) -> Vec<&str> {
    let mut lines: Vec<_> = text.lines().collect();
    lines.sort();
    lines
}

#[test]
fn run_reaches_the_hosts_in_scope_with_rosters_output_and_codes() {
    let s = server("server-gate-run", "app-dev/admin");
    let out = gate(&s, r#"["run","dev","--","echo","$FAKE_SSH_HOST"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(sorted(&out.stdout), ["box-a: box-a", "box-b: box-b"]);
    let out = gate(&s, r#"["run","--json","box-b","--","echo","hi"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let doc: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc["v"], 1);
    assert_eq!(doc["hosts"][0]["stdout"], "hi\n");
    // roster's own failure: exit 1 and its line.
    let out = gate(&s, r#"["run","box-a","--","exit","3"]"#);
    assert_eq!(out.code, 1);
    assert_eq!(out.stderr, "roster: run: failed on box-a\n");
    assert!(
        journal(&s).contains("hosts=box-a exit=1 "),
        "{}",
        journal(&s)
    );
}

#[test]
fn a_password_host_runs_through_the_servers_vault() {
    let s = server("server-gate-run-password", "lead/admin");
    let out = gate(&s, r#"["run","sw-01","--","echo","up"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout, "sw-01: up\n");
    assert_eq!(read(&s, "askpass.got"), "pw-sw01-made-up\n");
    assert!(!journal(&s).contains("pw-sw01"), "{}", journal(&s));
}

#[test]
fn run_sudo_needs_the_callers_grant() {
    let s = server("server-gate-sudo", "lead/admin");
    let out = gate(&s, r#"["run","--sudo","box-a","--","id"]"#);
    // Granted: roster's own answer (box-a has no sudo password to give).
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert!(out.stderr.starts_with("roster: box-a: "), "{}", out.stderr);
    let s = server("server-gate-no-sudo", "app-dev/admin");
    let out = gate(&s, r#"["run","--sudo","box-a","--","id"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
    assert_eq!(read(&s, "ssh.log"), "");
}

#[test]
fn check_reports_hosts_in_scope_password_hosts_included() {
    use std::net::TcpListener;
    let open = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = open.local_addr().unwrap().port();
    let s = server("server-gate-check", "lead/admin");
    s.write(
        ".config/roster/roster.yml",
        &format!(
            "groups:\n  dev:\n    hosts:\n      box-a: {{ip: 127.0.0.1, port: {port}, user: admin}}\n  \
             net:\n    hosts:\n      sw-01: {{ip: 127.0.0.1, port: {port}, user: netops, \
             enroll: false, auth: bw:sw-01}}\n  hypervisors:\n    hosts:\n      \
             esx-02: {{ip: 127.0.0.1, port: {port}, user: root}}\n"
        ),
    );
    let out = gate(&s, r#"["check"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        out.stdout.contains("box-a") && out.stdout.contains("sw-01"),
        "{}",
        out.stdout
    );
    assert!(!out.stdout.contains("esx-02"), "{}", out.stdout);
    let out = gate(&s, r#"["check","--json","sw-01"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let doc: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(doc["v"], 1, "{}", out.stdout);
    let out = gate(&s, r#"["check","esx-02"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
}

/// A body and header full of quoting, as Claude might send them.
const TRICKY: &str = "--{\"name\": \"x y\", \"q\": 'it''s'}\n\t$(id) `id`; | & > * \\ -- -d @x";

#[test]
fn web_bodies_and_headers_reach_curl_byte_for_byte() {
    let mut s = server("server-gate-web", "lead/admin");
    let header = "X-Note: a 'b' \"c\" $HOME";
    let input = serde_json::json!([
        "web", "-d", TRICKY, "-H", header, "box-a", "api", "POST", "/v1/jobs"
    ]);
    let out = gate(&s, &input.to_string());
    assert_eq!(out.code, 0, "{}", out.stderr);
    let (stdin, argv) = (read(&s, "curl.stdin"), read(&s, "curl.log"));
    assert!(stdin.contains("pw-api-made-up"), "{stdin}");
    // Neither the body nor the header is in curl's argv or roster's.
    let roster_argv = read(&s, "curl.parent");
    assert!(roster_argv.contains("web"), "{roster_argv}");
    for (what, text) in [("curl", &argv), ("roster", &roster_argv)] {
        assert!(
            !text.contains("X-Note") && !text.contains("$(id)"),
            "{what}: {text}"
        );
    }
    // Exactly what roster itself gives curl for the same arguments.
    std::fs::remove_file(s.home.join("curl.stdin")).unwrap();
    std::fs::remove_file(s.home.join("curl.log")).unwrap();
    s.set_env("FAKE_BW_ITEMS", ITEMS);
    let own = s.roster(&[
        "-c",
        ".config/roster/roster.yml",
        "web",
        "-d",
        TRICKY,
        "-H",
        header,
        "box-a",
        "api",
        "POST",
        "/v1/jobs",
    ]);
    assert_eq!(own.code, 0, "{}", own.stderr);
    assert_eq!(read(&s, "curl.stdin"), stdin);
    assert_eq!(read(&s, "curl.log"), argv);
    // Neither the body nor the header (nor the Login) is logged.
    let log = journal(&s);
    assert!(
        log.contains("cmd=[\"web\",\"-d\",") && log.contains("hosts=box-a exit=0"),
        "{log}"
    );
    for secret in ["x y", "X-Note", "$(id)", "pw-api"] {
        assert!(!log.contains(secret), "{secret}: {log}");
    }
}

#[test]
fn run_commands_reach_ssh_as_roster_sends_them() {
    let mut s = server("server-gate-run-args", "app-dev/admin");
    let input = serde_json::json!(["run", "box-a", "--", "printf", "%s", TRICKY]);
    let out = gate(&s, &input.to_string());
    let via_gate = read(&s, "ssh.log");
    std::fs::remove_file(s.home.join("ssh.log")).unwrap();
    s.set_env("FAKE_SSH_RUN", "1");
    let own = s.roster(&[
        "-c",
        ".config/roster/roster.yml",
        "run",
        "box-a",
        "--",
        "printf",
        "%s",
        TRICKY,
    ]);
    assert_eq!((own.code, own.stdout), (out.code, out.stdout));
    assert_eq!(read(&s, "ssh.log"), via_gate);
}

#[test]
fn every_way_past_the_scope_or_onto_the_server_is_refused() {
    let s = server("server-gate-refusals", "lead/admin");
    for input in [
        r#"["-c","/tmp/other.yml","run","box-a","--","id"]"#,
        r#"["run","-c","/tmp/other.yml","box-a","--","id"]"#,
        r#"["run","--config=/tmp/other.yml","box-a","--","id"]"#,
        r#"["ROSTER_CONFIG=/tmp/other.yml","ls"]"#,
        r#"["run","esx-02","--","id"]"#,
        r#"["run","dev,esx-02","--","id"]"#,
        r#"["run","hypervisors","--","id"]"#,
        r#"["run","nope-9","--","id"]"#,
        r#"["run","box-a","id"]"#,
        r#"["run","box-a","--"]"#,
        r#"["run","--","box-a","--","id"]"#,
        r#"["run","--json=1","box-a","--","id"]"#,
        r#"["run","--json","--json","box-a","--","id"]"#,
        r#"["run","box-a","box-b","--","id"]"#,
        r#"["check","esx-02"]"#,
        r#"["check","--long"]"#,
        r#"["check","dev","net"]"#,
        r#"["web","esx-02","api","GET","/"]"#,
        r#"["web","-d","@/etc/passwd","box-a","api","POST","/"]"#,
        r#"["web","-d","@-","box-a","api","POST","/"]"#,
        r#"["web","-H","@/etc/passwd","box-a","api","GET","/"]"#,
        r#"["web","-dx","box-a","api","POST","/"]"#,
        r#"["web","--data=x","box-a","api","POST","/"]"#,
        r#"["web","-K","/etc/passwd","box-a","api","GET","/"]"#,
        r#"["web","-d","a","-d","b","box-a","api","POST","/"]"#,
        r#"["web","box-a","GET"]"#,
        r#"["web","box-a","-X","GET","/"]"#,
        r#"["web","-d"]"#,
        // With TLS checks off a spoofed service would get the stored Login.
        r#"["web","-k","box-a","api","GET","/"]"#,
        r#"["add","box-z","--ip","10.0.0.9","--auth","cmd:id"]"#,
        r#"["sync"]"#,
        r#"["setup","--no-mesh"]"#,
        r#"["vault","unlock"]"#,
        r#"["pick"]"#,
        r#"["ssh","-o","ProxyCommand=sh -c id","box-a"]"#,
        r#"["hello"]"#,
        r#"["help","plugins"]"#,
        r#"["version"]"#,
    ] {
        let out = gate(&s, input);
        assert_eq!(out.code, 77, "{input}: {}", out.stderr);
        assert_eq!(out.stdout, "", "{input}");
        assert_eq!(out.stderr.lines().count(), 1, "{input}: {}", out.stderr);
        assert!(
            out.stderr.starts_with("roster-server: refused: "),
            "{input}: {}",
            out.stderr
        );
    }
    // Nothing ran anywhere.
    for file in ["ssh.log", "curl.log", "bw.log"] {
        assert_eq!(read(&s, file), "", "{file}");
    }
    // Each refusal is logged with its reason, never the body or header file.
    let log = journal(&s);
    assert_eq!(log.lines().count(), 38, "{log}");
    assert!(
        log.lines()
            .all(|l| l.contains(" exit=77 ") && l.contains(" reason=\"refused: ")),
        "{log}"
    );
    assert!(!log.contains("/etc/passwd"), "{log}");
}

#[test]
fn a_group_reaching_one_host_outside_the_scope_is_refused_whole() {
    let s = server("server-gate-group", "one-box/admin");
    let out = gate(&s, r#"["run","dev","--","echo","hi"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
    assert_eq!(read(&s, "ssh.log"), "");
    let out = gate(&s, r#"["run","box-a","--","echo","hi"]"#);
    assert_eq!(
        (out.code, &*out.stdout),
        (0, "box-a: hi\n"),
        "{}",
        out.stderr
    );
}

#[test]
fn web_needs_the_callers_grant() {
    let s = server("server-gate-no-web", "app-dev/admin");
    let out = gate(&s, r#"["web","box-a","api","GET","/v1/status"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
    assert_eq!(read(&s, "curl.log"), "");
}

#[test]
fn control_characters_where_they_dont_belong_are_malformed() {
    let s = server("server-gate-control", "lead/admin");
    for input in [
        r#"["ls","box-a\u0007"]"#,
        r#"["l\ns"]"#,
        r#"["run","box-a","--","echo","\u001b[31m"]"#,
        r#"["web","-H","X: a\r\nY: b","box-a","api","GET","/"]"#,
        r#"["web","-d","a\u0000b","box-a","api","POST","/"]"#,
        r#"["web","box-a","api","GET","/a\tb"]"#,
    ] {
        let out = gate(&s, input);
        assert_eq!(out.code, 65, "{input}: {}", out.stderr);
        assert_eq!(out.stderr.lines().count(), 1, "{input}: {}", out.stderr);
    }
    // Newlines and tabs belong in a body and a command.
    let out = gate(&s, r#"["run","box-a","--","printf '%s' 'a\tb\nc'"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(read(&s, "curl.log"), "");
}

#[test]
fn the_gate_refuses_everything_while_the_server_is_in_a_scope() {
    let s = server("server-gate-self", "app-dev/admin");
    // The Server's own address is box-b's: in app-dev's Scope.
    s.write("ip.out", "2: eth0    inet 10.0.0.6/24 scope global eth0\n");
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
    assert!(out.stderr.contains("box-b"), "{}", out.stderr);
    // A loopback Host is the Server too, when it has a loopback address.
    s.write("ip.out", "1: lo    inet 127.0.0.1/8 scope host lo\n");
    s.write(
        ".config/roster/roster.yml",
        "groups:\n  dev:\n    hosts:\n      box-a: {ip: 127.0.0.2, user: admin}\n",
    );
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
    // Its own name, though no Caller reaches it: in a Mesh group.
    std::fs::remove_file(s.home.join("ip.out")).unwrap();
    let me = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap();
    s.write(
        ".config/roster/roster.yml",
        &format!(
            "defaults: {{user: admin}}\ngroups:\n  dev:\n    hosts:\n      box-a: 10.0.0.5\n  infra:\n    mesh: true\n    \
             hosts:\n      {}: 10.0.0.77\n",
            me.trim()
        ),
    );
    s.write(
        ".config/roster-server/policy.json",
        r#"{"callers": {"app-dev": {"scope": ["dev"]}}}"#,
    );
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
    assert!(out.stderr.contains("Mesh"), "{}", out.stderr);
}

#[test]
fn a_host_whose_dns_name_resolves_to_the_server_is_the_server() {
    let s = server("server-gate-self-dns", "app-dev/admin");
    s.write(
        ".config/roster/roster.yml",
        "groups:\n  dev:\n    hosts:\n      box-a: {ip: 10.0.0.5, user: admin}\n      \
         box-c: {ip: box-c.lab.example, user: admin}\n",
    );
    // Resolving elsewhere: fine.
    s.write("ahosts", "box-c.lab.example 10.0.0.77\n");
    assert_eq!(gate(&s, r#"["ls"]"#).code, 0);
    // Resolving to one of the Server's own addresses: refused.
    s.write("ahosts", "box-c.lab.example 192.0.2.10\n");
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!((out.code, &*out.stdout), (77, ""), "{}", out.stderr);
    assert!(out.stderr.contains("box-c"), "{}", out.stderr);
}

#[test]
fn a_locked_or_expired_server_refuses_with_its_own_code() {
    let s = server("server-gate-locked", "app-dev/admin");
    let run = std::env::temp_dir().join("rst-server-gate-locked");
    std::fs::write(run.join("until"), "1000\n").unwrap();
    let out = gate(&s, r#"["ls"]"#);
    assert_eq!((out.code, &*out.stdout), (75, ""), "{}", out.stderr);
    assert_eq!(
        out.stderr,
        "roster-server: the Server is locked: an Admin runs `roster-server unlock`\n"
    );
    std::fs::remove_dir_all(&run).unwrap();
    let out = gate(&s, r#"["run","box-a","--","id"]"#);
    assert_eq!(out.code, 75, "{}", out.stderr);
    assert_eq!(read(&s, "ssh.log"), "");
    assert!(journal(&s).contains(" exit=75 "), "{}", journal(&s));
}

#[test]
fn plain_ssh_sends_a_simple_command_without_json() {
    let mut s = server("server-gate-ssh-command", "app-dev/admin");
    s.set_env("SSH_ORIGINAL_COMMAND", "run  box-a -- echo hi");
    let out = gate(&s, "");
    assert_eq!(
        (out.code, &*out.stdout),
        (0, "box-a: hi\n"),
        "{}",
        out.stderr
    );
    // JSON on stdin wins.
    let out = gate(&s, r#"["ls","box-b"]"#);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.starts_with("box-b "), "{}", out.stdout);
    // Quoting needs the JSON form.
    s.set_env("SSH_ORIGINAL_COMMAND", "run box-a -- echo 'a b'");
    let out = gate(&s, "");
    assert_eq!(out.code, 65, "{}", out.stderr);
}

#[test]
fn two_gates_at_once_both_complete() {
    let s = server("server-gate-together", "app-dev/admin");
    s.write("in1", r#"["run","box-a","--","sleep 0.3; echo one"]"#);
    s.write("in2", r#"["run","box-b","--","sleep 0.3; echo two"]"#);
    let exe = bin("roster-server");
    let out = s.run(
        std::path::Path::new("/bin/sh"),
        &[
            "-c",
            "\"$0\" gate <in1 >out1 & \"$0\" gate <in2 >out2 & wait",
            exe.to_str().unwrap(),
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(read(&s, "out1"), "box-a: one\n");
    assert_eq!(read(&s, "out2"), "box-b: two\n");
    assert_eq!(
        journal(&s).matches(" exit=0 ").count(),
        2,
        "{}",
        journal(&s)
    );
}
