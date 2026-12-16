#requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position=0)]
    [ValidateSet('dev', 'beta')]
    [string]$Channel
)
$ErrorActionPreference = 'Stop'
$Channel = $Channel.ToLowerInvariant()
$tag = $env:ST_RELEASE_TAG
$date = $env:ST_BUILD_DATE
Push-Location $PSScriptRoot
try {
    # Local packages must stay isolated even when run from a release job.
    $env:ST_RELEASE_TAG = $null
    $env:ST_BUILD_DATE = Get-Date -Format yyyyMMdd
    $target = Join-Path $PSScriptRoot 'target'
    if ($Channel -eq 'dev') {
        cargo build --locked --target-dir $target
        $source = Join-Path $target 'debug\st.exe'
    } else {
        # Keep the raw Cargo release path available to an older, running ST.
        cargo build --release --locked --target x86_64-pc-windows-msvc --target-dir $target
        $source = Join-Path $target 'x86_64-pc-windows-msvc\release\st.exe'
    }
    if ($LASTEXITCODE) { throw "ST $Channel 构建失败" }
    $version = (Get-Item -LiteralPath $source).VersionInfo
    $file = "st-$Channel.exe"
    if ($version.OriginalFilename -cne $file -or $version.ProductVersion -notlike "*-$Channel+*") {
        throw "产物渠道与 $Channel 不符，已停止打包。"
    }
    $directory = Join-Path $PSScriptRoot "dist\$Channel"
    [void][IO.Directory]::CreateDirectory($directory)
    $output = Join-Path $directory $file
    try {
        Copy-Item -LiteralPath $source -Destination $output -Force
    } catch {
        throw "无法写入 $output，请确认对应渠道已从托盘退出。$($_.Exception.Message)"
    }
    Write-Host "$($version.ProductName)  $($version.ProductVersion)  $output"
} finally {
    $env:ST_RELEASE_TAG = $tag
    $env:ST_BUILD_DATE = $date
    Pop-Location
}
