@echo off
setlocal
rem ============================================================
rem  Run the test suites (pure functions only).
rem
rem  Frontend: vitest  -> src/lib/commands.test.ts (anchor parsing rules)
rem  Backend : cargo test --lib -> store::merge_steps, config::tool_limits
rem
rem  These cover the rules that fail SILENTLY: nothing crashes, the UI still
rem  renders, but behaviour quietly drifts (e.g. the @ menu popping at the
rem  wrong moment, or exported steps losing their arguments).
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

echo == [1/2] frontend: vitest ==
call pnpm.cmd test
if errorlevel 1 (
  echo.
  echo == FAILED at frontend tests ==
  pause
  exit /b 1
)

echo.
echo == [2/2] backend: cargo test ==
cargo test --manifest-path src-tauri\Cargo.toml --lib
if errorlevel 1 (
  echo.
  echo == FAILED at backend tests ==
  pause
  exit /b 1
)

echo.
echo == OK: all tests passed ==
pause
