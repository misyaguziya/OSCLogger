@echo off
cargo build --release --locked --manifest-path "%~dp0Cargo.toml" --target-dir "%~dp0target" || exit /b 1
copy /y "%~dp0target\release\OSCLogger.exe" "%~dp0OSCLogger.exe" >nul
