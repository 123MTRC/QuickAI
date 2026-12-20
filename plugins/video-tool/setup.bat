@echo off
setlocal
REM ============================================================================
REM  QuickAI video-tool plugin - environment bootstrap
REM  Run ONCE (needs internet) to materialize the self-contained environment:
REM    1) embedded Python 3.11.9 (runs server.py, pure stdlib - no pip needed)
REM    2) ffmpeg.exe / ffprobe.exe (frame extraction engine, ~80 MB download)
REM
REM  IMPORTANT: this file must stay PURE ASCII. Windows reads .bat as GBK;
REM  non-ASCII chars break the syntax ("not recognized as an internal command").
REM ============================================================================

set PYVER=3.11.9
set PYDIR=python_embeded
set PTHFILE=%PYDIR%\python311._pth
set PYPZIP=%TEMP%\python-embeded-%PYVER%.zip
set PYURL=https://www.python.org/ftp/python/%PYVER%/python-%PYVER%-embed-amd64.zip
set FFMPEG_URL=https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip
set FZIP=%TEMP%\ffmpeg-essentials.zip
set FTMP=%TEMP%\ffmpeg-extract

echo.
echo === [1/4] Download Python embeddable %PYVER% ===
powershell -NoProfile -Command "$ProgressPreference='SilentlyContinue'; [Net.ServicePointManager]::SecurityProtocol='Tls12'; Invoke-WebRequest -Uri '%PYURL%' -OutFile '%PYPZIP%' -UseBasicParsing"
if errorlevel 1 goto :fail
if not exist "%PYPZIP%" goto :fail

echo === [2/4] Extract Python to %PYDIR% ===
if exist "%PYDIR%" rmdir /s /q "%PYDIR%"
powershell -NoProfile -Command "Expand-Archive -Path '%PYPZIP%' -DestinationPath '%PYDIR%' -Force"
if errorlevel 1 goto :fail
if not exist "%PYDIR%\python.exe" goto :fail
powershell -NoProfile -Command "Set-Content -Path '%PTHFILE%' -Value @('python311.zip','.','Lib\site-packages','import site') -Encoding ASCII"

echo === [3/4] Download ffmpeg essentials (~80 MB) ===
powershell -NoProfile -Command "$ProgressPreference='SilentlyContinue'; [Net.ServicePointManager]::SecurityProtocol='Tls12'; Invoke-WebRequest -Uri '%FFMPEG_URL%' -OutFile '%FZIP%' -UseBasicParsing"
if errorlevel 1 goto :fail
if not exist "%FZIP%" goto :fail
if exist "%FTMP%" rmdir /s /q "%FTMP%"
powershell -NoProfile -Command "Expand-Archive -Path '%FZIP%' -DestinationPath '%FTMP%' -Force"
if errorlevel 1 goto :fail

echo === [4/4] Place ffmpeg.exe / ffprobe.exe into this folder ===
for /r "%FTMP%" %%f in (ffmpeg.exe) do copy /y "%%f" ".\ffmpeg.exe" >nul && goto :got_ff
:got_ff
for /r "%FTMP%" %%f in (ffprobe.exe) do copy /y "%%f" ".\ffprobe.exe" >nul && goto :got_fp
:got_fp
if not exist "ffmpeg.exe" goto :fail
if not exist "ffprobe.exe" goto :fail
rmdir /s /q "%FTMP%"

echo.
echo === DONE ===
echo Environment is ready. The folder is now self-contained and portable.
echo To use it: copy the whole "video-tool" folder into the app's "plugins" directory.
echo.
pause
exit /b 0

:fail
echo.
echo === FAILED ===
echo Check your network connection and re-run this script,
echo or manually place ffmpeg.exe / ffprobe.exe into this folder.
echo.
pause
exit /b 1
