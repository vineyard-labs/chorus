# Build Chorus and copy it into the self-hosting folder (default ~\selfhost\chorus).
#
#   pwsh scripts/deploy.ps1            build (release) + copy
#   pwsh scripts/deploy.ps1 -NoBuild   copy the existing build only (an APK only with its stamp)
#   pwsh scripts/deploy.ps1 -Android   also build and publish the Android app for in-app updates
#   pwsh scripts/deploy.ps1 -AndroidOnly   only build and publish the Android app; the server and
#                                          web app keep running untouched
#   -AllowDirty   build or publish an Android app with uncommitted changes in it
#
# Target layout (docs/OPS.md §1):
#   app\chorus-server.exe   the server (a running one is renamed aside; it notices and exits,
#                           and the service starts the new one — no admin needed per deploy)
#   app\web\                the built PWA, served straight from disk
#   app\android\            chorus.apk + chorus.json (version, sha256) for in-app updates, and build-info.json
#                           (the commit the APK was built from, for pack-linux.ps1)
#   data\                   database, blobs — never touched by deploys
#   install.cmd             one-time service + Caddy setup (double-click; asks for admin)
param([switch]$NoBuild, [switch]$Android, [switch]$AndroidOnly, [switch]$AllowDirty, [string]$Target = (Join-Path $HOME 'selfhost\chorus'))
$ErrorActionPreference = 'Stop'
# chorus.vayne.garden moved to ns2-up-net-nz (D-094); this only updates the PC's fallback copy
if (-not $AndroidOnly) {
    Write-Host 'Note: the live server is on ns2-up-net-nz now; deploy it with scripts/deploy-linux.ps1. This updates the PC copy.' -ForegroundColor Yellow
}
if ($AndroidOnly) { $Android = $true }
$root = Split-Path $PSScriptRoot -Parent
. (Join-Path $PSScriptRoot 'build-stamp.ps1')
if ($Android -and -not $NoBuild) { $source = Get-BuildSource $root -AllowDirty:$AllowDirty }

# Build off the small C: drive when the F: build area exists (C: filling up made a deploy stop
# before copying anything). Its own target dir: a dev server running from another one locks it.
if (Test-Path 'F:\DunBuild') {
    if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = 'F:\DunBuild\chorus-target-deploy' }
    if (-not $env:CHORUS_GRADLE_BUILD_DIR) { $env:CHORUS_GRADLE_BUILD_DIR = 'F:\DunBuild\chorus-gradle-deploy' }
    if (-not $env:GRADLE_USER_HOME) { $env:GRADLE_USER_HOME = 'F:\DunBuild\gradle' }
    $env:CARGO_INCREMENTAL = '0'
    Write-Host "Building in $env:CARGO_TARGET_DIR"
}

# Build everything before copying anything, so a failed build leaves the live copy untouched
# (a web app newer than its server can call routes the server doesn't have yet).
if (-not $NoBuild) {
    Push-Location $root
    try {
        if (-not $AndroidOnly) {
            cargo build --release -p chorus-server
            if ($LASTEXITCODE) { throw 'server build failed' }
            & (Join-Path $PSScriptRoot 'build-web-core.ps1')
            Push-Location web
            try {
                npm run build
                if ($LASTEXITCODE) { throw 'web build failed' }
            } finally { Pop-Location }
        }
        if ($Android) {
            # AGP needs Java 11+; the machine JAVA_HOME may be an old Java 8 JRE, so prefer Studio's JBR
            $jbr = 'C:\Program Files\Android\Android Studio\jbr'
            if (Test-Path "$jbr\bin\java.exe") { $env:JAVA_HOME = $jbr }
            elseif (-not $env:JAVA_HOME -or -not (Test-Path "$env:JAVA_HOME\bin\java.exe")) { throw 'no JDK found: install Android Studio or set JAVA_HOME to a Java 17+ JDK' }
            if (-not $env:GRADLE_USER_HOME) { $env:GRADLE_USER_HOME = 'F:\DunBuild\gradle' }
            & (Join-Path $PSScriptRoot 'build-android-core.ps1')
            Push-Location android
            try {
                .\gradlew.bat assembleRelease --offline --console=plain -q
                if ($LASTEXITCODE) { throw 'android build failed' }
            } finally { Pop-Location }
        }
    } finally { Pop-Location }
}

