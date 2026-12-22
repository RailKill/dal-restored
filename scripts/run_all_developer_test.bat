@echo off
REM Run all four mock DAL servers in the background within this window (Windows).
REM
REM   run_all.bat                 ^< uses patch:80 login:10000 account:10001 game:10003
REM   set PATCH_PORT=8080 ^&^& run_all.bat
REM
REM Output from all four servers is aggregated here. Press Ctrl-C to stop all.
setlocal enabledelayedexpansion
cd /d "%~dp0"

if "%PATCH_PORT%"=="" set PATCH_PORT=80
if "%LOGIN_PORT%"=="" set LOGIN_PORT=10000
if "%ACCOUNT_PORT%"=="" set ACCOUNT_PORT=10001
if "%GAME_PORT%"==""    set GAME_PORT=10003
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

echo ^>^> starting servers in background (no new windows)...

powershell -NoProfile -ExecutionPolicy Bypass -Command ^
  "$bin = Resolve-Path '%BIN%'; " ^
  "$gameDir = '%GAME_DIR%'; " ^
  "$specs = @( " ^
  "  @{ Name='patch'; File=(Join-Path $bin 'patch_server.exe'); Args=@('%PATCH_PORT%', '--game-dir', $gameDir) }, " ^
  "  @{ Name='login'; File=(Join-Path $bin 'login_server.exe'); Args=@('%LOGIN_PORT%') }, " ^
  "  @{ Name='account'; File=(Join-Path $bin 'account_server.exe'); Args=@('%ACCOUNT_PORT%') }, " ^
  "  @{ Name='game';    File=(Join-Path $bin 'game_server.exe');    Args=@('%GAME_PORT%') } " ^
  "); " ^
  "foreach ($s in $specs) { " ^
  "  if (-not (Test-Path -LiteralPath $s.File)) { " ^
  "    Write-Host ('>> missing binary: ' + $s.File); " ^
  "    Get-Job | Stop-Job -PassThru | Remove-Job -Force; " ^
  "    exit 1 " ^
  "  } " ^
  "}; " ^
  "$jobs = foreach ($s in $specs) { " ^
  "  Start-Job -Name $s.Name -ScriptBlock { " ^
  "    param($exe, $exeArgs) " ^
  "    & $exe @exeArgs 2>&1 " ^
  "  } -ArgumentList $s.File, $s.Args " ^
  "}; " ^
  "try { " ^
  "  Start-Sleep -Milliseconds 300; " ^
  "  while ($true) { " ^
  "    foreach ($j in $jobs) { " ^
  "      $lines = Receive-Job -Job $j -ErrorAction SilentlyContinue; " ^
  "      foreach ($line in $lines) { " ^
  "        Write-Host $line " ^
  "      } " ^
  "      if ($j.State -eq 'Failed') { " ^
  "        Write-Host ('>> job failed: ' + $j.Name); " ^
  "        throw 'Server job failed' " ^
  "      } " ^
  "    } " ^
  "    Start-Sleep -Milliseconds 200 " ^
  "  } " ^
  "} finally { " ^
  "  Write-Host '>> stopping all server jobs...'; " ^
  "  Get-Job | Stop-Job -PassThru | Remove-Job -Force " ^
  "}"

set "PS_ERR=%errorlevel%"
endlocal
exit /b %PS_ERR%
