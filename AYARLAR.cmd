@echo off
setlocal EnableExtensions
chcp 65001 >nul 2>&1
title Vice-Pascal v5 - Manuel Ayar Menusu (Opsiyonel)

set "LARP_ROOT=%~dp0"
if "%LARP_ROOT:~-1%"=="\" set "LARP_ROOT=%LARP_ROOT:~0,-1%"

set "RUNTIME_DIR=%LARP_ROOT%"
if exist "%LARP_ROOT%\.larp-root" (
    set "RUNTIME_DIR=%LOCALAPPDATA%\VicePascal-Larp"
)
if not exist "%RUNTIME_DIR%" mkdir "%RUNTIME_DIR%"
if not exist "%RUNTIME_DIR%\cache" mkdir "%RUNTIME_DIR%\cache"
if not exist "%RUNTIME_DIR%\data" mkdir "%RUNTIME_DIR%\data"
if not exist "%RUNTIME_DIR%\logs" mkdir "%RUNTIME_DIR%\logs"

set "AUTO_FILE=%RUNTIME_DIR%\auto-profile.cmd"
set "CUSTOM_FILE=%RUNTIME_DIR%\larp-custom.cmd"
set "GAME_DIR_FILE=%RUNTIME_DIR%\game-dir.txt"

powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%LARP_ROOT%\scripts\auto-tune.ps1" -OutFile "%AUTO_FILE%" -LarpRoot "%LARP_ROOT%" -RuntimeDir "%RUNTIME_DIR%" -GameDirFile "%GAME_DIR_FILE%" >nul 2>&1
if exist "%AUTO_FILE%" call "%AUTO_FILE%"
set "FRESH_EXE=%LARP_EXE%"
if exist "%CUSTOM_FILE%" call "%CUSTOM_FILE%"
if defined FRESH_EXE set "LARP_EXE=%FRESH_EXE%"

:MENU
cls
echo ========================================================================
echo   VICE-PASCAL v5 - MANUEL AYAR MENUSU (PLAY.cmd sorusuz baslatir)
echo ========================================================================
echo  GPU / Sistem : %CFG_DETECTED_GPU%  ^|  %CFG_DETECTED_SYS%
echo  Profil       : %CFG_PROFILE_NAME%
echo  Motor        : %LARP_EXE%
echo ------------------------------------------------------------------------
echo  AKTIF DEGERLER:
echo    [1] Hizli Mod: MAKSIMUM FPS (Tum golge kapali, uzak doku 3.5x, doku -1)
echo    [2] Hizli Mod: KALITE + FPS DENGELI (Otomatik sisteme sifirla)
echo    [3] Uzak Doku Akisi (LARP_TEX_DIST_SCALE) : %CFG_TEX_DIST_SCALE% (auto / 1.0 / 2.0 / 3.5)
echo    [4] Anizotropik Filtre (LARP_ANISO_MIN)   : %CFG_ANISO_MIN%x (0 / 4 / 8 / 16)
echo    [5] Golge Politikasi                      : Mesh=%CFG_SHADOW_MESH% ^| Yarim=%CFG_HALF_SHADOW% ^| Kapat=%CFG_NO_SHADOWS%
echo    [6] Konsol / Kontrol                      : %CFG_CONSOLE% ^| %CFG_INPUT%
echo    [7] Offline Shader Precompile Calistir
echo    [8] NVIDIA Shader Heap Ayarla (1024/2048 MiB - Yonetici ister)
echo    [9] Kaydet ve Oyunu Baslat (PLAY.cmd)
echo    [0] Cikis
echo ========================================================================
echo.
choice /c 1234567890 /n /m "Seciminiz [0-9]: "
if errorlevel 10 goto :EOF
if errorlevel 9 (
    call :SAVE_CUSTOM
    call "%LARP_ROOT%\PLAY.cmd"
    goto :EOF
)
if errorlevel 8 goto :NV_HEAP
if errorlevel 7 goto :PRECOMPILE
if errorlevel 6 goto :TOGGLE_PROFILE
if errorlevel 5 goto :TOGGLE_SHADOW
if errorlevel 4 goto :TOGGLE_ANISO
if errorlevel 3 goto :TOGGLE_DIST
if errorlevel 2 (
    if exist "%CUSTOM_FILE%" del /f /q "%CUSTOM_FILE%" >nul 2>&1
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%LARP_ROOT%\scripts\auto-tune.ps1" -OutFile "%AUTO_FILE%" -LarpRoot "%LARP_ROOT%" -RuntimeDir "%RUNTIME_DIR%" -GameDirFile "%GAME_DIR_FILE%" >nul 2>&1
    if exist "%AUTO_FILE%" call "%AUTO_FILE%"
    goto :MENU
)
if errorlevel 1 (
    set "CFG_PROFILE_NAME=MAKSIMUM FPS MODU"
    set "CFG_CONSOLE=series-s"
    set "CFG_MAX_PSOS=768"
    set "CFG_IDLE_FRAMES=90"
    set "CFG_RING_MB=48"
    set "CFG_SHADOW_MESH=1"
    set "CFG_HALF_SHADOW=1"
    set "CFG_NO_SHADOWS=1"
    set "CFG_TEX_DROP=1"
    set "CFG_TEX_DIST_SCALE=3.5"
    call :SAVE_CUSTOM
    goto :MENU
)
goto :MENU

