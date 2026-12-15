//! The Server's policy: who may use it and for what. One JSON file under the
//! service user's config, `~/.config/roster-server/policy.json`; see
//! roster-server(1). Loading refuses unknown keys, so a typo never widens
//! access. New keys go into `Policy` or `Caller` as fields with a default.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Callers by name: the name is the certificate's key id.
    #[serde(default)]
    pub callers: BTreeMap<String, Caller>,
    /// Hosts that may be targets but never Callers (`enroll` refuses them).
    #[serde(default)]
    pub never_enroll: Vec<String>,
    /// The port of the Server's sshd that enrolled Hosts connect to (22).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Hosts whose enroll files are still to be removed (`revoke` couldn't
    /// reach them); every push and unlock tries again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleanup: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Caller {
    #[serde(default)]
    pub kind: Kind,
    /// Groups and Host names this Caller may act on; `all` is every Host.
    pub scope: Vec<String>,
    /// May run commands as root on Hosts (`run --sudo`).
    #[serde(default)]
    pub sudo: bool,
    /// May call web APIs (`web`).
    #[serde(default)]
    pub web: bool,
    /// Public keys (`TYPE BASE64`) by account; `-` is a Person Caller's key.
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    /// A Person Caller's pickup key (`TYPE BASE64`): sshd lets it run only
    /// `roster-server pickup`, which hands out today's certificate for `-`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pickup: Option<String>,
}

/// A Host Caller (enrolled Host) or a Person Caller (allowed by key).
#[derive(Deserialize, Serialize, Default, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Host,
    #[default]
    Person,
}

impl Caller {
    /// Whether a Host (by name and group) is in this Caller's Scope.
    pub fn reaches(&self, name: &str, group: &str) -> bool {
        self.scope
            .iter()
            .any(|s| s == "all" || s == name || s == group)
    }

    /// Whether enroll made it: a Caller key per account on its Host.
    pub fn enrolled(&self) -> bool {
        self.keys.keys().any(|a| a != "-")
    }
}

/// `~/.config/roster-server/policy.json` of the user running roster-server.
pub fn path() -> PathBuf {
    crate::gate::home().join(".config/roster-server/policy.json")
}

/// A Caller, Host or group name: letters, digits, `.`, `_`, `-`.
pub fn is_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

pub fn load() -> Result<Policy, String> {
    let path = path();
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("policy {}: {e}", path.display()))?;
    let policy: Policy =
        serde_json::from_str(&text).map_err(|e| format!("policy {}: {e}", path.display()))?;
    for (name, caller) in &policy.callers {
        if let Some(bad) = std::iter::once(name)
            .chain(&caller.scope)
            .find(|n| !is_name(n))
        {
            return Err(format!("policy {}: '{bad}' is not a name", path.display()));
        }
    }
    Ok(policy)
}

/// Write the policy whole (to a temporary file, then rename), mode 0600,
/// then sshd's AuthorizedPrincipalsFile beside it (one Caller name a line)
/// and its AuthorizedKeysFile, `pickup_keys` (each pickup key forced to
/// `roster-server pickup`, nothing else allowed).
pub fn save(policy: &Policy) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = path();
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(policy).map_err(|e| e.to_string())? + "\n";
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        let names: String = policy.callers.keys().map(|n| format!("{n}\n")).collect();
        std::fs::write(path.with_file_name("principals"), names)?;
        let exe = std::env::current_exe()?;
        let pickup: String = (policy.callers.iter())
            .filter_map(|(n, c)| Some((n, c.pickup.as_ref()?)))
            .map(|(n, k)| format!("restrict,command=\"{} pickup\" {k} {n}\n", exe.display()))
            .collect();
        std::fs::write(path.with_file_name("pickup_keys"), pickup)
    };
    write().map_err(|e| format!("policy {}: {e}", path.display()))
}
