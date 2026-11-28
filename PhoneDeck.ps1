# PhoneDeck — запускалка: поднимает сервер и сидит значком в трее.
param([switch]$Background, [switch]$Updated)

$ErrorActionPreference = 'Stop'
$dir  = Split-Path -Parent $MyInvocation.MyCommand.Path
$port = 8777
$url  = "http://localhost:$port/settings"

Add-Type -AssemblyName System.Windows.Forms, System.Drawing

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

function Open-Settings {
  $chrome = @("$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
              "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
              "$env:LOCALAPPDATA\Google\Chrome\Application\chrome.exe",
              "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
  if ($isAdmin) {
    # браузер от администратора — плохая идея: открываем через explorer, он запускает с обычными правами
    if ($chrome) {
      $lnk = Join-Path $env:TEMP 'PhoneDeck-settings.lnk'
      $s = (New-Object -ComObject WScript.Shell).CreateShortcut($lnk); $s.TargetPath = $chrome; $s.Arguments = "--app=$url --window-size=1180,860"; $s.Save()
      Start-Process explorer.exe -ArgumentList "`"$lnk`""
    } else { Start-Process explorer.exe -ArgumentList $url }
  } elseif ($chrome) { Start-Process $chrome -ArgumentList "--app=$url", '--window-size=1180,860' }
  else { Start-Process $url }
}

function Test-Running {
  [bool](Get-NetTCPConnection -LocalPort $port -State Listen -ErrorAction SilentlyContinue)
}

# уже запущен — просто открываем настройки
if (Test-Running) { if (-not $Background) { Open-Settings }; exit }

# режим «поверх игр от администратора»: перезапускаемся через задачу Планировщика с наивысшими правами
$cfg = $null; try { $cfg = Get-Content "$dir\config.json" -Raw -Encoding UTF8 | ConvertFrom-Json } catch {}
if ($cfg -and $cfg.adminMode -and -not $isAdmin -and (Get-ScheduledTask -TaskName 'PhoneDeck' -ErrorAction SilentlyContinue)) {
  Start-ScheduledTask -TaskName 'PhoneDeck'
  if (-not $Background) {
    for ($i = 0; $i -lt 60 -and -not (Test-Running); $i++) { Start-Sleep -Milliseconds 200 }
    Open-Settings
  }
  exit
}

# ищем node
$node = @("$dir\node\node.exe", 'D:\Steam\steamapps\common\REPO\JavaScript\node-v26.1.0-win-x64\node.exe') | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $node) { $node = (Get-Command node -ErrorAction SilentlyContinue).Source }
if (-not $node) {
  [System.Windows.Forms.MessageBox]::Show("Не найден node.exe. Положи Node.js в папку $dir\node\", 'PhoneDeck') | Out-Null
  exit 1
}

$proc = Start-Process $node -ArgumentList "`"$dir\server.mjs`"" -WorkingDirectory $dir -WindowStyle Hidden -PassThru `
  -RedirectStandardOutput "$dir\log.txt" -RedirectStandardError "$dir\log-errors.txt"

# ждём, пока сервер поднимется
for ($i = 0; $i -lt 50 -and -not (Test-Running); $i++) {
  if ($proc.HasExited) { break }
  Start-Sleep -Milliseconds 100
}
if ($proc.HasExited) {
  $err = Get-Content "$dir\log-errors.txt" -Raw -ErrorAction SilentlyContinue
  [System.Windows.Forms.MessageBox]::Show("PhoneDeck не запустился.`n`n$err", 'PhoneDeck') | Out-Null
  exit 1
}

# значок в трее
$tray = New-Object System.Windows.Forms.NotifyIcon
$icoPath = Join-Path $dir 'icon.ico'
$tray.Icon = if (Test-Path $icoPath) { New-Object System.Drawing.Icon $icoPath } else { [System.Drawing.SystemIcons]::Application }
$tray.Text = 'PhoneDeck — пульт с телефона'
$tray.Visible = $true

$menu = New-Object System.Windows.Forms.ContextMenuStrip
$miOpen = $menu.Items.Add('Открыть настройки')
$miOpen.Font = New-Object System.Drawing.Font($miOpen.Font, [System.Drawing.FontStyle]::Bold)
$miOpen.add_Click({ Open-Settings })
$menu.Items.Add('-') | Out-Null
$miQuit = $menu.Items.Add('Выключить PhoneDeck')
$miQuit.add_Click({ [System.Windows.Forms.Application]::Exit() })
$tray.ContextMenuStrip = $menu
$tray.add_MouseDoubleClick({ Open-Settings })
$tray.add_BalloonTipClicked({ Open-Settings })

# если сервер выключили из настроек — закрываемся
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 1500
$timer.add_Tick({ if ($proc.HasExited) { [System.Windows.Forms.Application]::Exit() } })
$timer.Start()

if ($Updated) {
  $ver = (Select-String -Path "$dir\server.mjs" -Pattern "^const VERSION = '([^']+)'" | Select-Object -First 1).Matches.Groups[1].Value
  $tray.ShowBalloonTip(4000, 'PhoneDeck обновлён', "Теперь версия $ver. Пульт на телефоне переподключится сам.", 'Info')
} elseif ($Background) {
  $tray.ShowBalloonTip(3000, 'PhoneDeck запущен', 'Пульт готов. Двойной клик по значку — настройки.', 'Info')
} else {
  Open-Settings
}

try { [System.Windows.Forms.Application]::Run() }
finally {
  $timer.Stop()
  $tray.Visible = $false
  $tray.Dispose()
  if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
}
