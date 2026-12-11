@echo off
setlocal
if exist "%ProgramFiles%\PowerShell\7\pwsh.exe" goto run
winget install --exact --id Microsoft.PowerShell --accept-package-agreements --accept-source-agreements
if errorlevel 1 exit /b 1
:run
"%ProgramFiles%\PowerShell\7\pwsh.exe" -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0Install.ps1" %*
exit /b %errorlevel%
