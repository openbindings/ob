# Runs one test of ob in sessions for which nobody gave Windows a password: through
# SSH with a key alone, if this machine lets one in so, and as a task of the
# user, which Windows signs in the same way (S4U). Then once more in this session,
# which must still read what they left. Only on a machine of GitHub's own, which is
# thrown away after the run.
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'this is not a machine of GitHub' }

$test = 'service::store::sealed_records::a_session_can_use_encrypted_records_or_says_why_not'
# The program that the steps before ran, so nothing is built again.
$program = cargo test --locked --workspace --no-run --message-format=json | ConvertFrom-Json |
    Where-Object { $_.executable -and $_.profile.test -and $_.target.name -eq 'ob' -and $_.target.kind -contains 'bin' } |
    Select-Object -Last 1 -ExpandProperty executable
if (-not $program) { throw 'there is no test program' }
$run = "$program --ignored --exact --nocapture $test"

# What the test says is the finding, so it goes to the log. Either outcome passes
# there: ob uses the record, or says why not and stores nothing.
function Read-Outcome([string] $session, [string[]] $lines) {
    $lines
    $lines | Where-Object { $_ -match 'SESSION: (.*)' } | ForEach-Object { "::notice::${session}: $($Matches[1])" }
    if (-not ($lines -match 'SESSION: ') -or -not ($lines -match 'test result: ok\. 1 passed')) {
        throw "The test did not pass in $session."
    }
}

# Windows' own programs: they close the key's file to others as they expect it.
$tools = Join-Path $env:SystemRoot 'System32\OpenSSH'
$key = Join-Path $env:RUNNER_TEMP 'ob-ssh'
$allowed = Join-Path $env:ProgramData 'ssh\administrators_authorized_keys'
# ssh ends with 255 if no session came about, and else as the test does.
$ended = 255
$why = 'ssh did not get in'
try {
    & "$tools\ssh-keygen.exe" -q -t ed25519 -N '' -f $key
    Set-Service sshd -StartupType Manual
    Start-Service sshd
    Copy-Item "$key.pub" $allowed
    icacls $allowed /inheritance:r /grant '*S-1-5-32-544:F' /grant '*S-1-5-18:F'
    $said = & "$tools\ssh.exe" -i $key -o BatchMode=yes -o StrictHostKeyChecking=no `
        -o UserKnownHostsFile=NUL -o ConnectTimeout=30 "$env:USERNAME@127.0.0.1" $run
    $ended = $LASTEXITCODE
} catch {
    $why = "$_"
} finally {
    Stop-Service sshd -ErrorAction SilentlyContinue
    Remove-Item $allowed, $key, "$key.pub" -ErrorAction SilentlyContinue
}
if ($ended -eq 255) {
    "::warning::No session through SSH came about, so ob was not tried in one: $why"
} else {
    Read-Outcome 'an SSH session with a key alone' $said
}

$name = 'ob-session'
$said = Join-Path $env:RUNNER_TEMP 'ob-session.txt'
# The second name appears once the test has ended.
$command = New-ScheduledTaskAction -Execute cmd.exe -Argument "/c $run > $said.part 2>&1 & move $said.part $said"
$user = New-ScheduledTaskPrincipal -UserId ([Security.Principal.WindowsIdentity]::GetCurrent().Name) -LogonType S4U -RunLevel Highest
Register-ScheduledTask $name -Action $command -Principal $user | Out-Null
try {
    Start-ScheduledTask $name
    $until = (Get-Date).AddMinutes(3)
    while (-not (Test-Path $said) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 200 }
    if (-not (Test-Path $said)) {
        throw "The task did not end: $((Get-ScheduledTaskInfo $name).LastTaskResult)"
    }
} finally {
    Unregister-ScheduledTask $name -Confirm:$false
}
Read-Outcome 'a task without a password' (Get-Content $said)

$lines = cmd /c "$run 2>&1"
Read-Outcome 'the session of this job afterwards' $lines
if (-not ($lines -match 'SESSION: opens the record of the session before')) {
    throw 'A session without a password left a record that this one cannot read.'
}
