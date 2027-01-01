# Update Chorus on the Linux server (deploy/linux, docs/OPS.md §9) from this PC: pack, copy over
# ssh, run install.sh there. Data and settings on the server stay; the service restarts.
#
#   pwsh scripts/deploy-linux.ps1              build, pack and install on root@ns2-up-net-nz
#   pwsh scripts/deploy-linux.ps1 -Android     also build and publish the Android app first, so
#                                              phones get it as an in-app update
#   pwsh scripts/deploy-linux.ps1 -NoBuild     reuse the last Linux build and web bundle
#   pwsh scripts/deploy-linux.ps1 -Remote root@other-server
#
# -WebCommit, -ServerCommit, -Server, -AndroidVersion, -ApkSha256 and -AllowDirty go to pack-linux.ps1, which explains them.
# What is sent is the bundle that this run packed; a second pack or deploy on this PC is refused until
# this one is done. Another PC is not stopped, so deploy to one server from one PC only.
# With -Android it must hold the app built just now.
#
# The Android app is staged in the PC install's app\android (deploy.ps1 -AndroidOnly) and packed
# from there, as pack-linux.ps1 always has.
param(
    [switch]$NoBuild,
    [switch]$Android,
    [string]$Remote = 'root@ns2-up-net-nz',
    [switch]$AllowDirty,
    [string]$WebCommit,
    [string]$ServerCommit,
    [string]$Server,
    [string]$AndroidVersion,
    [string]$ApkSha256,
    [string]$Out = 'F:\DunBuild\chorus-linux'
)
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot -Parent
. (Join-Path $PSScriptRoot 'build-stamp.ps1')
$lock = Lock-Packing
try {
    $packArgs = @{ Out = $Out; Lock = $lock }
    $tar = $null
    if ($Android) {
        & (Join-Path $PSScriptRoot 'deploy.ps1') -AndroidOnly -AllowDirty:$AllowDirty
        if ($LASTEXITCODE) { throw 'Android build failed' }
        if (-not $PSBoundParameters.ContainsKey('AndroidVersion')) { $packArgs.AndroidVersion = "0.1.$(Get-CommitCount $root HEAD)" }
    }
    foreach ($name in 'AllowDirty', 'WebCommit', 'ServerCommit', 'Server', 'AndroidVersion', 'ApkSha256') {
        if ($PSBoundParameters.ContainsKey($name)) { $packArgs[$name] = $PSBoundParameters[$name] }
    }
    if ($NoBuild) { $packArgs.NoBuild = $true }
    & (Join-Path $PSScriptRoot 'pack-linux.ps1') @packArgs -PassThru | ForEach-Object {
        if ($_ -is [IO.FileInfo]) { $tar = $_ } else { Write-Host $_ }
    }
    if (-not $tar) { throw 'no bundle to send' }

    Write-Host "== $($tar.Name) -> $Remote" -ForegroundColor Cyan
    scp -q $tar.FullName "${Remote}:/root/chorus-update.tar.gz"
    if ($LASTEXITCODE) { throw 'copy failed' }
    scp -q (Join-Path $PSScriptRoot 'ask-linux-bundle.sh') "${Remote}:/root/chorus-ask.sh"
    if ($LASTEXITCODE) { throw 'copy failed' }
    # Before the bundle's own install.sh, which may be older than the question: may its program use the live data (D-556)?
    $ask = 'set -e; rm -rf /root/chorus-update; mkdir /root/chorus-update; ' +
        'tar xzf /root/chorus-update.tar.gz -C /root/chorus-update; ' +
        'bash /root/chorus-ask.sh /root/chorus-update/chorus /opt/chorus/data'
    ssh $Remote $ask
    if ($LASTEXITCODE) { throw "this bundle may not be installed on $Remote (why is above); nothing was changed there" }
    # install.sh keeps the domain, the tailnet setup and the data from the last install
    $remoteScript = 'set -e; bash /root/chorus-update/chorus/install.sh; ' +
        'rm -rf /root/chorus-update /root/chorus-update.tar.gz /root/chorus-ask.sh'
    ssh $Remote $remoteScript
    if ($LASTEXITCODE) { throw "install.sh failed on $Remote (its output above says how far it got)" }
    $server = ssh $Remote 'curl -fsS http://127.0.0.1:5250/api/v1/server'
    if ($LASTEXITCODE -or -not $server) { throw "installed on $Remote, but the server there does not answer; look at journalctl -u chorus" }
    Write-Host "== running: $server" -ForegroundColor Green
} finally { $lock.Dispose() }
