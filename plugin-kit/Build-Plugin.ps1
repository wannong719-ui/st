#requires -Version 7.2
[CmdletBinding()]
param(
    [switch]$InitializeKey,
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'out'),
    [string]$KeyFile = (Join-Path $env:LOCALAPPDATA 'ST-Publisher\plugin-rsa.dpapi'),
    [string]$Executable,
    [string]$Id = 'st.qrcode',
    [string]$Name = '二维码识别',
    [string]$Description = '在本机读取截图中的二维码',
    [string]$Version = '1.0.0'
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$publicFile = Join-Path $PSScriptRoot 'publisher.blob'
$scope = [Security.Cryptography.DataProtectionScope]::CurrentUser
$rsa = [Security.Cryptography.RSACng]::new(3072)
function Get-LocalSignature([byte[]]$Data) {
    $rsa.SignData($Data, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
}
function Get-PluginHash([byte[]]$Data) {
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Data)).ToLowerInvariant()
}
function ConvertTo-PluginJson($Value) {
    [Text.Encoding]::UTF8.GetBytes((ConvertTo-Json -InputObject $Value -Depth 10 -Compress))
}
try {
    if ($InitializeKey) {
        if ((Test-Path -LiteralPath $publicFile) -or (Test-Path -LiteralPath $KeyFile)) {
            throw '签名密钥或公钥已存在，禁止覆盖。'
        }
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($KeyFile))
        $encrypted = [Security.Cryptography.ProtectedData]::Protect($rsa.ExportPkcs8PrivateKey(), $null, $scope)
        $stream = [IO.File]::Open($KeyFile, 'CreateNew', 'Write', 'None')
        try { $stream.Write($encrypted) } finally { $stream.Dispose() }
        [IO.File]::WriteAllBytes($publicFile, $rsa.Key.Export([Security.Cryptography.CngKeyBlobFormat]::GenericPublicBlob))
        Write-Output "已生成公钥。仅当前用户可以解密本机的签名密钥 $KeyFile"
        return
    }
    $private = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($KeyFile), $null, $scope)
    $read = 0
    $rsa.ImportPkcs8PrivateKey($private, [ref]$read)
    [Array]::Clear($private)
    $public = $rsa.Key.Export([Security.Cryptography.CngKeyBlobFormat]::GenericPublicBlob)
    if ((Get-PluginHash $public) -ne (Get-PluginHash ([IO.File]::ReadAllBytes($publicFile)))) { throw '签名密钥与 ST 公钥不匹配' }
    if ($Id -cnotmatch '^st\.[a-z][a-z0-9-]{0,31}$' -or $Version -notmatch '^\d+\.\d+\.\d+$') { throw '插件 ID 或版本号无效' }
    if (!$Executable) {
        if ($Id -ne 'st.qrcode') { throw '请传入 -Executable' }
        $project = Join-Path $PSScriptRoot '..\..\st-plugins\plugins\qrcode'
        cargo build --release --locked --manifest-path (Join-Path $project 'Cargo.toml') --target-dir (Join-Path $project 'target')
        if ($LASTEXITCODE) { throw '二维码插件构建失败' }
        $Executable = Join-Path $project 'target\release\st-qrcode.exe'
    }
    $exe = [IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Executable).Path)
    # Keep the official manifest (including static settings) identical to CI.
    . "$PSScriptRoot/../../st-plugins/release/Plugin.ps1"
    $release = Get-PluginRelease "$($Id.Substring(3))-v$Version"
    $manifest = $release.Manifest
    if ($PSBoundParameters.ContainsKey('Name')) { $manifest.name = $Name }
    if ($PSBoundParameters.ContainsKey('Description')) { $manifest.description = $Description }
    $manifest.executable_sha256 = Get-PluginHash $exe
    [byte[]]$json = ConvertTo-PluginJson $manifest
    [void][IO.Directory]::CreateDirectory($OutputDirectory)
    $baseName = $Id.Substring(3)
    $file = "$baseName-$Version.stplugin"
    $zipBytes = [IO.MemoryStream]::new()
    $zip = [IO.Compression.ZipArchive]::new($zipBytes, 'Create', $true)
    try {
        $files = [ordered]@{'manifest.json'=$json;'signature.sig'=[byte[]](Get-LocalSignature $json);'plugin.exe'=$exe}
        foreach ($key in $files.Keys) {
            $entry = $zip.CreateEntry($key)
            $entry.LastWriteTime = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
            $stream = $entry.Open()
            try { $stream.Write($files[$key]) } finally { $stream.Dispose() }
        }
    } finally { $zip.Dispose() }
    $bytes = $zipBytes.ToArray()
    $zipBytes.Dispose()
    $directory = Join-Path $OutputDirectory 'v3.4'
    $null = [IO.Directory]::CreateDirectory($directory)
    $indexPath = Join-Path $directory 'index.json'
    $sigPath = Join-Path $directory 'index.sig'
    $plugins = @()
    $index = [ordered]@{schema_version=3}
    if (Test-Path -LiteralPath $indexPath) {
        $old = [IO.File]::ReadAllBytes($indexPath)
        if (!$rsa.VerifyData($old,[IO.File]::ReadAllBytes($sigPath),'SHA256',[Security.Cryptography.RSASignaturePadding]::Pkcs1)) { throw '原目录签名无效' }
        $index = ConvertFrom-Json ([Text.Encoding]::UTF8.GetString($old)) -AsHashtable
        if ($index.schema_version -ne 3 -or $index.Count -ne 2 -or @($index.plugins | Where-Object { $_.manifest.api_version -ne 3 -or !$_.manifest.Contains("capability") }).Count) { throw '目录版本不兼容' }
        $plugins = @($index.plugins | Where-Object { $_.manifest.id -ne $Id })
    }
    $plugins += [ordered]@{manifest=$manifest;sha256=(Get-PluginHash $bytes);size=$bytes.Length}
    $index.plugins = $plugins
    [byte[]]$catalog = ConvertTo-PluginJson $index
    if ($catalog.Length -gt 256KB) { throw '插件目录超过 256 KiB' }
    [IO.File]::WriteAllText((Join-Path $OutputDirectory '.gitattributes'), "index.json -text`nindex.sig binary`n*.stplugin binary`n")
    [IO.File]::WriteAllBytes((Join-Path $OutputDirectory $file), $bytes)
    [IO.File]::WriteAllBytes($indexPath, $catalog)
    [IO.File]::WriteAllBytes($sigPath, [byte[]](Get-LocalSignature $catalog))
    Write-Output "Release tag: $baseName-v$Version    Asset: $file    Output: $OutputDirectory"
} finally { $rsa.Dispose() }
