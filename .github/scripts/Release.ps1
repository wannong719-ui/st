#requires -Version 7.2

function Assert-ReleaseTag([string]$Tag) {
    if ($Tag -cnotmatch '\Av(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\z') {
        throw 'Expected a version such as v0.4.0.'
    }
    $null = [version]$Tag.Substring(1)
}

function Get-ReleaseTag([string]$Title) {
    # Only a leading version marker opts into publication. Ignore versions in prose.
    if ($Title -notmatch '^\[v[0-9]') { return }
    if ($Title -cnotmatch '^\[(v[0-9.]+)\]') {
        throw 'Start the PR title with [v0.4.0] or remove the version marker for Beta.'
    }
    $tag = $Matches[1]
    Assert-ReleaseTag $tag
    return $tag
}

function Assert-NewRelease([string]$Tag, [string[]]$PublishedTags) {
    Assert-ReleaseTag $Tag
    $version = [version]$Tag.Substring(1)
    foreach ($old in $PublishedTags) {
        if ($old -cmatch '^v[0-9]+\.[0-9]+\.[0-9]+$' -and $version -le [version]$old.Substring(1)) {
            throw "$Tag must be newer than the published release $old."
        }
    }
}

function Test-ReleaseAvailable([string]$Tag) {
    $PSNativeCommandUseErrorActionPreference = $true
    $releases = gh api --paginate "repos/$env:GITHUB_REPOSITORY/releases?per_page=100" --jq '.[] | select(.draft == false and .prerelease == false) | .tag_name'
    Assert-NewRelease $Tag $releases
    if (git tag --list $Tag) { throw "Tag $Tag already exists." }
}
