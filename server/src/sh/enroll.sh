# Run on a Host by `roster-server enroll`, through `roster run` as the
# Server's Box key: once as the ssh login, once as root (through sudo -n),
# with set above: STEP, NAME, ACCOUNT, and
#   read:  MAKE ("" no key, 1 a key if there is none, new a new key);
#          prints `from ADDRESS` (where the Server's connection comes
#          from), `pub LINE`, `cert LINE`, then `settings` and Claude's
#          settings.json to the end
#   apply: C_config, C_known, C_cert ("" keeps the one there), C_remote,
#          C_md, SETTINGS (put, drop or "") and C_settings
#   cert:  C_cert (push: today's certificate, nothing else)
#   undo:  SETTINGS and C_settings
# Only roster-server's own files (~/.ssh/roster-server, roster-remote,
# ROSTER-SERVER.md) and its two marked lines in ~/.ssh/config and
# ~/.claude/CLAUDE.md are written or removed; a file is rewritten only when
# it changes, as a copy beside it moved into place.
set -eu
umask 077
if [ "$ACCOUNT" = root ]; then
	HOME=$(getent passwd root | cut -d: -f6)
	HOME=${HOME:-/root}
fi
cd "$HOME"
D=.ssh/roster-server
SSHMARK="# roster-server: the Server's ssh alias (roster-server enroll adds and removes these two lines)"
INC='Include ~/.ssh/roster-server/config'
MDMARK='<!-- roster-server: roster-server enroll adds and removes these two lines -->'
IMP='@~/.claude/ROSTER-SERVER.md'
t=
trap 'rm -f "$t"' EXIT
relabel() { if command -v restorecon >/dev/null 2>&1; then restorecon -F "$1" 2>/dev/null || true; fi; }
# put FILE MODE CMD...: CMD's output becomes FILE when it differs; a new
# FILE gets MODE, an old one keeps its own; a symlink stays one.
put() {
	f=$1 m=$2
	shift 2
	if [ -L "$f" ]; then f=$(readlink -f "$f"); fi
	t=$f.roster-server-$$
	if [ -f "$f" ]; then cp -p "$f" "$t"; else : >"$t" && chmod "$m" "$t"; fi
	"$@" >"$t"
	if [ -f "$f" ] && cmp -s "$t" "$f"; then rm -f "$t"; else
		mv -f "$t" "$f"
		relabel "$f"
	fi
	t=
}
show() { printf '%s' "$1"; }
# with / without FILE MARK LINE: FILE with MARK and LINE on top, or without.
with() {
	printf '%s\n%s\n' "$2" "$3"
	without "$@"
}
without() {
	if [ -f "$1" ]; then
		awk -v m="$2" -v i="$3" 'd { d = 0; if ($0 == i) next } $0 == m { d = 1; next } { print }' "$1"
	fi
}
# strip FILE MARK LINE: our lines out; a file left empty goes.
strip() {
	if [ -f "$1" ] && grep -qxF "$2" "$1"; then
		put "$1" 600 without "$@"
		[ -s "$1" ] || rm -f "$1"
	fi
}
ours() { [ -f "$1" ] && head -n 2 "$1" | grep -q 'roster-server enroll'; }
settings() {
	case $SETTINGS in
	put) put .claude/settings.json 600 show "$C_settings" ;;
	drop) rm -f .claude/settings.json ;;
	esac
}
# Before enroll changes Claude's settings: the file as it was (none: no
# settings.was), unless what is there is still what enroll wrote; after,
# what it wrote (settings.ours). Undo puts the old bytes back while the
# file is still enroll's.
S=.claude/settings.json
record() {
	if [ "$SETTINGS" = put ]; then
		if ! cmp -s "$D/settings.ours" "$S" 2>/dev/null; then
			rm -f "$D/settings.was"
			if [ -f "$S" ]; then cp "$S" "$D/settings.was"; fi
		fi
		show "$C_settings" >"$D/settings.ours"
	fi
}
restore() {
	if [ -f "$S" ] && cmp -s "$D/settings.ours" "$S" 2>/dev/null; then
		if [ -f "$D/settings.was" ]; then put "$S" 600 cat "$D/settings.was"; else rm -f "$S"; fi
	else
		settings
	fi
}

case $STEP in
read)
	if [ "$MAKE" = new ]; then rm -f "$D/id_ed25519"; fi
	if [ -n "$MAKE" ] && [ ! -f "$D/id_ed25519" ]; then
		mkdir -p "$D"
		chmod 700 .ssh "$D"
		rm -f "$D/id_ed25519.pub" "$D/id_ed25519-cert.pub"
		ssh-keygen -q -t ed25519 -N '' -C "roster-server:$NAME/$ACCOUNT" -f "$D/id_ed25519" </dev/null >/dev/null
		relabel "$D/id_ed25519"
	fi
	c=${SSH_CONNECTION:-}
	echo "from ${c%% *}"
	if [ -f "$D/id_ed25519.pub" ]; then echo "pub $(cat "$D/id_ed25519.pub")"; fi
	if [ -f "$D/id_ed25519-cert.pub" ]; then echo "cert $(cat "$D/id_ed25519-cert.pub")"; fi
	if [ -f .claude/settings.json ]; then
		echo settings
		cat .claude/settings.json
	fi
	;;
apply)
	mkdir -p "$D" .local/bin .claude
	put "$D/config" 600 show "$C_config"
	put "$D/known_hosts" 600 show "$C_known"
	if [ -n "$C_cert" ]; then put "$D/id_ed25519-cert.pub" 644 show "$C_cert"; fi
	put .local/bin/roster-remote 755 show "$C_remote"
	put .claude/ROSTER-SERVER.md 644 show "$C_md"
	record
	settings
	put .ssh/config 600 with .ssh/config "$SSHMARK" "$INC"
	put .claude/CLAUDE.md 644 with .claude/CLAUDE.md "$MDMARK" "$IMP"
	;;
cert)
	if [ ! -f "$D/id_ed25519.pub" ]; then
		echo "no Caller key here: enroll it again" >&2
		exit 1
	fi
	put "$D/id_ed25519-cert.pub" 644 show "$C_cert"
	;;
undo)
	strip .claude/CLAUDE.md "$MDMARK" "$IMP"
	strip .ssh/config "$SSHMARK" "$INC"
	restore
	if ours .claude/ROSTER-SERVER.md; then rm -f .claude/ROSTER-SERVER.md; fi
	if ours .local/bin/roster-remote; then rm -f .local/bin/roster-remote; fi
	rm -rf "$D"
	rmdir .local/bin .local .claude 2>/dev/null || true
	;;
esac
