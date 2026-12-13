@echo off
setlocal EnableExtensions
chcp 65001 >nul 2>&1
title Vice-Pascal v5 (Larp) - Tam Otomatik Baslatici

set "LARP_ROOT=%~dp0"
if "%LARP_ROOT:~-1%"=="\" set "LARP_ROOT=%LARP_ROOT:~0,-1%"

rem --- Kaynak kod klasoru (.larp-root) icindeyse cache/data/logs disari alinir ---
set "RUNTIME_DIR=%LARP_ROOT%"
if exist "%LARP_ROOT%\.larp-root" (
    set "RUNTIME_DIR=%LOCALAPPDATA%\VicePascal-Larp"
)
if not exist "%RUNTIME_DIR%" mkdir "%RUNTIME_DIR%"
if not exist "%RUNTIME_DIR%\cache" mkdir "%RUNTIME_DIR%\cache"
if not exist "%RUNTIME_DIR%\data" mkdir "%RUNTIME_DIR%\data"
if not exist "%RUNTIME_DIR%\logs" mkdir "%RUNTIME_DIR%\logs"
if not exist "%RUNTIME_DIR%\mods" mkdir "%RUNTIME_DIR%\mods"

set "AUTO_FILE=%RUNTIME_DIR%\auto-profile.cmd"
set "CUSTOM_FILE=%RUNTIME_DIR%\larp-custom.cmd"
set "GAME_DIR_FILE=%RUNTIME_DIR%\game-dir.txt"

if not exist "%GAME_DIR_FILE%" if exist "%LARP_ROOT%\game-dir.txt" (
    copy /y "%LARP_ROOT%\game-dir.txt" "%GAME_DIR_FILE%" >nul
)

rem --- Sistemi ve en guncel larp.exe dosyasini SORUSUZ otomatik algila ---
echo [Vice-Pascal v5] Sistem algilaniyor ve en yuksek FPS/kalite ayarlari hazirlaniyor...
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%LARP_ROOT%\scripts\auto-tune.ps1" -OutFile "%AUTO_FILE%" -LarpRoot "%LARP_ROOT%" -RuntimeDir "%RUNTIME_DIR%" -GameDirFile "%GAME_DIR_FILE%"
if exist "%AUTO_FILE%" call "%AUTO_FILE%"

rem --- Kullanici AYARLAR.cmd ile ozel degisiklik yaptiysa ustune uygula (LARP_EXE haric) ---
set "FRESH_EXE=%LARP_EXE%"
if exist "%CUSTOM_FILE%" call "%CUSTOM_FILE%"
if defined FRESH_EXE set "LARP_EXE=%FRESH_EXE%"

if not defined LARP_EXE goto :NO_EXE
if not exist "%LARP_EXE%" goto :NO_EXE

rem --- Oyun klasoru otomatik bulunamadiysa sadece 1 kere klasor secici ac ---
if not exist "%GAME_DIR_FILE%" (
    echo Oyun klasoru otomatik bulunamadi, bir defalik klasor secimi aciliyor...
    powershell.exe -NoProfile -ExecutionPolicy Bypass -STA -Command "Add-Type -AssemblyName System.Windows.Forms; $dlg = New-Object System.Windows.Forms.FolderBrowserDialog; $dlg.Description = 'game_scarlett_master.exe iceren oyun klasorunu secin'; $dlg.ShowNewFolderButton = $false; if ($dlg.ShowDialog() -eq 'OK') { $sel = $dlg.SelectedPath.TrimEnd('\'); if (Test-Path -LiteralPath (Join-Path $sel 'game_scarlett_master.exe')) { [IO.File]::WriteAllText($env:GAME_DIR_FILE, $sel + [Environment]::NewLine, [Text.UTF8Encoding]::new($false)) } }"
)
if not exist "%GAME_DIR_FILE%" (
    echo HATA: Oyun klasoru secilmedi.
    pause
    exit /b 1
)

set "LARP_GAME_DIR="
for /f "usebackq delims=" %%A in ("%GAME_DIR_FILE%") do set "LARP_GAME_DIR=%%~A"
if "%LARP_GAME_DIR:~-1%"=="\" set "LARP_GAME_DIR=%LARP_GAME_DIR:~0,-1%"
set "LARP_GAME_EXE=%LARP_GAME_DIR%\game_scarlett_master.exe"
if not exist "%LARP_GAME_EXE%" (
    echo HATA: game_scarlett_master.exe bulunamadi: %LARP_GAME_EXE%
    del /f /q "%GAME_DIR_FILE%" >nul 2>&1
    echo Lutfen PLAY.cmd dosyasini tekrar acin.
    pause
    exit /b 1
)

rem --- Ortam degiskenlerini uygula ---
set "LARP_CACHE_DIR=%RUNTIME_DIR%\cache"
set "LARP_DATA_DIR=%RUNTIME_DIR%\data"
if exist "%LARP_ROOT%\bin\dlss" set "LARP_DLSS_PATH=%LARP_ROOT%\bin\dlss"
if exist "%LARP_ROOT%\bin\fsr" set "LARP_FSR_PATH=%LARP_ROOT%\bin\fsr"
if exist "%LARP_ROOT%\bin\shader-replace" (
    set "LARP_SHADER_REPLACE=%LARP_ROOT%\bin\shader-replace"
) else if exist "%LARP_ROOT%\shaders\replace" (
    set "LARP_SHADER_REPLACE=%LARP_ROOT%\shaders\replace"
)

