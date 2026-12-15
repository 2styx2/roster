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
    ".B gate",
    ".BR \"ls \" [ \\-\\-json \"] [\" \\fIFILTER\\fP ]",
    ".SH CALLER IDENTITY",
    "SSH_USER_AUTH",
    ".SH POLICY",
    "policy.json",
    ".B callers",
    ".B scope",
    ".SH LOG",
    "journalctl \\-t roster\\-server",
    ".SH FILES",
    // exit codes
    ".SH EXIT STATUS",
    "Usage error",
    ".B 1\n",
    ".B 65\n",
    ".B 77\n",
    // errors
    ".SH DIAGNOSTICS",
    ".BI \"unknown command '\" NAME '",
    ".BI \"invalid option '\" OPTION '",
    "`roster\\-server \\-h` lists the commands and their options",
    ".B refused: no Caller certificate",
    ".BI \"refused: key id '\" ID \"' is not NAME/ACCOUNT\"",
    ".BI \"refused: '\" NAME \"' is not a Caller\"",
    ".BI \"refused: '\" COMMAND \"' is not allowed\"",
    ".BI \"refused: ls takes \\-\\-json and one FILTER, not '\" ARG '",
    ".BI \"malformed input: \" WHY",
    ".BI \"policy \" PATH \": \" ERROR",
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
