@echo off
setlocal

set "ZIP_FILE=%~dp0installer_slint.zip"
set "SEVENZIP=C:\Program Files\7-Zip\7z.exe"

:: Kiểm tra tồn tại 7z
if not exist "%SEVENZIP%" (
    echo Khong tim thay 7z tai: %SEVENZIP%
    pause
    exit /b
)

:: Xoá file zip cũ nếu có
if exist "%ZIP_FILE%" del "%ZIP_FILE%"

:: Nén (loại trừ thư mục target)
"%SEVENZIP%" a -tzip "%ZIP_FILE%" "%~dp0*" -xr!target

echo Done! Created: %ZIP_FILE%
pause