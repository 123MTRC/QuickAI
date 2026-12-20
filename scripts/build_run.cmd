@echo off
setlocal enabledelayedexpansion
rem ASCII-only (see scripts\_env.cmd header for why).

rem Environment: no absolute paths, see _env.cmd
call "%~dp0_env.cmd"
if errorlevel 1 pause & exit /b 1

cd /d "%PROJ%"
if errorlevel 1 (
  echo [ERROR] cannot enter project dir: %PROJ%
  pause
  exit /b 1
)

set "LOG=%PROJ%\build_run.log"

rem Ask it to exit first, then wait for the debounced autosave to flush
rem (settings 300ms / geometry 250ms) before the hard kill.
taskkill /im quickai.exe >nul 2>&1
timeout /t 2 /nobreak >nul 2>&1
taskkill /f /im quickai.exe >nul 2>&1

echo === vite build === > "%LOG%"
call pnpm.cmd build >> "%LOG%" 2>&1
set "VITE_EXIT=!errorlevel!"
echo === vite exit=!VITE_EXIT! === >> "%LOG%"
if not "!VITE_EXIT!"=="0" (
  echo [ERROR] vite build failed, aborting. See %LOG%
  pause
  exit /b 1
)

echo === tauri build --no-bundle === >> "%LOG%"
call pnpm.cmd tauri build --no-bundle >> "%LOG%" 2>&1
set "TAURI_EXIT=!errorlevel!"
echo === tauri exit=!TAURI_EXIT! === >> "%LOG%"
rem Do NOT launch a stale exe when the build failed: that silently "works"
rem while running last week's binary. Fail loudly instead.
if not "!TAURI_EXIT!"=="0" (
  echo [ERROR] tauri build failed, NOT launching. See %LOG%
  pause
  exit /b 1
)

echo === launch === >> "%LOG%"
rem Do NOT redirect the launched app's output into the log: the process would keep
rem the file open, and the next build's first log write would fail silently.
start "" "%PROJ%\src-tauri\target\release\quickai.exe"
echo === done === >> "%LOG%"
