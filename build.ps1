# Build script for installer_slint.
#
# UPX is disabled by default. Packing GUI apps can break Slint backgrounds,
# transparent windows, and embedded resources. Use -Compress only when you
# have tested the packed exe visually.

param(
    [switch]$Compress,
    [switch]$DeepCompress
)

$UPX_PATH = "C:\temp_build\upx\upx-5.1.1-win64\upx.exe"
$env:CARGO_TARGET_DIR = "C:\temp_build"

Write-Host "--- Step 1: Build app (release) ---" -ForegroundColor Cyan
cargo build --release

if ($LASTEXITCODE -ne 0) {
    Write-Host "Cargo build failed." -ForegroundColor Red
    exit $LASTEXITCODE
}

$BIN_PATH = "C:\temp_build\release\slint-app.exe"
$DEST_DIR = ".\target\release"
$DEST_PATH = Join-Path $DEST_DIR "slint-app.exe"

if (!(Test-Path $DEST_DIR)) {
    New-Item -ItemType Directory -Path $DEST_DIR -Force | Out-Null
}

Copy-Item $BIN_PATH $DEST_PATH -Force

if (Test-Path ".\apps.txt") {
    Copy-Item ".\apps.txt" (Join-Path $DEST_DIR "apps.txt") -Force
}

if (Test-Path ".\resources") {
    Copy-Item ".\resources" (Join-Path $DEST_DIR "resources") -Recurse -Force
}

if ($Compress) {
    Write-Host "--- Step 2: Compress with UPX ---" -ForegroundColor Cyan
    if (Test-Path $UPX_PATH) {
        if ($DeepCompress) {
            Write-Host "Warning: --ultra-brute can break background/UI effects." -ForegroundColor Yellow
            & $UPX_PATH --best --ultra-brute $DEST_PATH
        } else {
            & $UPX_PATH --best $DEST_PATH
        }

        if ($LASTEXITCODE -ne 0) {
            Write-Host "UPX compression failed." -ForegroundColor Red
            exit $LASTEXITCODE
        }
    } else {
        Write-Host "UPX not found at $UPX_PATH. Build output was left uncompressed." -ForegroundColor Yellow
    }
} else {
    Write-Host "--- Step 2: Skip UPX compression (recommended for UI stability) ---" -ForegroundColor Cyan
}

$FINAL_SIZE = (Get-Item $DEST_PATH).Length / 1MB
Write-Host ("--- Done. Final size: {0:N2} MB ---" -f $FINAL_SIZE) -ForegroundColor Green
Write-Host "Output: $DEST_PATH" -ForegroundColor Gray
