#requires -Version 7.4
# Build a test-only host against a fresh public key, without touching any real publisher keys.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$project = Split-Path $PSScriptRoot -Parent
$plugins = (Resolve-Path "$project/../st-plugins").Path
$base = [IO.Directory]::CreateDirectory("$project/target/plugin-tests").FullName
$root = [IO.Directory]::CreateDirectory("$base/$([guid]::NewGuid())").FullName
$hostDir = [IO.Directory]::CreateDirectory("$root/host").FullName
$store = [IO.Directory]::CreateDirectory("$root/plugins").FullName
$pub = "$hostDir/plugin-kit/publisher.blob"
$vars = @('ST_PLUGIN_TEST_DIR','ST_QR_FIXTURE','ST_OFFLINE_FIXTURE','ST_TEST_SIGNED_TRANSLATE')
$old = @{}
foreach ($name in $vars) { $old[$name] = [Environment]::GetEnvironmentVariable($name) }
$rsa = [Security.Cryptography.RSACng]::new(3072)
try {
    . "$plugins/release/Plugin.ps1"
    & "$plugins/Dev.ps1" -BuildOnly
    foreach ($item in 'assets','src','README.md','build.rs','Cargo.toml','Cargo.lock') {
        Copy-Item -LiteralPath "$project/$item" -Destination $hostDir -Recurse
    }
    $null = [IO.Directory]::CreateDirectory("$hostDir/plugin-kit")
    Copy-Item -LiteralPath "$PSScriptRoot/release.blob" -Destination "$hostDir/plugin-kit"
    [IO.File]::WriteAllBytes($pub, $rsa.Key.Export([Security.Cryptography.CngKeyBlobFormat]::GenericPublicBlob))
    $env:ST_PLUGIN_TEST_DIR = $root
    $env:ST_OFFLINE_FIXTURE = $root
    $env:ST_TEST_SIGNED_TRANSLATE = "$store/st.translate.stplugin"
    $env:ST_QR_FIXTURE = "$root/qr.png"
    cargo test --locked --manifest-path "$plugins/plugins/qrcode/Cargo.toml" --quiet
    Add-Type -AssemblyName System.Drawing
    $bitmap = [System.Drawing.Bitmap]::new(360,90)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $font = [System.Drawing.Font]::new('Segoe UI',26)
    try {
        $graphics.Clear([System.Drawing.Color]::White)
        $graphics.DrawString('Hello world',$font,[System.Drawing.Brushes]::Black,18,18)
        $bitmap.Save("$root/worker-ocr.png",[System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $font.Dispose()
        $graphics.Dispose()
        $bitmap.Dispose()
    }
    # Identity only, intentionally no executable. A legacy manifest must never be run.
    $legacy = [Text.Encoding]::UTF8.GetBytes('{"id":"st.qrcode","name":"QR","api_version":3,"version":"0.9.0","default_enabled":false}')
    $oldZip = [IO.Compression.ZipFile]::Open("$root/old.stplugin",'Create')
    try {
        $entries = @{'manifest.json'=$legacy; 'signature.sig'=Get-PluginSignature $rsa $legacy}
        foreach ($name in $entries.Keys) {
            $stream = $oldZip.CreateEntry($name).Open()
            try { $stream.Write($entries[$name]) } finally { $stream.Dispose() }
        }
    } finally { $oldZip.Dispose() }
    foreach ($tag in 'qrcode-v1.0.0','translate-v1.0.0','textpick-v1.0.0','paddleocr-v1.0.0','qrcode-v1.1.0') {
        $release = Get-PluginRelease $tag
        $slug = $release.Slug
        $file = New-PluginPackage $release "$plugins/plugins/$slug/target/debug/st-$slug.exe" $root $rsa
        $item = Read-PluginPackage $release $file $pub
        if ($tag -eq 'qrcode-v1.1.0') { continue }
        Copy-Item -LiteralPath $file -Destination "$store/st.$slug.stplugin"
        $null = Merge-PluginCatalog $item $root $rsa $pub
    }
    [IO.File]::WriteAllBytes("$root/catalog-v3.dat", [byte[]](
        [IO.File]::ReadAllBytes("$root/v3.4/index.sig") + [IO.File]::ReadAllBytes("$root/v3.4/index.json")))
    foreach ($slug in 'paddleocr-tiny','paddleocr','paddleocr-medium') {
        $release = Get-PluginRelease "$slug-v1.0.0"
        $file = Join-Path $root $release.File
        if (!(Test-Path -LiteralPath $file)) {
            $file = New-PluginPackage $release "$plugins/plugins/paddleocr/target/debug/st-$slug.exe" $root $rsa
        }
        $item = Read-PluginPackage $release $file $pub
        $null = Merge-PluginCatalog $item $root $rsa $pub
        $null = [IO.Directory]::CreateDirectory("$root/ocr-fixture")
        Copy-Item "$root/v3.4/index.*" -Destination "$root/ocr-fixture"
    }
    # Test a signed image-producing plugin independently of the text-only v0.6.0 catalog.
    # Test a post-0.1.0 package with plugin-rendered previews.
    $sample = Get-PluginRelease 'watermark-v0.1.1'
    $sample.File = 'st.watermark.stplugin'
    $null = New-PluginPackage $sample "$plugins/plugins/watermark/target/debug/st-watermark.exe" $store $rsa
    # Exercise a region-only session without capturing the user's screen.
    $protocol = "$plugins/plugins/common/protocol"
    cargo build --locked --manifest-path "$protocol/Cargo.toml" --example session
    $sample = [pscustomobject]@{
        File = 'recording-0.1.0.stplugin'
        Manifest = Get-Content -Raw "$protocol/examples/manifest.json" | ConvertFrom-Json -AsHashtable
    }
    $file = New-PluginPackage $sample "$protocol/target/debug/examples/session.exe" $root $rsa
    $item = Read-PluginPackage $sample $file $pub
    $null = Merge-PluginCatalog $item $root $rsa $pub
    cargo test --locked --manifest-path "$hostDir/Cargo.toml" --target-dir "$base/build" --bin st -- --ignored --exact plugins::worker::tests::interactive_worker --nocapture
    foreach ($test in 'signed_setup_options','signed_interactive','signed_ocr_tiers','signed_watermark_offline','signed_plugin_lifecycle','offline_installed_plugins','signed_ocr_translation') {
        cargo test --locked --manifest-path "$hostDir/Cargo.toml" --target-dir "$base/build" --bin st -- --ignored --exact "plugins::tests::$test" --nocapture
    }
} finally {
    $rsa.Dispose()
    foreach ($name in $vars) { [Environment]::SetEnvironmentVariable($name, $old[$name]) }
}
