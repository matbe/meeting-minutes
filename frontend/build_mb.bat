@echo off
REM Meetily Build Script - CPU-only portable build by default
REM GPU builds available as explicit opt-in (gpu, cuda, vulkan)

setlocal enabledelayedexpansion

if "%~1" == "debug" (
    set "DEBUG=true"
) else if "%~1" == "check" (
    set "CHECK=true"
) else if "%~1" == "gpu" (
    set "GPU_AUTO=true"
) else if "%~1" == "cuda" (
    set "GPU_CUDA=true"
) else if "%~1" == "vulkan" (
    set "GPU_VULKAN=true"
) else if "%~1" == "help" (
    call :_print_help
    exit /b 0
) else if "%~1" == "--help" (
    call :_print_help
    exit /b 0
) else if "%~1" == "-h" (
    call :_print_help
    exit /b 0
) else if "%~1" == "/?" (
    call :_print_help
    exit /b 0
) else (
    set "DEBUG=false"
)

echo Building Meetily application...

REM Kill any existing processes on port 3118
for /f "tokens=5" %%a in ('netstat -aon ^| findstr :3118 2^>nul') do (
    taskkill /PID %%a /F >nul 2>&1
)

set "LIBCLANG_PATH=C:\Program Files\LLVM\bin"

if exist "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" (
    call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
) else if exist "C:\Program Files\Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat" (
    set "LIBCLANG_PATH=C:\Program Files\Microsoft Visual Studio\2022\Enterprise\VC\Tools\Llvm\x64\bin"
    call "C:\Program Files\Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
) else if exist "C:\Program Files (x86)\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat" (
    call "C:\Program Files (x86)\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
) else if exist "C:\Program Files (x86)\Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat" (
    call "C:\Program Files\Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
) else if exist "C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat" (
    call "C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
)

echo Environment setup complete.

if "!DEBUG!" == "true" (
    echo Starting development mode ^(CPU-only, portable^)...
    call pnpm run tauri:dev:cpu
    exit /b !errorlevel!
)

if "!CHECK!" == "true" (
    echo Running cargo check ^(CPU-only^)...
    cd src-tauri
    cargo check --no-default-features
    if !errorlevel! neq 0 exit /b 1
    cd ..
    exit /b 0
)

if "!GPU_CUDA!" == "true" (
    REM Set CUDA arch (CUDA 12+ minimum: 75=Turing, 80/86=Ampere, 89=Ada, 90=Hopper, 100/120=Blackwell/5090)
    set "CMAKE_CUDA_ARCHITECTURES=75;80;86;89;90;100;120"
    set "CUDAARCHS=75;80;86;89;90;100;120"
    set "CMAKE_CUDA_STANDARD=17"
    set "CMAKE_CXX_STANDARD=17"
    set "CUDAFLAGS=-std=c++17"
)

REM The summary model runs in the llama-helper sidecar, so it needs the same GPU feature as the app.
REM It is built on every run: a helper left over from another mode would silently run on the CPU.
set "HELPER_GPU="
if "!GPU_CUDA!" == "true" set "HELPER_GPU=cuda"
if "!GPU_VULKAN!" == "true" set "HELPER_GPU=vulkan"
if "!GPU_AUTO!" == "true" (
    for /f "delims=" %%i in ('node scripts/auto-detect-gpu.js 2^>nul') do set "HELPER_GPU=%%i"
)
set "HELPER_FEATURES="
if "!HELPER_GPU!" == "cuda" set "HELPER_FEATURES=--features cuda"
if "!HELPER_GPU!" == "vulkan" set "HELPER_FEATURES=--features vulkan"

