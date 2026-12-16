#requires -Version 7.2
[CmdletBinding()]
param([switch]$Upload)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:GITHUB_ACTIONS) { throw '请在发布者本机初始化密钥。' }
$keyFile = Join-Path $env:LOCALAPPDATA 'ST-Publisher\release-rsa.dpapi'
$publicFile = Join-Path $PSScriptRoot 'release.blob'
$repo = 'wannong719-ui/st'
$name = 'ST_RELEASE_SIGNING_KEY'
$scope = [Security.Cryptography.DataProtectionScope]::CurrentUser
$rsa = [Security.Cryptography.RSACng]::new(3072)
$private = $null
try {
    if (Test-Path -LiteralPath $keyFile) {
        $private = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($keyFile), $null, $scope)
        $read = 0
        $rsa.ImportPkcs8PrivateKey($private, [ref]$read)
    } else {
        if (Test-Path -LiteralPath $publicFile) { throw '已存在发布公钥，请在原签名账户下操作。' }
        $private = $rsa.ExportPkcs8PrivateKey()
        $encrypted = [Security.Cryptography.ProtectedData]::Protect($private, $null, $scope)
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($keyFile))
        $stream = [IO.File]::Open($keyFile, 'CreateNew', 'Write', 'None')
        try { $stream.Write($encrypted) } finally { $stream.Dispose() }
    }
    $public = $rsa.Key.Export([Security.Cryptography.CngKeyBlobFormat]::GenericPublicBlob)
    if ($rsa.KeySize -ne 3072 -or [Security.Cryptography.CryptographicOperations]::FixedTimeEquals(
        $public, [IO.File]::ReadAllBytes((Join-Path $PSScriptRoot 'publisher.blob')))) {
        throw '主程序必须使用独立的 RSA-3072 密钥。'
    }
    if (Test-Path -LiteralPath $publicFile) {
        if (![Security.Cryptography.CryptographicOperations]::FixedTimeEquals($public, [IO.File]::ReadAllBytes($publicFile))) {
            throw '本机密钥与仓库发布公钥不匹配，已停止。'
        }
    } else {
        $stream = [IO.File]::Open($publicFile, 'CreateNew', 'Write', 'None')
        try { $stream.Write($public) } finally { $stream.Dispose() }
    }
    Write-Host "发布公钥 SHA-256 $((Get-FileHash -LiteralPath $publicFile).Hash)"
    if ($Upload) {
        $gh = (Get-Command gh.exe -CommandType Application).Source
        $env:GH_HOST = 'github.com'
        $names = & $gh api --paginate "repos/$repo/actions/secrets" --jq '.secrets[].name'
        if ($LASTEXITCODE -ne 0) { throw '无法查询仓库 Secrets，请检查 gh 登录和权限。' }
        if ($names -contains $name) { throw "$name 已存在，未覆盖。" }
        # gh encrypts the value locally using the repository's Actions public key.
        # Never put the private key in command arguments, files or console output.
        [Convert]::ToBase64String($private) | & $gh secret set $name --app actions --repo $repo
        if ($LASTEXITCODE -ne 0) { throw '写入 GitHub Secret 失败。' }
        Write-Host "已为 $repo 配置 $name"
    }
} finally {
    if ($private) { [Array]::Clear($private) }
    $rsa.Dispose()
}
