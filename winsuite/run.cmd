@echo off
rem flash-sh winsuite: double-click to run. Arguments are passed to run.ps1 (e.g. run.cmd -NoBench / run.cmd -Only printf)
chcp 65001 >nul
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0run.ps1" %*
set RC=%ERRORLEVEL%
if "%~1"=="" pause
exit /b %RC%
