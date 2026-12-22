@echo off
rem Builds build\music-visualizer.exe. Needs only rustup (https://rustup.rs); no Visual Studio, no Windows SDK.
rem Extra arguments go to cargo build, e.g. build.cmd --example analysis_test
setlocal
set RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-gnu
rustup toolchain install %RUSTUP_TOOLCHAIN% --profile minimal -c llvm-tools --no-self-update >nul 2>&1 || (echo Could not set up Rust. Is rustup installed? & exit /b 1)
rem Rust's GNU toolchain ships a dlltool that cannot run alone, and a GNU ld that cannot merge the import
rem libraries this program uses: it links, then crashes at start-up on an import that was never bound. It also
rem ships LLVM's versions of both, which work and pick their role from their file name.
set TOOLS=%~dp0build\tools
if not exist "%TOOLS%" mkdir "%TOOLS%"
for /f "delims=" %%r in ('rustc --print sysroot') do set RUSTBIN=%%r\lib\rustlib\x86_64-pc-windows-gnu\bin
call :tool dlltool.exe llvm-ar.exe || exit /b 1
call :tool ld.exe rust-lld.exe || exit /b 1
set PATH=%TOOLS%;%PATH%
cargo build --release --locked --manifest-path "%~dp0Cargo.toml" %* || exit /b 1
if exist "%~dp0target\release\music-visualizer.exe" copy /y "%~dp0target\release\music-visualizer.exe" "%~dp0build\music-visualizer.exe" >nul
exit /b 0

:tool
if exist "%TOOLS%\%1" del "%TOOLS%\%1"
mklink /h "%TOOLS%\%1" "%RUSTBIN%\%2" >nul 2>&1 || copy "%RUSTBIN%\%2" "%TOOLS%\%1" >nul
exit /b %errorlevel%
