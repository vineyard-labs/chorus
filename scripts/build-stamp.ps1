# Build stamps: what a built file says about itself (docs/OPS.md section 9, "Stamps"). Dot-source this file.
# deploy.ps1 writes them for the APK, pack-linux.ps1 for the web bundle and the Linux program, and packing checks them.
# Also here: what an APK itself says it is, and the lock that packing and deploying share.

# The commit that something built now comes from. A checkout with changes has none, unless -AllowDirty.
function Get-BuildSource([string]$Root, [switch]$AllowDirty) {
    $commit = git -C $Root rev-parse --verify HEAD
    if ($LASTEXITCODE) { throw 'Cannot identify the checkout commit' }
    # said here, because the user's own git settings may leave untracked files out
    $changes = @(git -C $Root status --porcelain --untracked-files=normal)
    if ($LASTEXITCODE) { throw 'Cannot tell whether the checkout is clean' }
    if ($changes -and -not $AllowDirty) {
        $list = ($changes | Select-Object -First 10) -join "`n  "
        throw "The checkout has uncommitted changes, so a build can't be stamped with $commit. Commit them, or pass -AllowDirty.`n  $list"
    }
    [pscustomobject]@{ commit = $commit; dirty = $changes.Count -gt 0 }
}

# The app's version number: how many commits lead to $Commit (android/app/build.gradle.kts counts the same way).
function Get-CommitCount([string]$Root, [string]$Commit) {
    $count = git -C $Root rev-list --count $Commit
    if ($LASTEXITCODE -or "$count" -notmatch '^[1-9]\d*\z') { throw "Cannot count the commits up to $Commit; is it in this checkout?" }
    [long]$count
}

# Call it right after the build. $Source is Get-BuildSource from before it: the checkout must not have moved meanwhile.
# $Apk is Get-ApkIdentity of an APK.
function Write-BuildStamp([string]$Path, $Source, [string]$Root, [string]$File, $Apk, [switch]$AllowDirty) {
    $now = Get-BuildSource $Root -AllowDirty:$AllowDirty
    if ($now.commit -ne $Source.commit) {
        throw "The checkout moved from $($Source.commit) to $($now.commit) during the build; build again"
    }
    $stamp = [ordered]@{
        commit = $Source.commit
        dirty = $Source.dirty -or $now.dirty
        builtAt = [DateTime]::UtcNow.ToString('o')
    }
    if ($File) { $stamp.sha256 = Get-Sha256 $File }
    if ($Apk) { $stamp.versionCode = $Apk.versionCode; $stamp.versionName = $Apk.versionName }
    $stamp | ConvertTo-Json | Set-Content -LiteralPath $Path -Encoding utf8
}

# A list is refused: its .commit would be that of whatever it holds. (`-is [pscustomobject]` is also true of a list.)
function Read-JsonObject([string]$Path) {
    $value = try { Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json -NoEnumerate } catch { throw "Can't use ${Path}: $_" }
    if ($null -eq $value -or $value.GetType().Name -cne 'PSCustomObject') { throw "Can't use ${Path}: not an object" }
    $value
}

# The stamp, or nothing when there is none. A field that is missing or of another type is an error: PowerShell would
# compare it in a way that passes (`true -ne <any text>` is false).
function Read-BuildStamp([string]$Path, [ValidateSet('web', 'file', 'apk')][string]$Kind) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $stamp = Read-JsonObject $Path
    $wrong = @(
        if ($stamp.commit -isnot [string] -or $stamp.commit -cnotmatch '^[0-9a-f]{40}\z') { 'commit' }
        if ($stamp.builtAt -isnot [DateTime]) { 'builtAt' }
        # web stamps from before 2027-01-02 don't say it
        $legacy = $Kind -eq 'web' -and -not $stamp.PSObject.Properties['dirty']
        if ($stamp.dirty -isnot [bool] -and -not $legacy) { 'dirty' }
        if ($Kind -ne 'web' -and ($stamp.sha256 -isnot [string] -or $stamp.sha256 -cnotmatch '^[0-9a-f]{64}\z')) { 'sha256' }
        if ($Kind -eq 'apk') {
            if ($stamp.versionCode -isnot [long]) { 'versionCode' }
            if ($stamp.versionName -isnot [string]) { 'versionName' }
        }
    )
    if ($wrong) { throw "Invalid build stamp ${Path}: $($wrong -join ', ')" }
    $stamp
}