for /f "tokens=2" %%i in ('rustc -vV ^| findstr "host:"') do set TARGET_TRIPLE=%%i
set "BINARIES_DIR=src-tauri\binaries"
set "HELPER_DIR=..\llama-helper"
echo Building llama-helper sidecar !HELPER_FEATURES!...
pushd "!HELPER_DIR!"
REM llama.cpp's bundled cpp-httplib does not compile against OpenSSL 4; the helper never uses HTTPS.
set "CMAKE_DISABLE_FIND_PACKAGE_OpenSSL=TRUE"
call cargo build --release !HELPER_FEATURES!
if !errorlevel! neq 0 (
    echo Error: llama-helper build failed
    popd
    exit /b 1
)
set "CMAKE_DISABLE_FIND_PACKAGE_OpenSSL="
popd
if not exist "!BINARIES_DIR!" mkdir "!BINARIES_DIR!"
copy /y "..\target\release\llama-helper.exe" "!BINARIES_DIR!\llama-helper-!TARGET_TRIPLE!.exe" >nul
if !errorlevel! neq 0 (
    echo Error: could not copy llama-helper to !BINARIES_DIR!. Is Meetily still running?
    exit /b 1
)

if "!GPU_AUTO!" == "true" (
    echo Building with AUTO-DETECTED GPU support...
    echo WARNING: This binary will ONLY run on machines with the same GPU libraries installed!
    call pnpm run tauri:build
    goto :build_done
)

if "!GPU_CUDA!" == "true" (
    echo Building with NVIDIA CUDA support...
    echo WARNING: This binary will REQUIRE cublas DLLs on the target machine!
    call pnpm run tauri:build:cuda
    goto :build_done
)

if "!GPU_VULKAN!" == "true" (
    echo Building with Vulkan GPU support...
    echo WARNING: This binary will REQUIRE Vulkan runtime on the target machine!
    call pnpm run tauri:build:vulkan
    goto :build_done
)

echo Building PORTABLE binary ^(CPU-only - works on ANY machine^)...
call pnpm run tauri:build:cpu

:build_done

if !errorlevel! neq 0 (
    echo Error: Build failed
    exit /b 1
)

REM Ensure bundled templates are present in release output directory
if exist "src-tauri\templates-generated" (
    if not exist "..\target\release\templates-generated" mkdir "..\target\release\templates-generated" >nul 2>&1
    copy /y "src-tauri\templates-generated\*.json" "..\target\release\templates-generated\" >nul 2>&1
    if not exist "..\target\release\templates" mkdir "..\target\release\templates" >nul 2>&1
    copy /y "src-tauri\templates-generated\*.json" "..\target\release\templates\" >nul 2>&1
)

echo.
echo Build completed!

if "!GPU_AUTO!" == "true" (
    echo NOTE: This is a GPU-accelerated binary. It requires matching GPU libraries on the target machine.
) else if "!GPU_CUDA!" == "true" (
    echo NOTE: This is a CUDA binary. It requires NVIDIA CUDA libraries ^(cublas64_xx.dll^) on the target machine.
) else if "!GPU_VULKAN!" == "true" (
    echo NOTE: This is a Vulkan binary. It requires Vulkan runtime on the target machine.
) else (
    echo This is a PORTABLE binary - runs on ANY machine ^(CPU processing, no GPU dependencies^).
)
exit /b 0

:_print_help
echo Meetily Build Script - Portable CPU build with optional GPU variants
echo Usage: build_mb.bat [debug^|check^|gpu^|cuda^|vulkan^|help]
echo.
echo OPTIONS:
echo   ^(none^)    Build PORTABLE binary ^(CPU-only, works on ANY machine^)
echo   debug     Start development with Tauri serving ^(CPU-only^)
echo   check     Verify code compiles
echo   gpu       Build with auto-detected GPU ^(NOT portable^)
echo   cuda      Build with NVIDIA CUDA ^(requires CUDA on target^)
echo   vulkan    Build with Vulkan GPU ^(requires Vulkan on target^)
echo   help      Show this message
echo.
echo IMPORTANT: GPU builds create binaries that ONLY work on machines
echo with the corresponding GPU libraries installed.
echo The default build ^(no arguments^) creates a portable CPU binary.
exit /b 0