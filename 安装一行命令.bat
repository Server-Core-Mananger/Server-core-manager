@echo off
REM One-word command installer shim (Rust installer does the real work).
REM Keep this file ASCII-only with CRLF line endings.
setlocal
cd /d "%~dp0"
if not exist "%~dp0scm-install.exe" (
  echo.
  echo [ERROR] scm-install.exe not found in "%~dp0"
  echo         Build it with:  powershell -File core\build.ps1
  echo.
  pause
  exit /b 1
)
"%~dp0scm-install.exe" --command-menu
if errorlevel 1 ( pause )
endlocal
