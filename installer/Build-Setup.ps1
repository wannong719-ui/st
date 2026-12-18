#requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [ValidatePattern('^[a-f0-9]{32}$')][string]$TestId
)
$ErrorActionPreference = 'Stop'
$exe = Get-Item -LiteralPath $Executable
$version = $exe.VersionInfo.ProductVersion
if ($version -cnotmatch '^\d+\.\d+\.\d+$' -or $exe.VersionInfo.ProductName -cne 'ST') {
    throw '仅可为 ST 正式版生成安装包。'
}
$output = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)).FullName
$setup = Join-Path $output 'ST-Setup.exe'
$tools = [IO.Directory]::CreateDirectory((Join-Path $PSScriptRoot '..\target\installer-tools')).FullName
$zip = Join-Path $tools 'nsis-3.13.zip'
$expected = 'BA63DFFC4410EE89193E1CB5A41989991BD77C61068DA17E3156D136B7B0B3D8'
if (!(Test-Path -LiteralPath $zip) -or (Get-FileHash -LiteralPath $zip).Hash -cne $expected) {
    $url = 'https://downloads.sourceforge.net/project/nsis/NSIS%203/3.13/nsis-3.13.zip'
    curl.exe --fail --location --proto '=https' --retry 3 --max-time 90 --output $zip $url
    if ($LASTEXITCODE -or (Get-FileHash -LiteralPath $zip).Hash -cne $expected) {
        throw 'NSIS 下载或校验失败。'
    }
}
Expand-Archive -LiteralPath $zip -DestinationPath $tools -Force
$options = @('/V2', '/WX', '/INPUTCHARSET', 'UTF8', "/DVERSION=$version", "/DSOURCE=$($exe.FullName)", "/DOUTPUT=$setup")
if ($TestId) { $options += "/DTEST_ID=$TestId" }
& (Join-Path $tools 'nsis-3.13\Bin\makensis.exe') @options (Join-Path $PSScriptRoot 'ST.nsi')
if ($LASTEXITCODE -or !(Test-Path -LiteralPath $setup)) { throw '生成安装包失败。' }
$hash = (Get-FileHash -LiteralPath $setup).Hash.ToLowerInvariant()
Set-Content -LiteralPath "$setup.sha256" -Encoding ascii -Value "$hash  ST-Setup.exe"
Write-Host "ST $version  $setup"
