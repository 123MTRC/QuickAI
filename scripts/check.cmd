@echo off
setlocal
rem ============================================================
rem  Local sanity check: is the project still buildable?
rem
rem  This is the 80% of CI that actually matters for a personal project:
rem    0. command registration diff (a forgotten entry fails silently at runtime)
rem    1. pnpm build  -> catches frontend syntax / type errors (about 10s)
rem    2. cargo check -> catches Rust errors without a full link (about 40s cached)
rem
rem  Run it after a dependency upgrade, after switching machines, or when
rem  you come back to the project after a while.
rem
rem  ASCII-only (see scripts\_env.cmd header for why).
rem ============================================================

call "%~dp0_env.cmd"
if errorlevel 1 pause & exit /b 1

cd /d "%PROJ%"
if errorlevel 1 (
  echo [ERROR] cannot enter project dir: %PROJ%
  pause
  exit /b 1
)

echo == [1/3] commands registered? ==
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0check_commands.ps1"
if errorlevel 1 (
  echo.
  echo == FAILED: some commands are not registered ==
  pause
  exit /b 1
)

echo.
echo == [2/3] frontend: vite build ==
call pnpm.cmd build
if errorlevel 1 (
  echo.
  echo == FAILED at frontend ==
  pause
  exit /b 1
)

echo.
echo == [3/3] backend: cargo check ==
cargo check --manifest-path src-tauri\Cargo.toml
if errorlevel 1 (
  echo.
  echo == FAILED at backend ==
  pause
  exit /b 1
)

echo.
echo == OK: commands registered, frontend and backend both compile ==
pause
