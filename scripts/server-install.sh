#!/bin/sh
# Install a roster-server Server on this machine, or remove it again. From a
# roster checkout, as a user who may sudo (or as root):
#
#   sh scripts/server-install.sh           install (safe to run again)
#   sh scripts/server-install.sh --undo    remove all of it
#
# Install: the service user roster-server (home /var/lib/roster-server,
# lingering so its run dir /run/user/UID exists, in systemd-journal to read
# its log); roster and roster-server built and installed with `make install`
# into /usr/local; its state files (an empty policy, sshd's principals and
# pickup keys files, an empty revocation list); bw copied into /usr/local/bin
# when it's only in ~/.local/bin; and the sshd drop-in
# server/sshd.conf as /etc/ssh/sshd_config.d/roster-server.conf, checked with
# `sshd -T` to apply to that user, then sshd reloaded. Once the Inventory is
# in place, a run also installs the Server's key on the Hosts with
# `roster setup --no-mesh`. No other user and no other sshd setting changes.
#
# Undo: the Server's key off the Hosts (`roster setup --undo --no-mesh`),
# the day's CA, the bw it copied, the drop-in, the service user with its home, and the
# binaries and man pages from /usr/local.
set -eu

user=roster-server
home=/var/lib/$user
prefix=/usr/local
conf=/etc/ssh/sshd_config.d/$user.conf
state=$home/.config/roster-server
inventory=$home/.config/roster/roster.yml
src=$(cd "$(dirname "$0")/.." && pwd)

say() { echo "server-install: $*"; }
die() { say "$*" >&2; exit 1; }
as_root() { if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi; }
# As the service user: its HOME, in its home, the installed binaries first.
as_svc() {
	as_root runuser -u "$user" -- env -C "$home" HOME="$home" \
		PATH="$prefix/bin:/usr/bin:/bin" "$@"
}
sshd=$(command -v sshd || echo /usr/sbin/sshd)
[ -x "$sshd" ] || die "no sshd here: install openssh-server first"
reload() {
	for s in ssh sshd; do
		if systemctl is-active -q "$s" 2>/dev/null; then
			as_root systemctl reload "$s"
			return
		fi
	done
	say "sshd isn't running as systemd's ssh or sshd: reload it yourself"
}

if [ "${1:-}" = --undo ]; then
	if id "$user" >/dev/null 2>&1; then
		if as_root test -f "$inventory"; then
			as_svc roster -c "$inventory" setup --undo --no-mesh ||
				die "roster setup --undo --no-mesh didn't finish on every Host: fix that and run this again, or remove $inventory to skip it"
		fi
		as_svc roster-server lock >/dev/null 2>&1 || true
		as_root rm -rf "/run/user/$(id -u "$user")/roster-server"
		if as_root test -f "$state/bw-copied"; then
			as_root rm -f "$prefix/bin/bw"
			say "removed $prefix/bin/bw, which the install copied there"
		fi
	fi
	if as_root test -f "$conf"; then
		as_root rm -f "$conf"
		reload
		say "removed $conf"
	fi
	if id "$user" >/dev/null 2>&1; then
		as_root loginctl disable-linger "$user" 2>/dev/null || true
		as_root loginctl terminate-user "$user" 2>/dev/null || true
		i=0
		while pgrep -u "$user" >/dev/null && [ $i -lt 20 ]; do sleep 0.5; i=$((i + 1)); done
		as_root userdel -r "$user" 2>/dev/null || as_root userdel "$user"
		as_root rm -rf "$home"
		say "removed the user $user and $home"
	fi
	as_root make -s -C "$src" uninstall PREFIX="$prefix" BASHRC=/dev/null
	say "removed roster and roster-server from $prefix: the Server is gone"
	exit 0
fi

[ "$#" = 0 ] || die "usage: sh scripts/server-install.sh [--undo]"

# 1. Both binaries and man pages: built as you, installed as root.
make -s -C "$src" all
as_root make -s -C "$src" -o all install PREFIX="$prefix"

# 2. The service user: a shell (sshd runs forced commands with it), no
#    password, and not "locked" (a locked account can't sign in by key).
if ! id "$user" >/dev/null 2>&1; then
	set --
	getent group systemd-journal >/dev/null && set -- -G systemd-journal
	as_root useradd --system --user-group --create-home --home-dir "$home" \
		--shell /bin/sh --password '*' --comment "roster-server Server" "$@" "$user"
	say "made the service user $user ($home)"
