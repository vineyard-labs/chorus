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
#   -AndroidVersion 0.1.<n>  refuse any other staged Android app, and one without a fitting stamp
#   -ApkSha256 <hex>         refuse any other staged APK: two builds can have the same version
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
    # the lock that deploy-linux.ps1 already holds
    [IO.FileStream]$Lock,
    [string]$Out = 'F:\DunBuild\chorus-linux',
    [string]$Image = 'rust:1.98-bookworm',
    [string]$Distro = 'Ubuntu',
    [string]$PcInstall = (Join-Path $env:USERPROFILE 'selfhost\chorus'),
    [ValidatePattern('^[0-9a-fA-F]{7,40}$')][string]$WebCommit,
    [ValidatePattern('^[0-9a-fA-F]{7,40}$')][string]$ServerCommit,
    # an empty value, out of a variable that isn't set, must not mean "not given"
    [ValidateNotNullOrEmpty()][string]$Server,
    [ValidatePattern('^0\.1\.[1-9]\d*$')][string]$AndroidVersion,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ApkSha256
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$dist = Join-Path $root 'web\dist'
$infoPath = Join-Path $dist 'build-info.json'
. (Join-Path $PSScriptRoot 'build-stamp.ps1')
if (-not $NoBuild -and ($WebCommit -or $ServerCommit -or $Server)) {
    throw '-WebCommit, -ServerCommit and -Server name something already built: use them with -NoBuild'
}
if ($ServerOnly -and ($NoBuild -or $WithData -or $AndroidVersion -or $ApkSha256)) { throw '-ServerOnly only builds the Linux program' }
if ([WildcardPattern]::ContainsWildcardCharacters($Out)) { throw "-Out may not hold [ ] * or ?: $Out" }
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
    $stamp = Read-BuildStamp $StampPath $(if ($File) { 'file' } else { 'web' })
    if (-not $stamp) {
        if (-not $Named) { throw "Missing $StampPath. Rebuild, or specify $Option <sha> for a $What you have checked yourself." }
        Write-Warning "No stamp for the $What. Trusting explicit $Option $Expected (packing $commit)."
        return
    }
    Write-Host "== $What $($stamp.commit) built $($stamp.builtAt) (packing $commit)"
    if ($File -and $stamp.sha256 -cne (Get-Sha256 $File)) {
        throw "$StampPath is not about this ${What}: the sha256 differs. Rebuild it."
    }
    if ($stamp.commit -cne $Expected) {
        throw "The $What is from the wrong commit (expected $Expected). Rebuild, or specify its $Option."
    }
    if ($stamp.dirty -and -not $AllowDirty) {
        throw "The $What was built with uncommitted changes. Rebuild it, or pass -AllowDirty."
    }
}

# The staged Android app: its files must belong together, and be the one that was asked for. Only an app from before there
# were stamps may lack one, and not with -AndroidVersion.
function Confirm-Android([string]$Folder) {
    $apk = Join-Path $Folder 'chorus.apk'
    foreach ($name in 'chorus.apk', 'chorus.json') {
        if (-not (Test-Path -LiteralPath (Join-Path $Folder $name))) { throw "The staged Android app ($PcInstall) has no $name. Publish it again." }
    }
    $real = Get-ApkIdentity $apk
    $sha = Get-Sha256 $apk
    $stamp = Read-BuildStamp (Join-Path $Folder 'build-info.json') apk
    $origin = if ($stamp) { "from $($stamp.commit)" } else { 'commit not recorded' }
    Write-Host "== Android $($real.versionName), $origin"
    Write-Host "   sha256 $sha"
    if ($stamp.dirty -and -not $AllowDirty) {
        throw 'The staged Android app was built with uncommitted changes. Rebuild it, or pass -AllowDirty.'
    }
    $problems = @(
        # what phones are told about it
        try { $told = Read-JsonObject (Join-Path $Folder 'chorus.json') } catch { "chorus.json can't be read" }
        $facts = @{ version_code = $real.versionCode; version_name = $real.versionName; sha256 = $sha; size = (Get-Item -LiteralPath $apk).Length }
        foreach ($name in $facts.Keys | Sort-Object) {
            if (-not (Test-Same $told.$name $facts[$name])) { "$name in chorus.json isn't the APK's" }
        }
        if ($stamp -and -not (Test-ApkStamp $stamp $apk $real)) { 'its stamp is about another APK' }
        if ($AndroidVersion -and $real.versionName -cne $AndroidVersion) { "expected $AndroidVersion" }
        if ($AndroidVersion -and -not $stamp) { 'it has no stamp' }
        if ($ApkSha256 -and $sha -ne $ApkSha256) { "expected sha256 $ApkSha256" }
    )
    if ($problems) { throw "The staged Android app ($PcInstall): $($problems -join '; ')" }
    if (-not $stamp) { Write-Warning 'The staged Android app has no stamp, so nothing says what it was built from.' }
}

