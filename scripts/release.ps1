[CmdletBinding()]
param([string]$NotesFile = 'RELEASE_NOTES.md')
$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
$originalKey = $env:TAURI_SIGNING_PRIVATE_KEY
try {
  $config = Get-Content -Raw -Encoding UTF8 src-tauri/tauri.conf.json | ConvertFrom-Json
  $version = $config.version
  $package = Get-Content -Raw -Encoding UTF8 package.json | ConvertFrom-Json
  $cargo = cargo metadata --locked --no-deps --format-version 1 --manifest-path src-tauri/Cargo.toml | ConvertFrom-Json
  if ($LASTEXITCODE -or $version -notmatch '^\d+\.\d+\.\d+$' -or
      $version -ne $package.version -or $version -ne $cargo.packages[0].version) {
    throw 'Use the same stable version in package.json, Cargo.toml and tauri.conf.json.'
  }
  $notes = (Get-Content -LiteralPath $NotesFile -Raw -Encoding UTF8).Trim()
  $core = Get-Content -Raw core.lock.json | ConvertFrom-Json
  $assets = Get-Content -Raw src-tauri/resources/geo-source.json | ConvertFrom-Json
  foreach ($file in @($assets) + @(@{name='mihomo.exe';sha256=$core.exe_sha256})) {
    $path = Join-Path 'src-tauri/resources' $file.name
    if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $file.sha256) {
      throw "Resource hash mismatch: $path"
    }
  }

  # Never put signing keys in the repository, the command line or the release folder.
  if (!$originalKey) {
    $keyFile = Join-Path $HOME '.tauri/light-rocket.key.dpapi'
    if (!(Test-Path -LiteralPath $keyFile)) { throw 'Missing TAURI_SIGNING_PRIVATE_KEY or local signing key.' }
    $key = Get-Content -LiteralPath $keyFile -Raw | ConvertTo-SecureString
    $env:TAURI_SIGNING_PRIVATE_KEY = [System.Net.NetworkCredential]::new('', $key).Password
  }
  pnpm.cmd exec tauri build --ci --bundles nsis --config src-tauri/tauri.updater.conf.json
  if ($LASTEXITCODE) { throw 'Signed build failed.' }
  $env:TAURI_SIGNING_PRIVATE_KEY = $originalKey

  $folder = Join-Path $PWD 'src-tauri/target/release/bundle/nsis'
  $name = "light-rocket_${version}_x64-setup.exe"
  $installer = Join-Path $folder $name
  if (!(Test-Path -LiteralPath $installer)) { throw 'Missing NSIS installer.' }
  $signature = (Get-Content -LiteralPath "$installer.sig" -Raw).Trim()
  $release = [ordered]@{
    version = $version
    notes = $notes
    pub_date = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')
    platforms = @{
      'windows-x86_64' = @{
        signature = $signature
        url = "https://github.com/moyu-king/light-rocket/releases/download/v$version/$name"
      }
    }
  }
  $json = $release | ConvertTo-Json -Depth 5
  [IO.File]::WriteAllText((Join-Path $folder 'latest.json'), $json, [Text.UTF8Encoding]::new($false))
  cargo test --locked --manifest-path src-tauri/Cargo.toml --features verify-release --bin light-rocket updates::release_test::verify_signed_release
  if ($LASTEXITCODE) { throw 'Updater verification failed. Do not publish these files.' }

  # Keep verified artifacts separate from subsequent unsigned development builds.
  $out = Join-Path $PWD "src-tauri/target/releases/v$version"
  [IO.Directory]::CreateDirectory($out) | Out-Null
  Copy-Item -LiteralPath @($installer, "$installer.sig", (Join-Path $folder 'latest.json')) -Destination $out -Force
  $hash = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLowerInvariant()
  Set-Content -LiteralPath (Join-Path $out "$name.sha256") -Value "$hash  $name" -Encoding Ascii
  Write-Output "Verified release v$version in $out"
} finally {
  $env:TAURI_SIGNING_PRIVATE_KEY = $originalKey
  Pop-Location
}
