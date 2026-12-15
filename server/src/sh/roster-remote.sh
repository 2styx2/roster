#!/bin/sh
# roster-remote: written by roster-server enroll; --undo removes it.
# Sends its arguments to the roster Server as one JSON list on stdin (no
# shell on either side reads them), e.g. `roster-remote ls --json`. Exit
# codes are roster's own; 75: the Server is locked or the certificate has
# expired; 77: refused; 65: malformed. See roster-server(1).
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
}' "$@" | ssh -T roster-server
