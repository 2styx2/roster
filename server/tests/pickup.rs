//! Person Callers: `allow --pickup` writes the pickup key sshd reads,
//! `roster-server pickup` (that key's forced command) hands out today's
//! certificate for the Caller key, and `roster-remote setup` makes the keys
//! on a person's machine. Real ssh-keygen, roster, fake bw and keyctl; the
//! auth info sshd would write is written by the test.
#[path = "../../tests/common/mod.rs"]
mod common;
use common::{Out, Sandbox};
use std::path::{Path, PathBuf};
use std::process::Command;

const INVENTORY: &str = "\
groups:
  dev:
    hosts:
      box-a: {ip: 10.0.0.5, user: admin}
";

fn me() -> String {
    let out = Command::new("id").arg("-un").output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// The Server's service user, unlocked unless LOCKED, as in callers.rs.
fn server(name: &str, locked: bool) -> Sandbox {
    let mut s = Sandbox::new(name);
    s.write(".config/roster/roster.yml", INVENTORY);
    let bin = s.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for fake in [
        "tests/fakes/bw",
        "tests/fakes/keyctl",
        "server/tests/fakes/logger",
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
    let fakes = common::root().join("server/tests/fakes");
    s.set_env(
        "ROSTER_SERVER_TEST_PATH",
        &format!("{}:{path}", fakes.display()),
    );
    s.set_env("FAKE_BW_ITEMS", r#"{"object":"item","name":"x"}"#);
    s.set_env("BW_PASSWORD", "master-made-up-41c9");
    if !locked {
        let out = s.server(&["unlock"]);
        assert_eq!(out.code, 0, "{}", out.stderr);
    }
    s
}

fn keygen(args: &[&str]) -> String {
    let out = Command::new("/usr/bin/ssh-keygen")
        .args(args)
        .env("TZ", "UTC")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// A key pair NAME in the Sandbox; the public key's path.
fn key(s: &Sandbox, name: &str) -> String {
    let key = s.home.join(name).display().to_string();
    keygen(&[
        "-q",
        "-t",
        "ed25519",
        "-N",
        "",
        "-C",
        "pat@laptop",
        "-f",
        &key,
    ]);
    format!("{key}.pub")
}

fn read(s: &Sandbox, file: &str) -> String {
    std::fs::read_to_string(s.home.join(file)).unwrap_or_default()
}

/// `TYPE BASE64` of a public key file.
fn plain(file: &str) -> String {
    let text = std::fs::read_to_string(file).unwrap();
    text.split_whitespace()
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Allow Person Caller pat with a Caller key and a pickup key.
fn allow_pat(s: &Sandbox) -> (String, String) {
    let (caller, pickup) = (key(s, "pat"), key(s, "pat-pickup"));
    let out = s.server(&[
        "allow", "pat", "--key", &caller, "--pickup", &pickup, "--scope", "dev",
    ]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    (caller, pickup)
}

/// `roster-server pickup` as sshd runs it for the plain key in FILE, with
/// the ssh command COMMAND (empty: none).
fn pickup(s: &Sandbox, file: &str, command: &str) -> Out {
    s.write("auth-info", &format!("publickey {}\n", plain(file)));
    let run = format!(
        "SSH_USER_AUTH=\"$HOME/auth-info\" SSH_ORIGINAL_COMMAND='{command}' exec '{}' pickup </dev/null",
        common::bin("roster-server").display()
    );
    s.run(Path::new("/bin/sh"), &["-c", &run])
}

#[test]
fn allow_with_pickup_writes_a_restricted_pickup_key_for_sshd() {
    let s = server("server-pickup-allow", false);
    let (_, pickup_pub) = allow_pat(&s);
    assert_eq!(
        read(&s, ".config/roster-server/pickup_keys"),
        format!(
            "restrict,command=\"{} pickup\" {} pat\n",
            common::bin("roster-server").display(),
            plain(&pickup_pub)
        )
    );
}

#[test]
fn pickup_returns_todays_certificate_for_the_caller_key() {
    let s = server("server-pickup-ok", false);
    let (caller_pub, pickup_pub) = allow_pat(&s);
    let out = pickup(&s, &pickup_pub, "");
    assert_eq!(out.code, 0, "{}", out.stderr);
    let cert = s.write("got-cert.pub", &out.stdout);
    let info = keygen(&["-L", "-f", cert.to_str().unwrap()]);
    assert!(info.contains("Key ID: \"pat\""), "{info}");
    let fp = keygen(&["-lf", &caller_pub]);
    let fp = fp.split_whitespace().nth(1).unwrap();
    assert!(
        info.contains(&format!("Public key: ED25519-CERT {fp}")),
        "{info}"
    );
    assert!(info.contains(" gate"), "forced to the gate: {info}");
    assert!(read(&s, "journal").contains("caller=pat"), "logged");
}

#[test]
fn pickup_gives_the_locked_code_while_locked_and_after_revoke() {
    let s = server("server-pickup-locked", true);
    let (_, pickup_pub) = allow_pat(&s);
    let out = pickup(&s, &pickup_pub, "");
    assert_eq!(out.code, 75, "{}", out.stderr);
    assert!(out.stdout.is_empty());
    assert!(out.stderr.contains("locked"), "{}", out.stderr);

    assert_eq!(s.server(&["unlock"]).code, 0);
    assert_eq!(s.server(&["revoke", "pat"]).code, 0);
    assert_eq!(read(&s, ".config/roster-server/pickup_keys"), "");
    let krl = s.home.join(".config/roster-server/revoked.krl");
    let q = Command::new("/usr/bin/ssh-keygen")
        .arg("-Qf")
        .arg(&krl)
        .arg(&pickup_pub)
        .output()
        .unwrap();
    assert!(!q.status.success(), "the pickup key is in the KRL");
    let out = pickup(&s, &pickup_pub, "");
    assert_eq!(out.code, 75, "{}", out.stderr);
    assert!(out.stdout.is_empty());
}

#[test]
fn every_pickup_is_logged_even_when_signing_fails() {
    let s = server("server-pickup-log", false);
    let (_, pickup_pub) = allow_pat(&s);
    // A CA ssh-keygen can't sign with: the request fails, and is logged.
    let run = PathBuf::from("/dev/shm/roster-t-server-pickup-log");
    std::fs::write(run.join("ca"), "not a key\n").unwrap();
    let out = pickup(&s, &pickup_pub, "");
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert!(out.stdout.is_empty());
    let journal = read(&s, "journal");
    let line = journal.lines().last().unwrap_or_default();
    assert!(
        line.contains("caller=pat") && line.contains(" exit=1 ") && line.contains("reason="),
        "{journal}"
    );
}

#[test]
fn pickups_at_once_lose_no_caller_from_todays_count() {
    let s = server("server-pickup-together", false);
    let n = 16;
    let mut callers = serde_json::Map::new();
    let mut script = String::new();
    for i in 0..n {
        let (caller, pickup) = (key(&s, &format!("p{i}")), key(&s, &format!("p{i}-pickup")));
        callers.insert(
            format!("p{i}"),
            serde_json::json!({"scope": ["dev"], "keys": {"-": plain(&caller)}, "pickup": plain(&pickup)}),
        );
        s.write(
            &format!("auth-{i}"),
            &format!("publickey {}\n", plain(&pickup)),
        );
        script += &format!(
            "SSH_USER_AUTH=\"$HOME/auth-{i}\" '{}' pickup </dev/null >/dev/null &\n",
            common::bin("roster-server").display()
        );
    }
    s.write(
        ".config/roster-server/policy.json",
        &serde_json::json!({ "callers": callers }).to_string(),
    );
    let out = s.run(Path::new("/bin/sh"), &["-c", &(script + "wait")]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let status = s.server(&["status"]);
    assert!(
        status
            .stdout
            .ends_with(&format!("\n{n} Callers hold a valid certificate\n")),
        "{}",
        status.stdout
    );
}

#[test]
fn after_revoke_all_pickup_stays_shut_until_push_name_or_unlock() {
    let s = server("server-pickup-revoke-all", false);
    let (_, pat) = allow_pat(&s);
    let (kim_key, kim) = (key(&s, "kim"), key(&s, "kim-pickup"));
    let allow = [
        "allow", "kim", "--key", &kim_key, "--pickup", &kim, "--scope", "dev",
    ];
    assert_eq!(s.server(&allow).code, 0);
    assert_eq!(s.server(&["revoke", "--all"]).code, 0);
    for p in [&pat, &kim] {
        let out = pickup(&s, p, "");
        assert_eq!((out.code, out.stdout.as_str()), (75, ""), "{}", out.stderr);
    }
    // push NAME opens it again for that Person only, no master password.
    let out = s.server(&["push", "pat"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(pickup(&s, &pat, "").code, 0);
    assert_eq!(pickup(&s, &kim, "").code, 75);
    // unlock (a new day) opens it for everyone.
    assert_eq!(s.server(&["unlock"]).code, 0);
    assert_eq!(pickup(&s, &kim, "").code, 0);
}

#[test]
fn a_pickup_key_can_do_nothing_else() {
    let s = server("server-pickup-only", false);
    let (caller_pub, pickup_pub) = allow_pat(&s);
    for command in ["ls", "pickup ls", "run box-a -- id"] {
        let out = pickup(&s, &pickup_pub, command);
        assert_eq!(out.code, 77, "{command}: {}", out.stderr);
        assert!(out.stdout.is_empty());
    }
    // The Caller key isn't a pickup key, and the pickup key isn't a Caller
    // key: the gate wants a certificate.
    assert_eq!(pickup(&s, &caller_pub, "").code, 75);
    s.write("auth-info", &format!("publickey {}\n", plain(&pickup_pub)));
    let run = format!(
        "SSH_USER_AUTH=\"$HOME/auth-info\" exec '{}' gate <stdin",
        common::bin("roster-server").display()
    );
    s.write("stdin", r#"["ls"]"#);
    let out = s.run(Path::new("/bin/sh"), &["-c", &run]);
    assert_eq!(out.code, 77, "{}", out.stderr);
}

#[test]
fn allow_refuses_a_pickup_key_for_a_host_or_the_same_key_twice() {
    let s = server("server-pickup-refuse", false);
    let (k, p) = (key(&s, "k"), key(&s, "p"));
    let out = s.server(&["allow", "box-a", "--key", &k, "--pickup", &p]);
    assert_eq!(out.code, 2, "{}", out.stderr);
    let out = s.server(&[
        "allow", "pat", "--key", &k, "--pickup", &k, "--scope", "dev",
    ]);
    assert_eq!(out.code, 2, "{}", out.stderr);
}

#[test]
fn re_allow_with_a_new_pickup_key_revokes_the_old_one() {
    let s = server("server-pickup-reallow", false);
    let (caller_pub, old) = allow_pat(&s);
    let new = key(&s, "pat-pickup2");
    let out = s.server(&[
        "allow",
        "pat",
        "--key",
        &caller_pub,
        "--pickup",
        &new,
        "--scope",
        "dev",
    ]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(read(&s, ".config/roster-server/pickup_keys").contains(&plain(&new)));
    let krl = s.home.join(".config/roster-server/revoked.krl");
    let q = |f: &str| {
        Command::new("/usr/bin/ssh-keygen")
            .arg("-Qf")
            .arg(&krl)
            .arg(f)
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!q(&old), "old pickup key revoked");
    assert!(q(&new) && q(&caller_pub), "new and Caller key still good");
}

/// A person's machine with a local roster already set up: its files.
const ROSTER_FILES: &[(&str, &str)] = &[
    (
        ".ssh/config",
        "Include ~/.ssh/config.d/roster\nHost old\n    User me\n",
    ),
    (
        ".ssh/config.d/roster",
        "Host box-a\n    HostName 10.0.0.5\n",
    ),
    (".ssh/known_hosts", "10.0.0.5 ssh-ed25519 AAAAmadeup\n"),
    (".ssh/id_ed25519", "PRIVATE-made-up-key-0001\n"),
    (".config/roster/roster.yml", "groups: {}\n"),
];

/// The person's machine: real ssh-keygen, fake ssh-keyscan, and an ssh
/// that does what the Server's sshd would for SRV: the pickup alias runs
/// `pickup` with the pickup key, the other one the gate with the cert.
fn client(name: &str, srv: &Sandbox) -> Sandbox {
    let mut c = Sandbox::new(name);
    for (file, text) in ROSTER_FILES {
        c.write(file, text);
    }
    let bin = c.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let keyscan = common::root().join("tests/fakes/ssh-keyscan");
    std::os::unix::fs::symlink(keyscan, bin.join("ssh-keyscan")).unwrap();
    let env: Vec<String> = (srv.env.iter())
        .filter(|(k, _)| k.starts_with("ROSTER_SERVER_") || k == "TZ")
        .map(|(k, v)| format!("{k}='{v}'"))
        .collect();
    let ssh = format!(
        "#!/bin/sh\nD=$HOME/.ssh/roster-server\n\
         case \"$*\" in\n\
         *roster-server-pickup*) k=$D/pickup_ed25519.pub cmd=pickup ;;\n\
         *) k=$D/id_ed25519-cert.pub cmd=gate ;;\nesac\n\
         [ -f \"$k\" ] || exit 255\necho $cmd >>\"$HOME/ssh.log\"\n\
         printf 'publickey %s\\n' \"$(cut -d' ' -f1,2 \"$k\")\" >\"$HOME/auth-info\"\n\
         exec env -i HOME='{}' PATH=/usr/bin:/bin SSH_USER_AUTH=\"$HOME/auth-info\" {} '{}' $cmd\n",
        srv.home.display(),
        env.join(" "),
        common::bin("roster-server").display()
    );
    let f = c.write("bin/ssh", &ssh);
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
    c.set_env("PATH", &format!("{}:/usr/bin:/bin", bin.display()));
    c.set_env("TZ", "UTC");
    c.set_env("FAKE_KEYSCAN_REAL", "1");
    c
}

fn remote(c: &Sandbox, args: &[&str]) -> Out {
    let script = common::root().join("server/src/sh/roster-remote.sh");
    let mut sh_args = vec![script.to_str().unwrap()];
    sh_args.extend(args);
    c.run(Path::new("/bin/sh"), &sh_args)
}

#[test]
fn setup_makes_the_keys_and_alias_and_leaves_a_local_roster_alone() {
    let srv = server("server-pickup-setup-srv", true);
    let c = client("server-pickup-setup", &srv);
    let out = remote(&c, &["setup", "pat", "10.0.0.9", "2222"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let d = ".ssh/roster-server";
    for k in ["id_ed25519", "pickup_ed25519"] {
        let public = read(&c, &format!("{d}/{k}.pub"));
        assert!(out.stdout.contains(public.trim()), "{}", out.stdout);
        let private = read(&c, &format!("{d}/{k}"));
        assert!(private.contains("PRIVATE KEY"));
        let mode = std::fs::metadata(c.home.join(d).join(k)).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(mode.permissions().mode() & 0o777, 0o600);
    }
    let all = format!("{}{}", out.stdout, out.stderr);
    assert!(!all.contains("PRIVATE"), "{all}");
    assert!(
        out.stdout.contains("roster-server allow pat --key"),
        "{}",
        out.stdout
    );
    let config = read(&c, &format!("{d}/config"));
    assert!(config.contains("HostName 10.0.0.9\n"), "{config}");
    assert!(config.contains("Port 2222\n"), "{config}");
    assert!(config.contains("Host roster-server-pickup\n"), "{config}");
    let known = read(&c, &format!("{d}/known_hosts"));
    assert!(known.starts_with("roster-server ssh-ed25519 "), "{known}");
    let ssh_config = format!(
        "# roster-server: the Server's ssh alias (roster-remote setup added these two lines)\n\
         Include ~/.ssh/roster-server/config\n{}",
        ROSTER_FILES[0].1
    );
    assert_eq!(read(&c, ".ssh/config"), ssh_config);
    for (file, text) in &ROSTER_FILES[1..] {
        assert_eq!(&read(&c, file), text, "{file} untouched");
    }
    // Again: same keys, the two lines once.
    let before = read(&c, &format!("{d}/id_ed25519.pub"));
    assert_eq!(remote(&c, &["setup", "pat", "10.0.0.9", "2222"]).code, 0);
    assert_eq!(read(&c, &format!("{d}/id_ed25519.pub")), before);
    assert_eq!(read(&c, ".ssh/config"), ssh_config);
}

#[test]
fn setup_refuses_bad_arguments_and_an_enrolled_hosts_keys() {
    let srv = server("server-pickup-setup-bad-srv", true);
    let c = client("server-pickup-setup-bad", &srv);
    for args in [
        &["setup", "pat"][..],
        &["setup", "pat x", "10.0.0.9"],
        &["setup", "pat", "10.0.0.9 x"],
        &["setup", "pat", "10.0.0.9", "22x"],
    ] {
        assert_eq!(remote(&c, args).code, 2, "{args:?}");
    }
    c.write(
        ".ssh/roster-server/id_ed25519",
        "PRIVATE-made-up-key-0002\n",
    );
    let out = remote(&c, &["setup", "pat", "10.0.0.9"]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert!(!c.home.join(".ssh/roster-server/pickup_ed25519").exists());
}

#[test]
fn roster_remote_fetches_the_certificate_when_missing_or_expired_then_runs() {
    let srv = server("server-pickup-fetch-srv", false);
    let c = client("server-pickup-fetch", &srv);
    assert_eq!(remote(&c, &["setup", "pat", "10.0.0.9"]).code, 0);
    // The person sends the two public keys; the Admin allows them.
    let d = c.home.join(".ssh/roster-server");
    for (from, to) in [
        ("id_ed25519.pub", "pat.pub"),
        ("pickup_ed25519.pub", "pp.pub"),
    ] {
        std::fs::copy(d.join(from), srv.home.join(to)).unwrap();
    }
    let out = srv.server(&[
        "allow", "pat", "--key", "pat.pub", "--pickup", "pp.pub", "--scope", "dev",
    ]);
    assert_eq!(out.code, 0, "{}", out.stderr);

    let out = remote(&c, &["ls"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("box-a"), "{}", out.stdout);
    assert_eq!(read(&c, "ssh.log"), "pickup\ngate\n");
    // Today's certificate is kept: no pickup next time.
    assert_eq!(remote(&c, &["ls"]).code, 0);
    assert_eq!(read(&c, "ssh.log"), "pickup\ngate\ngate\n");

    // An expired one is fetched again.
    let ca = srv.home.join("ca-copy");
    let run = PathBuf::from(
        &srv.env
            .iter()
            .find(|e| e.0 == "ROSTER_SERVER_RUN")
            .unwrap()
            .1,
    );
    std::fs::copy(run.join("ca"), &ca).unwrap();
    let pubkey = d.join("id_ed25519.pub");
    keygen(&[
        "-q",
        "-s",
        ca.to_str().unwrap(),
        "-I",
        "pat",
        "-n",
        "pat",
        "-V",
        "-2h:-1h",
        pubkey.to_str().unwrap(),
    ]);
    std::fs::remove_file(&ca).unwrap();
    c.write("ssh.log", "");
    assert_eq!(remote(&c, &["ls"]).code, 0);
    assert_eq!(read(&c, "ssh.log"), "pickup\ngate\n");

    // Locked: the locked code, and no request is sent.
    assert_eq!(srv.server(&["lock"]).code, 0);
    std::fs::remove_file(d.join("id_ed25519-cert.pub")).unwrap();
    c.write("ssh.log", "");
    let out = remote(&c, &["ls"]);
    assert_eq!(out.code, 75, "{}", out.stderr);
    assert!(out.stderr.contains("locked"), "{}", out.stderr);
    assert_eq!(read(&c, "ssh.log"), "pickup\n");
}

#[test]
fn setup_works_on_a_machine_without_any_ssh_files() {
    let srv = server("server-pickup-setup-bare-srv", true);
    let c = client("server-pickup-setup-bare", &srv);
    std::fs::remove_dir_all(c.home.join(".ssh")).unwrap();
    let out = remote(&c, &["setup", "pat", "10.0.0.9"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(read(&c, ".ssh/config").ends_with("Include ~/.ssh/roster-server/config\n"));
    assert!(read(&c, ".ssh/roster-server/config").contains("Port 22\n"));
}
