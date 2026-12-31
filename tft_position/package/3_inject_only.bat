@echo off
chcp 65001 >nul
cd /d "%~dp0"
set "PY=python"
if exist "%~dp0py\python.exe" set "PY=%~dp0py\python.exe"
"%PY%" selftest.py inject
echo.
echo Inject command finished. You can now run 4_run_example.bat in game.
pause
