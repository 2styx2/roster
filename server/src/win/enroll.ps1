# enroll.sh's twin for a Windows Host, run by `roster-server enroll` in
# Windows PowerShell (5.1) through `roster run` as the Server's Box key, for
# the ssh login only (no root), with set above: $STEP, $NAME, $ACCOUNT and
# enroll.sh's inputs, C_remote being C_ps1, C_cmd and C_sh (roster-remote.ps1,
# roster-remote.cmd and Git Bash's roster-remote). The same files and marked
# lines, under the user's profile; the private key's ACL allows only the
# user. A file is rewritten only when it changes; printed lines end in LF.
$ErrorActionPreference = 'Stop'
try { [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false } catch {}
Set-Location $HOME
[Environment]::CurrentDirectory = $HOME
$D = '.ssh/roster-server'
$B = '.local/bin/roster-remote'
$SSHMARK = "# roster-server: the Server's ssh alias (roster-server enroll adds and removes these two lines)"
$INC = 'Include ~/.ssh/roster-server/config'
$MDMARK = '<!-- roster-server: roster-server enroll adds and removes these two lines -->'
$IMP = '@~/.claude/ROSTER-SERVER.md'
function say($s) { [Console]::Out.Write("$s`n") }
function text($f) { if (Test-Path $f) { [IO.File]::ReadAllText("$HOME/$f") } }
# put FILE TEXT: TEXT becomes FILE when it differs.
function put($f, $t) {
	if ((text $f) -ceq $t) { return }
	$null = New-Item -ItemType Directory -Force (Split-Path $f)
	[IO.File]::WriteAllText("$HOME/$f", $t)
}
# FILE without MARK and the LINE after it; with them on top.
function without($f, $m, $l) {
	"$(text $f)" -replace ('(?m)^' + [regex]::Escape($m) + '\r?\n(' + [regex]::Escape($l) + '\r?(\n|\z))?'), ''
}
function with($f, $m, $l) {
	$nl = if ("$(text $f)" -match "`r`n") { "`r`n" } else { "`n" }
	"$m$nl$l$nl" + (without $f $m $l)
}
# Our lines out; a file left empty goes.
function strip($f, $m, $l) {
	if ("$(text $f)" -cmatch ('(?m)^' + [regex]::Escape($m) + '\r?$')) {
		put $f (without $f $m $l)
		if (-not (text $f)) { Remove-Item -Force $f }
	}
}
function ours($f) { (Test-Path $f) -and ((Get-Content $f -TotalCount 2) -join ' ') -match 'roster-server enroll' }
function settings {
	switch ($SETTINGS) {
		'put' { put .claude/settings.json $C_settings }
		'drop' { Remove-Item -Force -ErrorAction Ignore .claude/settings.json }
	}
}
# enroll.sh's record and restore: the settings as they were before enroll
# (settings.was; none: no file) and as enroll wrote them (settings.ours);
# undo puts the old bytes back while the file is still enroll's.
$S = '.claude/settings.json'
function same($a, $b) { (Test-Path $a) -and (Test-Path $b) -and [string]::Equals((text $a), (text $b)) }
function record {
	if ($SETTINGS -ne 'put') { return }
	if (-not (same "$D/settings.ours" $S)) {
		Remove-Item -Force -ErrorAction Ignore "$D/settings.was"
		if (Test-Path $S) { Copy-Item -Force $S "$D/settings.was" }
	}
	put "$D/settings.ours" $C_settings
}
function restore {
	if (same "$D/settings.ours" $S) {
		if (Test-Path "$D/settings.was") { Copy-Item -Force "$D/settings.was" $S } else { Remove-Item -Force $S }
	} else { settings }
}
function keygen {
	$k = "$env:SystemRoot\System32\OpenSSH\ssh-keygen.exe"
	if (-not (Test-Path $k)) { $k = 'ssh-keygen' }
	# Windows PowerShell drops an empty argument: the empty passphrase is "".
	$none = if ($PSNativeCommandArgumentPassing -and $PSNativeCommandArgumentPassing -ne 'Legacy') { '' } else { '""' }
	$null = & $k -q -t ed25519 -N $none -C "roster-server:$NAME/$ACCOUNT" -f "$D/id_ed25519"
	if ($LASTEXITCODE) { throw 'ssh-keygen failed' }
	if ($IsLinux) { return }
	$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
	$null = icacls "$D/id_ed25519" /reset
	$null = icacls "$D/id_ed25519" /inheritance:r /grant:r "*${sid}:F"
	if ($LASTEXITCODE) { throw 'icacls failed' }
}
try {
	switch ($STEP) {
		'read' {
			if ($MAKE -eq 'new') { Remove-Item -Force -ErrorAction Ignore "$D/id_ed25519" }
			if ($MAKE -and -not (Test-Path "$D/id_ed25519")) {
				$null = New-Item -ItemType Directory -Force $D
				Remove-Item -Force -ErrorAction Ignore "$D/id_ed25519.pub", "$D/id_ed25519-cert.pub"
				keygen
			}
			say "from $(("$env:SSH_CONNECTION" -split ' ')[0])"
			if (Test-Path "$D/id_ed25519.pub") { say "pub $((text "$D/id_ed25519.pub").Trim())" }
			if (Test-Path "$D/id_ed25519-cert.pub") { say "cert $((text "$D/id_ed25519-cert.pub").Trim())" }
			if (Test-Path .claude/settings.json) { say "settings`n$(text .claude/settings.json)" }
		}
		'apply' {
			put "$D/config" $C_config
			put "$D/known_hosts" $C_known
			if ($C_cert) { put "$D/id_ed25519-cert.pub" $C_cert }
			put "$B.ps1" $C_ps1
			put "$B.cmd" $C_cmd
			put $B $C_sh
			put .claude/ROSTER-SERVER.md $C_md
			record
			settings
			put .ssh/config (with .ssh/config $SSHMARK $INC)
			put .claude/CLAUDE.md (with .claude/CLAUDE.md $MDMARK $IMP)
		}
		'cert' {
			if (-not (Test-Path "$D/id_ed25519.pub")) { throw 'no Caller key here: enroll it again' }
			put "$D/id_ed25519-cert.pub" $C_cert
		}
		'undo' {
			strip .claude/CLAUDE.md $MDMARK $IMP
			strip .ssh/config $SSHMARK $INC
			restore
			if (ours .claude/ROSTER-SERVER.md) { Remove-Item -Force .claude/ROSTER-SERVER.md }
			# The launcher goes with the script it launches.
			if (ours "$B.ps1") { Remove-Item -Force "$B.ps1", "$B.cmd" -ErrorAction Ignore }
			if (ours $B) { Remove-Item -Force $B }
			Remove-Item -Recurse -Force -ErrorAction Ignore $D
			foreach ($dir in '.local/bin', '.local', '.claude') {
				if ((Test-Path $dir) -and -not (Get-ChildItem -Force $dir)) { Remove-Item -Force $dir }
			}
		}
	}
	exit 0
} catch {
	[Console]::Error.WriteLine($_.Exception.Message)
	exit 1
}
