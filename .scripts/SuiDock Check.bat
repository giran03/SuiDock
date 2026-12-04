@echo off
setlocal EnableExtensions
cd /d "%~dp0.."
title SuiDock - Check

rem Build, unit tests and lints. Usage: .scripts\"SuiDock Check.bat" [quiet]
set "QUIET=0"
if /i "%~1"=="quiet" set "QUIET=1"

where cargo >nul 2>&1 || (echo [error] Rust ^(cargo^) was not found. Install it from https://rustup.rs & goto :fail)

echo ==== cargo build ====
cargo build --locked || goto :fail
echo ==== cargo test ====
cargo test --locked || goto :fail
echo ==== cargo clippy ====
cargo clippy --locked --all-targets -- -D warnings || goto :fail

echo.
echo All checks passed.
if "%QUIET%"=="0" pause
exit /b 0

:fail
echo.
echo Checks FAILED.
if "%QUIET%"=="0" pause
exit /b 1
