#requires -Version 7.4
[CmdletBinding()]
param([string]$OutputDirectory = "$PSScriptRoot/../dist/v0.8.0-local")
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path "$PSScriptRoot/../../st-plugins").Path
$out = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory))
& "$repo/examples/Test-Manifests.ps1"
# Only include documentation and the sources required by the offline examples.
$patterns = @(
    'LICENSE', 'docs/v3/*.md', 'docs/v3/manifest.schema.json',
    'examples/Cargo.toml', 'examples/Cargo.lock', 'examples/New-LocalPlugin.ps1', 'examples/Test-Manifests.ps1',
    'examples/src/*.rs', 'examples/tests/*.rs', 'examples/providers/*.rs', 'examples/providers/*.json',
    'plugins/common/protocol/Cargo.toml', 'plugins/common/protocol/Cargo.lock',
    'plugins/common/protocol/interactive.toml', 'plugins/common/protocol/src/*.rs',
    'plugins/common/protocol/examples/session.rs', 'plugins/common/protocol/examples/manifest.json',
    'plugins/watermark/Cargo.toml', 'plugins/watermark/Cargo.lock', 'plugins/watermark/settings.json',
    'plugins/watermark/src/*.rs'
)
foreach ($name in 'hello-world','image-to-text','image-to-image') {
    $patterns += "examples/$name/main.rs","examples/$name/manifest.json"
}
$files = foreach ($pattern in $patterns) {
    $matchesForPattern = @(Get-ChildItem -Path "$repo/$pattern" -File)
    if (!$matchesForPattern.Count) { throw "Missing SDK source $pattern" }
    $matchesForPattern
}
$dest = Join-Path $out.FullName 'ST-Extension-Kit-v3.zip'
$buffer = [IO.MemoryStream]::new()
try {
    $zip = [IO.Compression.ZipArchive]::new($buffer,'Create',$true)
    try {
        $entry = $zip.CreateEntry('README.md')
        $entry.LastWriteTime = [DateTimeOffset]::new(2000,1,1,0,0,0,[TimeSpan]::Zero)
        $stream = $entry.Open()
        try {
            $stream.Write([Text.Encoding]::UTF8.GetBytes("# ST 0.8.0 扩展开发包`n`n从 [API v3 指南](docs/v3/README.md) 开始。请在解压后的根目录运行示例命令。`n"))
        } finally { $stream.Dispose() }
        foreach ($file in ($files | Sort-Object FullName)) {
            $path = [IO.Path]::GetRelativePath($repo,$file.FullName).Replace('\','/')
            if ($file.LinkType -or $path.StartsWith('../') -or $path.Contains('/target/')) { throw "Unexpected file $path" }
            $entry = $zip.CreateEntry($path)
            $entry.LastWriteTime = [DateTimeOffset]::new(2000,1,1,0,0,0,[TimeSpan]::Zero)
            $stream = $entry.Open()
            try { $stream.Write([IO.File]::ReadAllBytes($file.FullName)) } finally { $stream.Dispose() }
        }
    } finally { $zip.Dispose() }
    [IO.File]::WriteAllBytes($dest,$buffer.ToArray())
    Get-Item -LiteralPath $dest
} finally { $buffer.Dispose() }
