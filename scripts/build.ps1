[CmdletBinding()]
param([switch]$SkipCoreDownload,[switch]$SkipBundle)
$ErrorActionPreference='Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
  & "$PSScriptRoot\icon.ps1"
  if (!$SkipCoreDownload) { & "$PSScriptRoot\prepare-core.ps1" }
  $core='src-tauri\resources\mihomo.exe'
  if (!(Test-Path -LiteralPath $core)) { throw 'Missing Mihomo' }
  $lock = Get-Content -LiteralPath 'core.lock.json' -Raw | ConvertFrom-Json
  if ($lock.exe_sha256 -ne (Get-FileHash -LiteralPath $core -Algorithm SHA256).Hash) { throw 'Core hash mismatch' }
  $geo = Get-Content -LiteralPath 'src-tauri\resources\geo-source.json' -Raw | ConvertFrom-Json
  foreach ($asset in $geo) {
    if ($asset.name -notin @('geoip.dat','geosite.dat')) { throw 'Invalid database manifest' }
    $path = Join-Path 'src-tauri\resources' $asset.name
    if ($asset.sha256 -ne (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash) { throw 'Database hash mismatch' }
  }
  if (Test-Path -LiteralPath 'pnpm-lock.yaml') { pnpm.cmd install --frozen-lockfile } else { pnpm.cmd install }
  if ($LASTEXITCODE -ne 0) { throw 'Dependencies failed' }
  pnpm.cmd run build
  if ($LASTEXITCODE -ne 0) { throw 'Frontend failed' }
  pnpm.cmd run test
  if ($LASTEXITCODE -ne 0) { throw 'Rust tests failed' }
  cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored
  if ($LASTEXITCODE -ne 0) { throw 'Loopback test failed' }
  if (!$SkipBundle) {
    pnpm.cmd run package
    if ($LASTEXITCODE -ne 0) { throw 'Packaging failed' }
  }
} finally { Pop-Location }
