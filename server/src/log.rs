//! One line per gate request, to the journal through `logger -t
//! roster-server` (the line on its stdin, never in argv). The line holds who
//! asked for what and how it ended; never a body, a header or any output.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What a request was; filled in as the gate learns it. `-` is unknown.
#[derive(Default)]
pub struct Entry {
    pub caller: String,
    pub account: String,
    /// The command as JSON, as it came in (`-` when it didn't parse).
    pub cmd: String,
    pub hosts: Vec<String>,
    /// Why it was refused, if it was.
    pub reason: String,
}

/// `time=… caller=… account=… cmd=[…] hosts=a,b exit=N ms=N [reason="…"]`.
pub fn line(e: &Entry, exit: u8, took: Duration) -> String {
    let dash = |s: &str| {
        if s.is_empty() {
            "-".to_string()
        } else {
            s.to_string()
        }
    };
    let hosts = dash(&e.hosts.join(","));
    let mut line = format!(
        "time={} caller={} account={} cmd={} hosts={hosts} exit={exit} ms={}",
        now(),
        dash(&e.caller),
        dash(&e.account),
        dash(&e.cmd),
        took.as_millis()
    );
    if !e.reason.is_empty() {
        line += &format!(" reason={}", serde_json::Value::from(e.reason.as_str()));
    }
    line
}

/// The command as JSON for `Entry::cmd`, with what a `web` request sends
/// hidden as `*`: the value after `-d` or `-H`, and everything from an
/// option the gate doesn't take (`--data=…`, `-dBODY`) on.
pub fn redact(args: &[String]) -> String {
    let (mut hide, mut prev) = (false, "");
    let shown: Vec<&str> = (args.iter().enumerate())
        .map(|(i, a)| {
            let web = i > 0 && args[0] == "web";
            let value = matches!(prev, "-d" | "-H");
            hide |= web && !value && a.starts_with('-') && !matches!(&**a, "-k" | "-d" | "-H");
            prev = a;
            if web && (hide || value) { "*" } else { a }
        })
        .collect();
    serde_json::Value::from(shown).to_string()
}

/// Hand the line to the journal. A failure to log is not the Caller's to see.
pub fn write(line: &str) {
    let child = Command::new("logger")
        .args(["-t", "roster-server"])
        .env_clear()
        .env("HOME", crate::gate::home())
        .env("PATH", crate::gate::path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        let _ = writeln!(child.stdin.take().unwrap(), "{line}");
        let _ = child.wait();
    }
}

/// Now in UTC, `2026-12-15T09:30:00Z`.
fn now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let (days, s) = (secs / 86400, secs % 86400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    let (h, mi, se) = (s / 3600, s % 3600 / 60, s % 60);
    format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{se:02}Z")
}
