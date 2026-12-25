@echo off
setlocal
cd /d "%~dp0"

rem Locate cargo (installed by rustup)
if exist "%USERPROFILE%\.cargo\bin\cargo.exe" set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
where cargo >nul 2>nul
if errorlevel 1 (
    echo [ERROR] cargo not found. Install Rust first: https://rustup.rs
    exit /b 1
)

rem GNU toolchain helpers (dlltool / windres) for this machine
if exist "C:\tools\frp-rust-binutils\bin\windres.exe" set "PATH=C:\tools\frp-rust-binutils\bin;%PATH%"

rem Use the gcc bundled with rustup as the linker for x86_64-pc-windows-gnu target
for /f "delims=" %%i in ('rustc --print sysroot') do set "SYSROOT=%%i"
set "RS_GCC=%SYSROOT%\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained\x86_64-w64-mingw32-gcc.exe"
if exist "%RS_GCC%" set "CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=%RS_GCC%"

rem Read version from Cargo.toml (keep filenames versioned)
set "VER="
for /f "tokens=2 delims== " %%v in ('findstr /b "version" Cargo.toml') do set "VER=%%~v"
if "%VER%"=="" set "VER=0.0.0"
set "OUTNAME=FrpClient-Rust-v%VER%.exe"

echo [1/3] Building release binary (v%VER%)...
cargo build --release
if errorlevel 1 goto fail

echo [2/3] Copying output...
if not exist out mkdir out
copy /y "target\release\FrpClient.exe" "out\%OUTNAME%" >nul

echo [3/3] Copying to parent folder...
copy /y "target\release\FrpClient.exe" "..\%OUTNAME%" >nul
copy /y "target\release\FrpClient.exe" "out\FrpClient-Rust.exe" >nul
copy /y "target\release\FrpClient.exe" "..\FrpClient-Rust.exe" >nul

for %%A in ("out\%OUTNAME%") do set "SIZE=%%~zA"
echo.
echo Done. out\%OUTNAME%  (%SIZE% bytes)
exit /b 0

:fail
echo [FAILED] build error, see messages above.
exit /b 1
