# Build chorus-core for the web: wasm + JS/TS bindings into web/src/lib/core/pkg.
#
#   pwsh scripts/build-web-core.ps1 [-Debug]
#
# Run npm ci in web/ first for Binaryen.
# Needs: Rust target wasm32-unknown-unknown and wasm-bindgen-cli at the SAME version as the
# wasm-bindgen crate (`cargo install wasm-bindgen-cli --version 0.2.128 --locked`).
param([switch]$Debug)
$ErrorActionPreference = 'Stop'
if (-not $env:CARGO_TARGET_DIR -and (Test-Path 'F:\DunBuild\chorus-target')) {
    $env:CARGO_TARGET_DIR = 'F:\DunBuild\chorus-target'
}
$buildArgs = @(if ($Debug) { '--debug' })
node (Join-Path $PSScriptRoot '../web/build-core.mjs') @buildArgs
if ($LASTEXITCODE) { throw 'web core build failed' }
