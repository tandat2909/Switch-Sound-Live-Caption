<#
.SYNOPSIS
  Build Switch Sound trên Windows (MSVC) và đóng gói.

.DESCRIPTION
  1. Kiểm tra công cụ: Rust (toolchain MSVC), Visual Studio Build Tools (C++),
     LLVM/clang (bindgen), CMake, Vulkan SDK (Whisper chạy GPU), Git, NSIS (trình cài đặt).
  2. cargo build --release cho cả workspace.
  3. Gom 4 file .exe + DLL đi kèm + giấy phép + icon vào dist\switch-sound-windows-x64\.
  4. Nén thành dist\switch-sound-<version>-windows-x64.zip (bản chạy không cần cài).
  5. Tạo trình cài đặt dist\switch-sound-<version>-windows-x64-setup.exe bằng NSIS.
  6. (-Cuda) Gói CUDA tải thêm dist\switch-sound-cuda-<version>-windows-x64.zip: switch-sound-whisper-cuda.exe
     + cudart / cuBLAS. Người dùng có card NVIDIA giải nén vào %LOCALAPPDATA%\switch-sound\cuda\ (hoặc cạnh
     switch-sound-gui.exe); app tự dùng bản CUDA khi chạy GPU. Cần CUDA Toolkit (winget install Nvidia.CUDA).

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\build-windows.ps1
  powershell -ExecutionPolicy Bypass -File .\build-windows.ps1 -Jobs 4 -SkipInstaller
  powershell -ExecutionPolicy Bypass -File .\build-windows.ps1 -SkipInstaller -Cuda
#>
[CmdletBinding()]
param(
    # Số job song song cho cargo (mặc định: số nhân CPU).
    [int]$Jobs = 0,
    # Không tạo trình cài đặt NSIS (chỉ thư mục + .zip).
    [switch]$SkipInstaller,
    # Không build lại, chỉ gom file và đóng gói từ target\release có sẵn.
    [switch]$NoBuild,
    # Build thêm gói CUDA tải riêng (Whisper chạy CUDA trên card NVIDIA). Cần CUDA Toolkit.
    [switch]$Cuda
)

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

$Binaries = @('switch-sound-gui', 'switch-sound', 'switch-sound-translate', 'switch-sound-whisper')

function Write-Step([string]$msg) { Write-Host "==> $msg" -ForegroundColor Cyan }

function Find-Command([string]$name) {
    $c = Get-Command $name -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($c) { return $c.Source }
    return $null
}

# ---------------------------------------------------------------------------
# 1. Kiểm tra công cụ
# ---------------------------------------------------------------------------
Write-Step 'Kiểm tra công cụ'
$missing = @()

# Rust, toolchain MSVC (sherpa-onnx, CTranslate2, whisper.cpp cần MSVC; không dùng GNU).
$rustc = Find-Command 'rustc'
if (-not $rustc -or -not (Find-Command 'cargo')) {
    $missing += 'Rust: winget install Rustlang.Rustup ; rustup default stable-x86_64-pc-windows-msvc'
} else {
    $hostLine = (& rustc -vV | Select-String '^host:').ToString()
    if ($hostLine -notmatch 'windows-msvc') {
        $missing += "Rust toolchain MSVC (đang dùng '$hostLine'): rustup default stable-x86_64-pc-windows-msvc"
    } else {
        Write-Host "  Rust        : $((& rustc --version))"
    }
}

# Visual Studio / Build Tools với bộ C++ (cl.exe, link.exe).
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vsPath = $null
if (Test-Path $vswhere) {
    $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
}
if (-not $vsPath) {
    $missing += 'Visual Studio Build Tools (C++): winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"'
} else {
    Write-Host "  MSVC        : $vsPath"
}

# LLVM/clang: bindgen (whisper-rs-sys, ...) cần libclang.dll.
if (-not $env:LIBCLANG_PATH) {
    foreach ($d in @("$env:ProgramFiles\LLVM\bin", "${env:ProgramFiles(x86)}\LLVM\bin")) {
        if (Test-Path (Join-Path $d 'libclang.dll')) { $env:LIBCLANG_PATH = $d; break }
    }
}
if (-not $env:LIBCLANG_PATH -or -not (Test-Path (Join-Path $env:LIBCLANG_PATH 'libclang.dll'))) {
    $missing += 'LLVM/clang (libclang.dll cho bindgen): winget install LLVM.LLVM   (hoặc đặt LIBCLANG_PATH)'
} else {
    Write-Host "  libclang    : $env:LIBCLANG_PATH"
}

# CMake: CTranslate2, whisper.cpp.
if (-not (Find-Command 'cmake')) {
    $missing += 'CMake: winget install Kitware.CMake'
} else {
    Write-Host "  CMake       : $((& cmake --version | Select-Object -First 1))"
}

