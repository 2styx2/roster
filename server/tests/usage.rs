//! roster-server's usage, version and usage errors behave like roster's.
#[path = "../../tests/common/mod.rs"]
mod common;
use common::Sandbox;

#[test]
fn dash_h_prints_usage_and_exits_0() {
    let s = Sandbox::new("server-usage-h");
    for args in [&["-h"][..], &["--help"], &[]] {
        let out = s.server(args);
        assert_eq!(out.code, 0, "{args:?}: {}", out.stderr);
        assert!(
            out.stdout.starts_with("usage: roster-server"),
            "{}",
            out.stdout
        );
        assert!(out.stdout.contains("roster-server(1)"), "{}", out.stdout);
    }
}

#[test]
fn version_is_rosters_version() {
    let s = Sandbox::new("server-usage-version");
    for args in [&["--version"][..], &["-V"], &["version"]] {
        let out = s.server(args);
        assert_eq!(out.code, 0, "{args:?}: {}", out.stderr);
        assert_eq!(out.stdout, "roster-server 0.7.13\n", "{args:?}");
    }
    // The same number roster prints: one tag releases both.
    assert_eq!(s.roster(&["--version"]).stdout, "roster 0.7.13\n");
}

#[test]
fn unknown_command_is_a_usage_error() {
    let s = Sandbox::new("server-usage-bad-cmd");
    let out = s.server(&["frobnicate"]);
    assert_eq!(out.code, 2);
    assert_eq!(
        out.stderr,
        "roster-server: unknown command 'frobnicate'\n  \
         hint: `roster-server -h` lists the commands and their options\n"
    );
    assert_eq!(out.stdout, "");
}

#[test]
fn unknown_flag_is_a_usage_error() {
    let s = Sandbox::new("server-usage-bad-flag");
    let out = s.server(&["--bogus"]);
    assert_eq!(out.code, 2);
    assert_eq!(
        out.stderr,
        "roster-server: invalid option '--bogus'\n  \
         hint: `roster-server -h` lists the commands and their options\n"
    );
}