fi
as_root chmod 700 "$home"
uid=$(id -u "$user")
run=/run/user/$uid/roster-server
as_root loginctl enable-linger "$user" 2>/dev/null ||
	say "no systemd-logind linger: make /run/user/$uid a tmpfs owned by $user, or unlock fails"

# 3. Its state: an empty policy, and the files sshd reads (sshd refuses
#    every key while the revocation list is missing).
as_svc mkdir -p "$state" "$home/.config/roster"
# shellcheck disable=SC2016 # $1 expands in that sh
as_svc sh -c 'cd "$1" && chmod 700 . &&
	{ [ -f policy.json ] || echo "{\"callers\": {}, \"never_enroll\": []}" >policy.json; } &&
	chmod 600 policy.json && touch principals pickup_keys &&
	{ [ -f revoked.krl ] || ssh-keygen -q -k -f revoked.krl; }' sh "$state"

# 3b. bw where roster finds it under the gate's fixed PATH
#     (/usr/local/bin:/usr/bin:/bin): `make deps` puts it in ~/.local/bin.
#     Marked, so --undo removes only a copy made here.
if [ ! -x "$prefix/bin/bw" ] && [ ! -x /usr/bin/bw ]; then
	bw=$(command -v bw || echo "$HOME/.local/bin/bw")
	if [ -x "$bw" ]; then
		as_root install -m 755 "$bw" "$prefix/bin/bw"
		as_svc touch "$state/bw-copied"
		say "copied $bw to $prefix/bin/bw, where the service user finds it"
	else
		say "no bw here: install it into $prefix/bin (make deps, then copy ~/.local/bin/bw)"
	fi
fi

# 4. The sshd drop-in, for the service user only; kept only if sshd takes it
#    and applies it to that user.
sed -e "s|@USER@|$user|g" -e "s|@HOME@|$home|g" -e "s|@RUN@|$run|g" \
	"$src/server/sshd.conf" | as_root tee "$conf" >/dev/null
as_root chmod 644 "$conf"
as_root "$sshd" -t || { as_root rm -f "$conf"; die "sshd refuses the drop-in; removed it"; }
got=$(as_root "$sshd" -T -C "user=$user,host=localhost,addr=127.0.0.1")
bad=
for want in "trustedusercakeys $run/ca.pub" "authorizedprincipalsfile $state/principals" \
	"revokedkeys $state/revoked.krl" "authorizedkeysfile $state/pickup_keys" \
	"authorizedkeyscommand none" "authorizedprincipalscommand none" \
	"exposeauthinfo yes" "disableforwarding yes" "permittty no" "permituserrc no" \
	"permituserenvironment no" "passwordauthentication no"; do
	printf '%s\n' "$got" | grep -qxF "$want" || bad="$bad, $want"
done
# A Caller may set no variable the gate reads (HOME, SSH_USER_AUTH,
# ROSTER_SERVER_*): only locale and colour ones may pass.
env=$(printf '%s\n' "$got" | awk '$1 == "acceptenv" { $1 = ""; print }' | tr ' ' '\n' |
	grep -Ev '^(|LANG|LANGUAGE|LC_[A-Z_]+|LC_\*|XMODIFIERS|COLORTERM|NO_COLOR)$' | tr '\n' ' ')
[ -z "$env" ] || bad="$bad, AcceptEnv $env"
if [ -n "$bad" ]; then
	as_root rm -f "$conf"
	die "sshd doesn't apply the drop-in to $user (want ${bad#, }); is sshd_config.d/*.conf included at the top of /etc/ssh/sshd_config? Removed the drop-in"
fi
reload
say "sshd lets $user's Callers in with today's certificate ($conf)"

# 5. With an Inventory: the Server's key on the Hosts, no Mesh.
if as_root test -f "$inventory"; then
	as_svc roster -c "$inventory" setup --no-mesh ||
		die "roster setup --no-mesh didn't finish on every Host: fix that and run this again"
fi

cat <<EOF

roster-server is installed. Callers get in only while the Server is
unlocked. Next, as the service user (sudo -iu $user):
  1. Put the Inventory in ~/.config/roster/roster.yml and log in to the
     vault once: bw login (a dedicated vault account, except on a test
     machine).
  2. roster-server unlock     each morning: the vault and the day's CA, 12 h
  3. roster setup --no-mesh   the Server's key on the Hosts, no Mesh (or run
                              this script again)
  4. roster-server allow NAME --key FILE --scope GROUP    a Person Caller
See roster-server(1). To remove it all: sh scripts/server-install.sh --undo
EOF
