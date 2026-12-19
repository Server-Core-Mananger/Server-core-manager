@echo off
REM Minimal GUI launcher shim (delegates to Rust launcher).
REM Keep this file ASCII-only with CRLF line endings.
setlocal
cd /d "%~dp0"
if not exist "%~dp0..\scm.exe" (
  echo.
  echo [ERROR] scm.exe not found in the tool root directory.
  echo.
  pause
  exit /b 1
)
"%~dp0..\scm.exe" gui
endlocal
