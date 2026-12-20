@echo off
setlocal
rem ASCII-only (see scripts\_env.cmd header for why).

rem ===== 1. Toolchain PATH (shared, no absolute paths) =====
call "%~dp0scripts\_env.cmd"
if errorlevel 1 pause & exit /b 1

rem ===== 2. Enter project dir (this file sits in the project root) =====
cd /d "%~dp0"
if errorlevel 1 (
  echo [ERROR] cannot enter project dir: %~dp0
  pause
  exit /b 1
)

rem ===== 3. Kill a running instance: the release exe would be locked -> link fails =====
rem Ask it to exit FIRST and give the debounced autosave time to flush
rem (settings 300ms / geometry 250ms). Killing with /F right away truncates the
rem last debounced write -- one of the sources of "my settings didn't stick".
taskkill /IM quickai.exe >nul 2>&1
timeout /t 2 /nobreak >nul 2>&1
taskkill /F /IM quickai.exe >nul 2>&1

rem ===== 4. Build (no installer, exe only) =====
echo ===== build start =====
call pnpm tauri build --no-bundle
if errorlevel 1 (
  echo ===== build FAILED, see output above =====
  pause
  exit /b 1
)

echo ===== build OK =====
echo output: src-tauri\target\release\quickai.exe
pause
