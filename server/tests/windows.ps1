# CI's `windows` job (windows-latest, as its admin user, under pwsh): the
# Windows Caller's files on real Windows, with Windows' own OpenSSH (client
# and sshd), Windows PowerShell 5.1, PowerShell 7, cmd and Git Bash.
# roster-server needs Linux, so Windows' sshd stands in for the Server's: a
# CA made here signs the certificates (force-command = a stand-in gate that
# keeps the bytes it got on stdin and echoes them; `["locked"...]` gets the
# gate's locked line and 75), and a pickup key's forced command prints the
# person's certificate. It changes this user's profile and sshd's config:
# never run it outside CI.
$ErrorActionPreference = 'Stop'
$src = (Resolve-Path "$PSScriptRoot/../src/win").Path
$W = Join-Path $env:RUNNER_TEMP rr
$null = New-Item -ItemType Directory -Force $W, "$W/bin"
$O = "$env:SystemRoot\System32\OpenSSH"
$kg, $ssh = "$O\ssh-keygen.exe", "$O\ssh.exe"
$user = $env:USERNAME
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$P = "$env:ProgramData\ssh"
$D = "$HOME\.ssh\roster-server"
$locked = "roster-remote: the Server is locked or this machine's certificate has expired: an Admin runs ``roster-server unlock``"
function check($ok, $what) {
	if (-not $ok) { throw "FAILED: $what" }
	Write-Host "ok: $what"
}
function key($f) { & $kg -q -t ed25519 -N '' -f $f; if ($LASTEXITCODE) { throw "ssh-keygen $f" } }
# Sign PUB as ID, valid for SPAN, for the stand-in gate; the cert path.
# (The pickup key prints $W/pat-cert.pub: other certificates for that key
# are signed from a copy, x.pub.)
function sign($pub, $id, $span = '-5m:+1h', $ca = "$W/ca") {
	& $kg -q -s $ca -I $id -n $user -V $span -O clear -O "force-command=powershell -NoProfile -ExecutionPolicy Bypass -File $W\gate.ps1" $pub
	if ($LASTEXITCODE) { throw "sign $pub" }
	$pub -replace '\.pub$', '-cert.pub'
}
# Only the user may touch the private key, as enroll and setup leave it.
function only_user($f) {
	$acl = Get-Acl $f
	$ids = @($acl.Access | ForEach-Object { $_.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value })
	$acl.AreAccessRulesProtected -and $ids.Count -eq 1 -and $ids[0] -eq $sid
}
# Every file under the profile dirs enroll and setup touch: path and hash
# (and time, with -t).
function snap([switch]$t) {
	Get-ChildItem -Force -Recurse -File "$HOME\.ssh", "$HOME\.claude", "$HOME\.local" -ErrorAction Ignore |
		ForEach-Object { "$($_.FullName) $((Get-FileHash $_.FullName).Hash) $(if ($t) { $_.LastWriteTimeUtc.Ticks })" }
}
function unchanged($was, $what) {
	$diff = Compare-Object $was (snap -t:($was[0] -match ' \d+$'))
	check (-not $diff) "$what $($diff | Out-String)"
}
# What the stand-in gate got last, as a list; no BOM.
function got {
	$b = [IO.File]::ReadAllBytes("$W/last.json")
	check ($b[0] -eq 0x5B) "stdin starts with [ (UTF-8, no BOM): $($b[0..5])"
	ConvertTo-Json -Compress -InputObject @([Text.Encoding]::UTF8.GetString($b) | ConvertFrom-Json)
}
# Strings alike, ordinal (-ceq would skip a BOM).
function eq($x, $y) { [string]::Equals([string]$x, [string]$y) }
function same($want, $what) {
	$json = ConvertTo-Json -Compress -InputObject @($want)
	$g = got
	check (eq $g $json) "$what round-trips (got $g)"
}
function xpub { Copy-Item "$W/pat.pub" "$W/x.pub"; "$W/x.pub" }
function calls { @(Get-Content -ErrorAction Ignore "$W/calls").Count }

