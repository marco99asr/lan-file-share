@echo off
setlocal
REM LAN File Share - Windows Firewall configuration (double click).
REM Opens TCP+UDP 48910 for the local subnet on all profiles and removes
REM Block rules left by a dismissed firewall prompt. Self-elevates.
REM Usage: setup_firewall.bat [/remove]

net session >nul 2>&1
if errorlevel 1 (
  echo Richiesta privilegi di amministratore...
  if "%~1"=="" (
    powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
  ) else (
    powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -ArgumentList '%~1' -Verb RunAs"
  )
  exit /b
)

set "PORT=48910"
set "EXE=%~dp0lan-file-share.exe"

netsh advfirewall firewall delete rule name="LAN File Share (TCP-In)" >nul 2>&1
netsh advfirewall firewall delete rule name="LAN File Share (UDP-In)" >nul 2>&1
netsh advfirewall firewall delete rule name="LAN File Share (App)" >nul 2>&1
if exist "%EXE%" netsh advfirewall firewall delete rule name=all program="%EXE%" >nul 2>&1

if /i "%~1"=="/remove" (
  echo Regole rimosse.
  goto :end
)

netsh advfirewall firewall add rule name="LAN File Share (TCP-In)" dir=in action=allow protocol=TCP localport=%PORT% profile=any remoteip=localsubnet enable=yes >nul
if errorlevel 1 goto :fail
netsh advfirewall firewall add rule name="LAN File Share (UDP-In)" dir=in action=allow protocol=UDP localport=%PORT% profile=any remoteip=localsubnet enable=yes >nul
if errorlevel 1 goto :fail
if exist "%EXE%" netsh advfirewall firewall add rule name="LAN File Share (App)" dir=in action=allow program="%EXE%" profile=any remoteip=localsubnet enable=yes >nul

echo.
echo OK: porta %PORT% TCP/UDP aperta per la sottorete locale (profili Dominio, Privato e Pubblico).
goto :end

:fail
echo.
echo ERRORE: impossibile creare le regole. Potrebbero essere bloccate da criteri aziendali (GPO).

:end
echo.
pause
