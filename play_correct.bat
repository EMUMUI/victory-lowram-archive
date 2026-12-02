@echo off
chcp 65001 >nul
title GTA6 - victory-lowram（正确画面 + 最快版）
cd /d E:\victory-lowram
set "GAME=E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK\game_scarlett_master.exe"

rem ============================================================
rem  实测配置（2026-11-26，见 notes\baseline-8gb.md 第三十六节）
rem
rem  画面修复（人物脸部/皮肤黑色纹理）：
rem    CARD_ROOM_FOR_TARGETS_MB 3072 -> 512，ROOM_PERCENT 90 -> 95
rem    让显存真腾出空间，纹理才拿得到 host copy。
rem    95 比 97 快约 30%%，且人物肤色同样正确（同镜头对照过）。
rem
rem  速度：
rem    TEXTURE_NO_WAIT   纹理等锁 848 ms -> 3-17 ms
rem    INDIRECT_WINDOW   GPU -28%%
rem    WIDE_MERGE        copy-back 摊到 8 线程
rem
rem  ★ 不要开 LEVELS_ON_DEMAND：
rem    干净 A/B 实测它让世界段慢 25-30%%（328-346 -> 425-546 ms），
rem    只换来 2.2 GB 显存——而我们先死在内存/commit，不是死显存。
rem    关掉后仍跑到 7,722 draws 不崩。
rem ============================================================
set VICTORY_TEXTURE_NO_WAIT=1
set VICTORY_CARD_ROOM_FOR_TARGETS_MB=512
set VICTORY_TEXTURE_ROOM_PERCENT=95
set VICTORY_INDIRECT_WINDOW=1
set VICTORY_WIDE_MERGE=1

rem —— 预热键：让 translate --warm 和跑局用同一把缓存键（第三十六节）——
set VICTORY_HOST_WAVE=32
set VICTORY_VIEW_LIMIT=1000000

rem —— 缓存与数据目录固定到 E 盘，避免落到 %LOCALAPPDATA% ——
set VICTORY_CACHE_DIR=E:\victory-cache
set VICTORY_DATA_DIR=E:\victory-data

echo ============================================
echo   正确画面 + 最快版
echo   TEXTURE_NO_WAIT / INDIRECT_WINDOW / WIDE_MERGE
echo   room 512MB + 95%%
echo   不开 LEVELS_ON_DEMAND（实测慢 25-30%%）
echo.
echo   预期：世界段 328-346 ms（约 2.9-3.0 fps），到世界 31-74 秒
echo   提示：本版内存仍紧，掉设备属预期，
echo         长时间跑请用 scripts\run_guarded.ps1
echo ============================================
echo.
"target\release\victory.exe" run "%GAME%" --execute
echo.
taskkill /f /im victory.exe 2>nul
pause