# Before a build, so that one that fails leaves no stamp behind. Only "there is none" is fine.
function Remove-BuildStamp([string]$Path) {
    if (Test-Path -LiteralPath $Path) { Remove-Item -LiteralPath $Path -Force -ErrorAction Stop }
}

function Get-Sha256([string]$File) { (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLower() }

# Equal, and of the same type: for values out of a JSON file.
function Test-Same($Value, $Expected) { $null -ne $Expected -and $Value -is $Expected.GetType() -and $Value -ceq $Expected }

# The one APK that Gradle says its release build made.
function Get-ReleaseApk([string]$Folder) {
    $list = Join-Path $Folder 'output-metadata.json'
    if (-not (Test-Path -LiteralPath $list)) { throw "No release APK in $Folder (Gradle's output-metadata.json is missing)" }
    $output = Read-JsonObject $list
    $names = @($output.elements.outputFile)
    if ($output.variantName -cne 'release' -or $names.Count -ne 1 -or $names[0] -isnot [string] -or $names[0] -cnotmatch '^[\w.-]+\.apk\z') {
        throw "$list doesn't name exactly one release APK"
    }
    $found = @(Get-ChildItem -LiteralPath $Folder -File | Where-Object Extension -eq '.apk' | ForEach-Object Name)
    if ($found.Count -ne 1 -or $found[0] -ne $names[0]) {
        throw "Gradle names $($names[0]), but $Folder holds: $($found -join ', '). Delete what is left over, or build again."
    }
    Join-Path $Folder $names[0]
}

function Find-Aapt2 {
    foreach ($sdk in $env:ANDROID_HOME, $env:ANDROID_SDK_ROOT, (Join-Path $env:LOCALAPPDATA 'Android\Sdk')) {
        if (-not $sdk) { continue }
        $tool = Get-ChildItem -Path (Join-Path $sdk 'build-tools\*\aapt2.exe') -ErrorAction Ignore |
            Sort-Object { [version]($_.Directory.Name -replace '[^\d.].*$', '') } | Select-Object -Last 1
        if ($tool) { return $tool.FullName }
    }
    throw "No aapt2 in the Android SDK's build-tools, so an APK's version can't be read. Set ANDROID_HOME."
}

# The version inside the APK, which is what a phone goes by.
function Get-ApkIdentity([string]$Apk) {
    $lines = @(& (Find-Aapt2) dump badging $Apk)
    if ($LASTEXITCODE -or "$($lines[0])" -cnotmatch "^package: name='garden\.vayne\.chorus' versionCode='([1-9]\d*)' versionName='([^']+)'") {
        throw "$Apk isn't a Chorus app that aapt2 can read"
    }
    [pscustomobject]@{ versionCode = [long]$Matches[1]; versionName = $Matches[2] }
}

# Whether a stamp is about this very APK.
function Test-ApkStamp($Stamp, [string]$Apk, $Identity) {
    $Stamp.sha256 -ceq (Get-Sha256 $Apk) -and $Stamp.versionCode -eq $Identity.versionCode -and $Stamp.versionName -ceq $Identity.versionName
}

# One pack or deploy at a time on this PC, whatever their output folders: they share web/dist, the staged Android app
# and the paths on the server. Windows lets go of the lock when its process ends, however it ends. The caller
# disposes of what this returns.
function Lock-Packing {
    $folder = Join-Path $env:LOCALAPPDATA 'Chorus'
    New-Item -ItemType Directory -Force $folder | Out-Null
    $path = Join-Path $folder 'pack.lock'
    try { $lock = [IO.File]::Open($path, 'OpenOrCreate', 'ReadWrite', 'Read') } catch [IO.IOException] {
        $by = 'it does not say which'
        try {
            $reader = [IO.StreamReader]::new([IO.File]::Open($path, 'Open', 'Read', 'ReadWrite'))
            try { $by = $reader.ReadToEnd() } finally { $reader.Dispose() }
        } catch [IO.IOException] { }
        throw "Another pack or deploy is running on this PC ($by). Run this again when it is done."
    }
    $lock.SetLength(0)
    $lock.Write([Text.Encoding]::UTF8.GetBytes("process $PID, $(Get-Date -Format 'yyyy-MM-dd HH:mm')"))
    $lock.Flush()
    $lock
}
