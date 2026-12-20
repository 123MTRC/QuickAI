@echo off
setlocal
rem ASCII-only (see scripts\_env.cmd header for why).

rem Environment: no absolute paths, see _env.cmd.
rem Note: on a first install pnpm may not exist yet, so we do not rely on its
rem exit code here -- we only borrow its PATH setup and verify afterwards.
call "%~dp0_env.cmd"

cd /d "%~dp0.."
set "LOG=%~dp0..\install2.log"

echo === pnpm install === > "%LOG%"
call pnpm.cmd install --config.node-linker=hoisted --registry=https://registry.npmmirror.com >> "%LOG%" 2>&1
echo === EXIT=%errorlevel% === >> "%LOG%"

where pnpm >nul 2>&1
if errorlevel 1 (
  echo [ERROR] pnpm still not found after install, see install2.log
  pause
  exit /b 1
)
