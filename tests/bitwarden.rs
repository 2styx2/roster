//! `bw:` references and `roster vault unlock|lock`, against a fake bw and a
//! fake keyctl. The session key lives only in the (fake) kernel keyring.
mod common;
use common::Sandbox;

const MASTER: &str = "master-made-up-41c9";
const SESSION: &str = "session-made-up-77e2";
const PASSWORD: &str = "pw-sw01-made-up";
const ITEMS: &str = concat!(
    r#"{"object":"item","name":"sw-01","notes":"rack 4","login":{"username":"netops","password":"pw-sw01-made-up"},"fields":[{"name":"Enable","value":"en-made-up","type":1},{"name":"enable","value":"lower-made-up","type":1},{"name":"Token","value":"tok-made-up","type":1}]}"#,
    "\n",
    r#"{"object":"item","name":"empty","login":{"username":null,"password":null},"fields":[]}"#,
);
const PROMPT: &str = "netops@10.0.0.9's password: ";
const LEGACY: &str = ".config/roster/bw-session";

/// A sandbox with sw-01 as a Password Host using `auth`, and the fake vault.
fn sandbox(name: &str, auth: &str) -> Sandbox {
    let mut s = Sandbox::new(name);
    s.write(
        "roster.yml",
        &format!(
            "defaults: {{user: netops}}\ngroups:\n  net:\n    hosts:\n      \
             sw-01: {{ip: 10.0.0.9, enroll: false, auth: {auth:?}}}\n"
        ),
    );
    let run = std::env::temp_dir().join(format!("roster-t-{name}"));
    let _ = std::fs::remove_dir_all(&run);
    std::fs::create_dir_all(&run).unwrap();
    s.set_env("XDG_RUNTIME_DIR", run.to_str().unwrap());
    s.set_env("FAKE_BW_ITEMS", ITEMS);
    s.set_env("FAKE_SSH_ASKPASS", PROMPT);
    s
}

fn read(s: &Sandbox, file: &str) -> String {
    std::fs::read_to_string(s.home.join(file)).unwrap_or_default()
}

