@echo off
chcp 65001 >nul
title Nexus hub
cd /d "%~dp0"
echo 正在启动 Nexus hub...
echo 启动后会在下面打印一个带 token 的网址，用浏览器打开它。
echo 关掉这个窗口就等于停掉 hub。
echo.
nexusd.exe 8080
echo.
echo hub 已退出。按任意键关闭窗口。
pause >nul
