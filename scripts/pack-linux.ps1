# Pack Chorus for a Linux server (deploy/linux/README.txt): a static x86_64 chorus-server built in
# Docker under WSL, the web app, the Android update files, install.sh, and optionally a snapshot of
# this PC's data to import.
#
#   pwsh scripts/pack-linux.ps1              # program only (updates an existing server)
#   pwsh scripts/pack-linux.ps1 -WithData    # plus a verified snapshot of the PC's Chorus data
#   pwsh scripts/pack-linux.ps1 -NoBuild     # reuse the last Linux build and web bundle
#   pwsh scripts/pack-linux.ps1 -ServerOnly  # only build and stamp the Linux program (a fallback, docs/OPS.md)
#
# Every build is stamped with its commit, and -NoBuild packs only what was built from HEAD (docs/OPS.md section 9,
# "Stamps"). To pack something else on purpose, name it:
#   -WebCommit <sha>         the web bundle is from this commit
#   -ServerCommit <sha>      the Linux program is from this commit
#   -Server <file>           pack this Linux program, with the stamp beside it, not the last one built
#   -AndroidVersion 0.1.<n>  refuse any other staged Android app
#   -AllowDirty              stamp, or pack, a build of uncommitted changes
#
# Output: <Out>\chorus-linux-<version>.tar.gz. Copy it to the server, then:
#   tar xzf chorus-linux-*.tar.gz && cd chorus && sudo bash install.sh --domain chorus.example.org [--import]
param(
    [switch]$WithData,
    [switch]$NoBuild,
    [switch]$ServerOnly,
    [switch]$AllowDirty,
    # also return the finished bundle as a file object (deploy-linux.ps1)
    [switch]$PassThru,
    [string]$Out = 'F:\DunBuild\chorus-linux',
    [string]$Image = 'rust:1.98-bookworm',
    [string]$Distro = 'Ubuntu',
    [string]$PcInstall = (Join-Path $env:USERPROFILE 'selfhost\chorus'),
    [ValidatePattern('^[0-9a-fA-F]{7,40}$')][string]$WebCommit,
    [ValidatePattern('^[0-9a-fA-F]{7,40}$')][string]$ServerCommit,
    [string]$Server,
    [string]$AndroidVersion
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$dist = Join-Path $root 'web\dist'
$infoPath = Join-Path $dist 'build-info.json'
. (Join-Path $PSScriptRoot 'build-stamp.ps1')
if (-not $NoBuild -and ($WebCommit -or $ServerCommit -or $Server)) {
    throw '-WebCommit, -ServerCommit and -Server name something already built: use them with -NoBuild'
}
if ($ServerOnly -and ($NoBuild -or $WithData -or $AndroidVersion)) { throw '-ServerOnly only builds the Linux program' }
# Only a build is stamped, so only a build needs a clean checkout.
$source = Get-BuildSource $root -AllowDirty:($AllowDirty -or $NoBuild)
$commit = $source.commit

function Resolve-Commit([string]$Option, [string]$Sha) {
    if (-not $Sha) { return $commit }
    $full = git -C $root rev-parse --verify "$Sha^{commit}"
    if ($LASTEXITCODE) { throw "Unknown or ambiguous $Option $Sha" }
    $full
}
$webExpected = Resolve-Commit '-WebCommit' $WebCommit
$serverExpected = Resolve-Commit '-ServerCommit' $ServerCommit

# Refuses a build that isn't from $Expected. Without a stamp only an explicit $Option lets it through.
function Confirm-Build([string]$What, [string]$StampPath, [string]$Expected, [string]$Option, [bool]$Named, [string]$File) {
    $stamp = Read-BuildStamp $StampPath
    if (-not $stamp) {
        if (-not $Named) { throw "Missing $StampPath. Rebuild, or specify $Option <sha> for a $What you have checked yourself." }
        Write-Warning "No stamp for the $What. Trusting explicit $Option $Expected (packing $commit)."
        return
    }
    Write-Host "== $What $($stamp.commit) built $($stamp.builtAt) (packing $commit)"
    if ($File -and $stamp.sha256 -ne (Get-Sha256 $File)) {
        throw "$StampPath is not about this ${What}: the sha256 differs. Rebuild it."
    }
    if ($stamp.commit -ne $Expected) {
        throw "The $What is from the wrong commit (expected $Expected). Rebuild, or specify its $Option."
    }
    if ($stamp.dirty -and -not $AllowDirty) {
        throw "The $What was built with uncommitted changes. Rebuild it, or pass -AllowDirty."
    }
}

function ToWsl([string]$p) {
    $full = [IO.Path]::GetFullPath($p)
    '/mnt/' + $full.Substring(0, 1).ToLower() + $full.Substring(2).Replace('\', '/')
}

$target = Join-Path $Out 'target'
$registry = Join-Path $Out 'cargo-registry'
New-Item -ItemType Directory -Force $Out, $target, $registry | Out-Null
$bin = Join-Path $target 'x86_64-unknown-linux-musl\release\chorus-server'
if ($Server) { $bin = (Resolve-Path -LiteralPath $Server).ProviderPath }
$binStamp = "$bin.build-info.json"

if (-not $NoBuild) {
    if (-not $ServerOnly) {
        Write-Host '== web app' -ForegroundColor Cyan
        & (Join-Path $PSScriptRoot 'build-web-core.ps1')
        Push-Location (Join-Path $root 'web')
        try {
            # a build that fails must not leave the last stamp behind
            Remove-Item -LiteralPath $infoPath -ErrorAction Ignore
            npm run build
            if ($LASTEXITCODE) { throw 'web build failed' }
            Write-BuildStamp $infoPath $source $root -AllowDirty:$AllowDirty
        } finally { Pop-Location }
    }

    Write-Host "== Linux server ($Image in WSL $Distro)" -ForegroundColor Cyan
    $run = @(
        '-d', $Distro, '--', 'docker', 'run', '--rm',
        '-v', "$(ToWsl $root):/src:ro",
        '-v', "$(ToWsl $target):/target",
        '-v', "$(ToWsl $registry):/usr/local/cargo/registry",
        '-e', 'CARGO_TARGET_DIR=/target',
        $Image, 'bash', '/src/scripts/build-linux.sh'
    )
    Remove-Item -LiteralPath $binStamp -ErrorAction Ignore
    & wsl.exe @run
    if ($LASTEXITCODE) { throw 'Linux build failed' }
    if (-not (Test-Path $bin)) { throw "the Linux build left nothing at $bin" }
    Write-BuildStamp $binStamp $source $root $bin -AllowDirty:$AllowDirty
}
if ($ServerOnly) {
    Write-Host "== $bin" -ForegroundColor Green
    Write-Host "   from $commit, sha256 $(Get-Sha256 $bin)"
    Write-Host '   The next build replaces it. To keep it, copy it together with its .build-info.json.'
    return
}
if (-not (Test-Path $bin)) { throw "no Linux build at $bin (run without -NoBuild)" }
if (-not (Test-Path (Join-Path $dist 'index.html'))) { throw "no web build in $dist (run without -NoBuild)" }
Confirm-Build 'web bundle' $infoPath $webExpected '-WebCommit' ([bool]$WebCommit)
# the name to compare with what a browser loads
$entry = [regex]::Match((Get-Content -LiteralPath (Join-Path $dist 'index.html') -Raw), 'app-[\w-]+\.js').Value
Write-Host "   script $(if ($entry) { $entry } else { 'unknown: index.html names no app-*.js' })"
Confirm-Build 'Linux program' $binStamp $serverExpected '-ServerCommit' ([bool]$ServerCommit) $bin
Write-Host "   sha256 $(Get-Sha256 $bin)"

$android = Join-Path $PcInstall 'app\android'
$hasAndroid = Test-Path (Join-Path $android 'chorus.json')
if ($hasAndroid) {
    $problems = @()
    $apk = Join-Path $android 'chorus.apk'
    $sha = if (Test-Path $apk) { Get-Sha256 $apk } else { $problems += 'there is no chorus.apk'; 'none' }
    $version = 'unknown'
    try {
        $manifest = Get-Content (Join-Path $android 'chorus.json') -Raw | ConvertFrom-Json
        $version = $manifest.version_name
        if ($manifest.sha256 -ne $sha) { $problems += 'chorus.json gives another sha256, so phones would refuse the app' }
    } catch { $problems += "chorus.json can't be read: $_" }
    $origin = 'commit not recorded'
    try {
        $stamp = Read-BuildStamp (Join-Path $android 'build-info.json')
        if ($stamp -and $stamp.sha256 -eq $sha) {
            $origin = "from $($stamp.commit)$(if ($stamp.dirty) { ' with uncommitted changes' })"
        } elseif ($stamp) { $problems += 'its build-info.json is about another APK' }
    } catch { $problems += "$_" }
    if ($AndroidVersion -and $version -ne $AndroidVersion) { $problems += "expected $AndroidVersion" }
    Write-Host "== Android $version, $origin"
    Write-Host "   sha256 $sha"
    if ($problems) {
        $text = "The staged Android app in ${android}: $($problems -join '; ')"
        if ($AndroidVersion) { throw $text }
        Write-Warning $text
    }
} elseif ($AndroidVersion) {
    throw "No Android update files in $android (expected $AndroidVersion)"
}

Write-Host '== bundle' -ForegroundColor Cyan
$stage = Join-Path $Out 'chorus'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
$app = Join-Path $stage 'app'
New-Item -ItemType Directory -Force $app | Out-Null
Copy-Item $bin (Join-Path $app 'chorus-server')
if (Test-Path -LiteralPath $binStamp) { Copy-Item -LiteralPath $binStamp (Join-Path $app 'chorus-server.build-info.json') }
Copy-Item -Recurse $dist (Join-Path $app 'web')
if ($hasAndroid) {
    Copy-Item -Recurse $android (Join-Path $app 'android')
} else {
    Write-Host "   (no Android update files in $android; in-app updates stay off until deploy.ps1 -Android)" -ForegroundColor DarkGray
}
Copy-Item (Join-Path $root 'deploy\linux\install.sh') $stage
Copy-Item (Join-Path $root 'deploy\linux\README.txt') $stage
Copy-Item -Recurse (Join-Path $root 'deploy\linux\files') (Join-Path $stage 'files')

if ($WithData) {
    Write-Host '== data snapshot' -ForegroundColor Cyan
    $exe = Join-Path $PcInstall 'app\chorus-server.exe'
    $toml = Join-Path $PcInstall 'chorus.toml'
    if (-not (Test-Path $exe)) { throw "no PC install at $PcInstall" }
    $svc = Get-Service Chorus -ErrorAction SilentlyContinue
    if ($svc -and $svc.Status -eq 'Running') {
        Write-Host '   The PC server is still running. That is fine for a rehearsal: the import bumps the epoch,' -ForegroundColor Yellow
        Write-Host '   so devices re-send anything newer. For the real move, stop it first (Services app: Chorus > Stop).' -ForegroundColor Yellow
    }
    & $exe --config $toml backup --to (Join-Path $stage 'import')
    if ($LASTEXITCODE) { throw 'snapshot failed' }
}
# shell scripts must reach Linux with LF endings, whatever git's checkout did
foreach ($sh in @((Join-Path $stage 'install.sh'))) {
    $text = [IO.File]::ReadAllText($sh).Replace("`r`n", "`n")
    [IO.File]::WriteAllText($sh, $text, [Text.UTF8Encoding]::new($false))
}

$version = (git -C $root describe --always --dirty 2>$null)
if (-not $version) { $version = Get-Date -Format 'yyyyMMdd-HHmm' }
# a fallback doesn't take the release bundle's name
if ($serverExpected -ne $commit) { $version += "-server-$($serverExpected.Substring(0, 8))" }
$tar = Join-Path $Out "chorus-linux-$version.tar.gz"
if (Test-Path $tar) { Remove-Item $tar }
# Windows' own tar: Git's tar, first on a Git Bash PATH, reads F:\... as a remote host
& (Join-Path $env:SystemRoot 'System32\tar.exe') -czf $tar -C $Out chorus
if ($LASTEXITCODE) { throw 'tar failed' }
if ($WithData) {
    # The staging copy in the unpacked bundle directory is plaintext of the whole database (Astra
    # R6-14, data_locations "installer packing stage"): the bundle now holds it, so the stage goes.
    Remove-Item -Recurse -Force (Join-Path $stage 'import')
    Write-Host '   The bundle holds a plaintext snapshot of the data. Keep it somewhere only you can' -ForegroundColor Yellow
    Write-Host '   read, delete it after the import, and delete import/ from the unpacked bundle on the server.' -ForegroundColor Yellow
}
Write-Host ("== {0} ({1:N1} MB)" -f $tar, ((Get-Item $tar).Length / 1MB)) -ForegroundColor Green
Write-Host '   On the server: tar xzf <file> && cd chorus && sudo bash install.sh --domain <domain> [--import]'
if ($PassThru) { Get-Item -LiteralPath $tar }
