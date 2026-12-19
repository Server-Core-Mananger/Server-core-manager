@echo off
REM Server Core Manager launcher shim (Rust executable does the real work).
REM Keep this file ASCII-only with CRLF line endings.
setlocal
cd /d "%~dp0"
if not exist "%~dp0scm.exe" (
  echo.
  echo [ERROR] scm.exe not found in "%~dp0"
  echo         Build it with:  powershell -File core\build.ps1
  echo.
  pause
  exit /b 1
)
"%~dp0scm.exe" %*
if errorlevel 1 (
  echo.
  echo [!] The launcher returned an error. Details: logs\launcher.log
  pause
)
endlocal
