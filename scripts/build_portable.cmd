@echo off
setlocal
rem ============================================================
rem  Build portable (green) edition
rem  Output: dist\QuickAI\  -- copy the whole folder to a USB stick
rem
rem    QuickAI\
rem      quickai.exe
rem      run.bat        <- sets QUICKAI_HOME then launches the exe
rem      data\          <- config / conversations / skills / prompts
rem      plugins\       <- optional; delete it to go minimal
rem
rem  ASCII-only (see scripts\_env.cmd header for why).
rem ============================================================

rem ===== 1. Toolchain PATH (shared, no absolute paths) =====
call "%~dp0_env.cmd"
if errorlevel 1 pause & exit /b 1

rem ===== 2. Kill a running instance so the release exe is not locked =====
rem Ask it to exit FIRST and let the debounced autosave flush (settings 300ms /
rem geometry 250ms). A straight /F kill truncates that last write.
taskkill /IM quickai.exe >nul 2>&1
timeout /t 2 /nobreak >nul 2>&1
taskkill /F /IM quickai.exe >nul 2>&1

rem ===== 3. Project dir (PROJ is set by _env.cmd) =====
cd /d "%PROJ%"
if errorlevel 1 (
  echo [ERROR] cannot enter project dir
  pause
  exit /b 1
)

echo ===== [1/3] build =====
call pnpm tauri build --no-bundle
if errorlevel 1 (
  echo ===== build FAILED, see output above =====
  pause
  exit /b 1
)

set "EXE=src-tauri\target\release\quickai.exe"
if not exist "%EXE%" (
  echo [ERROR] not found: %EXE%
  pause
  exit /b 1
)

echo ===== [2/3] assemble dist\QuickAI =====
set "DIST=%CD%\dist\QuickAI"
if exist "%DIST%" rd /s /q "%DIST%"
mkdir "%DIST%"
if errorlevel 1 (
  echo [ERROR] cannot create %DIST%
  pause
  exit /b 1
)

copy /y "%EXE%" "%DIST%\quickai.exe" >nul
if errorlevel 1 (
  echo [ERROR] copy exe failed
  pause
  exit /b 1
)

rem data dir: created empty; the app fills it on first run
mkdir "%DIST%\data"

rem plugins: prefer the build output (plugins_root is a sibling of the exe);
rem fall back to the source folder.
rem NOTE: plugins\ may contain AGPL-3.0 code (SearXNG bundled in web-tool).
rem Fine for personal use. If you DISTRIBUTE this folder, either delete plugins\
rem or make sure you can meet the AGPL obligations. See docs/DEVELOPMENT.md 8.3.
if exist "src-tauri\target\release\plugins" (
  xcopy /e /i /y "src-tauri\target\release\plugins" "%DIST%\plugins" >nul
) else if exist "plugins" (
  xcopy /e /i /y "plugins" "%DIST%\plugins" >nul
)

echo ===== [3/3] write run.bat =====
(
  echo @echo off
  echo set "QUICKAI_HOME=%%~dp0data"
  echo start "" "%%~dp0quickai.exe"
) > "%DIST%\run.bat"

echo.
echo ===== DONE =====
echo Portable build: %DIST%
echo.
echo Usage: copy the whole "QuickAI" folder anywhere (USB stick) and
echo        double-click run.bat. All data stays inside its own data\ dir.
echo        Delete plugins\ to fall back to the minimal build.
echo.
pause