set "LARP_MAX_RESIDENT_PSOS=%CFG_MAX_PSOS%"
set "LARP_PSO_IDLE_FRAMES=%CFG_IDLE_FRAMES%"
set "LARP_MESH_EMUL_RING_MB=%CFG_RING_MB%"
set "LARP_MESH_EMU_TIGHT_RESERVE=%CFG_TIGHT_RESERVE%"
set "LARP_HALF_SHADOW=%CFG_HALF_SHADOW%"
set "LARP_NO_SHADOWS=%CFG_NO_SHADOWS%"
set "LARP_TEXTURE_DROP=%CFG_TEX_DROP%"
set "LARP_TEX_DIST_SCALE=%CFG_TEX_DIST_SCALE%"
set "LARP_ANISO_MIN=%CFG_ANISO_MIN%"
set "LARP_TEXTURE_UPLOAD_MB=%CFG_UPLOAD_MB%"
set "LARP_DISPLAY_MODE=%CFG_DISPLAY%"
set "LARP_LANGUAGE=%CFG_LANG%"
set "LARP_PERF_OVERLAY=%CFG_OVERLAY%"
set "LARP_PRELOAD_THREADS=%CFG_PRELOAD_THREADS%"
set "LARP_PIPELINE_RETRY_WAIT_MS=%CFG_RETRY_MS%"

if "%CFG_MESH_STABLE%"=="1" (
    set "LARP_MESH_MULTIPASS=0"
    set "LARP_MESH_SEMANTIC=0"
) else (
    set "LARP_MESH_MULTIPASS=1"
    set "LARP_MESH_SEMANTIC=1"
)

if "%CFG_SHADOW_MESH%"=="off" (
    set "LARP_SKIP_SHADOW_MESH=0"
) else (
    set "LARP_SKIP_SHADOW_MESH=%CFG_SHADOW_MESH%"
)

if "%CFG_INPUT%"=="kbm" (
    set "LARP_CONTROLS=mnk"
    set "LARP_PROMPTS=keys"
    set "LARP_MOUSE_CAMERA=direct"
    set "LARP_KEYBOARD_DRIVING=1"
    set "LARP_VEHICLE_AUTO_CENTER=0"
) else if "%CFG_INPUT%"=="xbox" (
    set "LARP_CONTROLS=pad"
    set "LARP_PROMPTS=xbox"
    set "LARP_KEYBOARD_DRIVING=0"
) else if "%CFG_INPUT%"=="ps" (
    set "LARP_CONTROLS=pad"
    set "LARP_PROMPTS=playstation"
    set "LARP_DS_TRIGGERS=1"
    set "LARP_KEYBOARD_DRIVING=0"
) else (
    set "LARP_CONTROLS=auto"
    set "LARP_PROMPTS=auto"
    set "LARP_MOUSE_CAMERA=direct"
    set "LARP_KEYBOARD_DRIVING=1"
    set "LARP_VEHICLE_AUTO_CENTER=0"
    set "LARP_DS_TRIGGERS=1"
)
if exist "%LARP_ROOT%\controls.ini" set "LARP_CONTROLS_INI=%LARP_ROOT%\controls.ini"

cls
echo ========================================================================
echo   VICE-PASCAL v5 - OTOMATIK OPTIMIZE BASLATMA
echo ========================================================================
echo  GPU / Sistem : %CFG_DETECTED_GPU%  ^|  %CFG_DETECTED_SYS%
echo  Profil       : %CFG_PROFILE_NAME%  (%CFG_CONSOLE%, Kontrol: %CFG_INPUT%)
echo  Motor        : %LARP_EXE%
echo  VRAM / Doku  : %LARP_MAX_RESIDENT_PSOS% PSO ^| Ring %LARP_MESH_EMUL_RING_MB% MiB ^| Uzak Doku=%LARP_TEX_DIST_SCALE% ^| AF=%LARP_ANISO_MIN%x
echo  Golge / Fix  : MeshAtla=%LARP_SKIP_SHADOW_MESH% ^| Yarim=%LARP_HALF_SHADOW% ^| Retry=%LARP_PIPELINE_RETRY_WAIT_MS% ms ^| StabilMesh=%CFG_MESH_STABLE%
echo  Kisayollar   : F10=Ayarlar ^| F9=HUD ^| Alt+Enter=Tam Ekran ^| Manuel ayar: AYARLAR.cmd
echo ========================================================================
echo.

pushd "%RUNTIME_DIR%"
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$log = Join-Path (Join-Path $env:RUNTIME_DIR 'logs') ('larp-{0}-{1:yyyyMMdd-HHmmss}.log' -f $env:CFG_CONSOLE, (Get-Date)); Write-Host ('Log: ' + $log); & $env:LARP_EXE run $env:LARP_GAME_EXE --console $env:CFG_CONSOLE --execute 2>&1 | Tee-Object -FilePath $log; exit $LASTEXITCODE"
set "RC=%ERRORLEVEL%"
popd

if not "%RC%"=="0" (
    echo.
    echo Oyun hata kodu ile kapandi: %RC%
    pause
)
exit /b %RC%

:NO_EXE
echo.
echo HATA: Derlenmis larp.exe bulunamadi!
echo Once proje klasorunde su komutu calistirin:
echo   cargo build --release -p larp
echo.
pause
exit /b 1
