# Build stamps: what a built file says about itself (docs/OPS.md section 9, "Stamps"). Dot-source this file.
# deploy.ps1 writes them for the APK, pack-linux.ps1 for the web bundle and the Linux program, and packing checks them.

# The commit that something built now comes from. A checkout with changes has none, unless -AllowDirty.
function Get-BuildSource([string]$Root, [switch]$AllowDirty) {
    $commit = git -C $Root rev-parse --verify HEAD
    if ($LASTEXITCODE) { throw 'Cannot identify the checkout commit' }
    $changes = @(git -C $Root status --porcelain)
    if ($LASTEXITCODE) { throw 'Cannot tell whether the checkout is clean' }
    if ($changes -and -not $AllowDirty) {
        $list = ($changes | Select-Object -First 10) -join "`n  "
        throw "The checkout has uncommitted changes, so a build can't be stamped with $commit. Commit them, or pass -AllowDirty.`n  $list"
    }
    [pscustomobject]@{ commit = $commit; dirty = $changes.Count -gt 0 }
}

# Call it right after the build. $Source is Get-BuildSource from before it: the checkout must not have moved meanwhile.
function Write-BuildStamp([string]$Path, $Source, [string]$Root, [string]$File, [switch]$AllowDirty) {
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
    $stamp | ConvertTo-Json | Set-Content -LiteralPath $Path -Encoding utf8
}

# The stamp, or nothing when there is none. One that says too little is an error.
function Read-BuildStamp([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return }
    $stamp = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    if ($stamp.commit -isnot [string] -or -not $stamp.builtAt) { throw "Invalid build stamp $Path" }
    $stamp
}

function Get-Sha256([string]$File) { (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLower() }
