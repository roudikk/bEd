# Build bEd for Windows: a folder and its ZIP; -Installer also makes a setup
# .exe; -Install installs the folder for this user, with a Start menu shortcut.
#
#   powershell -ExecutionPolicy Bypass -File tools/package-windows.ps1 [-SkipBuild] [-Installer] [-Install]
#
# Builds the release `bed.exe`, then makes target/dist/bEd/ and
# target/dist/bEd-<version>-windows-<arch>.zip. -Installer compiles
# tools/installer/bed.iss into target/dist/bEd-<version>-windows-<arch>-setup.exe
# (Start menu, an optional desktop shortcut, "Open with bEd", an uninstaller
# in Settings > Apps); it needs Inno Setup 6 (`winget install
# JRSoftware.InnoSetup`; BED_ISCC names its ISCC.exe if it's elsewhere).
# -Install copies the folder to %LOCALAPPDATA%\Programs\bEd (BED_INSTALL_DIR
# changes that) and adds a Start menu shortcut, without an installer.
# -SkipBuild packages the existing target/release/bed.exe.
#
# Needs Rust (the MSVC toolchain) and Python 3. BED_DIST_DIR changes the output
# folder. Fonts, icons, grammars and themes are embedded in the executable.
# The web panel uses the Microsoft Edge WebView2 runtime, which Windows 11
# (and current Windows 10) already has.
param(
    [switch]$SkipBuild,
    [switch]$Installer,
    [switch]$Install
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
$arch = switch ($env:PROCESSOR_ARCHITECTURE) { 'ARM64' { 'arm64' } default { 'x86_64' } }
$binary = 'target/release/bed.exe'

if (-not $SkipBuild) {
    cargo build --locked --release -p bed --bin bed
    if ($LASTEXITCODE -ne 0) { throw 'The release build failed.' }
}
if (-not (Test-Path $binary)) { throw "Missing $binary`: run without -SkipBuild." }

$dist = if ($env:BED_DIST_DIR) { $env:BED_DIST_DIR } else { 'target/dist' }
New-Item -ItemType Directory -Force $dist | Out-Null
$dist = (Resolve-Path $dist).Path
$stage = Join-Path $dist ('.package.' + [guid]::NewGuid().ToString('N'))
$app = Join-Path $stage 'bEd'
New-Item -ItemType Directory -Force $app | Out-Null
try {
    Copy-Item $binary (Join-Path $app 'bed.exe')
    Copy-Item src/bed/assets/bEd-iOS-Default-1024@1x.png (Join-Path $app 'bed.png')
    Copy-Item src/bed/assets/bed.ico (Join-Path $app 'bed.ico')

    # Notices: bEd's license, then every dependency's and embedded asset's.
    Copy-Item LICENSE $app
    $triple = (rustc -vV | Select-String '^host:').ToString().Split(' ')[1]
    python tools/collect-licenses.py $app --target $triple
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path (Join-Path $app 'NOTICE'))) {
        throw 'Collecting the licenses failed.'
    }

    $zip = Join-Path $dist "bEd-$version-windows-$arch.zip"
    Remove-Item -Force -ErrorAction SilentlyContinue $zip
    Compress-Archive -Path $app -DestinationPath $zip
    $final = Join-Path $dist 'bEd'
    if (Test-Path $final) { Remove-Item -Recurse -Force $final }
    Move-Item $app $final
    Write-Output $final
    Write-Output $zip
} finally {
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $stage
}

if ($Installer) {
    $iscc = @(
        $env:BED_ISCC,
        (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source,
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    ) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    if (-not $iscc) { throw 'Inno Setup 6 not found: winget install JRSoftware.InnoSetup (or set BED_ISCC).' }
    $name = "bEd-$version-windows-$arch-setup"
    & $iscc /Q "/DAppVersion=$version" "/DSourceDir=$final" "/DOutputDir=$dist" "/DOutputName=$name" tools/installer/bed.iss
    if ($LASTEXITCODE -ne 0) { throw 'Compiling the installer failed.' }
    Write-Output (Join-Path $dist "$name.exe")
}

if ($Install) {
    $destination = if ($env:BED_INSTALL_DIR) { $env:BED_INSTALL_DIR } else {
        Join-Path $env:LOCALAPPDATA 'Programs\bEd'
    }
    $parent = Split-Path -Parent $destination
    New-Item -ItemType Directory -Force $parent | Out-Null
    # Copy beside the old one first, then swap, so a failure keeps it.
    $incoming = "$destination.incoming"
    $previous = "$destination.previous"
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $incoming, $previous
    Copy-Item -Recurse $final $incoming
    if (Test-Path $destination) { Move-Item $destination $previous }
    try {
        Move-Item $incoming $destination
    } catch {
        if (Test-Path $previous) { Move-Item $previous $destination }
        throw 'Installing failed; the previous bEd is back.'
    }
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $previous

    $programs = [Environment]::GetFolderPath('Programs')
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut((Join-Path $programs 'bEd.lnk'))
    $shortcut.TargetPath = Join-Path $destination 'bed.exe'
    $shortcut.WorkingDirectory = $env:USERPROFILE
    $shortcut.Save()
    Write-Output "Installed $destination (Start menu: bEd)"
}