# --- The stand-in Server: CA, Box key, gate, sshd config ---
key "$W/ca"; key "$W/ca2"; key "$W/box"
Set-Content "$W/gate.ps1" @'
$m = New-Object IO.MemoryStream
[Console]::OpenStandardInput().CopyTo($m)
$b = $m.ToArray()
Add-Content "$PSScriptRoot/calls" x
[IO.File]::WriteAllBytes("$PSScriptRoot/last.json", $b)
if ($env:SSH_ORIGINAL_COMMAND) { [Console]::Error.WriteLine('stand-in: an ssh command came'); exit 65 }
$o = [Console]::OpenStandardOutput(); $o.Write($b, 0, $b.Length); $o.Flush()
if ([Text.Encoding]::UTF8.GetString($b).StartsWith('["locked"')) {
	[Console]::Error.WriteLine('roster-server: the Server is locked: an Admin runs `roster-server unlock`')
	exit 75
}
'@
Copy-Item "$W/ca.pub" "$P/rr_ca.pub"
$cfg = Get-Content -Raw "$P/sshd_config"
Set-Content "$P/sshd_config" "TrustedUserCAKeys __PROGRAMDATA__/ssh/rr_ca.pub`n$cfg"
$admin_keys = "$P/administrators_authorized_keys"
Set-Content $admin_keys (Get-Content -Raw "$W/box.pub")
$null = icacls $admin_keys /inheritance:r /grant '*S-1-5-32-544:F' /grant '*S-1-5-18:F'
Restart-Service sshd
$hostkeys = (Get-ChildItem "$P/ssh_host_*_key.pub" | ForEach-Object { "roster-server $(((Get-Content $_) -split ' ')[0..1] -join ' ')" }) -join "`n"
Set-Content "$W/empty" ''