:TOGGLE_DIST
if "%CFG_TEX_DIST_SCALE%"=="auto" (
    set "CFG_TEX_DIST_SCALE=1.0"
) else if "%CFG_TEX_DIST_SCALE%"=="1.0" (
    set "CFG_TEX_DIST_SCALE=2.0"
) else if "%CFG_TEX_DIST_SCALE%"=="2.0" (
    set "CFG_TEX_DIST_SCALE=3.5"
) else (
    set "CFG_TEX_DIST_SCALE=auto"
)
call :SAVE_CUSTOM
goto :MENU

:TOGGLE_ANISO
if "%CFG_ANISO_MIN%"=="8" (
    set "CFG_ANISO_MIN=16"
) else if "%CFG_ANISO_MIN%"=="16" (
    set "CFG_ANISO_MIN=0"
) else if "%CFG_ANISO_MIN%"=="0" (
    set "CFG_ANISO_MIN=4"
) else (
    set "CFG_ANISO_MIN=8"
)
call :SAVE_CUSTOM
goto :MENU

:TOGGLE_SHADOW
if "%CFG_NO_SHADOWS%"=="1" (
    set "CFG_NO_SHADOWS=0"
    set "CFG_SHADOW_MESH=off"
    set "CFG_HALF_SHADOW=0"
) else if "%CFG_SHADOW_MESH%"=="off" (
    set "CFG_SHADOW_MESH=far"
    set "CFG_HALF_SHADOW=1"
) else if "%CFG_SHADOW_MESH%"=="far" (
    set "CFG_SHADOW_MESH=keep=1"
    set "CFG_HALF_SHADOW=1"
) else (
    set "CFG_SHADOW_MESH=1"
    set "CFG_HALF_SHADOW=1"
    set "CFG_NO_SHADOWS=1"
)
call :SAVE_CUSTOM
goto :MENU

:TOGGLE_PROFILE
if "%CFG_INPUT%"=="auto" (
    set "CFG_INPUT=kbm"
) else if "%CFG_INPUT%"=="kbm" (
    set "CFG_INPUT=xbox"
) else if "%CFG_INPUT%"=="xbox" (
    set "CFG_INPUT=ps"
) else (
    set "CFG_INPUT=auto"
    if "%CFG_CONSOLE%"=="series-s" (set "CFG_CONSOLE=series-x") else (set "CFG_CONSOLE=series-s")
)
call :SAVE_CUSTOM
goto :MENU

:SAVE_CUSTOM
(
    echo set "CFG_PROFILE_NAME=%CFG_PROFILE_NAME%"
    echo set "CFG_CONSOLE=%CFG_CONSOLE%"
    echo set "CFG_INPUT=%CFG_INPUT%"
    echo set "CFG_MAX_PSOS=%CFG_MAX_PSOS%"
    echo set "CFG_IDLE_FRAMES=%CFG_IDLE_FRAMES%"
    echo set "CFG_RING_MB=%CFG_RING_MB%"
    echo set "CFG_SHADOW_MESH=%CFG_SHADOW_MESH%"
    echo set "CFG_HALF_SHADOW=%CFG_HALF_SHADOW%"
    echo set "CFG_NO_SHADOWS=%CFG_NO_SHADOWS%"
    echo set "CFG_TEX_DROP=%CFG_TEX_DROP%"
    echo set "CFG_TEX_DIST_SCALE=%CFG_TEX_DIST_SCALE%"
    echo set "CFG_ANISO_MIN=%CFG_ANISO_MIN%"
) > "%CUSTOM_FILE%"
exit /b 0

:PRECOMPILE
cls
if not exist "%LARP_EXE%" (
    echo HATA: larp.exe bulunamadi. Once cargo build --release -p larp calistirin.
    pause
    goto :MENU
)
set "LARP_CACHE_DIR=%RUNTIME_DIR%\cache"
set "LARP_DATA_DIR=%RUNTIME_DIR%\data"
set "LARP_MESH_MULTIPASS=0"
set "LARP_MESH_SEMANTIC=0"
"%LARP_EXE%" precompile
echo.
pause
goto :MENU

:NV_HEAP
cls
net session >nul 2>&1
if errorlevel 1 (
    echo HATA: AYARLAR.cmd dosyasini Yonetici olarak calistirin.
    pause
    goto :MENU
)
echo [1] 1024 MiB (6-10 GB VRAM)   [2] 2048 MiB (11-12 GB+ VRAM)   [3] Iptal
choice /c 123 /n /m "Secim: "
if errorlevel 3 goto :MENU
if errorlevel 2 ("%LARP_EXE%" nv-profile --mb 2048) else ("%LARP_EXE%" nv-profile --mb 1024)
"%LARP_EXE%" nv-profile
pause
goto :MENU
