# Installs or updates the server for the current Windows user. No administrator rights needed.
# Settings from an earlier installation are kept unless they are passed again.
param(
  [string]$TokenFile,
  [string]$DownloadDir,
  [string]$LogFile,
  [string]$BindAddress,
  [int]$Port,
  [switch]$Uninstall,
  # Used by the update task: show a message only when something fails.
  [switch]$Quiet
)

$ErrorActionPreference = 'Stop'
$swapping = $false
$isUpgrade = $false
$TaskName = 'Zerzura'
$UpdateTaskName = 'Zerzura Update'
$Source = Split-Path -Parent $PSScriptRoot
$Root = Join-Path $env:LOCALAPPDATA 'Zerzura'
$App = Join-Path $Root 'app'
$OldApp = Join-Path $Root 'app-old'
$ConfigFile = Join-Path $Root 'config.json'
$Launcher = Join-Path $Root 'run.vbs'

# Closes by itself after a minute, so nothing that follows waits for a click.
function Show-Message($text, $icon) {
  Write-Host $text
  [void](New-Object -ComObject WScript.Shell).Popup($text, 60, $TaskName, 4096 + $icon)
}

function Write-Text($path, $text, $encoding = (New-Object System.Text.UTF8Encoding($false))) {
  [System.IO.File]::WriteAllText($path, $text, $encoding)
}

# Ends the launcher first, because it would start the server again.
function Stop-Server {
  $mine = @(Get-CimInstance Win32_Process | Where-Object { $_.ProcessId -ne $PID -and $_.CommandLine -and $_.CommandLine.IndexOf($Root, [StringComparison]::OrdinalIgnoreCase) -ge 0 })
  $mine | Sort-Object { $_.Name -ne 'wscript.exe' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
  for ($i = 0; $i -lt 20 -and ($mine | Where-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue }); $i++) { Start-Sleep -Milliseconds 250 }
}

function Remove-Task($name) {
  if (Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue) { Unregister-ScheduledTask -TaskName $name -Confirm:$false }
}

function Find-Chrome {
  $env:ProgramFiles, ${env:ProgramFiles(x86)}, $env:LOCALAPPDATA |
    Where-Object { $_ } |
    ForEach-Object { Join-Path $_ 'Google\Chrome\Application\chrome.exe' } |
    Where-Object { Test-Path $_ } |
    Select-Object -First 1
}

function New-Token {
  $bytes = New-Object byte[] 32
  $random = [System.Security.Cryptography.RandomNumberGenerator]::Create()
  $random.GetBytes($bytes)
  $random.Dispose()
  -join ($bytes | ForEach-Object { $_.ToString('x2') })
}

# A healthy server answers a request without a token with 401.
function Get-ServerStatus($port) {
  try {
    [void](Invoke-WebRequest -UseBasicParsing -Method Post -Uri "http://127.0.0.1:$port/mcp" -Body '{}' -ContentType 'application/json' -TimeoutSec 3)
    200
  } catch {
    if ($_.Exception.Response) { [int]$_.Exception.Response.StatusCode } else { 0 }
  }
}