# Vulkan SDK: whisper.cpp bật Vulkan (GPU mọi hãng). Cần vulkan-1.lib và glslc.exe.
$vk = $env:VULKAN_SDK
if (-not $vk -or -not (Test-Path (Join-Path $vk 'Lib\vulkan-1.lib')) -or -not (Test-Path (Join-Path $vk 'Bin\glslc.exe'))) {
    $missing += 'Vulkan SDK (biến VULKAN_SDK): winget install KhronosGroup.VulkanSDK   rồi mở lại PowerShell'
} else {
    Write-Host "  Vulkan SDK  : $vk"
}

# Git: một số build script tải mã nguồn phụ thuộc.
if (-not (Find-Command 'git')) {
    $missing += 'Git: winget install Git.Git'
} else {
    Write-Host "  Git         : $((& git --version))"
}

# NSIS: chỉ cần khi tạo trình cài đặt.
$makensis = $null
if (-not $SkipInstaller) {
    $makensis = Find-Command 'makensis'
    if (-not $makensis) {
        foreach ($p in @("${env:ProgramFiles(x86)}\NSIS\makensis.exe", "$env:ProgramFiles\NSIS\makensis.exe")) {
            if (Test-Path $p) { $makensis = $p; break }
        }
    }
    if (-not $makensis) {
        $missing += 'NSIS (trình cài đặt): winget install NSIS.NSIS   (hoặc chạy với -SkipInstaller)'
    } else {
        Write-Host "  NSIS        : $makensis"
    }
}

# CUDA Toolkit: chỉ cần cho gói CUDA (-Cuda).
if ($Cuda) {
    if (-not $env:CUDA_PATH) { $env:CUDA_PATH = [Environment]::GetEnvironmentVariable('CUDA_PATH', 'Machine') }
    if (-not $env:CUDA_PATH -or -not (Test-Path (Join-Path $env:CUDA_PATH 'bin\nvcc.exe'))) {
        $missing += 'CUDA Toolkit (gói CUDA): winget install Nvidia.CUDA   rồi mở lại PowerShell'
    } else {
        $env:Path = (Join-Path $env:CUDA_PATH 'bin') + ';' + $env:Path
        Write-Host "  CUDA        : $env:CUDA_PATH"
    }
}

if ($missing.Count -gt 0) {
    Write-Host ''
    Write-Host 'Thiếu công cụ:' -ForegroundColor Red
    $missing | ForEach-Object { Write-Host "  - $_" -ForegroundColor Red }
    exit 1
}

