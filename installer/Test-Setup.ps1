#requires -Version 7.2
param([Parameter(Mandatory)][string]$Executable)
$ErrorActionPreference = 'Stop'
$id = [guid]::NewGuid().ToString('N')
$app = "ST Test $id"
$test = [IO.Directory]::CreateDirectory((Join-Path $PSScriptRoot "..\target\installer-tests\$id")).FullName
$dir = Join-Path $test '安装 目录'
$setup = Join-Path $test 'ST-Setup.exe'
$remove = Join-Path $dir 'Uninstall-ST.exe'
$key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ST.Test.$id"
$run = "HKCU:\Software\ST.Test.$id"
$desktop = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) "$app.lnk"
$menu = Join-Path ([Environment]::GetFolderPath('Programs')) "$app.lnk"
$source = Get-Item -LiteralPath $Executable
function Invoke-TestInstaller([string]$Program, [string]$Arguments, [int]$ExpectedExit = 0) {
    $process = Start-Process -FilePath $Program -ArgumentList $Arguments -WindowStyle Hidden -PassThru -Wait
    if ($process.ExitCode -ne $ExpectedExit) { throw "Expected $ExpectedExit, got $($process.ExitCode)" }
}
& "$PSScriptRoot\Build-Setup.ps1" -Executable $source.FullName -OutputDirectory $test -TestId $id
$page = Join-Path $test 'Options.exe'
& "$PSScriptRoot\..\target\installer-tools\nsis-3.13\Bin\makensis.exe" /V2 /WX /INPUTCHARSET UTF8 "/DOUTPUT=$page" "$PSScriptRoot\Test-Options.nsi"
if ($LASTEXITCODE) { throw 'Cannot build installer page test.' }
$probe = Start-Process -FilePath $page -WindowStyle Hidden -PassThru
if (!$probe.WaitForExit(15000)) {
    $probe.Kill()
    throw 'Optional extensions page timed out.'
}
if ($probe.ExitCode) { throw "Optional extensions page failed at check $($probe.ExitCode)." }
Write-Host 'Optional extensions, OCR tiers, estimates and page restoration verified.'
if ((Test-Path $key) -or (Test-Path $run)) { throw 'Test registry keys already exist.' }
New-Item -Path $run | Out-Null
try {
    Set-ItemProperty -LiteralPath $run -Name $app -Value '"D:\Downloads\st (1).exe" --autostart'
    $lease = [Threading.Mutex]::new($false, "Local\ST.Test.$id")
    try {
        Invoke-TestInstaller $setup "/S /D=$dir" 32
        if ((Test-Path $key) -or (Test-Path $dir)) { throw 'Silent setup proceeded while ST was running.' }
    } finally {
        $lease.Dispose()
    }
    $conflict = Join-Path $test '已有其他数据'
    New-Item -ItemType Directory -Path "$conflict\Data" | Out-Null
    Set-Content -LiteralPath "$conflict\Data\other.txt" -Value 'unrelated'
    Invoke-TestInstaller $setup "/S /D=$conflict" 1
    if ((Test-Path $key) -or (Test-Path "$conflict\st.exe") -or
        (Get-Content -LiteralPath "$conflict\Data\other.txt") -cne 'unrelated') {
        throw 'Installer claimed an unrelated Data folder.'
    }
    Invoke-TestInstaller $setup "/S /D=$dir"
    $reg = Get-ItemProperty -LiteralPath $key
    if ($reg.InstallLocation -cne $dir -or $reg.DisplayVersion -cne $source.VersionInfo.ProductVersion -or
        $reg.UninstallString -cne ('"' + $remove + '"')) { throw 'Unexpected uninstall entry.' }
    if ((Get-FileHash "$dir\st.exe").Hash -cne (Get-FileHash $source.FullName).Hash) { throw 'Installed file mismatch.' }
    if (!(Test-Path $menu) -or !(Test-Path $desktop)) { throw 'Missing shortcuts.' }
    if ((Get-ItemPropertyValue -LiteralPath $run -Name $app) -cne ('"' + $dir + '\st.exe" --autostart')) {
        throw 'Startup entry was not migrated.'
    }
    Set-Content -LiteralPath "$dir\keep.txt" -Value 'user data'
    New-Item -ItemType Directory -Path "$dir\Data" | Out-Null
    Set-Content -LiteralPath "$dir\Data\.st-data-v1" -Value ST
    $settings = @('restore_pins = true', 'toolbar_order = ["st.translate", "st.textpick", "ocr", "st.qrcode"]')
    Set-Content -LiteralPath "$dir\Data\settings.toml" -Value $settings
    $settingsHash = (Get-FileHash -LiteralPath "$dir\Data\settings.toml").Hash
    $lease = [Threading.Mutex]::new($false, "Local\ST.Test.$id")
    try {
        # Run in place so we can inspect the uninstaller's own exit status.
        Invoke-TestInstaller $remove "/S _?=$dir" 32
        if (!(Test-Path "$dir\st.exe") -or !(Test-Path $key)) { throw 'Uninstalled a running copy.' }
    } finally {
        $lease.Dispose()
    }
    Invoke-TestInstaller $setup '/S'
    if ((Get-FileHash -LiteralPath "$dir\Data\settings.toml").Hash -cne $settingsHash) {
        throw 'Reinstall changed settings or the extension order.'
    }
    if (@(Get-ChildItem $dir -Filter 'st*.exe').Count -ne 1) { throw 'Duplicate application after reinstall.' }
    Invoke-TestInstaller $remove '/S'
    foreach ($path in @($key, $desktop, $menu, "$dir\st.exe", $remove)) {
        if (Test-Path -LiteralPath $path) { throw "Unexpected leftover $path" }
    }
    if (!(Test-Path "$dir\keep.txt")) { throw 'Uninstaller removed unrelated files.' }
    if ((Get-FileHash -LiteralPath "$dir\Data\settings.toml").Hash -cne $settingsHash) {
        throw 'Reinstall or uninstall changed local data.'
    }
    if ((Get-Item -LiteralPath $run).GetValue($app)) { throw 'Startup entry was not removed.' }
    Write-Host 'Install, reinstall, autostart migration, shortcuts and uninstall verified.'
} finally {
    if ((Test-Path -LiteralPath $remove) -and (Test-Path -LiteralPath $key)) {
        Invoke-TestInstaller $remove '/S'
    }
    Remove-Item -LiteralPath $run
}
