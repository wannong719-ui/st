#requires -Version 7.4
# Keep hand-written entries and add release PR titles for newer versions.
param([Parameter(Mandatory)][string]$Tag)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$path = Join-Path $PSScriptRoot '../../src/changelog.txt'
$notes = [IO.File]::ReadAllText($path)
$published = @(git tag --merged HEAD --list 'v*') + $Tag
$entries = @{}
foreach ($line in git log --first-parent --merges --format=%b) {
    if ($line -cmatch '^\[(v\d+\.\d+\.\d+)\]\s+(.+)$') {
        $version = $Matches[1]
        $title = $Matches[2]
        if ($version -cin $published -and $notes -cnotmatch "(?m)^$([regex]::Escape($version))\r?$") {
            $entries[$version] = $title
        }
    }
}
if ($entries.Count) {
    $new = foreach ($version in ($entries.Keys | Sort-Object { [version]$_.Substring(1) } -Descending)) {
        "$version`n• $($entries[$version])`n`n"
    }
    [IO.File]::WriteAllText($path, ($new -join '') + $notes)
}
