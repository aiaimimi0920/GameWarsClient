param(
  [string]$NdkHome = $env:ANDROID_NDK_HOME,
  [int]$ApiLevel = 26
)
$ErrorActionPreference = "Stop"
$RootDir = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..")).Path
$JniLibsDir = Join-Path $PSScriptRoot "..\app\src\main\jniLibs"

if (-not $NdkHome -or -not (Test-Path $NdkHome)) {
  throw "请先设置有效的 ANDROID_NDK_HOME 环境变量（要求 Android NDK r26+，支持 minSdk=$ApiLevel）"
}

$PrebuiltRoot = Join-Path $NdkHome "toolchains\llvm\prebuilt"
$HostPrebuilt = Get-ChildItem -Path $PrebuiltRoot -Directory -ErrorAction Stop | Select-Object -First 1
if (-not $HostPrebuilt) {
  throw "未在 $PrebuiltRoot 下找到 NDK LLVM prebuilt 工具链目录"
}
$BinDir = Join-Path $HostPrebuilt.FullName "bin"
$Ext = if ($env:OS -eq "Windows_NT") { ".cmd" } else { "" }

$Arm64Clang = Join-Path $BinDir "aarch64-linux-android$ApiLevel-clang$Ext"
$X64Clang = Join-Path $BinDir "x86_64-linux-android$ApiLevel-clang$Ext"
$LlvmAr = Join-Path $BinDir ("llvm-ar" + $(if ($env:OS -eq "Windows_NT") { ".exe" } else { "" }))

foreach ($Tool in @($Arm64Clang, $X64Clang, $LlvmAr)) {
  if (-not (Test-Path $Tool)) {
    throw "缺少必要的 NDK 交叉编译器：$Tool"
  }
}

$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER = $Arm64Clang
$env:CC_aarch64_linux_android = $Arm64Clang
$env:AR_aarch64_linux_android = $LlvmAr

$env:CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER = $X64Clang
$env:CC_x86_64_linux_android = $X64Clang
$env:AR_x86_64_linux_android = $LlvmAr

rustup target add aarch64-linux-android x86_64-linux-android

cargo build --manifest-path "$RootDir\Cargo.toml" -p gamewars-ffi --release --target aarch64-linux-android
if ($LASTEXITCODE -ne 0) { throw "aarch64-linux-android 编译失败" }

cargo build --manifest-path "$RootDir\Cargo.toml" -p gamewars-ffi --release --target x86_64-linux-android
if ($LASTEXITCODE -ne 0) { throw "x86_64-linux-android 编译失败" }

New-Item -ItemType Directory -Force -Path "$JniLibsDir\arm64-v8a", "$JniLibsDir\x86_64" | Out-Null
Copy-Item "$RootDir\target\aarch64-linux-android\release\libgamewars_ffi.so" "$JniLibsDir\arm64-v8a\libgamewars_ffi.so" -Force
Copy-Item "$RootDir\target\x86_64-linux-android\release\libgamewars_ffi.so" "$JniLibsDir\x86_64\libgamewars_ffi.so" -Force

Write-Output "Built Android JNI libraries (API $ApiLevel) into $JniLibsDir (arm64-v8a & x86_64)."
