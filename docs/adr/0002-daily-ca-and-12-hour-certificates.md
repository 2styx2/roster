# Caller access is a 12-hour certificate from a CA that lives one day

Callers sign in with OpenSSH certificates, not plain authorized keys. Each `roster-server unlock` unlocks the vault and creates a fresh CA held only in tmpfs; every certificate it signs ends when that vault session ends (12 hours), `lock` or `revoke --all` deletes the CA so every certificate dies at once, and `revoke NAME` blocks one Caller at once through sshd's revocation list. We chose this so that nothing a Caller holds outlives a day without a person unlocking again, and so that revoking everyone is one action.

## Consequences

- Host Callers receive their certificate by push at unlock; Person Callers (no sshd) fetch it with a pickup key that only works while the Server is unlocked.
- There is no self-renewal: while the Server is locked, no Caller works, CI included.
- The Server's own key to the Hosts stays long-lived in v1; short-lived certificates toward Hosts are a later phase.
