@echo off
setlocal
cd /d "%~dp0..\.." || goto failed
if not exist ".venv\Scripts\python.exe" (
  python -m venv .venv
  if errorlevel 1 goto failed
)
".venv\Scripts\python.exe" -c "import PIL, pypdfium2, pypdf" >nul 2>&1
if errorlevel 1 (
  ".venv\Scripts\python.exe" -m pip install -r "%~dp0requirements.txt"
  if errorlevel 1 goto failed
)
".venv\Scripts\python.exe" "%~dp0server.py" start --open
if errorlevel 1 goto failed
exit /b 0
:failed
pause
exit /b 1
