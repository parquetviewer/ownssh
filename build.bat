@echo off
title OwnSSH Build

:: Request administrator rights (required for winCodeSign symlinks)
net session >nul 2>&1
if %errorlevel% neq 0 (
    echo Requesting administrator privileges...
    powershell -Command "Start-Process cmd '/c cd /d \"%~dp0\" && \"%~f0\"' -Verb RunAs -Wait"
    exit /b
)

cd /d "%~dp0"

echo.
echo  ================================
echo   Building OwnSSH for Windows
echo  ================================
echo.

:: Clean broken winCodeSign cache if exists
set CACHE_DIR=%LOCALAPPDATA%\electron-builder\Cache\winCodeSign
if exist "%CACHE_DIR%" (
    echo Cleaning winCodeSign cache...
    rmdir /s /q "%CACHE_DIR%"
)

:: Check node_modules
if not exist "node_modules" (
    echo [1/3] Installing dependencies...
    call npm install
    if %errorlevel% neq 0 ( echo ERROR: npm install failed & pause & exit /b 1 )
) else (
    echo [1/3] Dependencies OK
)

:: Build
echo [2/3] Compiling...
call npm run build
if %errorlevel% neq 0 ( echo ERROR: Build failed & pause & exit /b 1 )

:: Package
echo [3/3] Packaging...
set CSC_IDENTITY_AUTO_DISCOVERY=false
call npx electron-builder --win
if %errorlevel% neq 0 ( echo ERROR: Packaging failed & pause & exit /b 1 )

echo.
echo  ================================
echo   Done! Files are in: release\
echo   - OwnSSH*.exe  (portable, run directly)
echo   - OwnSSH*-win.zip  (zip archive)
echo  ================================
echo.
explorer release
pause
