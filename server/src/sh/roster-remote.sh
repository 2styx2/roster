#!/bin/sh
# roster-remote: written by roster-server enroll; --undo removes it.
# Sends its arguments to the roster Server as one JSON list on stdin (no
# shell on either side reads them), e.g. `roster-remote ls --json`. Exit
# codes are roster's own; 75: the Server is locked or the certificate has
# expired; 77: refused; 65: malformed. See roster-server(1).
locked() {
	echo "roster-remote: the Server is locked or this machine's certificate has expired: an Admin runs \`roster-server unlock\`" >&2
	exit 75
}
# Locked or expired: no certificate, or past its end (ssh-keygen and date
# both print local time, so the strings compare).
to=$(ssh-keygen -Lf ~/.ssh/roster-server/id_ed25519-cert.pub 2>/dev/null | sed -n 's/^ *Valid: from .* to //p')
if [ -z "$to" ] || expr "$(date +%Y-%m-%dT%H:%M:%S)" \> "$to" >/dev/null; then locked; fi
log=$(mktemp) || exit 1
trap 'rm -f "$log"' EXIT
awk -- 'BEGIN {
	s = "["
	for (i = 1; i < ARGC; i++) {
		a = ARGV[i]
		o = ""
		for (j = 1; j <= length(a); j++) {
			c = substr(a, j, 1)
			if (c == "\\" || c == "\"") o = o "\\" c
			else if (c == "\n") o = o "\\n"
			else if (c == "\t") o = o "\\t"
			else if (c == "\r") o = o "\\r"
			else o = o c
		}
		s = s (i > 1 ? "," : "") "\"" o "\""
	}
	print s "]"
}' "$@" | ssh -E "$log" -T roster-server
code=$?
# sshd refuses the certificate once the day's CA is gone (locked).
if [ "$code" = 255 ] && grep -q 'Permission denied' "$log"; then locked; fi
cat "$log" >&2
exit "$code"
