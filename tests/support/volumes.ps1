# Makes or removes what tests/windows.rs needs for changes on a volume without the
# rename that replaces an open file: a FAT32 and an exFAT volume, both in one file,
# and a folder that is reached as a share. Only on a machine of GitHub's own, which
# is thrown away after the run.
param([Parameter(Mandatory)] [ValidateSet('make', 'remove')] [string] $what)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'this is not a machine of GitHub' }

$disk = Join-Path $env:RUNNER_TEMP 'ob-volumes.vhdx'
$folder = 'C:\ob-test-share'
$share = '\\localhost\C$\ob-test-share'

function Invoke-Diskpart([string[]] $lines) {
    $script = Join-Path $env:RUNNER_TEMP 'ob-volumes.txt'
    Set-Content -Encoding ascii $script $lines
    diskpart /s $script
    if ($LASTEXITCODE) { throw "diskpart ended with $LASTEXITCODE" }
    Remove-Item $script
}

if ($what -eq 'make') {
    foreach ($letter in 'R:\', 'S:\') { if (Test-Path $letter) { throw "$letter is in use" } }
    Invoke-Diskpart @(
        "create vdisk file=`"$disk`" maximum=400 type=expandable"
        "select vdisk file=`"$disk`""
        'attach vdisk'
        'convert mbr'
        'create partition primary size=150'
        'format fs=fat32 quick label=OBFAT'
        'assign letter=R'
        'create partition primary'
        'format fs=exfat quick label=OBEXFAT'
        'assign letter=S'
    )
    New-Item -ItemType Directory $folder | Out-Null
    # A letter can come a moment after diskpart has ended.
    $places = 'R:\', 'S:\', $share
    $until = (Get-Date).AddSeconds(30)
    do {
        $missing = @($places | Where-Object { -not [IO.Directory]::Exists($_) })
        if (-not $missing) { break }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $until)
    $there = $places | Where-Object { $_ -notin $missing }
    "OB_TEST_VOLUMES=$($there -join ';')" >> $env:GITHUB_ENV
    if ($missing) {
        Get-Volume | Format-Table -AutoSize | Out-String -Width 200
        Get-Partition | Format-Table -AutoSize | Out-String -Width 200
        throw "after 30 seconds there is still no $($missing -join ' and no ')"
    }
    foreach ($volume in ('R:\', 'FAT32'), ('S:\', 'exFAT')) {
        $is = [IO.DriveInfo]::new($volume[0]).DriveFormat
        "$($volume[0]) is $is"
        if ($is -ne $volume[1]) { throw "$($volume[0]) is not $($volume[1])" }
    }
} else {
    if (Test-Path $folder) { Remove-Item -Recurse -Force $folder }
    if (Test-Path $disk) {
        Invoke-Diskpart @("select vdisk file=`"$disk`"", 'detach vdisk')
        Remove-Item $disk
    }
}
