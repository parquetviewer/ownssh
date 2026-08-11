@echo off
setlocal
title OwnSSH Build
cd /d "%~dp0"

echo.
echo  ================================
echo   Building OwnSSH for Windows
echo  ================================
echo.

if not exist "node_modules" (
    echo [1/3] Installing dependencies...
    call npm install
    if errorlevel 1 ( echo ERROR: npm install failed & pause & exit /b 1 )
) else (
    echo [1/3] Dependencies OK
)

echo [2/3] Compiling...
call npm run build
if errorlevel 1 ( echo ERROR: Build failed & pause & exit /b 1 )

echo [3/3] Packaging...
set CSC_IDENTITY_AUTO_DISCOVERY=false
call npx electron-builder --win
if errorlevel 1 (
    echo.
    echo Packaging failed - unpacking the signing tools by hand and retrying.
    echo Their archive carries macOS symlinks that Windows refuses to create
    echo without elevation; everything Windows actually needs extracts fine.
    echo.
    call :unpack_wincodesign
    call npx electron-builder --win
    if errorlevel 1 ( echo ERROR: Packaging failed & pause & exit /b 1 )
)

echo.
echo  ================================
echo   Done! Files are in: release\
echo   - "OwnSSH 1.0.0.exe"      portable, run directly
echo   - OwnSSH-1.0.0-win.zip    zip archive
echo  ================================
echo.
explorer release
pause
exit /b 0

:: Extracts the winCodeSign package into the cache the way electron-builder
:: expects to find it. Bump the directory name if a newer electron-builder
:: starts fetching another winCodeSign release.
:unpack_wincodesign
set "CACHE=%LOCALAPPDATA%\electron-builder\Cache\winCodeSign"
set "SEVENZIP=%~dp0node_modules\7zip-bin\win\x64\7za.exe"
set "TOOLS=%CACHE%\winCodeSign-2.6.0"
if exist "%TOOLS%\rcedit-x64.exe" exit /b 0
if not exist "%SEVENZIP%" ( echo Cannot find 7za.exe in node_modules & exit /b 0 )
for %%F in ("%CACHE%\*.7z") do (
    "%SEVENZIP%" x -bd -y -o"%TOOLS%" "%%F" >nul 2>&1
    if exist "%TOOLS%\rcedit-x64.exe" (
        echo Signing tools ready.
        exit /b 0
    )
)
echo Could not prepare the signing tools automatically.
exit /b 0
