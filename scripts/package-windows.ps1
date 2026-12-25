$ErrorActionPreference = "Stop"

$RootDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$AppName = "Mirror Any Device"
$ArtifactSlug = "MirrorAnyDevice"

$CargoToml = Get-Content (Join-Path $RootDir "Cargo.toml") -Raw
if ($CargoToml -match 'version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
} else {
    throw "Could not determine version from Cargo.toml"
}

$VersionTag = if ($env:ARTIFACT_SUFFIX) { "$Version-$($env:ARTIFACT_SUFFIX)" } else { $Version }
$Arch = if ([Environment]::Is64BitOperatingSystem) { "x86_64" } else { "x86" }
$ServerJar = Join-Path $RootDir "assets\scrcpy-server-v5.0.1"
$PlatformToolsDir = Join-Path $RootDir "assets\platform-tools"
$AdbExe = Join-Path $PlatformToolsDir "adb.exe"

if (-not (Test-Path $ServerJar)) {
    throw "Missing $ServerJar. Run ./scripts/fetch-server.sh first."
}
if (-not (Test-Path $AdbExe)) {
    throw "Missing $AdbExe. Run ./scripts/fetch-adb.sh first."
}

Write-Host "Building release binary ($Arch)..."
cargo build --release --locked -p mirror-app --manifest-path (Join-Path $RootDir "Cargo.toml")
if ($LASTEXITCODE -ne 0) {
    throw "cargo build failed"
}

$BinSrc = Join-Path $RootDir "target\release\mirror-app.exe"
$DistDir = Join-Path $RootDir "dist"
$BundleName = "$ArtifactSlug-$VersionTag-windows-$Arch"
$StageDir = Join-Path $DistDir $BundleName
$ZipPath = Join-Path $DistDir "$BundleName.zip"

if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

Copy-Item $BinSrc (Join-Path $StageDir "$AppName.exe")
Copy-Item $ServerJar (Join-Path $StageDir "scrcpy-server-v5.0.1")

foreach ($adbFile in @("adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll", "NOTICE.txt")) {
    $src = Join-Path $PlatformToolsDir $adbFile
    if (Test-Path $src) {
        Copy-Item $src (Join-Path $StageDir $adbFile)
    }
}

$FfmpegBinDirs = @()
if ($env:FFMPEG_DIR) {
    $FfmpegBinDirs += (Join-Path $env:FFMPEG_DIR "bin")
}
$FfmpegBinDirs += ($env:PATH -split ';' | Where-Object { $_ -and (Test-Path $_) })

$CopiedDlls = @{}
foreach ($dir in $FfmpegBinDirs) {
    if (-not (Test-Path $dir)) { continue }
    $ffDlls = Get-ChildItem -Path $dir -Filter "*.dll" -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^(avcodec|avformat|avutil|swresample|swscale|avfilter|postproc|lib).*\.dll$' }
    if ($ffDlls.Count -gt 0 -and ($ffDlls | Where-Object { $_.Name -like 'avcodec-*.dll' })) {
        foreach ($dll in $ffDlls) {
            if (-not $CopiedDlls.ContainsKey($dll.Name)) {
                Copy-Item $dll.FullName (Join-Path $StageDir $dll.Name)
                $CopiedDlls[$dll.Name] = $true
            }
        }
        break
    }
}

if ($CopiedDlls.Count -eq 0) {
    throw "Could not locate FFmpeg runtime DLLs (avcodec-*.dll, etc.). Set FFMPEG_DIR or add FFmpeg bin/ to PATH."
}

Compress-Archive -Path "$StageDir\*" -DestinationPath $ZipPath -Force
Write-Host "Created Windows bundle: $ZipPath"
