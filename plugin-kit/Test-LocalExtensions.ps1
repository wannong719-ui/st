#requires -Version 7.4
# Build the trusted examples from source. Never run packages supplied by strangers in this test.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$project = Split-Path $PSScriptRoot -Parent
$examples = (Resolve-Path "$project/../st-plugins/examples").Path
$out = [IO.Directory]::CreateDirectory("$project/target/local-tests/$([guid]::NewGuid())").FullName
$old = $env:ST_LOCAL_EXAMPLES
try {
    & "$examples/Test-Manifests.ps1"
    cargo build --locked --manifest-path "$examples/Cargo.toml" --target-dir "$examples/target" --bins
    foreach ($slug in 'hello-world','image-to-text','image-to-image') {
        & "$examples/New-LocalPlugin.ps1" -Manifest "$examples/$slug/manifest.json" -Executable "$examples/target/debug/$slug.exe" -OutputDirectory $out
    }
    $env:ST_LOCAL_EXAMPLES = $out
    cargo test --locked --manifest-path "$project/Cargo.toml" --bin st -- --ignored --exact plugins::imports::tests::local_examples_lifecycle --nocapture
} finally {
    $env:ST_LOCAL_EXAMPLES = $old
}