try {
  if ($Uninstall) {
    Remove-Task $TaskName
    Remove-Task $UpdateTaskName
    Stop-Server
    if (Test-Path $App) { Remove-Item -Recurse -Force $App }
    Remove-Item -Force $Launcher -ErrorAction SilentlyContinue
    Show-Message "Removed. Settings and the assistant's Chrome profile are still in $Root." 64
    exit 0
  }

  $node = (Get-Command node -ErrorAction SilentlyContinue).Source
  if (-not $node) { throw 'Node.js is missing. Install it with: winget install OpenJS.NodeJS.LTS' }

  Write-Host 'Copying files...'
  New-Item -ItemType Directory -Force -Path $Root | Out-Null
  $staging = Join-Path $Root 'app-new'
  if (Test-Path $staging) { Remove-Item -Recurse -Force $staging }
  New-Item -ItemType Directory -Path $staging | Out-Null
  foreach ($item in 'src', 'windows', 'assets', 'package.json', 'package-lock.json') { Copy-Item -Recurse (Join-Path $Source $item) $staging }

  # npm ci installs exactly the version in the lock file and checks its integrity hash.
  Write-Host 'Installing agent-desktop...'
  Push-Location $staging
  try {
    # npm writes notices to the error stream, which would otherwise count as a failure here.
    $ErrorActionPreference = 'Continue'
    $npmOutput = & npm.cmd ci --omit=dev --ignore-scripts --no-audit --no-fund 2>&1 | Out-String
    $npmExit = $LASTEXITCODE
  } finally {
    $ErrorActionPreference = 'Stop'
    Pop-Location
  }
  if ($npmExit -ne 0) { throw "npm ci failed: $npmOutput" }

  $config = @{ port = 8791; host = '127.0.0.1'; tokenFile = (Join-Path $Root 'token'); logFile = (Join-Path $Root 'actions.jsonl') }
  if (Test-Path $ConfigFile) {
    (Get-Content -LiteralPath $ConfigFile -Raw -Encoding UTF8 | ConvertFrom-Json).PSObject.Properties | ForEach-Object { $config[$_.Name] = $_.Value }
  }
  if ($TokenFile) { $config.tokenFile = $TokenFile }
  if ($DownloadDir) { $config.downloadDir = $DownloadDir }
  if ($LogFile) { $config.logFile = $LogFile }
  if ($BindAddress) { $config.host = $BindAddress }
  if ($Port) { $config.port = $Port }
  $config.source = $Source
  $config.updateTask = $UpdateTaskName
  $config.language = (Get-UICulture).TwoLetterISOLanguageName
  $config.chrome = [string](Find-Chrome)
  if (-not (Test-Path $config.tokenFile)) {
    if ($TokenFile) { throw "The token file does not exist: $TokenFile" }
    Write-Text $config.tokenFile (New-Token)
  }

  # The running version is only replaced once the new one is complete, and is kept until the new one answers.
  Write-Host 'Starting...'
  if (Test-Path $OldApp) { Remove-Item -Recurse -Force $OldApp }
  $isUpgrade = (Test-Path $App) -and [bool](Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue)
  $swapping = $true
  Stop-Server
  if ((Get-ServerStatus $config.port) -ne 0) { throw "Port $($config.port) is in use by another program. Choose a different one with -Port." }
  if (Test-Path $App) { Move-Item $App $OldApp }
  Move-Item $staging $App
  Write-Text $ConfigFile ($config | ConvertTo-Json)

  # Runs without a console window, and starts the server again if it ever crashes.
  $command = '""{0}"" ""{1}"" --config ""{2}""' -f $node, (Join-Path $App 'src\server.mjs'), $ConfigFile
  $launcherText = @(
    'Set shell = CreateObject("WScript.Shell")'
    'Do'
    '  code = shell.Run("' + $command + '", 0, True)'
    '  If code = 0 Then Exit Do'
    '  WScript.Sleep 5000'
    'Loop'
  ) -join "`r`n"
  Write-Text $Launcher $launcherText ([System.Text.Encoding]::Unicode)

  $user = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
  $principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
  $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable -MultipleInstances Parallel -ExecutionTimeLimit ([TimeSpan]::Zero)
  $action = New-ScheduledTaskAction -Execute 'wscript.exe' -Argument ('"{0}"' -f $Launcher)
  [void](Register-ScheduledTask -Force -TaskName $TaskName -Action $action -Trigger (New-ScheduledTaskTrigger -AtLogOn -User $user) -Principal $principal -Settings $settings)
  if (-not $Quiet) {
    $update = '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{0}" -Quiet' -f $PSCommandPath
    [void](Register-ScheduledTask -Force -TaskName $UpdateTaskName -Action (New-ScheduledTaskAction -Execute 'powershell.exe' -Argument $update) -Principal $principal -Settings $settings)
  }
  Start-ScheduledTask -TaskName $TaskName

  $status = 0
  for ($i = 0; $i -lt 20 -and $status -eq 0; $i++) { Start-Sleep -Seconds 1; $status = Get-ServerStatus $config.port }
  if ($status -ne 401) { throw "The server did not start correctly (status $status). See $($config.logFile)" }

  if (Test-Path $OldApp) { Remove-Item -Recurse -Force $OldApp -ErrorAction SilentlyContinue }
  if (-not $Quiet) { Show-Message 'Installed. It starts by itself from now on. Turn it on or off in the MCP menu of your assistant.' 64 }
  exit 0
} catch {
  $reason = $_.Exception.Message
  # A failure before the swap leaves the running version untouched.
  if ($swapping) {
    try {
      Stop-Server
      if (Test-Path $OldApp) {
        if (Test-Path $App) { Remove-Item -Recurse -Force $App }
        Move-Item $OldApp $App
      }
      if ($isUpgrade) {
        Start-ScheduledTask -TaskName $TaskName
        $reason += "`r`nThe previous version is running again."
      } else {
        # Otherwise the launcher would keep restarting a server that cannot run.
        Remove-Task $TaskName
        Remove-Task $UpdateTaskName
      }
    } catch { }
  }
  Show-Message "Installation failed: $reason" 16
  exit 1
}
