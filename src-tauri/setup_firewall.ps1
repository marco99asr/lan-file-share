<#
  LAN File Share - Windows Firewall configuration.

  Creates the same rules the app creates from its "Configura firewall" button:
    - TCP 48910 inbound  (file transfer + API)
    - UDP 48910 inbound  (discovery beacons)
    - program rule for lan-file-share.exe
  All profiles (Domain/Private/Public), restricted to the local subnet.
  It also removes the Block rules Windows creates when the first-run firewall
  prompt is dismissed.

  Usage:  right click -> "Run with PowerShell"   (self-elevates)
          powershell -ExecutionPolicy Bypass -File setup_firewall.ps1 [-Remove]
#>
param(
  [switch]$Remove,
  [string]$Exe = (Join-Path $PSScriptRoot 'lan-file-share.exe')
)

$ErrorActionPreference = 'Continue'
$Port = 48910
$RuleTcp = 'LAN File Share (TCP-In)'
$RuleUdp = 'LAN File Share (UDP-In)'
$RuleApp = 'LAN File Share (App)'

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
  Write-Host 'Richiesta privilegi di amministratore...' -ForegroundColor Yellow
  $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"", '-Exe', "`"$Exe`"")
  if ($Remove) { $argList += '-Remove' }
  try {
    Start-Process -FilePath 'powershell.exe' -ArgumentList $argList -Verb RunAs -Wait
  } catch {
    Write-Host 'Operazione annullata.' -ForegroundColor Red
  }
  exit
}

function Invoke-Netsh([string]$cmdline) {
  $out = cmd.exe /c "netsh advfirewall firewall $cmdline" 2>&1
  return $LASTEXITCODE
}

Write-Host ''
Write-Host '=== LAN File Share - Firewall ===' -ForegroundColor Cyan

foreach ($r in @($RuleTcp, $RuleUdp, $RuleApp)) { Invoke-Netsh "delete rule name=`"$r`"" | Out-Null }
if (Test-Path $Exe) {
  # Block rules created by a dismissed "allow access" prompt.
  Invoke-Netsh "delete rule name=all program=`"$Exe`"" | Out-Null
}

if ($Remove) {
  Write-Host 'Regole rimosse.' -ForegroundColor Green
  Start-Sleep -Seconds 2
  exit 0
}

$ok = $true
$rc = Invoke-Netsh "add rule name=`"$RuleTcp`" dir=in action=allow protocol=TCP localport=$Port profile=any remoteip=localsubnet enable=yes"
if ($rc -ne 0) { $ok = $false }
$rc = Invoke-Netsh "add rule name=`"$RuleUdp`" dir=in action=allow protocol=UDP localport=$Port profile=any remoteip=localsubnet enable=yes"
if ($rc -ne 0) { $ok = $false }
if (Test-Path $Exe) {
  Invoke-Netsh "add rule name=`"$RuleApp`" dir=in action=allow program=`"$Exe`" profile=any remoteip=localsubnet enable=yes" | Out-Null
} else {
  Write-Host "Nota: $Exe non trovato, regola per programma saltata (bastano quelle di porta)." -ForegroundColor DarkYellow
}

if ($ok) {
  Write-Host "OK: porta $Port TCP/UDP aperta per la sottorete locale (tutti i profili)." -ForegroundColor Green
} else {
  Write-Host 'Errore nella creazione delle regole: potrebbero essere bloccate da criteri aziendali (GPO).' -ForegroundColor Red
}

Get-NetConnectionProfile -ErrorAction SilentlyContinue | ForEach-Object {
  $cat = $_.NetworkCategory
  $color = if ($cat -eq 'Public') { 'Yellow' } else { 'Gray' }
  Write-Host ("Rete '{0}' ({1}): {2}" -f $_.Name, $_.InterfaceAlias, $cat) -ForegroundColor $color
}
Write-Host ''
Write-Host 'Premi un tasto per chiudere...'
[void][Console]::ReadKey($true)