fn unlock(s: &Sandbox) {
    let mut u = Sandbox {
        home: s.home.clone(),
        env: s.env.clone(),
    };
    u.set_env("BW_PASSWORD", MASTER);
    let out = u.roster(&["vault", "unlock"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
}

#[test]
fn unlock_keeps_the_session_key_in_the_keyring_with_a_timeout() {
    let mut s = sandbox("bw-unlock", "bw:sw-01");
    s.set_env("BW_PASSWORD", MASTER);
    let out = s.roster(&["vault", "unlock"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stdout.contains("unlocked"), "{}", out.stdout);
    assert_eq!(
        read(&s, "bw.log"),
        "unlock --raw --passwordenv ROSTER_BW_MASTER --nointeraction\n"
    );
    // In a new session keyring (whose keys the process always possesses: not
    // so for WSL's default user-session keyring, nor for @u after `su`), the
    // key is added, set up, then moved into the user keyring.
    let log = read(&s, "keyctl.log");
    assert!(
        log.starts_with("--version\nsearch @u user roster:bw-session\nsession - sh -c "),
        "{log}"
    );
    assert!(
        log.ends_with(
            " store roster:bw-session 0x3f0b0000 43200\npadd user roster:bw-session @s\n\
             setperm 7000 0x3f0b0000\ntimeout 7000 43200\nlink 7000 @u\nunlink 7000 @s\n"
        ),
        "{log}"
    );
    assert_eq!(read(&s, ".fake-keyring/roster:bw-session"), SESSION);
    // Possessor: all; the owner's other processes (cron): view, read and
    // search only, so `roster sync` from cron can import; group, other: none.
    assert_eq!(read(&s, ".fake-keyring/perm"), "7000 0x3f0b0000\n");
}

#[test]
fn a_bw_reference_gives_the_login_password_through_askpass() {
    let s = sandbox("bw-password", "bw:sw-01");
    unlock(&s);
    let out = s.roster(&["ssh", "sw-01"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(read(&s, "askpass.got"), format!("{PASSWORD}\n"));
    assert!(
        read(&s, "bw.log").ends_with("list items --search sw-01 --nointeraction\n"),
        "{}",
        read(&s, "bw.log")
    );
    assert!(read(&s, "keyctl.log").ends_with("search @u user roster:bw-session\npipe 7000\n"));
}

/// bw's own lookup is a search: `bw:sw-01` also finds `lab-sw-01` and fails
/// with "More than one result". The item named exactly sw-01 is the one.
#[test]
fn a_name_inside_another_items_name_resolves_to_the_exact_one() {
    let mut s = sandbox("bw-exact", "bw:sw-01");
    let other = r#"{"object":"item","id":"id-lab","name":"lab-sw-01","login":{"username":"other","password":"pw-lab-made-up"},"fields":[]}"#;
    s.set_env("FAKE_BW_ITEMS", &format!("{ITEMS}\n{other}"));
    unlock(&s);
    let out = s.roster(&["ssh", "sw-01"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(read(&s, "askpass.got"), format!("{PASSWORD}\n"));
    assert!(!out.stderr.contains("More than one"), "{}", out.stderr);
}

/// No item has the exact name and bw's own search finds several: bw's "More
/// than one result" dump never shows; roster says so in its own words.
#[test]
fn a_name_that_only_part_matches_several_items_says_so_plainly() {
    let mut s = sandbox("bw-several", "bw:sw-0");
    let other = r#"{"object":"item","id":"id-lab","name":"lab-sw-01","login":{"username":"other","password":"pw-lab-made-up"},"fields":[]}"#;
    s.set_env("FAKE_BW_ITEMS", &format!("{ITEMS}\n{other}"));
    unlock(&s);
    let out = s.roster(&["ssh", "sw-01"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "roster: sw-01: several vault items match \"sw-0\"\n  \
         hint: use `auth: bw:ID` with the item's id\n"
    );
}

/// Two items with the very same name: roster can't choose, and says to use
/// the item's id (bw:ID), listing them.
#[test]
fn two_items_with_the_same_name_are_refused_with_their_ids() {
    let mut s = sandbox("bw-twins", "bw:sw-01");
    let twin = r#"{"object":"item","id":"id-twin","name":"sw-01","login":{"username":"x","password":"pw-twin-made-up"},"fields":[]}"#;
    let first = ITEMS.replacen(
        r#"{"object":"item","name":"sw-01""#,
        r#"{"object":"item","id":"id-first","name":"sw-01""#,
        1,
    );
    s.set_env("FAKE_BW_ITEMS", &format!("{first}\n{twin}"));
    unlock(&s);
    let out = s.roster(&["ssh", "sw-01"]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert!(
        out.stderr.contains("2 vault items are named \"sw-01\"")
            && out.stderr.contains("id-first")
            && out.stderr.contains("id-twin"),
        "{}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("pw-"),
        "no password in the error: {}",
        out.stderr
    );
}

#[test]
fn a_field_is_the_username_notes_or_a_custom_field_exact_then_any_case() {
    for (name, field, want) in [
        ("bw-f-user", "username", "netops"),
        ("bw-f-notes", "notes", "rack 4"),
        ("bw-f-exact", "enable", "lower-made-up"),
        ("bw-f-exact2", "Enable", "en-made-up"),
        ("bw-f-case", "TOKEN", "tok-made-up"),
    ] {
        let s = sandbox(name, &format!("bw:sw-01#{field}"));
        unlock(&s);
        let out = s.roster(&["ssh", "sw-01"]);
        assert_eq!(out.code, 0, "{field}: {}", out.stderr);
        assert_eq!(read(&s, "askpass.got"), format!("{want}\n"), "{field}");
    }
}

#[test]
fn a_missing_field_or_item_stops_before_ssh() {
    for (name, auth, want) in [
        (
            "bw-no-field",
            "bw:sw-01#pin",
            "roster: sw-01: vault item \"sw-01\" has no pin\n  \
             hint: add it in Bitwarden, or change auth: bw:sw-01#pin in roster.yml\n",
        ),
        (
            "bw-no-pass",
            "bw:empty",
            "roster: sw-01: vault item \"empty\" has no password\n  \
             hint: add it in Bitwarden, or change auth: bw:empty in roster.yml\n",
        ),
    ] {
        let s = sandbox(name, auth);
        unlock(&s);
        let out = s.roster(&["ssh", "sw-01"]);
        assert_eq!(out.code, 1, "{auth}");
        assert_eq!(out.stderr, want);
        assert_eq!(read(&s, "ssh.log"), "", "{auth}");
    }
    let s = sandbox("bw-no-item", "bw:sw-99");
    unlock(&s);
    let out = s.roster(&["ssh", "sw-01"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "roster: sw-01: no vault item named \"sw-99\"\n  hint: check the item's name in \
         Bitwarden, or use `auth: bw:ID` with the item's id\n",
        "none of bw's own words"
    );
    assert_eq!(read(&s, "ssh.log"), "");
}

#[test]
fn locked_without_a_key_says_to_unlock_and_unlocks_for_this_run_only() {
    let mut s = sandbox("bw-locked", "bw:sw-01");
    s.set_env("BW_PASSWORD", MASTER);
    let out = s.roster(&["ssh", "sw-01"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stderr.contains("roster vault unlock"), "{}", out.stderr);
    assert_eq!(read(&s, "askpass.got"), format!("{PASSWORD}\n"));
    assert_eq!(
        read(&s, "keyctl.log"),
        "search @u user roster:bw-session\n",
        "nothing stored"
    );
}

#[test]
fn a_wrong_master_password_fails_and_stores_nothing() {
    let mut s = sandbox("bw-wrong", "bw:sw-01");
    s.set_env("BW_PASSWORD", "not-the-master");
    let out = s.roster(&["vault", "unlock"]);
    assert_eq!(out.code, 1);
    assert_eq!(out.stderr, "roster: vault unlock: wrong master password\n");
    assert!(!read(&s, "keyctl.log").contains("padd"));
}

#[test]
fn an_empty_master_password_is_refused_before_bw_runs() {
    let mut s = sandbox("bw-empty", "bw:sw-01");
    s.set_env("BW_PASSWORD", "");
    let out = s.roster(&["vault", "unlock"]);
    assert_eq!(out.code, 1);
    assert!(
        out.stderr
            .contains("roster: vault unlock: no master password given"),
        "{}",
        out.stderr
    );
    assert!(!read(&s, "bw.log").contains("unlock"), "bw unlock ran");
    assert!(!read(&s, "keyctl.log").contains("padd"));
}

#[test]
fn lock_invalidates_the_key_and_locks_bw() {
    let s = sandbox("bw-lock", "bw:sw-01");
    unlock(&s);
    let out = s.roster(&["vault", "lock"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        read(&s, "keyctl.log").ends_with("search @u user roster:bw-session\ninvalidate 7000\n")
    );
    assert!(read(&s, "bw.log").ends_with("lock --nointeraction\n"));
    assert!(!s.home.join(".fake-keyring/roster:bw-session").exists());
}

#[test]
fn the_legacy_session_file_is_never_read_and_unlock_and_lock_delete_it() {
    let mut s = sandbox("bw-legacy", "bw:sw-01");
    s.write(LEGACY, SESSION);
    s.set_env("BW_PASSWORD", "not-the-master"); // never ask on a test's tty
    let out = s.roster(&["ssh", "sw-01"]);
    assert_eq!(
        out.code, 1,
        "no key in the keyring, a wrong master password"
    );
    assert!(s.home.join(LEGACY).exists(), "a reference leaves it alone");
    assert_eq!(read(&s, "ssh.log"), "");
    s.set_env("BW_PASSWORD", MASTER);
    for action in ["unlock", "lock"] {
        s.write(LEGACY, SESSION);
        let out = s.roster(&["vault", action]);
        assert_eq!(out.code, 0, "{action}: {}", out.stderr);
        assert!(!s.home.join(LEGACY).exists(), "{action}");
        assert!(out.stdout.contains("deleted "), "{action}: {}", out.stdout);
    }
}

/// A PATH with the fakes and the tools they use, but no keyctl at all.
fn path_without_keyctl(s: &Sandbox) -> String {
    let bin = s.home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fakes = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fakes");
    for fake in ["bw", "ssh"] {
        std::os::unix::fs::symlink(fakes.join(fake), bin.join(fake)).unwrap();
    }
    for tool in [
        "sh", "grep", "env", "stat", "dirname", "awk", "paste", "sed",
    ] {
        let real = ["/usr/bin", "/bin"].map(|d| std::path::Path::new(d).join(tool));
        let real = real.iter().find(|p| p.exists()).unwrap();
        std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
    }
    bin.display().to_string()
}

#[test]
fn without_keyctl_nothing_is_stored_and_each_run_asks() {
    let mut s = sandbox("bw-nokeyctl", "bw:sw-01");
    let path = path_without_keyctl(&s);
    s.set_env("PATH", &path);
    s.set_env("BW_PASSWORD", MASTER);
    let out = s.roster(&["vault", "unlock"]);
    assert_eq!(out.code, 1);
    let hint = "  hint: install keyutils (apt install keyutils, dnf install keyutils)\n";
    assert_eq!(
        out.stderr,
        format!(
            "roster: vault unlock: keyctl isn't installed, so the session can't be kept\n{hint}"
        )
    );
    assert_eq!(read(&s, "bw.log"), "", "no point unlocking");
    let out = s.roster(&["ssh", "sw-01"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(
        out.stderr,
        format!(
            "roster: vault: keyctl isn't installed, so the master password is asked for on each run\n{hint}"
        )
    );
    assert_eq!(read(&s, "askpass.got"), format!("{PASSWORD}\n"));
    assert!(!s.home.join(".fake-keyring").exists());
}

/// keyctl runs but the keyring won't take the key: plain words, keyctl's
/// own reason in brackets, nothing stored.
#[test]
fn a_keyring_that_refuses_the_key_is_said_plainly() {
    let mut s = sandbox("bw-keyring-full", "bw:sw-01");
    s.set_env("BW_PASSWORD", MASTER);
    s.set_env("FAKE_KEYCTL_FULL", "1");
    let out = s.roster(&["vault", "unlock"]);
    assert_eq!(out.code, 1);
    assert_eq!(
        out.stderr,
        "roster: vault unlock: can't keep the session key in the kernel keyring \
         (disk quota exceeded)\n  hint: `keyctl show @u` lists the keys it holds\n"
    );
    assert!(!s.home.join(".fake-keyring/roster:bw-session").exists());
}

#[test]
fn without_a_fake_vault_bw_is_a_tripwire() {
    let mut s = sandbox("bw-tripwire", "bw:sw-01");
    s.env.retain(|(k, _)| k != "FAKE_BW_ITEMS");
    s.set_env("BW_PASSWORD", MASTER);
    let out = s.roster(&["vault", "unlock"]);
    assert_eq!(out.code, 1);
    assert!(
        out.stderr.contains("fake bw: no fake vault configured"),
        "{}",
        out.stderr
    );
}

/// Every file under `dir`, recursively.
fn files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(files(&path));
        } else {
            all.push(path);
        }
    }
    all
}

#[test]
fn hosts_sharing_a_reference_resolve_it_once_per_run() {
    let mut s = sandbox("bw-once", "bw:sw-01");
    let shared = "{ip: 127.0.0.1, port: 1, enroll: false, auth: \"bw:sw-01\"}";
    s.write(
        "roster.yml",
        &format!(
            "defaults: {{user: netops}}\ngroups:\n  net:\n    hosts:\n      \
             sw-01: {shared}\n      sw-02: {shared}\n      sw-03: {shared}\n"
        ),
    );
    s.set_env("BW_PASSWORD", MASTER);
    s.set_env("FAKE_SSH_RUN", "1");
    for args in [&["run", "net", "--", "true"][..], &["check", "net"]] {
        let _ = std::fs::remove_file(s.home.join("bw.log"));
        let out = s.roster(args);
        assert_eq!(
            read(&s, "bw.log"),
            "unlock --raw --passwordenv ROSTER_BW_MASTER --nointeraction\n\
             list items --search sw-01 --nointeraction\n",
            "{args:?}: {}",
            out.stderr
        );
    }
}

#[test]
fn the_session_key_and_master_password_never_leak() {
    let mut s = sandbox("bw-secrets", "bw:sw-01");
    s.set_env("BW_PASSWORD", MASTER);
    let mut outs = vec![s.roster(&["vault", "unlock"])];
    outs.push(s.roster(&["ssh", "sw-01", "--", "show", "run"]));
    outs.push(s.roster(&["vault", "lock"]));
    outs.push(s.roster(&["ssh", "sw-01"])); // locked: unlocks for this run
    for out in &outs {
        assert_eq!(out.code, 0, "{}", out.stderr);
        for secret in [MASTER, SESSION] {
            assert!(!out.stdout.contains(secret) && !out.stderr.contains(secret));
        }
    }
    assert_eq!(read(&s, "askpass.got"), format!("{PASSWORD}\n"));
    for log in ["bw.log", "keyctl.log", "ssh.log"] {
        assert!(!read(&s, log).is_empty(), "{log} was written");
    }
    for file in files(&s.home) {
        if file.starts_with(s.home.join(".fake-keyring")) {
            continue;
        }
        let bytes = std::fs::read(&file).unwrap();
        for secret in [MASTER, SESSION] {
            let hit = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!hit, "a secret is in {}", file.display());
        }
    }
}

/// With no terminal and no BW_PASSWORD, a locked vault says what the user
/// does, and nothing is asked.
#[test]
fn locked_without_a_terminal_says_the_user_unlocks_it() {
    let s = sandbox("bw-locked-notty", "bw:sw-01");
    let roster = env!("CARGO_BIN_EXE_roster");
    let out = s.run(
        std::path::Path::new("setsid"),
        &["-w", roster, "run", "sw-01", "--", "uptime"],
    );
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert!(
        out.stderr.contains(
            "Bitwarden is locked and there's no terminal to unlock it on\n  \
             hint: the user runs `roster vault unlock` in their own terminal (it stays unlocked 12 h)"
        ),
        "{}",
        out.stderr
    );
    assert!(!out.stderr.contains("for this run only"), "{}", out.stderr);
}

/// `check --vault`: every `bw:` reference of the chosen Hosts, by name or id.
fn vault_check(name: &str) -> Sandbox {
    let mut s = sandbox(name, "bw:unused");
    s.write(
        "roster.yml",
        r#"
defaults: {user: admin, auth: "bw:lab ssh"}
groups:
  dev:
    hosts:
      box-a: 10.0.0.5
      box-b: {ip: 10.0.0.6, auth: "bw:id-b#username", sudo: {auth: "bw:twin"}}
  lab:
    hosts:
      box-c:
        ip: 10.0.0.7
        auth: env:NOT_SET
        services:
          web: {port: 443, auth: "bw:box-c web"}
          api: {port: 8443, auth: "bw:box-c web#Token"}
"#,
    );
    let item = |id: &str, name: &str| {
        format!(
            r#"{{"id":"{id}","name":"{name}","notes":"{PASSWORD}","login":{{"password":"{PASSWORD}"}}}}"#
        )
    };
    let items = [
        item("id-a", "lab ssh"),
        item("id-b", "other"),
        item("id-t1", "twin"),
        item("id-t2", "twin"),
        item("id-c", "old box-c web"),
    ];
    s.set_env("FAKE_BW_ITEMS", &items.join("\n"));
    s
}

#[test]
fn check_vault_names_each_missing_or_ambiguous_item_and_reads_no_secret() {
    let s = vault_check("bw-check-vault");
    unlock(&s);
    let out = s.roster(&["check", "--vault"]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert_eq!(
        out.stdout,
        "2 vault items are named \"twin\" (id-t1, id-t2): box-b sudo\n\
         no vault item named \"box-c web\": box-c web, box-c api\n\
         4 vault items: 2 ok, 2 failed\n"
    );
    assert!(!out.stdout.contains(PASSWORD) && !out.stderr.contains(PASSWORD));
    let log = read(&s, "bw.log");
    let calls: Vec<_> = log.lines().skip(1).collect();
    assert_eq!(calls, ["list items --nointeraction"], "one call, no `get`");
    assert!(!s.home.join("ssh.log").exists(), "no Host is contacted");

    let out = s.roster(&["check", "box-a", "--vault"]);
    assert_eq!(
        (out.code, out.stdout.as_str()),
        (0, "1 vault item: 1 ok, 0 failed\n")
    );
}

#[test]
fn check_vault_says_when_the_vault_is_locked_and_takes_no_json() {
    let s = vault_check("bw-check-vault-locked");
    let out = s.roster(&["check", "--vault"]);
    assert_eq!((out.code, out.stdout.as_str()), (1, ""));
    assert_eq!(
        out.stderr,
        "roster: check: Bitwarden is locked\n  hint: run `roster vault unlock`\n"
    );
    assert_eq!(s.roster(&["check", "--vault", "--json"]).code, 2);
}
