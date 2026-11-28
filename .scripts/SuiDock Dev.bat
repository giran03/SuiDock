@echo off
rem Builds and runs the working copy of SuiDock, and by default rebuilds and
rem restarts it whenever the source changes (see watch-dev.ps1). Ctrl+C stops.
rem Only one SuiDock can run at a time, so a running copy is closed first and
rem reopened afterwards. Nothing is closed if the build fails.
rem   "SuiDock Dev.bat"                    debug build, rebuilt on every change
rem   "SuiDock Dev.bat" -Release           optimised build, rebuilt on every change
rem   "SuiDock Dev.bat" -Once              build and run once, until SuiDock is quit
rem   "SuiDock Dev.bat" -Once -Release     the same, optimised
rem   add "quiet" to skip the pause after a failed build
setlocal EnableExtensions
title SuiDock - Dev Mode
cd /d "%~dp0.."
set "PROFILE="
set "PSRELEASE="
set "ONCE="
for %%A in (%*) do (
    if /i "%%A"=="-Release" set "PROFILE=--release" & set "PSRELEASE=-Release"
    if /i "%%A"=="-Once" set "ONCE=1"
    if /i "%%A"=="quiet" set "QUIET=1"
)
where cargo >nul 2>&1 || (
    echo [error] Rust ^(cargo^) was not found. Install it from https://rustup.rs
    if not defined QUIET pause
    exit /b 1
)
where pwsh >nul 2>nul && (set "PS=pwsh") || (set "PS=powershell")

if not defined ONCE (
    %PS% -NoProfile -ExecutionPolicy Bypass -File "%~dp0watch-dev.ps1" %PSRELEASE%
    set "CODE=%ERRORLEVEL%"
    if not "%CODE%"=="0" if not defined QUIET pause
    exit /b %CODE%
)

cargo build %PROFILE%
if errorlevel 1 goto failed

set "RUNNING="
for /f "usebackq delims=" %%P in (`%PS% -NoProfile -Command "(Get-Process suidock -ErrorAction SilentlyContinue | Select-Object -First 1).Path"`) do set "RUNNING=%%P"
if not defined RUNNING goto run
echo Closing the running SuiDock: "%RUNNING%"
taskkill /im suidock.exe /f >nul
rem Force-killing skips SuiDock's own cleanup (and its watchdog): put the taskbar back.
"%RUNNING%" --restore

:run
echo Running the dev build. Quit from the dock menu, or Ctrl+Shift+Alt+F12.
rem Quiet: the build above already printed any warnings.
cargo run -q %PROFILE%
set "CODE=%ERRORLEVEL%"

rem Reopen the copy that was running, unless it was a dev build from this folder.
if not defined RUNNING goto done
call set "OUTSIDE=%%RUNNING:%CD%\target\=%%"
if not "%OUTSIDE%"=="%RUNNING%" goto done
echo Reopening "%RUNNING%"
start "" "%RUNNING%"
goto done

:failed
set "CODE=1"
echo.
echo Build failed; the running SuiDock was left alone.
if not defined QUIET pause

:done
exit /b %CODE%