# Check every input exists before copying (a -NoBuild run may lack one).
# Honour CARGO_TARGET_DIR: builds may live off the small C: drive (see NOTES).
$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$serverExe = Join-Path $targetRoot 'release\chorus-server.exe'
if (-not $AndroidOnly) {
    if (-not (Test-Path $serverExe)) { throw "no server build at $serverExe" }
    if (-not (Test-Path (Join-Path $root 'web\dist\index.html'))) { throw 'no web build in web\dist' }
}
if ($Android) {
    $outRoot = if ($env:CHORUS_GRADLE_BUILD_DIR) { Join-Path $env:CHORUS_GRADLE_BUILD_DIR 'app' } else { Join-Path $root 'android\app\build' }
    $apkFolder = Join-Path $outRoot 'outputs\apk\release'
    $apk = Get-ReleaseApk $apkFolder
    $identity = Get-ApkIdentity $apk
    # The stamp lies beside the built APK, so -NoBuild still knows where that one came from.
    $apkStamp = Join-Path $apkFolder 'build-info.json'
    if (-not $NoBuild) { Write-BuildStamp $apkStamp $source $root $apk $identity -AllowDirty:$AllowDirty }
    $stamp = Read-BuildStamp $apkStamp apk
    if (-not $stamp) { throw "No stamp for ${apk}, so nothing says what it was built from. Build it again." }
    if (-not (Test-ApkStamp $stamp $apk $identity)) { throw "$apkStamp is about another APK. Build it again." }
    if ($stamp.dirty -and -not $AllowDirty) { throw "$apk was built with uncommitted changes. Build it again, or pass -AllowDirty." }
    $count = Get-CommitCount $root $stamp.commit
    if ($identity.versionCode -ne $count -or $identity.versionName -cne "0.1.$count") {
        throw "$apk says $($identity.versionName) ($($identity.versionCode)), but its commit $($stamp.commit) is 0.1.$count"
    }
}

$app = Join-Path $Target 'app'
New-Item -ItemType Directory -Force $app, (Join-Path $Target 'data') | Out-Null

if (-not $AndroidOnly) {
    # Web first (served from disk; open pages keep working).
    $web = Join-Path $app 'web'
    if (Test-Path $web) { Remove-Item -Recurse -Force $web }
    Copy-Item -Recurse (Join-Path $root 'web\dist') $web

    # Deploy scripts
    foreach ($f in 'install.ps1', 'install.cmd', 'check.cmd', 'README.txt') {
        Copy-Item (Join-Path $root "deploy\$f") (Join-Path $Target $f) -Force
    }
}

# Android: phones on the tailnet offer this the next time Chorus opens (and check every 12 h on Wi-Fi)
if ($Android) {
    # Made complete beside the one that is there, then put in its place whole: an interruption never leaves a mixture.
    $dir = Join-Path $app 'android'
    $new = "$dir.new"
    $old = "$dir.old"
    if (Test-Path -LiteralPath $new) { Remove-Item -Recurse -Force -LiteralPath $new }
    New-Item -ItemType Directory $new | Out-Null
    Copy-Item -LiteralPath $apk (Join-Path $new 'chorus.apk')
    Copy-Item -LiteralPath $apkStamp (Join-Path $new 'build-info.json')
    if ((Get-Sha256 (Join-Path $new 'chorus.apk')) -cne $stamp.sha256) { throw "$apk changed while it was copied" }
    $meta = [ordered]@{
        version_code = $identity.versionCode
        version_name = $identity.versionName
        sha256 = $stamp.sha256
        size = (Get-Item -LiteralPath (Join-Path $new 'chorus.apk')).Length
        # the update drawer's "What's new" (F10.5): up to three plain lines, none when the file is empty
        changelog = (@(Get-Content (Join-Path $root 'android\whats-new.txt') -ErrorAction SilentlyContinue |
            Where-Object { $_.Trim() -and -not $_.TrimStart().StartsWith('#') } | Select-Object -First 3) -join "`n")
    }
    [IO.File]::WriteAllText((Join-Path $new 'chorus.json'), ($meta | ConvertTo-Json))
    # the last one stays in android.old until the new one is in place
    if (Test-Path -LiteralPath $dir) {
        if (Test-Path -LiteralPath $old) { Remove-Item -Recurse -Force -LiteralPath $old }
        Rename-Item -LiteralPath $dir (Split-Path $old -Leaf)
    }
    Rename-Item -LiteralPath $new (Split-Path $dir -Leaf)
    if (Test-Path -LiteralPath $old) { Remove-Item -Recurse -Force -LiteralPath $old }
    Write-Host "Published Android $($meta.version_name) ($([math]::Round($meta.size / 1MB, 1)) MB)."
}

if ($AndroidOnly) { return }

# Server last. Windows lets us rename a running exe; the server sees its binary change and exits.
$exe = Join-Path $app 'chorus-server.exe'
$old = Join-Path $app 'chorus-server.old.exe'
if (Test-Path $old) { Remove-Item $old -Force -ErrorAction SilentlyContinue }
if (Test-Path $exe) { Rename-Item $exe 'chorus-server.old.exe' }
Copy-Item $serverExe $exe

$up = $false
foreach ($i in 1..20) {
    Start-Sleep -Milliseconds 500
    try { $s = Invoke-RestMethod 'http://127.0.0.1:5250/api/v1/server' -TimeoutSec 2; $up = $true; break } catch { }
}
if ($up) { Write-Host "Deployed; server $($s.version) is answering." -ForegroundColor Green }
else { Write-Host "Copied to $Target. If the service isn't installed yet, run $Target\install.cmd." -ForegroundColor Yellow }
