//! End to end through a real sshd: an unprivileged sshd on a free localhost
//! port, its config the install script's drop-in (server/sshd.conf) for the
//! user running the test, a real day CA from `roster-server unlock` (fake bw
//! and keyctl), real ssh and ssh-keygen.
//!
//! Ignored by default: it needs sshd (openssh-server). Run it with
//! `ROSTER_SSHD_E2E=1 cargo test --test sshd -- --ignored`. sshd runs as
//! the test's own user and lets in only that user, on 127.0.0.1; its
//! settings outside the drop-in only point it at the Sandbox.
#[path = "../../tests/common/mod.rs"]
mod common;
use common::{Out, Sandbox};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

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

fn sshd_bin() -> PathBuf {
    std::env::var_os("ROSTER_SSHD").map_or("/usr/sbin/sshd".into(), PathBuf::from)
}

/// A Server: the service user's Sandbox HOME, unlocked, and sshd serving it.
struct Server {
    s: Sandbox,
    sshd: Child,
    port: u16,
    run: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.sshd.kill();
        let _ = self.sshd.wait();
    }
}

/// None when the end-to-end run wasn't asked for.
fn server(name: &str) -> Option<Server> {
    if std::env::var("ROSTER_SSHD_E2E").as_deref() != Ok("1") {
        eprintln!("skipped: set ROSTER_SSHD_E2E=1 to run it");
        return None;
    }
    let mut s = Sandbox::new(name);
    s.write(".config/roster/roster.yml", INVENTORY);
    let bin = s.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for fake in ["tests/fakes/bw", "tests/fakes/keyctl"] {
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
    s.set_env("ROSTER_SERVER_RUN", run.to_str().unwrap());
    s.set_env("ROSTER_SERVER_USER", &me());
    s.set_env("FAKE_BW_ITEMS", r#"{"object":"item","name":"x"}"#);
    s.set_env("BW_PASSWORD", "master-made-up-41c9");
    // What the install script makes: the state files sshd reads.
    s.write(
        ".config/roster-server/policy.json",
        "{\"callers\": {}, \"never_enroll\": []}\n",
    );
    s.write(".config/roster-server/principals", "");
    s.write(".config/roster-server/pickup_keys", "");
    keygen(&s, &["-k", "-f", ".config/roster-server/revoked.krl"]);
    keygen(&s, &["-q", "-t", "ed25519", "-N", "", "-f", "host_key"]);
    let out = s.server(&["unlock"]);
    assert_eq!(out.code, 0, "unlock: {}", out.stderr);

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let home = s.home.display().to_string();
    let drop_in = std::fs::read_to_string(common::root().join("server/sshd.conf"))
        .unwrap()
        .replace("@USER@", &me())
        .replace("@HOME@", &home)
        .replace("@RUN@", run.to_str().unwrap());
    // Test-only settings first: where sshd listens and keeps its files, and
    // the environment sshd gives the gate (HOME is the Sandbox, not the
    // real home of the user running the test).
    let fakes = common::root().join("server/tests/fakes");
    // A machine-wide AuthorizedKeysCommand/AuthorizedPrincipalsCommand would
    // let in keys the drop-in never names: the drop-in turns them off.
    let config = format!(
        "Port {port}\nListenAddress 127.0.0.1\nHostKey {home}/host_key\nPidFile none\n\
         StrictModes no\nLogLevel DEBUG\nSubsystem sftp internal-sftp\n\
         AuthorizedKeysCommand /usr/bin/echo\nAuthorizedKeysCommandUser nobody\n\
         AuthorizedPrincipalsCommand /usr/bin/echo\nAuthorizedPrincipalsCommandUser nobody\n\
         SetEnv HOME={home} ROSTER_SERVER_RUN={} ROSTER_SERVER_TEST_PATH={}:/usr/bin:/bin\n\
         {drop_in}",
        run.display(),
        fakes.display()
    );
    s.write("sshd_config", &config);
    let host_key = std::fs::read_to_string(s.home.join("host_key.pub")).unwrap();
    s.write("known_hosts", &format!("[127.0.0.1]:{port} {host_key}"));
    let sshd = Command::new(sshd_bin())
        .args(["-D", "-f", &format!("{home}/sshd_config")])
        .arg("-E")
        .arg(s.home.join("sshd.log"))
        .spawn()
        .expect("sshd: install openssh-server, or set ROSTER_SSHD");
    let server = Server { s, sshd, port, run };
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Some(server);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("sshd didn't listen: {}", server.log());
}

#[test]
#[ignore = "needs sshd: ROSTER_SSHD_E2E=1 cargo test --test sshd -- --ignored"]
fn the_drop_in_turns_off_any_keys_or_principals_command() {
    let Some(srv) = server("server-sshd-commands") else {
        return;
    };
    let out = Command::new(sshd_bin())
        .args(["-T", "-f"])
        .arg(srv.s.home.join("sshd_config"))
        .arg("-C")
        .arg(format!("user={},host=localhost,addr=127.0.0.1", me()))
        .output()
        .unwrap();
    let got = String::from_utf8_lossy(&out.stdout);
    for want in [
        "authorizedkeyscommand none",
        "authorizedprincipalscommand none",
    ] {
        assert!(got.lines().any(|l| l == want), "{want}: {got}");
    }
}

fn keygen(s: &Sandbox, args: &[&str]) {
    let out = Command::new("/usr/bin/ssh-keygen")
        .args(args)
        .current_dir(&s.home)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ssh-keygen {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

impl Server {
    fn log(&self) -> String {
        std::fs::read_to_string(self.s.home.join("sshd.log")).unwrap_or_default()
    }

    /// A Caller key pair `NAME`, allowed with SCOPE: its certificate's path.
    fn allow(&self, name: &str, scope: &str) -> PathBuf {
        keygen(&self.s, &["-q", "-t", "ed25519", "-N", "", "-f", name]);
        let out = self.s.server(&[
            "allow",
            name,
            "--key",
            &format!("{name}.pub"),
            "--scope",
            scope,
        ]);
        assert_eq!(out.code, 0, "allow: {}", out.stderr);
        self.s.home.join(format!("{name}-cert.pub"))
    }

    /// The ssh alias a Caller gets, in a file of its own.
    fn alias(&self, name: &str) -> PathBuf {
        let h = self.s.home.display();
        self.s.write(
            &format!("{name}.ssh_config"),
            &format!(
                "Host roster-server\n  HostName 127.0.0.1\n  Port {}\n  User {}\n  \
                 IdentityFile {h}/{name}\n  CertificateFile {h}/{name}-cert.pub\n  \
                 IdentitiesOnly yes\n  IdentityAgent none\n  UserKnownHostsFile {h}/known_hosts\n  \
                 GlobalKnownHostsFile /dev/null\n  StrictHostKeyChecking yes\n  BatchMode yes\n  \
                 ConnectTimeout 10\n",
                self.port,
                me()
            ),
        )
    }

    /// `ssh -F ALIAS-FILE roster-server EXTRA...` with INPUT on stdin, as Caller NAME.
    fn ssh(&self, name: &str, extra: &[&str], input: &str) -> Out {
        let cfg = self.alias(name);
        let mut args = vec!["-F", cfg.to_str().unwrap()];
        args.extend(extra);
        args.push("roster-server");
        self.ssh_raw(&args, input)
    }

    /// Plain ssh: every option on the command line, no config file.
    fn plain_ssh(&self, name: &str, input: &str) -> Out {
        let h = self.s.home.display().to_string();
        let (key, cert) = (format!("{h}/{name}"), format!("{h}/{name}-cert.pub"));
        let kh = format!("UserKnownHostsFile={h}/known_hosts");
        let port = self.port.to_string();
        let to = format!("{}@127.0.0.1", me());
        let args = [
            "-F",
            "/dev/null",
            "-i",
            &key,
            "-o",
            &format!("CertificateFile={cert}"),
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "IdentityAgent=none",
            "-o",
            &kh,
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
            "BatchMode=yes",
            "-p",
            &port,
            &to,
        ];
        self.ssh_raw(&args, input)
    }

    fn ssh_raw(&self, args: &[&str], input: &str) -> Out {
        self.s.write("stdin", input);
        // A DISPLAY, so that `-Y` asks for X11 forwarding.
        let run = "DISPLAY=:99 exec timeout 20 ssh \"$@\" <stdin";
        let mut sh_args = vec!["-c", run, "sh"];
        sh_args.extend(args);
        self.s.run(Path::new("/bin/sh"), &sh_args)
    }
}

macro_rules! server {
    ($name:expr) => {
        match server($name) {
            Some(s) => s,
            None => return,
        }
    };
}

#[test]
#[ignore = "needs sshd: ROSTER_SSHD_E2E=1 cargo test --test sshd -- --ignored"]
fn a_valid_certificate_runs_ls_through_the_gate_with_plain_ssh_and_the_alias() {
    let srv = server!("server-sshd-ls");
    srv.allow("alice", "dev");
    for out in [
        srv.ssh("alice", &[], r#"["ls"]"#),
        srv.plain_ssh("alice", r#"["ls"]"#),
    ] {
        assert_eq!(out.code, 0, "{}\n{}", out.stderr, srv.log());
        assert!(out.stdout.contains("box-a"), "{}", out.stdout);
        assert!(!out.stdout.contains("esx-02"), "{}", out.stdout);
    }
}

/// Exit 255 is ssh's own: the connection was refused before the gate ran.
fn refused(out: &Out) {
    assert_eq!(out.code, 255, "{}{}", out.stdout, out.stderr);
    assert!(out.stdout.is_empty(), "{}", out.stdout);
}

#[test]
#[ignore = "needs sshd: ROSTER_SSHD_E2E=1 cargo test --test sshd -- --ignored"]
fn an_expired_certificate_is_refused() {
    let srv = server!("server-sshd-expired");
    srv.allow("alice", "dev");
    // Re-signed by the day's CA, but valid only for an hour that is over.
    let ca = srv.run.join("ca").display().to_string();
    let gate = format!(
        "force-command={} gate",
        common::bin("roster-server").display()
    );
    let args = [
        "-q", "-s", &ca, "-I", "alice", "-n", "alice", "-V", "-2h:-1h",
    ];
    keygen(
        &srv.s,
        &[&args[..], &["-O", "clear", "-O", &gate, "alice.pub"]].concat(),
    );
    refused(&srv.ssh("alice", &[], r#"["ls"]"#));
    assert!(srv.log().contains("expired"), "{}", srv.log());
}

#[test]
#[ignore = "needs sshd: ROSTER_SSHD_E2E=1 cargo test --test sshd -- --ignored"]
fn a_revoked_key_is_refused_on_the_next_connection() {
    let srv = server!("server-sshd-revoke");
    srv.allow("alice", "dev");
    srv.allow("bob", "dev");
    assert_eq!(srv.ssh("alice", &[], r#"["ls"]"#).code, 0);
    assert_eq!(srv.s.server(&["revoke", "alice"]).code, 0);
    refused(&srv.ssh("alice", &[], r#"["ls"]"#));
    assert!(srv.log().contains("revoked by file"), "{}", srv.log());
    assert_eq!(srv.ssh("bob", &[], r#"["ls"]"#).code, 0, "bob still works");
}

#[test]
#[ignore = "needs sshd: ROSTER_SSHD_E2E=1 cargo test --test sshd -- --ignored"]
fn after_revoke_all_and_after_lock_new_connections_are_refused() {
    let srv = server!("server-sshd-all");
    srv.allow("alice", "dev");
    assert_eq!(srv.ssh("alice", &[], r#"["ls"]"#).code, 0);
    assert_eq!(srv.s.server(&["revoke", "--all"]).code, 0);
    refused(&srv.ssh("alice", &[], r#"["ls"]"#));
    // A new certificate from the new CA works, until the lock.
    let again = ["allow", "alice", "--key", "alice.pub", "--scope", "dev"];
    assert_eq!(srv.s.server(&again).code, 0);
    assert_eq!(srv.ssh("alice", &[], r#"["ls"]"#).code, 0);
    assert_eq!(srv.s.server(&["lock"]).code, 0);
    refused(&srv.ssh("alice", &[], r#"["ls"]"#));
}

#[test]
#[ignore = "needs sshd: ROSTER_SSHD_E2E=1 cargo test --test sshd -- --ignored"]
fn forwarding_x11_agent_pty_and_sftp_are_refused() {
    let srv = server!("server-sshd-forward");
    srv.allow("alice", "dev");
    // A certificate that permits everything but still forces the gate: the
    // refusals below come from the drop-in alone.
    let ca = srv.run.join("ca").display().to_string();
    let gate = format!(
        "force-command={} gate",
        common::bin("roster-server").display()
    );
    keygen(
        &srv.s,
        &[
            "-q",
            "-s",
            &ca,
            "-I",
            "alice",
            "-n",
            "alice",
            "-O",
            &gate,
            "alice.pub",
        ],
    );
    let fwd = |extra: &[&str]| srv.ssh("alice", extra, "");
    let port = srv.port.to_string();
    let to = format!("127.0.0.1:{port}");
    let out = fwd(&["-W", &to]);
    assert_eq!(out.code, 255, "{}", out.stderr);
    assert!(out.stderr.contains("open failed"), "{}", out.stderr);
    let r = format!("0:{to}");
    let out = fwd(&["-N", "-o", "ExitOnForwardFailure=yes", "-R", &r]);
    assert_eq!(out.code, 255, "{}", out.stderr);
    assert!(out.stderr.contains("forwarding failed"), "{}", out.stderr);
    let out = fwd(&["-tt"]);
    assert!(
        out.stderr.contains("PTY allocation request failed"),
        "{}",
        out.stderr
    );
    let out = srv.ssh(
        "alice",
        &["-Y", "-o", "XAuthLocation=/nonexistent"],
        r#"["ls"]"#,
    );
    assert!(
        out.stderr.contains("X11 forwarding request failed"),
        "{}",
        out.stderr
    );
    // Agent forwarding has no reply to the client: sshd's log says it.
    let agent = srv.s.home.join("agent.sock");
    let mut ag = Command::new("ssh-agent")
        .arg("-D")
        .arg("-a")
        .arg(&agent)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    while !agent.exists() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let forward = format!("IdentityAgent={}", agent.display());
    let out = srv.ssh("alice", &["-A", "-o", &forward], r#"["ls"]"#);
    let _ = (ag.kill(), ag.wait());
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        srv.log().contains("agent forwarding disabled"),
        "{}",
        srv.log()
    );
    // sftp: the subsystem request runs the forced gate, which refuses it.
    let cfg = srv.alias("alice");
    let out = srv.ssh_raw(
        &["-F", cfg.to_str().unwrap(), "-s", "roster-server", "sftp"],
        "",
    );
    assert_eq!(out.code, 77, "{}", out.stderr);
    let journal = std::fs::read_to_string(srv.s.home.join("journal")).unwrap();
    assert!(journal.contains("is not allowed"), "{journal}");
}

/// `roster-remote ARGS` on a person's machine C, against the real sshd.
fn remote(c: &Sandbox, args: &[&str]) -> Out {
    let script = common::root().join("server/src/sh/roster-remote.sh");
    let mut sh_args = vec![script.to_str().unwrap()];
    sh_args.extend(args);
    c.run(Path::new("/bin/sh"), &sh_args)
}

#[test]
#[ignore = "needs sshd: ROSTER_SSHD_E2E=1 cargo test --test sshd -- --ignored"]
fn a_person_caller_picks_up_its_certificate_only_while_unlocked() {
    let srv = server!("server-sshd-pickup");
    // The person's machine: real ssh, ssh-keyscan and ssh-keygen. ssh reads
    // ~ from passwd, not HOME, so it gets the alias file with -F; sshd here
    // lets in only the user running the test, not `roster-server`.
    let mut c = Sandbox::new("server-sshd-pickup-client");
    let d = c.home.join(".ssh/roster-server");
    c.write(
        "bin/ssh",
        &format!(
            "#!/bin/sh\nPATH=/usr/bin:/bin:/usr/sbin exec ssh -F '{}/config' \"$@\"\n",
            d.display()
        ),
    );
    let bin = c.home.join("bin");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(bin.join("ssh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    c.set_env(
        "PATH",
        &format!("{}:/usr/bin:/bin:/usr/sbin", bin.display()),
    );
    let port = srv.port.to_string();
    let out = remote(&c, &["setup", "pat", "127.0.0.1", &port]);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    let config = std::fs::read_to_string(d.join("config")).unwrap();
    std::fs::write(
        d.join("config"),
        config.replace("User roster-server", &format!("User {}", me())),
    )
    .unwrap();
    for (from, to) in [
        ("id_ed25519.pub", "pat.pub"),
        ("pickup_ed25519.pub", "pp.pub"),
    ] {
        std::fs::copy(d.join(from), srv.s.home.join(to)).unwrap();
    }
    let out = srv.s.server(&[
        "allow", "pat", "--key", "pat.pub", "--pickup", "pp.pub", "--scope", "dev",
    ]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let _ = std::fs::remove_file(srv.s.home.join("pat-cert.pub"));

    // Unlocked: the certificate is fetched, then the request runs.
    let out = remote(&c, &["ls"]);
    assert_eq!(out.code, 0, "{}\n{}", out.stderr, srv.log());
    assert!(out.stdout.contains("box-a"), "{}", out.stdout);
    assert!(d.join("id_ed25519-cert.pub").exists());
    // The pickup key runs pickup and nothing else.
    let ssh = bin.join("ssh");
    let pickup = |extra: &[&str]| {
        let mut args = vec!["-T", "roster-server-pickup"];
        args.extend(extra);
        c.run(&ssh, &args)
    };
    let out = pickup(&["ls"]);
    assert_eq!(out.code, 77, "{}", out.stderr);
    assert!(out.stdout.is_empty());
    let out = c.run(&ssh, &["-W", "127.0.0.1:22", "roster-server-pickup"]);
    assert_eq!(out.code, 255, "{}", out.stderr);

    // Locked: the certificate sshd no longer trusts, then pickup, says 75.
    assert_eq!(srv.s.server(&["lock"]).code, 0);
    let out = remote(&c, &["ls"]);
    assert_eq!(out.code, 75, "{}\n{}", out.stderr, srv.log());
    assert!(out.stdout.is_empty());
    assert_eq!(pickup(&[]).code, 75);
    // Unlocked again: a new CA, so a new certificate is fetched.
    assert_eq!(srv.s.server(&["unlock"]).code, 0);
    assert_eq!(remote(&c, &["ls"]).code, 0, "{}", srv.log());

    // Revoked: sshd refuses both keys.
    assert_eq!(srv.s.server(&["revoke", "pat"]).code, 0);
    assert_eq!(remote(&c, &["ls"]).code, 255);
    assert_eq!(pickup(&[]).code, 255);
}