# --- enroll.ps1 over ssh, as roster-server sends it (roster run HOST -- CMD;
# OpenSSH's default shell here is cmd): -EncodedCommand, pieces in a temp
# file when the code is too long for cmd's line ---
function enc($code) { 'powershell -NoProfile -NonInteractive -EncodedCommand ' + [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("`$ProgressPreference = 'SilentlyContinue'`n$code")) }
function lit($s) { "'" + ($s -replace "['‘’‚‛]", '$0$0') + "'" }
function visit($vars) {
	$code = (($vars.GetEnumerator() | ForEach-Object { "`$$($_.Key) = $(lit $_.Value)`n" }) -join '') + [IO.File]::ReadAllText("$src/enroll.ps1")
	$cmds = @(enc $code)
	if ($cmds[0].Length -gt 8000) {
		$f = "(Join-Path ([IO.Path]::GetTempPath()) 'roster-server-enroll-ci.ps1')"
		$cmds = @(for ($i = 0; $i -lt $code.Length; $i += 1400) {
				$how = if ($i) { 'Append' } else { 'Write' }
				enc "[IO.File]::${how}AllText($f, $(lit $code.Substring($i, [Math]::Min(1400, $code.Length - $i))))"
			}) + (enc "`$f = $f; `$s = [IO.File]::ReadAllText(`$f); Remove-Item `$f; iex `$s")
	}
	foreach ($c in $cmds) {
		check ($c.Length -le 8000) "a command of $($c.Length) characters fits cmd's line"
		$out = & $ssh -F "$W/empty" -i "$W/box" -o BatchMode=yes -o StrictHostKeyChecking=no -o "UserKnownHostsFile=$W/kh" "$user@127.0.0.1" $c
		if ($LASTEXITCODE) { throw "enroll.ps1 failed ($LASTEXITCODE): $out" }
	}
	$out
}
$null = New-Item -ItemType Directory -Force "$HOME\.ssh", "$HOME\.claude"
[IO.File]::WriteAllText("$HOME\.ssh\config", "Host mine`r`n    User me`r`n")
[IO.File]::WriteAllText("$HOME\.claude\CLAUDE.md", "# Mine`n")
$before = snap
$read = visit ([ordered]@{ NAME = 'win-ci'; ACCOUNT = $user; STEP = 'read'; MAKE = '1' })
check ($read -contains 'from 127.0.0.1') "read: the Server's address from SSH_CONNECTION ($read)"
$pub = ($read | Where-Object { $_ -like 'pub *' }) -replace '^pub ', ''
check ($pub -like 'ssh-ed25519 * roster-server:win-ci/*') 'read: a new Caller key'
check (only_user "$D/id_ed25519") "enroll's private key: only the user in its ACL"
Set-Content "$W/host.pub" $pub
$alias = "# Written by roster-server enroll for win-ci: the Server's ssh alias. Don't edit by hand.`nHost roster-server`n    HostName 127.0.0.1`n    Port 22`n    User $user`n    HostKeyAlias roster-server`n    UserKnownHostsFile ~/.ssh/roster-server/known_hosts`n    StrictHostKeyChecking yes`n    IdentityFile ~/.ssh/roster-server/id_ed25519`n    CertificateFile ~/.ssh/roster-server/id_ed25519-cert.pub`n    IdentitiesOnly yes`n    BatchMode yes`n    RequestTTY no`n    ClearAllForwardings yes`n    ForwardAgent no`n    ForwardX11 no`n    ControlMaster no`n    ConnectTimeout 10`n"
$apply = [ordered]@{
	NAME = 'win-ci'; ACCOUNT = $user; STEP = 'apply'; C_config = $alias; C_known = "$hostkeys`n"
	C_cert = Get-Content -Raw (sign "$W/host.pub" "win-ci/$user")
	C_ps1 = [IO.File]::ReadAllText("$src/roster-remote.ps1"); C_cmd = [IO.File]::ReadAllText("$src/roster-remote.cmd")
	C_sh = [IO.File]::ReadAllText("$src/roster-remote")
	C_md = "<!-- written by roster-server enroll for win-ci; enroll rewrites it, --undo removes it -->`n# Hosts`n"
	SETTINGS = 'put'; C_settings = "{`n  `"permissions`": {`n    `"allow`": [`n      `"Bash(roster-remote:*)`"`n    ]`n  }`n}`n"
}
$null = visit $apply
foreach ($f in 'id_ed25519.pub', 'id_ed25519-cert.pub', 'config', 'known_hosts') { check (Test-Path "$D/$f") "enroll wrote $f" }
foreach ($f in 'roster-remote', 'roster-remote.ps1', 'roster-remote.cmd') { check (Test-Path "$HOME\.local\bin\$f") "enroll wrote $f" }
check ([IO.File]::ReadAllText("$HOME\.ssh\config") -ceq "# roster-server: the Server's ssh alias (roster-server enroll adds and removes these two lines)`r`nInclude ~/.ssh/roster-server/config`r`nHost mine`r`n    User me`r`n") '~/.ssh/config: two marked lines on top, CRLF kept'
check ([IO.File]::ReadAllText("$HOME\.claude\CLAUDE.md") -ceq "<!-- roster-server: roster-server enroll adds and removes these two lines -->`n@~/.claude/ROSTER-SERVER.md`n# Mine`n") 'CLAUDE.md: two marked lines on top'
$applied = snap -t
$null = visit $apply
unchanged $applied 'enroll again: no file rewritten'
# The enrolled Host's own roster-remote: Windows' ssh takes the alias (~ in
# Include and IdentityFile), the key with its ACL, and the certificate.
$out = & "$HOME\.local\bin\roster-remote.cmd" ls --json
same @('ls', '--json') 'enrolled Host: roster-remote.cmd ls --json'
check ($LASTEXITCODE -eq 0 -and (eq ($out -join "`n") '["ls","--json"]')) "enrolled Host: roster-remote.cmd ls --json reaches the gate ($out)"
$null = visit ([ordered]@{ NAME = 'win-ci'; ACCOUNT = $user; STEP = 'cert'; C_cert = $apply.C_cert })
$null = visit ([ordered]@{ NAME = 'win-ci'; ACCOUNT = $user; STEP = 'undo'; SETTINGS = 'drop' })
unchanged $before 'enroll --undo: the profile as before'
check (-not (Test-Path ([IO.Path]::GetTempPath() + 'roster-server-enroll-ci.ps1'))) 'no temp file left'
Remove-Item "$HOME\.ssh\config", "$HOME\.claude\CLAUDE.md"

