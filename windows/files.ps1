# Without InputFile: prints where Windows keeps the user's own folders, as JSON.
# With InputFile, a JSON list of paths: puts those files on the clipboard.
param(
  [string]$InputFile,
  [int]$ParentPid = 0
)

$ErrorActionPreference = 'Stop'
if ($InputFile) {
  $paths = @(Get-Content -LiteralPath $InputFile -Raw -Encoding UTF8 | ConvertFrom-Json | ForEach-Object { $_ })
  Set-Clipboard -LiteralPath $paths
  exit 0
}

$shell = New-Object -ComObject Shell.Application
$folders = @{}
$names = @{ Desktop = 'Desktop'; Documents = 'Personal'; Downloads = 'Downloads'; Pictures = 'My Pictures'; Videos = 'My Video'; Music = 'My Music' }
foreach ($name in $names.Keys) {
  $folder = $shell.NameSpace("shell:$($names[$name])")
  if ($folder) { $folders[$name] = $folder.Self.Path }
}
# Escaped to plain ASCII, because the console code page would damage other characters.
$json = $folders | ConvertTo-Json -Compress
[Console]::Out.Write([regex]::Replace($json, '[^\x00-\x7f]', { param($match) '\u{0:x4}' -f [int][char]$match.Value }))
