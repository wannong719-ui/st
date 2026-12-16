#requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$')]
    [string]$Tag,
    [Parameter(Mandatory)]
    [string]$Directory,
    [string]$KeyFile = (Join-Path $env:LOCALAPPDATA 'ST-Publisher\plugin-rsa.dpapi')
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = (Get-Item -LiteralPath $Directory).FullName
$exe = Get-Item -LiteralPath (Join-Path $root 'st.exe')
if ($Tag -cne "v$($exe.VersionInfo.ProductVersion)") {
    throw '标签与 st.exe 的产品版本不一致。'
}
$hash = (Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
$line = [IO.File]::ReadAllText((Join-Path $root 'SHA256SUMS.txt')).TrimEnd([char[]]"`r`n")
if ($line -cne "$hash  st.exe") { throw 'st.exe 与 SHA256SUMS.txt 不匹配。' }
$data = [Text.Encoding]::UTF8.GetBytes("ST Windows x64`n$Tag`n$line`n")
$rsa = [Security.Cryptography.RSACng]::new()
try {
    $private = [Security.Cryptography.ProtectedData]::Unprotect(
        [IO.File]::ReadAllBytes($KeyFile), $null, [Security.Cryptography.DataProtectionScope]::CurrentUser)
    $read = 0
    try { $rsa.ImportPkcs8PrivateKey($private, [ref]$read) } finally { [Array]::Clear($private) }
    $pub = $rsa.Key.Export([Security.Cryptography.CngKeyBlobFormat]::GenericPublicBlob)
    $expected = [IO.File]::ReadAllBytes((Join-Path $PSScriptRoot 'publisher.blob'))
    if (![Security.Cryptography.CryptographicOperations]::FixedTimeEquals($pub, $expected)) {
        throw '签名密钥与 ST 发布公钥不匹配。'
    }
    $sig = $rsa.SignData($data, [Security.Cryptography.HashAlgorithmName]::SHA256,
        [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $file = Join-Path $root 'st.exe.sig'
    [IO.File]::WriteAllBytes($file, $sig)
    Write-Output "已签名 $Tag，请将 $file 添加到对应的 Release 草稿。"
} finally {
    $rsa.Dispose()
}
