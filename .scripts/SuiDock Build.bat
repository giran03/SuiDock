@echo off
setlocal EnableExtensions
cd /d "%~dp0.."
title SuiDock - Build

rem Builds the optimised app and copies it to release\, then cleans intermediate files.
rem There is no installer yet (planned): release\ holds the portable SuiDock.exe.
rem Usage: .scripts\"SuiDock Build.bat" [noclean] [quiet]
set "DO_CLEAN=1"
set "QUIET=0"
for %%A in (%*) do (
  if /i "%%~A"=="noclean" set "DO_CLEAN=0"
  if /i "%%~A"=="quiet" set "QUIET=1"
)

where cargo >nul 2>&1 || (echo [error] Rust ^(cargo^) was not found. Install it from https://rustup.rs & goto :fail)

echo ==== Building SuiDock (release) ====
cargo build --release --locked || goto :fail

if not exist "release\" mkdir "release"
copy /y "target\release\suidock.exe" "release\SuiDock.exe" >nul
if errorlevel 1 (
  echo [error] Could not copy to release\SuiDock.exe. Quit a SuiDock running from release\ and try again.
  goto :fail
)
copy /y "THIRD-PARTY-NOTICES.txt" "release\THIRD-PARTY-NOTICES.txt" >nul

for %%A in ("release\SuiDock.exe") do set "SIZE=%%~zA"
set /a SIZE_KB=%SIZE% / 1024
echo.
echo Ready: release\SuiDock.exe  ^(about %SIZE_KB% KB^)

if "%DO_CLEAN%"=="1" (
  echo.
  echo Cleaning temporary build files...
  call "%~dp0SuiDock Clean.bat" quiet
)

echo.
echo Done.
if "%QUIET%"=="0" pause
exit /b 0

:fail
echo.
echo Build FAILED. Nothing was cleaned up, so you can inspect the output above.
if "%QUIET%"=="0" pause
exit /b 1
