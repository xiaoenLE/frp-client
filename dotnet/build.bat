@echo off
chcp 936 >nul
setlocal enabledelayedexpansion
cd /d "%~dp0"

rem ===== 从 FrpClient.csproj 读取版本号，文件名与 exe 版本信息保持一致 =====
set "VERLINE="
for /f "delims=" %%a in ('findstr /c:"<Version>" FrpClient.csproj') do (
    if not defined VERLINE set "VERLINE=%%a"
)
set "VER=!VERLINE:<Version>=!"
set "VER=!VER:</Version>=!"
set "VER=!VER: =!" 
if not defined VER (
    echo [错误] 没能从 FrpClient.csproj 读到版本号
    pause
    exit /b 1
)
echo ==========================================
echo   FRP 客户端  打包脚本  版本 v%VER%
echo ==========================================
echo.

echo [1/4] 编译完整版（内嵌 frpc.exe，约 6MB）...
if exist out rmdir /s /q out
dotnet build FrpClient.csproj -c Release -o out
if errorlevel 1 goto fail

echo.
echo [2/4] 编译精简版（不内嵌，约 60KB）...
if exist out-lite rmdir /s /q out-lite
if exist obj rmdir /s /q obj
dotnet build FrpClient.csproj -c Release -p:Lite=true -o out-lite
if errorlevel 1 goto fail

echo.
echo [3/4] 生成带版本号的文件...
copy /y "out\FrpClient.exe" "..\FrpClient-v%VER%.exe" >nul
copy /y "out-lite\FrpClient-lite.exe" "..\FrpClient-lite-v%VER%.exe" >nul

echo.
echo [4/4] 部署到 C:\tools_frp ...
if not exist "C:\tools_frp" mkdir "C:\tools_frp"
copy /y "out\FrpClient.exe" "C:\tools_frp\FrpClient.exe" >nul
copy /y "out-lite\FrpClient-lite.exe" "C:\tools_frp\FrpClient-lite.exe" >nul
copy /y "out\FrpClient.exe" "..\FrpClient.exe" >nul
copy /y "out-lite\FrpClient-lite.exe" "..\FrpClient-lite.exe" >nul

if exist out rmdir /s /q out
if exist out-lite rmdir /s /q out-lite
if exist obj rmdir /s /q obj

echo.
echo ==========================================
echo 完成  版本 v%VER%
echo   完整版  : ..\FrpClient-v%VER%.exe        （单文件，6MB）
echo   精简版  : ..\FrpClient-lite-v%VER%.exe   （60KB，需配 frpc.exe）
echo   已部署  : C:\tools_frp\FrpClient.exe
echo ==========================================
pause
exit /b 0

:fail
echo.
echo [失败] 编译没通过，请检查上面的错误
pause
exit /b 1