function ToWsl([string]$p) {
    $full = [IO.Path]::GetFullPath($p)
    '/mnt/' + $full.Substring(0, 1).ToLower() + $full.Substring(2).Replace('\', '/')
}

$target = Join-Path $Out 'target'
$registry = Join-Path $Out 'cargo-registry'
New-Item -ItemType Directory -Force $Out, $target, $registry | Out-Null
$mine = $null
if (-not $Lock) { $mine = Lock-Packing }
try {
    $bin = Join-Path $target 'x86_64-unknown-linux-musl\release\chorus-server'
    if ($Server) { $bin = (Resolve-Path -LiteralPath $Server).ProviderPath }
    $binStamp = "$bin.build-info.json"

    if (-not $NoBuild) {
        if (-not $ServerOnly) {
            Write-Host '== web app' -ForegroundColor Cyan
            Remove-BuildStamp $infoPath
            & (Join-Path $PSScriptRoot 'build-web-core.ps1')
            Push-Location -LiteralPath (Join-Path $root 'web')
            try {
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
        Remove-BuildStamp $binStamp
        & wsl.exe @run
        if ($LASTEXITCODE) { throw 'Linux build failed' }
        if (-not (Test-Path -LiteralPath $bin)) { throw "the Linux build left nothing at $bin" }
        Write-BuildStamp $binStamp $source $root $bin -AllowDirty:$AllowDirty
    }
    if ($ServerOnly) {
        Write-Host "== $bin" -ForegroundColor Green
        Write-Host "   from $commit, sha256 $(Get-Sha256 $bin)"
        Write-Host '   The next build replaces it. To keep it, copy it together with its .build-info.json.'
        return
    }
    if (-not (Test-Path -LiteralPath $bin)) { throw "no Linux build at $bin (run without -NoBuild)" }
    if (-not (Test-Path -LiteralPath (Join-Path $dist 'index.html'))) { throw "no web build in $dist (run without -NoBuild)" }

    # Copied first and checked afterwards, so that what was checked is what goes into the bundle.
    Write-Host '== bundle' -ForegroundColor Cyan
    $stage = Join-Path $Out 'chorus'
    if (Test-Path -LiteralPath $stage) { Remove-Item -Recurse -Force -LiteralPath $stage }
    $app = Join-Path $stage 'app'
    New-Item -ItemType Directory -Force $app | Out-Null
    $packed = Join-Path $app 'chorus-server'
    Copy-Item -LiteralPath $bin $packed
    if (Test-Path -LiteralPath $binStamp) { Copy-Item -LiteralPath $binStamp "$packed.build-info.json" }
    Copy-Item -Recurse -LiteralPath $dist (Join-Path $app 'web')
    Confirm-Build 'web bundle' (Join-Path $app 'web\build-info.json') $webExpected '-WebCommit' ([bool]$WebCommit)
    # the name to compare with what a browser loads
    $entry = [regex]::Match((Get-Content -LiteralPath (Join-Path $app 'web\index.html') -Raw), 'app-[\w-]+\.js').Value
    Write-Host "   script $(if ($entry) { $entry } else { 'unknown: index.html names no app-*.js' })"
    Confirm-Build 'Linux program' "$packed.build-info.json" $serverExpected '-ServerCommit' ([bool]$ServerCommit) $packed
    Write-Host "   sha256 $(Get-Sha256 $packed)"

    $android = Join-Path $PcInstall 'app\android'
    $parts = 'chorus.apk', 'chorus.json', 'build-info.json' | ForEach-Object { Join-Path $android $_ }
    if ($parts | Where-Object { Test-Path -LiteralPath $_ }) {
        Copy-Item -Recurse -LiteralPath $android (Join-Path $app 'android')
        Confirm-Android (Join-Path $app 'android')
    } elseif ($AndroidVersion -or $ApkSha256) {
        throw "No Android update files in $android (expected $AndroidVersion $ApkSha256)"
    } elseif (Test-Path -LiteralPath "$android.old") {
        throw "Publishing the Android app was interrupted: the one from before is in $android.old. Publish it again."
    } else {
        Write-Host "   (no Android update files in $android; in-app updates stay off until deploy.ps1 -Android)" -ForegroundColor DarkGray
    }
    Copy-Item -LiteralPath (Join-Path $root 'deploy\linux\install.sh') $stage
    Copy-Item -LiteralPath (Join-Path $root 'deploy\linux\README.txt') $stage
    Copy-Item -Recurse -LiteralPath (Join-Path $root 'deploy\linux\files') (Join-Path $stage 'files')

    if ($WithData) {
        Write-Host '== data snapshot' -ForegroundColor Cyan
        $exe = Join-Path $PcInstall 'app\chorus-server.exe'
        $toml = Join-Path $PcInstall 'chorus.toml'
        if (-not (Test-Path -LiteralPath $exe)) { throw "no PC install at $PcInstall" }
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
    if (Test-Path -LiteralPath $tar) { Remove-Item -LiteralPath $tar }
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
    Write-Host ("== {0} ({1:N1} MB)" -f $tar, ((Get-Item -LiteralPath $tar).Length / 1MB)) -ForegroundColor Green
    Write-Host '   On the server: tar xzf <file> && cd chorus && sudo bash install.sh --domain <domain> [--import]'
    if ($PassThru) { Get-Item -LiteralPath $tar }
} finally { if ($mine) { $mine.Dispose() } }
