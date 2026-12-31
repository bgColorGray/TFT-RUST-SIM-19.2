@echo off
chcp 65001 >nul
cd /d "%~dp0"
set "PY=python"
if exist "%~dp0py\python.exe" set "PY=%~dp0py\python.exe"
title TFT Position One-Click Test
"%PY%" selftest.py full --timeout 90
echo.
echo ============================================================
pause
