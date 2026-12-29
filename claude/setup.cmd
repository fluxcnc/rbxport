@echo off
rem Double-click once before the first start.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0claude-tools\setup.ps1" %*
echo.
pause
