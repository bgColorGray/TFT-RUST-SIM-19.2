@echo off
chcp 65001 >nul
cd /d "%~dp0"
set "PY=python"
if exist "%~dp0py\python.exe" set "PY=%~dp0py\python.exe"
title Read-Only Diagnostics
"%PY%" diag.py
echo.
pause
