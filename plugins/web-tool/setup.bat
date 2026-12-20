@echo off
setlocal
REM ============================================================================
REM  QuickAI web-tool plugin - environment bootstrap
REM  Run ONCE (needs internet) to materialize the self-contained environment.
REM  After that, the whole folder is portable: just copy it anywhere.
REM
REM  IMPORTANT: this file must stay PURE ASCII. Windows reads .bat as GBK;
REM  non-ASCII chars break the syntax ("not recognized as an internal command").
REM ============================================================================

set PYVER=3.11.9
set PYDIR=python_embeded
set PTHFILE=%PYDIR%\python311._pth
set ZIP=%TEMP%\python-embeded-%PYVER%.zip
set PYURL=https://www.python.org/ftp/python/%PYVER%/python-%PYVER%-embed-amd64.zip
set PIPURL=https://bootstrap.pypa.io/get-pip.py
set GETPIP=%TEMP%\get-pip.py

echo.
echo === [1/5] Download Python embeddable %PYVER% ===
powershell -NoProfile -Command "$ProgressPreference='SilentlyContinue'; [Net.ServicePointManager]::SecurityProtocol='Tls12'; Invoke-WebRequest -Uri '%PYURL%' -OutFile '%ZIP%' -UseBasicParsing"
if errorlevel 1 goto :fail
if not exist "%ZIP%" goto :fail

echo === [2/5] Extract to %PYDIR% ===
if exist "%PYDIR%" rmdir /s /q "%PYDIR%"
powershell -NoProfile -Command "Expand-Archive -Path '%ZIP%' -DestinationPath '%PYDIR%' -Force"
if errorlevel 1 goto :fail
if not exist "%PYDIR%\python.exe" goto :fail

echo === [3/5] Write _pth with RELATIVE paths (this is what makes it portable) ===
powershell -NoProfile -Command "Set-Content -Path '%PTHFILE%' -Value @('python311.zip','.','Lib\site-packages','import site') -Encoding ASCII"
if errorlevel 1 goto :fail

echo === [4/5] Bootstrap pip ===
powershell -NoProfile -Command "$ProgressPreference='SilentlyContinue'; [Net.ServicePointManager]::SecurityProtocol='Tls12'; Invoke-WebRequest -Uri '%PIPURL%' -OutFile '%GETPIP%' -UseBasicParsing"
if errorlevel 1 goto :fail
"%PYDIR%\python.exe" "%GETPIP%" --no-warn-script-location
if errorlevel 1 goto :fail

echo === [5/6] Install searxng (aggregated search backend) ===
"%PYDIR%\python.exe" -m pip install --no-warn-script-location --upgrade searxng
if errorlevel 1 goto :fail

echo === [6/6] Restore our tuned settings.yml ===
REM The pip package does NOT ship a settings.yml at plugins\web-tool\searxng\.
REM server.py reads <plugin>\searxng\settings.yml, and ours carries four hard-won
REM workarounds (use_default_settings / no duplicate shortcut / formats+json /
REM per-engine timeout). The tracked source of truth is searxng.settings.yml
REM next to this file, so it survives a re-install (the searxng\ dir is ignored
REM by git on purpose: everything in it except settings.yml is regenerable).
if not exist "searxng" mkdir "searxng"
if exist "searxng.settings.yml" (
  copy /y "searxng.settings.yml" "searxng\settings.yml" >nul
  echo      searxng\settings.yml restored from searxng.settings.yml
) else (
  echo      [warn] searxng.settings.yml not found - keeping whatever is there
)

echo.
echo === DONE ===
echo Environment is ready. The folder is now self-contained and portable.
echo To use it: copy the whole "web-tool" folder into the app's "plugins" directory.
echo.
pause
exit /b 0

:fail
echo.
echo === FAILED ===
echo Check your internet connection and re-run this script.
echo.
pause
exit /b 1