# --- A Person Caller: roster-remote setup, pickup, requests ---
Copy-Item "$src/roster-remote.ps1", "$src/roster-remote.cmd", "$src/roster-remote" "$W/bin/"
$rr = "$W\bin\roster-remote.cmd"
$out = & $rr setup pat 127.0.0.1 22
check ($LASTEXITCODE -eq 0) "setup through cmd: $($out -join ' / ')"
foreach ($k in 'id_ed25519', 'pickup_ed25519') { check (only_user "$D/$k") "setup's $k : only the user in its ACL" }
$pinned = @(Get-Content "$D/known_hosts")
check ($pinned.Count -ge 1 -and -not ($pinned | Where-Object { ($hostkeys -split "`n") -notcontains $_ })) 'setup pinned the host key under the alias'
$cfg = [IO.File]::ReadAllText("$HOME\.ssh\config")
$null = & $rr setup pat 127.0.0.1 22
check ([IO.File]::ReadAllText("$HOME\.ssh\config") -ceq $cfg -and $cfg.StartsWith("# roster-server: the Server's ssh alias (roster-remote setup added these two lines)`nInclude ~/.ssh/roster-server/config`n")) 'setup again: the two lines once'
(Get-Content -Raw "$D/config") -replace 'User roster-server', "User $user" | Set-Content -NoNewline "$D/config"
$null = & $rr ls
check ($LASTEXITCODE -eq 255) "pickup key not allowed yet: ssh's 255 ($LASTEXITCODE)"
Copy-Item "$D/id_ed25519.pub" "$W/pat.pub"
$null = sign "$W/pat.pub" pat
Add-Content $admin_keys "restrict,command=`"type $W\pat-cert.pub`" $(Get-Content "$D/pickup_ed25519.pub")"
$out = & $rr ls --json
check ($LASTEXITCODE -eq 0 -and (eq ($out -join "`n") '["ls","--json"]')) "a person fetches its certificate, then the request goes ($out)"
check (Test-Path "$D/id_ed25519-cert.pub") 'the certificate is in place'
same @('ls', '--json') 'roster-remote.cmd ls --json'

