#requires -Version 7.2
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/Release.ps1"

function Assert-Rejected([scriptblock]$Action) {
    try { & $Action } catch { return }
    throw "Expected rejection: $Action"
}

foreach ($title in @('', '更新文档', '修复 [v1.2.3] 回归', '[video] 改进录制')) {
    if (Get-ReleaseTag $title) { throw "Expected Beta: $title" }
}
foreach ($title in @('[v0.4.0]', '[v0.4.0] 增加截图功能', '[v0.4.0] $(throw 1)')) {
    if ((Get-ReleaseTag $title) -cne 'v0.4.0') { throw "Expected v0.4.0: $title" }
}
foreach ($title in @('[v1.0]', '[v1.2.3-rc1]', '[v01.2.3]', '[V1.2.3]', '[v1.2.3')) {
    Assert-Rejected { Get-ReleaseTag $title }
}
Assert-Rejected { Assert-ReleaseTag 'v1.2.3/other' }
Assert-NewRelease 'v0.10.0' @('v0.9.1', 'v0.2.0')
Assert-NewRelease 'v0.1.0' @()
Assert-Rejected { Assert-NewRelease 'v0.10.0' @('v0.10.0') }
Assert-Rejected { Assert-NewRelease 'v0.9.1' @('v0.1.0', 'v0.10.0') }
Write-Host 'Release policy tests passed.'
