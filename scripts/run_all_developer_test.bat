@echo off
REM Run all DAL servers under the dalctl supervisor with aggregated logs.
REM
REM   run_all_developer_test.bat                 uses patch:10002 login:10000 world:10001 game:10003
REM   set PATCH_PORT=8080 ^&^& run_all_developer_test.bat
REM   set PERSIST=1 ^&^& set DB_URL=dal.sqlite ^&^& run_all_developer_test.bat
REM   set HEADLESS=1 ^&^& run_all_developer_test.bat   plain log aggregation (no TUI)
REM
REM By default this opens the dalctl TUI: merged real-time logs plus a command
REM line (login/world/game commands, e.g. `login create_user alice secret`).
setlocal enabledelayedexpansion
cd /d "%~dp0"

if "%PATCH_PORT%"=="" set PATCH_PORT=10002
if "%LOGIN_PORT%"=="" set LOGIN_PORT=10000
if "%WORLD_PORT%"=="" set WORLD_PORT=10001
if "%GAME_PORT%"==""  set GAME_PORT=10003
if "%PERSIST%"==""    set PERSIST=0
if "%GAME_DIR%"==""   set GAME_DIR=..\client

for %%I in ("%GAME_DIR%") do set "GAME_DIR=%%~fI"

set BIN=..\server\target\release
echo ^>^> building release binaries
pushd "..\server"
if errorlevel 1 (
    echo ^>^> failed to enter server directory
    exit /b 1
)
cargo build --release
set "BUILD_ERR=!errorlevel!"
popd
if not "!BUILD_ERR!"=="0" (
    echo ^>^> cargo build failed with code !BUILD_ERR!
    exit /b !BUILD_ERR!
)

set "DALCTL=%BIN%\dalctl.exe"
if not exist "%DALCTL%" (
    echo ^>^> missing dalctl binary: %DALCTL%
    exit /b 1
)

set "UP_ARGS=up --persist %PERSIST% --login-port %LOGIN_PORT% --world-port %WORLD_PORT% --game-port %GAME_PORT%"
if not "%DB_URL%"=="" set "UP_ARGS=%UP_ARGS% --db-url %DB_URL%"
if not "%ADMIN_TOKEN%"=="" set "UP_ARGS=%UP_ARGS% --admin-token %ADMIN_TOKEN%"
if not "%ADMIN_LOGIN_PORT%"=="" set "UP_ARGS=%UP_ARGS% --admin-login-port %ADMIN_LOGIN_PORT%"
if not "%ADMIN_WORLD_PORT%"=="" set "UP_ARGS=%UP_ARGS% --admin-world-port %ADMIN_WORLD_PORT%"
if not "%ADMIN_GAME_PORT%"==""  set "UP_ARGS=%UP_ARGS% --admin-game-port %ADMIN_GAME_PORT%"
if /i not "%NO_PATCH%"=="1" set UP_ARGS=%UP_ARGS% --with-patch --patch-port %PATCH_PORT% --game-dir "%GAME_DIR%"
if "%HEADLESS%"=="1" set "UP_ARGS=%UP_ARGS% --headless"

echo ^>^> starting servers via dalctl (%UP_ARGS%)
"%DALCTL%" %UP_ARGS%
set "ERR=%errorlevel%"
endlocal
exit /b %ERR%