# --- Tricky arguments from each shell ---
$tricky = @('run', 'box-a', '--', 'echo', 'a b', "it's", 'say "hi"', '{"k": [1, "v"]}', 'back\slash\', "tab`tx", '%PATH%', '&|<>^', '$HOME', '*', '-d', '--json')
$ps_more = @("two`nlines", "$([char]0xE9) $([char]0x65E5)", '')
# PowerShell itself: quoted words, and a bare -- (which it swallows).
$code = "& '$W\bin\roster-remote.ps1' 'run' 'box-a' -- " + (($tricky[3..99] + $ps_more | ForEach-Object { lit $_ }) -join ' ') + '; exit $LASTEXITCODE'
$b64 = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($code))
$null = powershell.exe -NoProfile -ExecutionPolicy Bypass -EncodedCommand $b64
check ($LASTEXITCODE -eq 0) 'PowerShell 5.1 ran it'
same ($tricky + $ps_more) 'PowerShell 5.1'
$null = pwsh -NoProfile -EncodedCommand $b64
check ($LASTEXITCODE -eq 0) 'PowerShell 7 ran it'
same ($tricky + $ps_more) 'PowerShell 7'
# cmd: "..." quotes, \" a quote inside them, %% a % in a batch file (no
# `call`: it expands %s once more).
Set-Content "$W/t.cmd" (@'
@"RR" run box-a -- echo "a b" it's "say \"hi\"" "{\"k\": [1, \"v\"]}" back\slash\ "tab	x" %%PATH%% "&|<>^" $HOME * -d --json
'@ -replace 'RR', $rr)
$null = cmd /c "$W\t.cmd"
check ($LASTEXITCODE -eq 0) 'cmd ran it'
same $tricky 'cmd'
# Git Bash: its roster-remote, sh quoting, no MSYS path conversion.
$sh = @'
"RR/bin/roster-remote" run box-a -- echo 'a b' "it's" 'say "hi"' '{"k": [1, "v"]}' 'back\slash\' "$(printf 'tab\tx')" '%PATH%' '&|<>^' '$HOME' '*' -d --json "$(printf 'two\nlines')" 'NONASCII' /etc/hosts ''
'@
[IO.File]::WriteAllText("$W/t.sh", $sh.Replace('RR', ($W -replace '\\', '/')).Replace('NONASCII', $ps_more[1]) + "`n")
$null = & "$env:ProgramFiles\Git\bin\bash.exe" "$W/t.sh"
check ($LASTEXITCODE -eq 0) 'Git Bash ran it'
same ($tricky + @("two`nlines", $ps_more[1], '/etc/hosts', '')) 'Git Bash'

# --- Locked: the gate's 75 passes through; refused or expired: one line ---
$err = "$W/err"
$null = & $rr locked 2>$err
check ($LASTEXITCODE -eq 75 -and (Get-Content $err) -match 'locked') "cmd: the gate's locked line and 75"
$null = powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "& '$W\bin\roster-remote.ps1' locked; exit `$LASTEXITCODE" 2>$null
check ($LASTEXITCODE -eq 75) 'PowerShell 5.1: 75'
$null = pwsh -NoProfile -Command "& '$W\bin\roster-remote.ps1' locked; exit `$LASTEXITCODE" 2>$null
check ($LASTEXITCODE -eq 75) 'PowerShell 7: 75'
# A Host Caller (no pickup key) with an expired certificate: no connection.
Move-Item "$D/pickup_ed25519" "$W/pickup_ed25519"
Remove-Item "$D/id_ed25519-cert.pub"
Move-Item (sign (xpub) pat '-3h:-1h') "$D/id_ed25519-cert.pub" -Force
$n = calls
$null = & $rr ls 2>$err
check ($LASTEXITCODE -eq 75 -and (eq (Get-Content -Raw $err).Trim() $locked) -and (calls) -eq $n) "expired: roster-remote's line, 75, no connection"
Remove-Item "$D/id_ed25519-cert.pub"
$null = & $rr ls 2>$err
check ($LASTEXITCODE -eq 75 -and (eq (Get-Content -Raw $err).Trim() $locked)) 'no certificate: the same'
# sshd refuses the certificate (another CA: the day's is gone): the same.
Move-Item (sign (xpub) pat '-5m:+1h' "$W/ca2") "$D/id_ed25519-cert.pub" -Force
$null = & $rr ls 2>$err
check ($LASTEXITCODE -eq 75 -and (eq (Get-Content -Raw $err).Trim() $locked)) "sshd refused: roster-remote's line, 75"
# A person with an expired certificate fetches a new one.
Move-Item "$W/pickup_ed25519" "$D/pickup_ed25519"
Move-Item (sign (xpub) pat '-3h:-1h') "$D/id_ed25519-cert.pub" -Force
$out = & $rr ls
check ($LASTEXITCODE -eq 0 -and (eq ($out -join "`n") '["ls"]')) 'a person with an expired certificate fetches a new one'
Write-Host 'all Windows checks passed'
