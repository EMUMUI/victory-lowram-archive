@echo off
chcp 65001 >nul
title GTA6 - victory-lowram (世界模式)
cd /d E:\victory-lowram
set "GAME=E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK\game_scarlett_master.exe"

rem —— 纹理等待不再逐帧阻塞 ——
set VICTORY_TEXTURE_NO_WAIT=1

rem —— 建管线每帧等待 500ms -> 24ms，加载期更顺 ——
set VICTORY_PIPELINE_WAIT_MS=24

rem —— 作者 README 的世界模式组合（帧时间 420-450ms -> 240-350ms）——
set VICTORY_RELAY=2
set VICTORY_LATE_WAIT=3
set VICTORY_WIDE_BACK=1
set VICTORY_CARD_BUFFERS_MIN_MB=1
set VICTORY_CARD_BUFFERS_MB=1024

rem —— 卡上为世界首帧的 buffer 拷贝留房间（作者默认已开，显式写上）——
set VICTORY_CARD_ROOM_FOR_BUFFERS=1

echo ============================================
echo   victory-lowram 9376fd6  /  世界模式
echo   作者 4070 12G 实测 240-350 ms（2-4 fps）
echo   本机 8G 卡未测，掉设备请用 play_fork_safe.bat
echo ============================================
echo.
"target\release\victory.exe" run "%GAME%" --execute
echo.
taskkill /f /im victory.exe 2>nul
pause
