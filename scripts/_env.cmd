@echo off
rem ============================================================
rem  Shared environment setup. Called by the other scripts.
rem
rem  !!! KEEP THIS FILE ASCII-ONLY !!!
rem  cmd.exe decodes .cmd files with the system ANSI codepage
rem  (936/GBK on Chinese Windows). UTF-8 Chinese text gets split
rem  into garbage tokens and cmd tries to RUN them:
rem    'xxx' is not recognized as an internal or external command
rem  So: ASCII only. Chinese explanations live in docs/DEVELOPMENT.md.
rem
rem  No `setlocal` on purpose: PROJ and PATH must survive in the caller.
rem  Provides:
rem    PROJ = project root (parent dir of this file's folder)
rem    PATH = PATH with any toolchain dirs we can find appended
rem ============================================================

rem ---- 1. Project root ----
for %%I in ("%~dp0..") do set "PROJ=%%~fI"

rem ---- 2. Optional bundled tools dir: .tools next to the project, or inside it ----
rem    (Old machine needed this: npm global install fails with a non-ASCII username)
for %%I in ("%PROJ%\..\.tools") do if exist "%%~fI" set "PATH=%%~fI;%PATH%"
if exist "%PROJ%\.tools" set "PATH=%PROJ%\.tools;%PATH%"

rem ---- 3. Node.js: default install location, only if present ----
if exist "%ProgramFiles%\nodejs" set "PATH=%ProgramFiles%\nodejs;%PATH%"

rem ---- 4. cargo: prefer CARGO_HOME, then the default %USERPROFILE%\.cargo\bin ----
if defined CARGO_HOME (
    if exist "%CARGO_HOME%\bin" set "PATH=%CARGO_HOME%\bin;%PATH%"
) else if exist "%USERPROFILE%\.cargo\bin" (
    set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
)

rem ---- 5. Self-check: say what is missing instead of failing later with cryptic errors ----
where pnpm >nul 2>&1
if errorlevel 1 (
    echo [env] pnpm not found. Run scripts\install2.cmd first, or add it to PATH.
    exit /b 1
)
where node >nul 2>&1
if errorlevel 1 (
    echo [env] node not found.
    exit /b 1
)
exit /b 0
