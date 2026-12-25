#requires -Version 7.4
# Build only trusted sources. The examples never contact translation services or record the desktop.
[CmdletBinding()]
param([string]$OutputDirectory)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$project = Split-Path $PSScriptRoot -Parent
$repo = (Resolve-Path "$project/../st-plugins").Path
$examples = "$repo/examples"
if (!$OutputDirectory) { $OutputDirectory = "$project/target/local-tests/$([guid]::NewGuid())" }
$out = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)).FullName
$old = $env:ST_OPEN_EXAMPLES
try {
    & "$examples/Test-Manifests.ps1"
    $protocol = "$repo/plugins/common/protocol"
    $watermark = "$repo/plugins/watermark"
    cargo build --locked --manifest-path "$examples/Cargo.toml" --target-dir "$examples/target" --bins
    cargo build --locked --manifest-path "$protocol/Cargo.toml" --target-dir "$protocol/target" --example session
    cargo build --locked --manifest-path "$watermark/Cargo.toml" --target-dir "$watermark/target"
    foreach ($slug in 'ocr','textpick','translate','interactive','watermark') {
        $exe = switch ($slug) {
            'interactive' { "$protocol/target/debug/examples/session.exe" }
            'watermark' { "$watermark/target/debug/st-watermark.exe" }
            default { "$examples/target/debug/providers.exe" }
        }
        & "$examples/New-LocalPlugin.ps1" -Manifest "$examples/providers/$slug.json" -Executable $exe -OutputDirectory $out
    }
    $env:ST_OPEN_EXAMPLES = $out
    cargo test --locked --manifest-path "$project/Cargo.toml" --bin st -- --ignored --exact plugins::imports::tests::independent_providers --nocapture
} finally {
    $env:ST_OPEN_EXAMPLES = $old
}
