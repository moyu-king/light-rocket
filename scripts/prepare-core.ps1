[CmdletBinding()]
param(
  [ValidatePattern('^v[0-9]+\.[0-9]+\.[0-9]+$')][string]$Tag,
  [ValidatePattern('^[a-fA-F0-9]{64}$')][string]$Sha256
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = Split-Path -Parent $PSScriptRoot
$dest = Join-Path $root 'src-tauri\resources'
$lock = Join-Path $root 'core.lock.json'
if (!$Tag -and (Test-Path -LiteralPath $lock)) {
  $saved = Get-Content -LiteralPath $lock -Raw | ConvertFrom-Json
  $Tag = $saved.version
  $Sha256 = $saved.archive_sha256
  if ($Tag -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+$') { throw 'Invalid core lock version' }
}
$repo = 'MetaCubeX/mihomo'
$endpoint = "https://api.github.com/repos/$repo/releases/latest"
if ($Tag) { $endpoint = "https://api.github.com/repos/$repo/releases/tags/$Tag" }
$rel = Invoke-RestMethod -Uri $endpoint -Headers @{'User-Agent'='Rill-build'}
$version = $rel.tag_name
if ($version -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+$' -or $rel.prerelease -or $rel.draft) { throw 'Expected stable release' }
$zip = $null
foreach ($name in @("mihomo-windows-amd64-compatible-$version.zip","mihomo-windows-amd64-v1-$version.zip","mihomo-windows-amd64-$version.zip")) {
  $zip = $rel.assets | Where-Object { $_.name -eq $name } | Select-Object -First 1
  if ($zip) { break }
}
if (!$zip) { throw 'No compatible x64 asset in official release' }
$download = "https://github.com/$repo/releases/download/$version/$($zip.name)"
if ($zip.browser_download_url -ne $download) { throw 'Unexpected download URL' }
$digest = ([string]$zip.digest) -replace '^sha256:',''
if (!( $digest -match '^[a-fA-F0-9]{64}$' )) { throw 'Official SHA256 digest is unavailable' }
if ($Sha256 -and ($Sha256 -ne $digest)) { throw 'Release hash differs from lock' }
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("rill-" + [guid]::NewGuid().ToString('N'))
New-Item -Path $tmp -ItemType Directory | Out-Null
$path = Join-Path $tmp 'core.zip'
$bin = Join-Path $tmp 'mihomo.exe'
$license = Join-Path $tmp 'LICENSE.txt'
try {
  Invoke-WebRequest -UseBasicParsing -Uri $download -OutFile $path
  if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $digest) { throw 'Archive verification failed' }
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  $archive = [System.IO.Compression.ZipFile]::OpenRead($path)
  try {
    $entries = @($archive.Entries | Where-Object { $_.Name -match '^mihomo.*\.exe$' })
    if ($entries.Count -ne 1 -or $entries[0].Length -gt 180MB) { throw 'Unexpected archive contents' }
    [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0],$bin)
  } finally { $archive.Dispose() }
  Invoke-WebRequest -UseBasicParsing -Uri "https://raw.githubusercontent.com/$repo/$version/LICENSE" -OutFile $license
  if (!(Select-String -Path $license -Pattern 'GNU GENERAL PUBLIC LICENSE' -Quiet)) { throw 'License check failed' }
  $meta = [ordered]@{ version=$version; asset=$zip.name; archive_sha256=$digest; exe_sha256=(Get-FileHash -LiteralPath $bin -Algorithm SHA256).Hash.ToLowerInvariant(); source="https://github.com/$repo/tree/$version"; archive=$download }
  Copy-Item -LiteralPath $license -Destination (Join-Path $dest 'Mihomo-LICENSE.txt') -Force
  Copy-Item -LiteralPath $bin -Destination (Join-Path $dest 'mihomo.exe') -Force
  $meta | ConvertTo-Json | Set-Content -LiteralPath $lock -Encoding Ascii
  Copy-Item -LiteralPath $lock -Destination (Join-Path $dest 'Mihomo-source.json') -Force
  Write-Output "Verified $version"
} finally {
  foreach ($f in @($path,$license,$bin)) { if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f } }
  Remove-Item -LiteralPath $tmp
}
