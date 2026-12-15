#!/bin/sh
# roster-remote: written by roster-server enroll; --undo removes it.
# Sends its arguments to the roster Server as one JSON list on stdin (no
# shell on either side reads them), e.g. `roster-remote ls --json`. Exit
# codes are roster's own; 75: the Server is locked or the certificate has
# expired; 77: refused; 65: malformed. See roster-server(1).
# `roster-remote setup NAME SERVER [PORT]`: a person's one-time setup.
D=$HOME/.ssh/roster-server
if [ "${1:-}" = setup ]; then
	# Keys, alias and pinned host key in ~/.ssh/roster-server, two marked
	# lines on top of ~/.ssh/config; prints the public keys to send.
	bad() { case $1 in "" | -* | *[!A-Za-z0-9._:-]*) return 0 ;; esac; return 1; }
	if [ $# -lt 3 ] || [ $# -gt 4 ] || bad "$2" || bad "$3" || case ${4:-22} in *[!0-9]*) true ;; *) false ;; esac; then
		echo "usage: roster-remote setup NAME SERVER [PORT]" >&2
		exit 2
	fi
	name=$2 server=$3 port=${4:-22}
	if [ -f "$D/id_ed25519" ] && [ ! -f "$D/pickup_ed25519" ]; then
		echo "roster-remote: $D is roster-server enroll's (this account is a Host Caller's)" >&2
		exit 1
	fi
	umask 077
	mkdir -p "$D" && chmod 700 "$HOME/.ssh" "$D" || exit 1
	for k in id_ed25519 pickup_ed25519; do
		[ -f "$D/$k" ] || ssh-keygen -q -t ed25519 -N '' -C "roster-server:$name" -f "$D/$k" </dev/null >/dev/null || exit 1
	done
	keys=$(ssh-keyscan -T 10 -p "$port" "$server" 2>/dev/null | awk '!/^#/ && NF >= 3 { print "roster-server", $2, $3 }')
	if [ -z "$keys" ]; then
		echo "roster-remote: no ssh host key from $server port $port" >&2
		exit 1
	fi
	printf '%s\n' "$keys" >"$D/known_hosts"
	o="    HostName $server
    Port $port
    User roster-server
    HostKeyAlias roster-server
    UserKnownHostsFile ~/.ssh/roster-server/known_hosts
    StrictHostKeyChecking yes
    IdentitiesOnly yes
    BatchMode yes
    RequestTTY no
    ClearAllForwardings yes
    ForwardAgent no
    ForwardX11 no
    ControlMaster no
    ConnectTimeout 10"
	cat >"$D/config" <<EOF
# Written by roster-remote setup for $name: the Server's ssh aliases.
Host roster-server
$o
    IdentityFile ~/.ssh/roster-server/id_ed25519
    CertificateFile ~/.ssh/roster-server/id_ed25519-cert.pub
Host roster-server-pickup
$o
    IdentityFile ~/.ssh/roster-server/pickup_ed25519
EOF
	inc='Include ~/.ssh/roster-server/config'
	f=$HOME/.ssh/config
	if [ -L "$f" ]; then f=$(readlink -f "$f"); fi
	if ! grep -qxF "$inc" "$f" 2>/dev/null; then
		t=$f.roster-remote-$$
		if [ -f "$f" ]; then cp -p "$f" "$t"; fi
		{ printf "# roster-server: the Server's ssh alias (roster-remote setup added these two lines)\n%s\n" "$inc"; cat "$f" 2>/dev/null; } >"$t" && mv -f "$t" "$f" || exit 1
	fi
	echo "roster-remote: set up $name for $server port $port. The Server's host key (check it with your Admin):"
	ssh-keygen -lf "$D/known_hosts"
	echo "Send your Admin these two public keys (never the files without .pub); they run"
	echo "  roster-server allow $name --key $name.pub --pickup $name-pickup.pub --scope GROUPS"
	echo "$name.pub: $(cat "$D/id_ed25519.pub")"
	echo "$name-pickup.pub: $(cat "$D/pickup_ed25519.pub")"
	exit 0
fi
req=$(awk -- 'BEGIN {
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
}' "$@")
send() { printf '%s\n' "$req" | ssh -T roster-server; }
# A Person Caller (it has a pickup key) fetches today's certificate when it
# has none or it has expired, and once more if sshd refused the one it has.
fetch() {
	ssh -T roster-server-pickup </dev/null >"$D/cert.new" && mv -f "$D/cert.new" "$D/id_ed25519-cert.pub" && return
	set -- $?
	rm -f "$D/cert.new"
	return "$1"
}
if [ -f "$D/pickup_ed25519" ]; then
	to=$(ssh-keygen -L -f "$D/id_ed25519-cert.pub" 2>/dev/null | sed -n 's/^ *Valid: from .* to //p')
	if ! expr "${to:-0}" \> "$(date +%Y-%m-%dT%H:%M:%S)" >/dev/null; then fetch || exit; fi
	send
	rc=$?
	[ "$rc" = 255 ] || exit "$rc"
	fetch && send
	exit
fi
send
