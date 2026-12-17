#requires -Version 7.4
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

# Simulate the GitHub API without repository credentials or network access.
$sha = 'a' * 40
$pull = @{
    title = '调整截图'; merged = $true; merge_commit_sha = $sha
    merged_at = '2026-01-02T00:00:00Z'; merged_by = @{ login = 'owner' }
    base = @{ ref = 'main'; repo = @{ full_name = 'owner/st' } }
}
$numbers = @()
$renamed = @()
$requests = 0
function Start-Sleep([int]$Seconds) {}
function gh {
    if ($args -contains "repos/owner/st/commits/$sha/pulls?per_page=100") {
        $script:requests++
        return $numbers
    }
    if ($args -contains 'repos/owner/st/pulls/1') { return ($pull | ConvertTo-Json -Depth 5) }
    if ($args -contains 'repos/owner/st/issues/1/events?per_page=100') { return $renamed }
    throw "Unexpected GitHub call: $args"
}
if ((Get-MergedRelease 'owner/st' $sha) -or $requests -ne 3) { throw 'Direct push must skip after retries.' }
$numbers = @(1, 2)
Assert-Rejected { Get-MergedRelease 'owner/st' $sha }
$numbers = @(1)
$beta = Get-MergedRelease 'owner/st' $sha
if ($beta.Number -ne 1 -or $beta.Tag) { throw 'Expected Beta for PR #1.' }
$pull.title = '[v0.4.0] 改进截图'
$renamed = @('2026-01-01T23:59:58Z')
if ((Get-MergedRelease 'owner/st' $sha).Tag -cne 'v0.4.0') { throw 'Expected a tagged release.' }
$renamed = @('2026-01-02T00:00:01Z')
Assert-Rejected { Get-MergedRelease 'owner/st' $sha }
$renamed = @()
$pull.merged_by.login = 'someone-else'
Assert-Rejected { Get-MergedRelease 'owner/st' $sha }
$pull.merged_by.login = 'owner'
$pull.base.ref = 'other'
Assert-Rejected { Get-MergedRelease 'owner/st' $sha }
$pull.base.ref = 'main'
$pull.merge_commit_sha = 'b' * 40
Assert-Rejected { Get-MergedRelease 'owner/st' $sha }
Write-Host 'Release policy tests passed.'
