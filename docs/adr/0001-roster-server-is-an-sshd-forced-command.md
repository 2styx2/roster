# roster-server is a separate binary run by sshd, not a daemon

roster stays a single-user CLI; sharing it is a separate `roster-server` binary in a `server/` crate, released from the same tag, which sshd starts per connection as a forced command (`roster-server gate`). It talks to roster only through `roster ls --json` and by running it. We chose this over `roster serve` (an HTTP API inside roster) because the v1 spec cut the server as attack surface and bloat, and sshd already gives sign-in, encryption and per-key restrictions without a listening port of our own.

## Considered Options

- `roster serve`, an HTTP API in the roster binary: rejected, it adds TLS, sessions, tokens and a port, and grows roster past its line budget.
- An existing access proxy (Teleport, Warpgate, Boundary): kept as the path if per-person identity on Hosts or session recording becomes a requirement.
- Installing roster and a vault-fetch on every Host: rejected, root on a Host could fetch and print a password, which breaks "Claude never sees a secret".

## Consequences

- Callers need only OpenSSH plus a small `roster-remote` script; no Host needs roster or the vault.
- The command reaches the gate as a JSON list on stdin, not a shell string, so quoting cannot change its meaning on Linux or Windows.
- The one change to roster itself is `setup --no-mesh`, so the Server can install its key on Hosts without building a second Mesh.
