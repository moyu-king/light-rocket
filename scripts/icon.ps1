$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root 'src-tauri\icons'
$source = Join-Path $dir 'light-rocket.svg'
$icon = Join-Path $dir 'icon.ico'

if (!(Test-Path -LiteralPath $source)) {
    throw "Missing icon source: $source"
}

# Generated icon files are committed with the source tree. Regenerate them
# when the local Tauri CLI is already installed, while keeping clean checkouts
# buildable before dependencies have been installed.
$tauri = Join-Path $root 'node_modules\.bin\tauri.cmd'
if (Test-Path -LiteralPath $tauri) {
    & $tauri icon $source --output $dir
    if ($LASTEXITCODE -ne 0) { throw 'Icon generation failed' }

    # Render the extra Windows tray sizes directly from the vector master.
    & $tauri icon $source --output $dir --png 16 --png 20 --png 24 --png 28 --png 40 --png 48
    if ($LASTEXITCODE -ne 0) { throw 'Tray icon generation failed' }
}

if (!(Test-Path -LiteralPath $icon)) {
    throw "Missing generated icon: $icon"
}
