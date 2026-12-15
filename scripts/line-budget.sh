#!/bin/sh
# Report the source size against the line budget: non-blank, non-comment
# lines of Rust (*.rs) and embedded scripts (*.sh, PowerShell's *.ps1). Tests live outside
# src and don't count. With no DIR (as CI runs it, from the repo root), each
# crate is reported against its own budget: roster's src, roster-server's
# server/src. With a DIR, just that tree against $LINE_BUDGET. The budget is
# a guide to how small each stays, not a wall: over it, this warns and still
# exits 0.
set -eu

report() { # NAME DIR BUDGET
	rs=$(find "$2" -type f -name '*.rs' -exec cat {} + | grep -cvE '^[[:space:]]*(//|$)' || true)
	sh=$(find "$2" -type f \( -name '*.sh' -o -name '*.ps1' \) -exec cat {} + | grep -cvE '^[[:space:]]*(#|$)' || true)
	total=$((${rs:-0} + ${sh:-0}))
	echo "line budget: $1: $total of $3 lines ($rs Rust, $sh scripts)"
	if [ "$total" -gt "$3" ]; then
		echo "$1 is over the line budget by $(($total - $3)): look for what can go"
		# An annotation on the run, when it's GitHub Actions.
		[ -z "${GITHUB_ACTIONS:-}" ] || echo "::warning::$1 is over the line budget: $total of $3 lines"
	fi
}

if [ $# -gt 0 ]; then
	report "$1" "$1" "${LINE_BUDGET:-10000}"
else
	report roster src 10000
	report roster-server server/src 3000
fi
