@echo off
setlocal
pushd "%~dp0" || exit /b 1

if exist "node_modules\.package-lock.json" goto :launch
call npm.cmd ci
if errorlevel 1 goto :finish

:launch
call npm.cmd run tauri -- dev %*

:finish
set "result=%errorlevel%"
popd
exit /b %result%
