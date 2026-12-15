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
    ".B unlock",
    ".B lock",
    ".BR status",
    "\\-\\-json",
    ".BI \"sign \"",
    "Admin commands",
    ".BI \"allow \" NAME \" \\-\\-key \" FILE",
    "\\-\\-scope",
    "\\-\\-sudo",
    ".BI \"revoke \" NAME",
    ".B revoke \\-\\-all",
    ".BR ls \" [\" \\-\\-json ]",
    ".BR log \" [\" \\fINAME\\fP ]",
    "revoked.krl",
    ".B kind",
    ".B sudo",
    ".B web",
    ".B keys",
    ".B ROSTER_SERVER_RUN",
    ".B ROSTER_SERVER_USER",
    // exit codes
    ".SH EXIT STATUS",
    "Usage error",
    ".B 1\nError",
    ".B 75\nThe Server is locked",
    ".B 65\n",
    ".B 77\nRefused",
    // errors
    ".SH DIAGNOSTICS",
    ".BI \"unknown command '\" NAME '",
    ".BI \"invalid option '\" OPTION '",
    "`roster\\-server \\-h` lists the commands and their options",
    " is an Admin command: run it as roster\\-server",
    "the Server is locked: an Admin runs `roster\\-server unlock`",
    "isn't memory\\-backed (tmpfs), and the CA must never reach a disk",
    "unlock: the vault stayed locked, and so does the Server",
    "lock: the CA is gone, but the vault didn't lock",
    "allow: the key in \" FILE \" is revoked: ask for a new one",
    ".B can't read the Inventory with `roster ls \\-\\-json`",
    ".BI \"enroll \" HOST",
    ".BI \"enroll \" HOST \" \\-\\-undo\"",
    "\\-\\-undo",
    "roster\\-remote",
    "ROSTER\\-SERVER.md",
    ".B never_enroll",
    ".B port",
    ".B ROSTER_SERVER_HOST_KEYS",
    "' isn't a Host in the Inventory\"",
    "' is on the never\\-enroll list\"",
    "' is a Password Host: Callers need its key access\"",
    "' is unreviewed: review it in roster.yml first\"",
    "' is a Windows Host: not supported yet\"",
    "' is the Server itself\"",
    "\" didn't say where the Server's connection comes from (SSH_CONNECTION)\"",
    ".BI \"enroll: no sshd host key in \" DIR",
    "revoke: '\" NAME \"' is not a Caller",
    "revoke: can't update \" KRL",
    "no new CA could be made: run `roster\\-server unlock`",
    "log: journalctl \\-t roster\\-server failed",
    "' is a Person Caller: give \\-\\-scope GROUPS",
    "\" isn't one public key",
    "' isn't a name (letters, digits, . _ \\-)",
    ".B refused: no Caller certificate",
    ".BI \"refused: key id '\" ID \"' is not NAME/ACCOUNT\"",
    ".BI \"refused: '\" NAME \"' is not a Caller\"",
    ".BI \"refused: '\" COMMAND \"' is not allowed\"",
    ".BI \"refused: the gate takes only `\" USAGE `",
    ".BI \"refused: '\" WORD \"' is not in your Scope\"",
    ".BI \"refused: '\" TARGET \"' names no Host\"",
    ".B refused: no Host in your Scope",
    ".B refused: \\-\\-sudo needs this Caller's sudo grant",
    ".B refused: web needs this Caller's web grant",
    ".BI \"refused: \" FLAG \" @FILE would send the Server's files\"",
    "the gate runs nothing until an Admin takes it out",
    ".BR \"check \" [ \\-\\-json \"] [\" \\fITARGET\\fP ]",
    ".BR \"run \" [ \\-\\-json \"] [\" \\-\\-sudo \"] \"",
    ".BR \"web \" [ \\-k \"] [\"",
    ".B sudo\n.B true",
    ".B web\n.B true",
    ".B SSH_ORIGINAL_COMMAND",
    "XDG_RUNTIME_DIR",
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
