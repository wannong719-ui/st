#requires -Version 7.4

function Get-MergedRelease([string]$Repository, [string]$Commit) {
    $PSNativeCommandUseErrorActionPreference = $true
    if ($Commit -cnotmatch '^[0-9a-f]{40}$') { throw 'Expected a full commit SHA.' }
    # A commit can also occur on unrelated or still-open PRs.
    $query = '.[] | select(.merged_at != null and .base.ref == "main" and .merge_commit_sha == "' + $Commit + '") | .number'
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        $numbers = @(gh api --paginate "repos/$Repository/commits/$Commit/pulls?per_page=100" --jq $query)
        if ($numbers.Count -gt 0) { break }
        # The push event can arrive before GitHub finishes indexing the merge.
        if ($attempt -lt 3) { Start-Sleep -Seconds (3 * $attempt) }
    }
    if (!$numbers.Count) { return }
    if ($numbers.Count -ne 1) { throw "Ambiguous merge for $Commit." }

    $number = [int]$numbers[0]
    $pr = gh api "repos/$Repository/pulls/$number" | ConvertFrom-Json
    if (!$pr.merged -or !$pr.merged_at -or $pr.merge_commit_sha -cne $Commit -or
        $pr.base.repo.full_name -ne $Repository -or $pr.base.ref -cne 'main' -or
        $pr.merged_by.login -ne $Repository.Split('/')[0]) {
        throw "Cannot verify an owner merge into $Repository/main for PR #$number."
    }
    # The API returns today's title, including edits made after the owner merged.
    $tag = Get-ReleaseTag $pr.title
    if ($tag) {
        $edits = gh api --paginate "repos/$Repository/issues/$number/events?per_page=100" --jq '.[] | select(.event == "renamed") | .created_at'
        foreach ($date in $edits) {
            if ([datetimeoffset]$date -ge [datetimeoffset]$pr.merged_at) {
                throw "PR #$number was renamed at or after merge. Refusing to publish."
            }
        }
    }
    return [pscustomobject]@{ Number = $number; Tag = $tag }
}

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
