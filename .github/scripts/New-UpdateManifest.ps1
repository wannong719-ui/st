#requires -Version 7.4
param(
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$Directory,
    [Parameter(Mandatory)][string]$OutputFile,
    [string]$Notes = ''
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. "$PSScriptRoot/Release.ps1"
Assert-ReleaseTag $Tag

# Reuse the release signature. This step only needs the public key.
$root = (Get-Item -LiteralPath $Directory).FullName
$exe = Get-Item -LiteralPath (Join-Path $root 'st.exe')
if ($exe.Length -le 0 -or $exe.Length -gt 64MB -or "v$($exe.VersionInfo.ProductVersion)" -cne $Tag -or
    $exe.VersionInfo.ProductName -cne 'ST') { throw 'Invalid executable for this release.' }
$hash = (Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
$line = [IO.File]::ReadAllText((Join-Path $root 'SHA256SUMS.txt')).TrimEnd([char[]]"`r`n")
if ($line -cne "$hash  st.exe") { throw 'Executable checksum mismatch.' }
$signature = [IO.File]::ReadAllBytes((Join-Path $root 'st.exe.sig'))
$data = [Text.Encoding]::UTF8.GetBytes("ST Windows x64`n$Tag`n$line`n")
$public = [IO.File]::ReadAllBytes((Join-Path $PSScriptRoot '../../plugin-kit/release.blob'))
$key = [Security.Cryptography.CngKey]::Import($public, [Security.Cryptography.CngKeyBlobFormat]::GenericPublicBlob)
$rsa = [Security.Cryptography.RSACng]::new($key)
try {
    if ($rsa.KeySize -ne 3072 -or !$rsa.VerifyData($data, $signature,
        [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)) {
        throw 'Invalid release signature.'
    }
} finally {
    $rsa.Dispose()
    $key.Dispose()
}

$base = "https://github.com/wannong719-ui/st/releases"
$manifest = [ordered]@{
    schema = 1
    tag_name = $Tag
    size = $exe.Length
    sha256 = $hash
    signature = [int[]]$signature
    download_url = "$base/download/$Tag/st.exe"
    notes_url = "$base/tag/$Tag"
    notes = $Notes
} | ConvertTo-Json -Compress
if ([Text.Encoding]::UTF8.GetByteCount($manifest) -gt 16KB) { throw 'Update manifest too large.' }
[IO.File]::WriteAllText($OutputFile, $manifest)
