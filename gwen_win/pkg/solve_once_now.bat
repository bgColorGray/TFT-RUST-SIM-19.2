@echo off
chcp 65001 >nul
cd /d "%~dp0"
REM TFT Bilateral Positioning - Solve once right now (8s budget) and move pieces
set PYEXE=python
if exist "C:\jccA\py\python.exe" set PYEXE=C:\jccA\py\python.exe
if exist "%~dp0py\python.exe" set PYEXE=%~dp0py\python.exe
echo Solving once (8s budget) and applying positions...
"%PYEXE%" -X utf8 "%~dp0gwen_bilateral.py" --once --mode hp --seconds 8 --apply
pause
