#requires -Version 7.2
$ErrorActionPreference = 'Stop'
$previousDir = $env:ST_PLUGIN_TEST_DIR
$previousQr = $env:ST_QR_FIXTURE
Push-Location (Split-Path $PSScriptRoot -Parent)
try {
    $env:ST_PLUGIN_TEST_DIR = Join-Path $PWD "target\plugin-tests\$([guid]::NewGuid())"
    [void][IO.Directory]::CreateDirectory($env:ST_PLUGIN_TEST_DIR)
    $env:ST_QR_FIXTURE = Join-Path $env:ST_PLUGIN_TEST_DIR 'qr.png'
    cargo test --release --locked --manifest-path ..\st-plugins\plugins\qrcode\Cargo.toml
    if ($LASTEXITCODE) { throw '二维码测试失败' }
    foreach ($version in '1.1.0', '1.0.0') {
        & "$PSScriptRoot\Build-Plugin.ps1" -OutputDirectory $env:ST_PLUGIN_TEST_DIR -Version $version
    }
    cargo test --release --locked signed_plugin_lifecycle -- --ignored --nocapture
    if ($LASTEXITCODE) { throw '插件集成测试失败' }
} finally {
    Pop-Location
    $env:ST_PLUGIN_TEST_DIR = $previousDir
    $env:ST_QR_FIXTURE = $previousQr
}
