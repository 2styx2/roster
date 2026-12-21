# roster-remote.ps1: written by roster-server enroll; --undo removes it.
# Windows' roster-remote, for Windows PowerShell 5.1 and PowerShell 7: sends
# its arguments to the roster Server as one JSON list on stdin (UTF-8, no
# BOM) through Windows' own OpenSSH, so no shell's quoting touches them.
# roster-remote.cmd beside it runs it from cmd (and from PowerShell where
# scripts are blocked); exit codes are roster-remote's (see roster-server(1)).
# `roster-remote setup NAME SERVER [PORT]`: a person's one-time setup.
# Plain ASCII on purpose: Windows PowerShell reads a script without a BOM in
# the ANSI code page.
$D = "$HOME/.ssh/roster-server"
function tool($n) {
	$p = "$env:SystemRoot\System32\OpenSSH\$n.exe"
	if (Test-Path $p) { $p } else { (Get-Command $n).Source }
}
$ssh, $keygen = (tool ssh), (tool ssh-keygen)
# PowerShell has parsed the words already; a,b came as a list. Called from
# PowerShell itself, it also swallowed run's `--`: put it back after TARGET.
$a = @(foreach ($x in $args) { if ($x -is [array]) { $x -join ',' } else { "$x" } })
if ($a.Count -gt 2 -and $a[0] -ceq 'run') {
	$i = 1
	while ($i -lt $a.Count -and $a[$i] -like '-?*' -and $a[$i] -ne '--') { $i++ }
	if ($i + 1 -lt $a.Count -and $a[$i + 1] -ne '--') { $a = $a[0..$i] + '--' + $a[($i + 1)..($a.Count - 1)] }
}
# A private key only its user may read (Windows OpenSSH insists).
function restrict($f) {
	$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
	$null = icacls $f /reset
	$null = icacls $f /inheritance:r /grant:r "*${sid}:F"
}
function say($s) { [Console]::Error.WriteLine("roster-remote: $s") }
if ($a.Count -gt 0 -and $a[0] -ceq 'setup') {
	# Keys, aliases and pinned host key in ~/.ssh/roster-server, two marked
	# lines on top of ~/.ssh/config; prints the public keys to send.
	$bad = { param($s) -not $s -or $s -like '-*' -or $s -cmatch '[^A-Za-z0-9._:-]' }
	if ($a.Count -lt 3 -or $a.Count -gt 4 -or (& $bad $a[1]) -or (& $bad $a[2]) -or ($a.Count -eq 4 -and $a[3] -cnotmatch '^[0-9]+\z')) {
		[Console]::Error.WriteLine('usage: roster-remote setup NAME SERVER [PORT]')
		exit 2
	}
	$name, $server, $port = $a[1], $a[2], $(if ($a.Count -eq 4) { $a[3] } else { '22' })
	if ((Test-Path "$D/id_ed25519") -and -not (Test-Path "$D/pickup_ed25519")) {
		say "$D is roster-server enroll's (this account is a Host Caller's)"
		exit 1
	}
	$null = New-Item -ItemType Directory -Force $D
	# An empty passphrase: Windows PowerShell (and PowerShell before 7.3)
	# drop an empty argument, so it goes as "" there.
	$none = if ($PSNativeCommandArgumentPassing -and $PSNativeCommandArgumentPassing -ne 'Legacy') { '' } else { '""' }
	foreach ($k in 'id_ed25519', 'pickup_ed25519') {
		if (-not (Test-Path "$D/$k")) {
			$null = & $keygen -q -t ed25519 -N $none -C "roster-server:$name" -f "$D/$k"
			if ($LASTEXITCODE) { exit 1 }
			restrict "$D/$k"
		}
	}
	# The host key from ssh itself, not ssh-keyscan: Windows' ssh-keyscan 9.5
	# offers a key exchange it lacks (sntrup761) and gives up on any Server
	# that offers it too. No user config, no login: only the key is kept.
	$kh = "$D/known_hosts.new"
	Remove-Item -Force -ErrorAction Ignore $kh
	$null = & $ssh -F NUL -p $port -o BatchMode=yes -o ConnectTimeout=10 -o PreferredAuthentications=none `
		-o HostKeyAlias=roster-server -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile="$kh" `
		-o GlobalKnownHostsFile=NUL -o HashKnownHosts=no -o LogLevel=ERROR "roster-server@$server" exit 2>&1
	$keys = @(if (Test-Path $kh) { Get-Content $kh | Where-Object { $_ -like 'roster-server *' } })
	Remove-Item -Force -ErrorAction Ignore $kh
	if (-not $keys) {
		say "no ssh host key from $server port $port"
		exit 1
	}
	[IO.File]::WriteAllText("$D/known_hosts", ($keys -join "`n") + "`n")
	$fwd = $D -replace '\\', '/'
	$o = "    HostName $server`n    Port $port`n    User roster-server`n    HostKeyAlias roster-server`n" +
	"    UserKnownHostsFile `"$fwd/known_hosts`"`n    StrictHostKeyChecking yes`n    IdentitiesOnly yes`n" +
	"    BatchMode yes`n    RequestTTY no`n    ClearAllForwardings yes`n    ForwardAgent no`n" +
	"    ForwardX11 no`n    ControlMaster no`n    ConnectTimeout 10`n"
	[IO.File]::WriteAllText("$D/config", "# Written by roster-remote setup for ${name}: the Server's ssh aliases.`n" +
		"Host roster-server`n$o    IdentityFile `"$fwd/id_ed25519`"`n    CertificateFile `"$fwd/id_ed25519-cert.pub`"`n" +
		"Host roster-server-pickup`n$o    IdentityFile `"$fwd/pickup_ed25519`"`n")
	$inc = 'Include ~/.ssh/roster-server/config'
	$f = "$HOME/.ssh/config"
	$t = if (Test-Path $f) { [IO.File]::ReadAllText($f) } else { '' }
	if ($t -notmatch ('(?m)^' + [regex]::Escape($inc) + '\r?$')) {
		[IO.File]::WriteAllText($f, "# roster-server: the Server's ssh alias (roster-remote setup added these two lines)`n$inc`n$t")
	}
	"roster-remote: set up $name for $server port $port. The Server's host key (check it with your Admin):"
	& $keygen -lf "$D/known_hosts"
	'Send your Admin these two public keys (never the files without .pub); they run'
	"  roster-server allow $name --key $name.pub --pickup $name-pickup.pub --scope GROUPS"
	"${name}.pub: $([IO.File]::ReadAllText("$D/id_ed25519.pub").Trim())"
	"$name-pickup.pub: $([IO.File]::ReadAllText("$D/pickup_ed25519.pub").Trim())"
	exit 0
}
function locked {
	say "the Server is locked or this machine's certificate has expired: an Admin runs ``roster-server unlock``"
	exit 75
}
# A Person Caller (it has a pickup key) fetches today's certificate itself.
function fetch {
	$c = & $ssh -n -T roster-server-pickup
	if ($LASTEXITCODE) { exit $LASTEXITCODE }
	[IO.File]::WriteAllText("$D/id_ed25519-cert.pub", ($c -join "`n") + "`n")
}
# No certificate, or past its end (ssh-keygen and Get-Date both give local
# time, so the strings compare): a person fetches one, a Host is locked.
$to = if (Test-Path "$D/id_ed25519-cert.pub") {
	& $keygen -Lf "$D/id_ed25519-cert.pub" | ForEach-Object { if ($_ -match '^\s*Valid: from .* to (\S+)') { $Matches[1] } }
}
if (-not $to -or [string]::CompareOrdinal([DateTime]::Now.ToString('s'), "$to") -gt 0) {
	if (-not (Test-Path "$D/pickup_ed25519")) { locked }
	fetch
}
# The list as JSON with each non-ASCII character as \uXXXX: the same bytes
# in whatever encoding Windows PowerShell writes ssh's stdin with.
$req = [regex]::Replace((ConvertTo-Json -InputObject ([string[]]$a) -Compress), '[^\x00-\x7F]', { param($m) '\u{0:x4}' -f [int][char]$m.Value })
$log = [IO.Path]::GetTempFileName()
# UTF-8 without a BOM both ways while ssh runs, put back after: Windows
# PowerShell starts a program's stdin in the console's input encoding (a
# BOM first, on a UTF-8 console) and reads its output in the console's
# code page.
$utf8 = New-Object Text.UTF8Encoding $false
$was = [Console]::InputEncoding, [Console]::OutputEncoding
try { [Console]::InputEncoding = $utf8; [Console]::OutputEncoding = $utf8 } catch {}
# sshd refused the certificate (the day's CA is gone: locked).
function refused($code) { $code -eq 255 -and (Select-String -Quiet 'Permission denied' $log) }
try {
	$req | & $ssh -E $log -T roster-server
	$code = $LASTEXITCODE
	if ((refused $code) -and (Test-Path "$D/pickup_ed25519")) {
		fetch
		Clear-Content $log
		$req | & $ssh -E $log -T roster-server
		$code = $LASTEXITCODE
	}
	if (refused $code) { locked }
	Get-Content $log | ForEach-Object { [Console]::Error.WriteLine($_) }
	exit $code
} finally {
	Remove-Item -Force $log
	try { [Console]::InputEncoding = $was[0]; [Console]::OutputEncoding = $was[1] } catch {}
}