# ---------------------------------------------------------------------------
# 2. Build
# ---------------------------------------------------------------------------
$version = (Select-String -Path 'Cargo.toml' -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
# CMake dùng Ninja thay MSBuild (trừ khi đã đặt CMAKE_GENERATOR): MSBuild tạo thư mục .tlog lồng rất sâu
# (whisper.cpp + Vulkan: ...\vulkan-shaders-gen-build\CMakeFiles\CMakeScratch\TryCompile-x\x.dir\Debug\x.tlog),
# vượt giới hạn 260 ký tự của Windows kể cả khi thư mục build đã ngắn. Ninja đi kèm Visual Studio Build Tools.
if (-not $env:CMAKE_GENERATOR) {
    $ninja = Find-Command 'ninja'
    if (-not $ninja) {
        $bundled = Join-Path $vsPath 'Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja\ninja.exe'
        if (Test-Path $bundled) { $env:Path = (Split-Path $bundled) + ';' + $env:Path; $ninja = $bundled }
    }
    $vcvars = Join-Path $vsPath 'VC\Auxiliary\Build\vcvars64.bat'
    if ($ninja -and (Test-Path $vcvars)) {
        # Ninja không tự tìm MSVC như MSBuild: nạp môi trường của vcvars64 (cl, link, INCLUDE, LIB) vào phiên này.
        cmd /c "`"$vcvars`" >nul 2>&1 && set" | ForEach-Object {
            if ($_ -match '^([^=]+)=(.*)$') { Set-Item -Path "env:$($matches[1])" -Value $matches[2] }
        }
        $env:CMAKE_GENERATOR = 'Ninja'
        Write-Host "  CMake       : Ninja ($ninja)"
    } else {
        Write-Host '  CMake       : MSBuild (không tìm thấy Ninja; nếu lỗi "exceeds the OS max path limit" thì cài Ninja)'
    }
}

# Thư mục build NGẮN ở gốc ổ đĩa (VD D:\sst): whisper.cpp (CMake + MSBuild, backend Vulkan) tạo thư mục
# lồng rất sâu, đặt dưới <dự án>\target thì vượt giới hạn 260 ký tự của Windows và MSBuild báo
# "exceeds the OS max path limit". Đặt CARGO_TARGET_DIR nếu muốn chỗ khác (càng ngắn càng tốt).
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path ([System.IO.Path]::GetPathRoot($PSScriptRoot)) 'sst'
}
$targetDir = $env:CARGO_TARGET_DIR
Write-Host "  Thư mục build: $targetDir"
$release = Join-Path $targetDir 'release'

if (-not $NoBuild) {
    Write-Step "cargo build --release (phiên bản $version)"
    # Mọi thứ trừ tiến trình dịch (runtime C mặc định của Rust: /MD).
    $cargoArgs = @('build', '--release', '-p', 'switch-sound-app', '-p', 'switch-sound-cli', '-p', 'switch-sound-whisper')
    if ($Jobs -gt 0) { $cargoArgs += @('-j', "$Jobs") }
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo build lỗi (mã $LASTEXITCODE)" }

    # Tiến trình dịch (CTranslate2): ct2rs-sys luôn biên dịch với runtime C tĩnh (/MT) trên Windows, còn
    # sentencepiece-sys chỉ dùng /MT khi có crt-static; lệch nhau thì link báo LNK2038 "RuntimeLibrary mismatch".
    # Build riêng với crt-static, trong thư mục build riêng (cờ khác nhau không dùng chung được bộ đệm).
    Write-Step 'cargo build --release -p switch-sound-translate (crt-static)'
    $oldFlags = $env:RUSTFLAGS
    $env:RUSTFLAGS = (("$oldFlags -C target-feature=+crt-static").Trim())
    $env:CARGO_TARGET_DIR = "$targetDir-mt"
    try {
        $trArgs = @('build', '--release', '-p', 'switch-sound-translate')
        if ($Jobs -gt 0) { $trArgs += @('-j', "$Jobs") }
        & cargo @trArgs
        if ($LASTEXITCODE -ne 0) { throw "cargo build switch-sound-translate lỗi (mã $LASTEXITCODE)" }
        Copy-Item (Join-Path "$targetDir-mt" 'release\switch-sound-translate.exe') $release -Force
    } finally {
        $env:RUSTFLAGS = $oldFlags
        $env:CARGO_TARGET_DIR = $targetDir
    }

    if ($Cuda) {
        # Whisper bản CUDA (có cả backend Vulkan), thư mục build riêng vì cờ khác bản thường.
        # Kiến trúc GPU (CMake đọc biến CUDAARCHS): mã máy cho Turing (GTX 16 / RTX 20 / Quadro T),
        # Ampere (RTX 30), Ada (RTX 40), Blackwell (RTX 50), thêm PTX 7.5 để card khác từ 7.5 trở lên
        # tự biên dịch lúc chạy. CUDA 13 không còn hỗ trợ card dưới 7.5.
        Write-Step 'cargo build --release -p switch-sound-whisper --features cuda'
        if (-not $env:CUDAARCHS) { $env:CUDAARCHS = '75-virtual;75-real;86-real;89-real;120-real' }
        $env:CARGO_TARGET_DIR = "$targetDir-cuda"
        try {
            $cuArgs = @('build', '--release', '-p', 'switch-sound-whisper', '--features', 'cuda')
            if ($Jobs -gt 0) { $cuArgs += @('-j', "$Jobs") }
            & cargo @cuArgs
            if ($LASTEXITCODE -ne 0) { throw "cargo build switch-sound-whisper (cuda) lỗi (mã $LASTEXITCODE)" }
            Copy-Item (Join-Path "$targetDir-cuda" 'release\switch-sound-whisper.exe') (Join-Path $release 'switch-sound-whisper-cuda.exe') -Force
        } finally {
            $env:CARGO_TARGET_DIR = $targetDir
        }
    }
}

# ---------------------------------------------------------------------------
# 3. Gom file
# ---------------------------------------------------------------------------
$dist = Join-Path $PSScriptRoot 'dist'
$out = Join-Path $dist 'switch-sound-windows-x64'
Write-Step "Gom file vào $out"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force -Path $out | Out-Null

foreach ($b in $Binaries) {
    $exe = Join-Path $release "$b.exe"
    if (-not (Test-Path $exe)) { throw "Không thấy $exe (build chưa xong?)" }
    Copy-Item $exe $out
}
# DLL đi kèm (VD: onnxruntime / sherpa-onnx nếu liên kết động) phải nằm cạnh file .exe.
Get-ChildItem -Path $release -Filter '*.dll' -File -ErrorAction SilentlyContinue | ForEach-Object {
    Copy-Item $_.FullName $out
    Write-Host "  + $($_.Name)"
}
Copy-Item 'LICENSE' (Join-Path $out 'LICENSE.txt')
Copy-Item 'crates\app\ui\fonts\OFL.txt' (Join-Path $out 'OFL-BeVietnamPro.txt')
Copy-Item 'crates\app\ui\icons\logo-256.png' (Join-Path $out 'switch-sound.png')

# switch-sound.ico: ICO chứa thẳng ảnh PNG 256x256 (Windows Vista trở đi đọc được).
$png = [System.IO.File]::ReadAllBytes((Join-Path $PSScriptRoot 'crates\app\ui\icons\logo-256.png'))
$ico = New-Object System.IO.MemoryStream
$w = New-Object System.IO.BinaryWriter($ico)
$w.Write([UInt16]0); $w.Write([UInt16]1); $w.Write([UInt16]1)          # ICONDIR: reserved, type=icon, count
$w.Write([byte]0); $w.Write([byte]0); $w.Write([byte]0); $w.Write([byte]0) # 256x256 (0 = 256), không bảng màu
$w.Write([UInt16]1); $w.Write([UInt16]32)                              # planes, bit/pixel
$w.Write([UInt32]$png.Length); $w.Write([UInt32]22)                    # kích thước, vị trí dữ liệu
$w.Write($png)
$w.Flush()
[System.IO.File]::WriteAllBytes((Join-Path $out 'switch-sound.ico'), $ico.ToArray())
$w.Dispose()

# ---------------------------------------------------------------------------
# 4. Bản .zip chạy không cần cài
# ---------------------------------------------------------------------------
$zip = Join-Path $dist "switch-sound-$version-windows-x64.zip"
Write-Step "Nén $zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $out '*') -DestinationPath $zip

# ---------------------------------------------------------------------------
# 5. Trình cài đặt NSIS
# ---------------------------------------------------------------------------
if (-not $SkipInstaller) {
    $setup = Join-Path $dist "switch-sound-$version-windows-x64-setup.exe"
    Write-Step "Tạo trình cài đặt $setup"
    & $makensis /V2 /INPUTCHARSET UTF8 "/DVERSION=$version" "/DSRCDIR=$out" "/DOUTFILE=$setup" 'packaging\windows\switch-sound.nsi'
    if ($LASTEXITCODE -ne 0) { throw "makensis lỗi (mã $LASTEXITCODE)" }
}

# ---------------------------------------------------------------------------
# 6. Gói CUDA tải thêm
# ---------------------------------------------------------------------------
if ($Cuda) {
    $cudaOut = Join-Path $dist 'switch-sound-cuda-windows-x64'
    Write-Step "Gói CUDA: $cudaOut"
    if (Test-Path $cudaOut) { Remove-Item -Recurse -Force $cudaOut }
    New-Item -ItemType Directory -Force -Path $cudaOut | Out-Null
    $cudaExe = Join-Path $release 'switch-sound-whisper-cuda.exe'
    if (-not (Test-Path $cudaExe)) { throw "Không thấy $cudaExe (build CUDA chưa xong?)" }
    Copy-Item $cudaExe $cudaOut
    # Runtime CUDA mà exe cần (driver nvcuda.dll thì máy có card NVIDIA nào cũng có sẵn).
    # CUDA 13 để DLL trong bin\x64, bản cũ hơn trong bin.
    $cudaBin = @('bin\x64', 'bin') | ForEach-Object { Join-Path $env:CUDA_PATH $_ } | Where-Object { Test-Path (Join-Path $_ 'cudart64_*.dll') } | Select-Object -First 1
    foreach ($pat in 'cudart64_*.dll', 'cublas64_*.dll', 'cublasLt64_*.dll') {
        $dll = Get-ChildItem -Path $cudaBin -Filter $pat | Select-Object -First 1
        if (-not $dll) { throw "Không thấy $pat trong $cudaBin" }
        Copy-Item $dll.FullName $cudaOut
        Write-Host "  + $($dll.Name)"
    }
    Copy-Item 'LICENSE' (Join-Path $cudaOut 'LICENSE.txt')
    Copy-Item (Join-Path $env:CUDA_PATH 'EULA.txt') (Join-Path $cudaOut 'CUDA-EULA.txt') -ErrorAction SilentlyContinue
    $cudaZip = Join-Path $dist "switch-sound-cuda-$version-windows-x64.zip"
    if (Test-Path $cudaZip) { Remove-Item -Force $cudaZip }
    Compress-Archive -Path (Join-Path $cudaOut '*') -DestinationPath $cudaZip
    Write-Host "  Giải nén vào %LOCALAPPDATA%\switch-sound\cuda\ (hoặc cạnh switch-sound-gui.exe)."
}

Write-Step 'Xong'
Get-ChildItem $dist -File | Format-Table Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } } -AutoSize
Write-Host 'Chưa ký số: lần đầu chạy, Windows SmartScreen cảnh báo -> "More info" / "Thông tin thêm" -> "Run anyway" / "Vẫn chạy".'
