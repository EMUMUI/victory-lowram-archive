@echo off
chcp 65001 >nul
title GTA6 - victory-lowram (保守)
cd /d E:\victory-lowram
set "GAME=E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK\game_scarlett_master.exe"

rem 只开最保守的两项：不阻塞等纹理、建管线少等
set VICTORY_TEXTURE_NO_WAIT=1
set VICTORY_PIPELINE_WAIT_MS=24

echo ============================================
echo   victory-lowram 保守模式（其余全默认）
echo   卡满/掉设备时用这个排查
echo ============================================
echo.
"target\release\victory.exe" run "%GAME%" --execute
echo.
taskkill /f /im victory.exe 2>nul
pause
