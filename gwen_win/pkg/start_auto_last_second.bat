@echo off
chcp 65001 >nul
cd /d "%~dp0"
REM TFT Bilateral Positioning - Auto position at the last ~1 second of every round
set PYEXE=python
if exist "C:\jccA\py\python.exe" set PYEXE=C:\jccA\py\python.exe
if exist "%~dp0py\python.exe" set PYEXE=%~dp0py\python.exe
echo Starting last-second auto positioning (mode=hp, apply=true)...
"%PYEXE%" -X utf8 "%~dp0gwen_bilateral.py" --auto --mode hp --apply --lead 1.0
pause
