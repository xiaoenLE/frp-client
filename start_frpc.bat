@echo off
chcp 65001 >nul
rem 不带界面的启动方式；frpc.exe 与 frpc.toml 都在 C:\tools_frp
cd /d "C:\tools_frp"
echo Starting frpc client (config: C:\tools_frp\frpc.toml)...
echo Press Ctrl+C to stop.
frpc.exe -c frpc.toml
pause
