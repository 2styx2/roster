//! roster-server.1 is the reference: every command, flag, exit code and
//! error a ticket adds goes in this list and in the man page.
#[path = "../../tests/common/mod.rs"]
mod common;

const DOCUMENTED: &[&str] = &[
    ".SH NAME",
    ".SH SYNOPSIS",
    // commands and flags
    "\\-h",
    "\\-\\-help",
    "\\-V",
    "\\-\\-version",
    ".B version",
    // exit codes
    ".SH EXIT STATUS",
    "Usage error",
    // errors
    ".SH DIAGNOSTICS",
    ".BI \"unknown command '\" NAME '",
    ".BI \"invalid option '\" OPTION '",
    "`roster\\-server \\-h` lists the commands and their options",
    ".BR roster (1)",
];

#[test]
fn man_page_covers_the_surface() {
    let page = std::fs::read_to_string(common::root().join("server/roster-server.1")).unwrap();
    let missing: Vec<_> = DOCUMENTED.iter().filter(|t| !page.contains(*t)).collect();
    assert!(missing.is_empty(), "roster-server.1 lacks {missing:?}");
}

#[test]
fn the_man_page_carries_the_version() {
    let page = std::fs::read_to_string(common::root().join("server/roster-server.1")).unwrap();
    let head = format!("\"roster-server {}\"", env!("CARGO_PKG_VERSION"));
    assert!(page.lines().next().unwrap().contains(&head), "{head}");
}
