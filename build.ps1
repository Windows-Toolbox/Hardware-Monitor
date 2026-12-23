# Builds the program in release mode and installs it into dist\ – that folder is the installed program:
# dist\HardwareMonitor.exe, dist\program.json, and dist\data\ with your settings (never touched by a build).
# Works while the program is running: the running exe is put aside (see below), and at the end the old version
# quits and the new one starts.
#
# Requirement: Rust (https://rustup.rs). Nothing pops up; the first build takes a few minutes.
#
# For release.ps1: -Into <folder> installs there instead of into dist\, with everything that belongs into the zip.
# -ForRelease: if the program or the bridge holds the path of your user folder, and so your Windows name, the script stops with
# an error before it installs anything. Without the switch that is only a warning.
param([string]$Into = 'dist', [switch]$ForRelease)
$ErrorActionPreference = 'Stop'
if ($PSScriptRoot) { Set-Location $PSScriptRoot }

# The two names that differ from program to program: the package in Cargo.toml and the exe in dist\.
$package = 'hardware-monitor'
$exe = 'HardwareMonitor.exe'

# Where cargo builds: target\ in this repo, or the shared build folder of a .cargo\config.toml further up.
$target = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).target_directory
$release = Join-Path $target 'release'

# In capitals. .NET instead of Get-FileHash: its module is missing when PowerShell 7 started this one.
function Get-Sha256([byte[]]$bytes) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { [BitConverter]::ToString($sha.ComputeHash($bytes)) -replace '-', '' } finally { $sha.Dispose() }
}

# Searches a file for the path of the user folder without the drive (Users\<name>), as UTF-8 and as UTF-16, upper and
# lower case alike. Returns the message about a hit, or nothing.
function Find-UserFolder($file) {
    if (-not $env:USERPROFILE) { return }
    $folder = (Split-Path $env:USERPROFILE -NoQualifier).Trim('\')
    # \, / and the doubled \\ of a quoted path; then the rest of the path, to show where it comes from.
    $pattern = (($folder -split '\\' | ForEach-Object { [regex]::Escape($_) }) -join '[\\/]+') + '[^\x00-\x1f"<>|:*?\ufffd]{0,80}'
    $bytes = [IO.File]::ReadAllBytes($file)
    $texts = @(
        [Text.Encoding]::UTF8.GetString($bytes)
        [Text.Encoding]::Unicode.GetString($bytes)
        # A UTF-16 text may also begin at an odd place.
        if ($bytes.Length -gt 1) { [Text.Encoding]::Unicode.GetString($bytes, 1, $bytes.Length - 1) }
    )
    $hits = @($texts | ForEach-Object { [regex]::Matches($_, $pattern, 'IgnoreCase, CultureInvariant') } | ForEach-Object { $_.Value })
    if ($hits.Count -eq 0) { return }
    $examples = ($hits | Select-Object -Unique -First 3 | ForEach-Object { "  $_" }) -join "`n"
    "$file holds the path of your user folder, and so your Windows name ($($hits.Count) times), for example:`n$examples`n" +
    "Known cause: this clone lies below your user folder. The path of its own dist folder is compiled into the exe " +
    "(TOOLBOX_DIST in kit\src\build.rs), and --remap-path-prefix does not reach it. " +
    "Way out: make the release from a clone outside the user folder."
}

# ---------- the bridge: the one part with admin rights, C# (Toolbox\DESIGN.md 10) ----------
# Compiled with the csc.exe that is part of Windows, against LibreHardwareMonitor in the version of lhm.json –
# downloaded once into the build folder and checked by its SHA-256. "Set up" copies dist\LhmBridge.exe and that
# same LibreHardwareMonitor into C:\Program Files\WindowsToolbox\hardware_monitor\.
# Built before the program, because the program carries the bridge's SHA-256: "Set up" copies only that one file.
$lhm = Get-Content 'lhm.json' -Raw | ConvertFrom-Json
$lhmDir = Join-Path $target "lhm-$($lhm.version)"
if (-not (Test-Path (Join-Path $lhmDir 'LibreHardwareMonitorLib.dll'))) {
    $zip = "$lhmDir.zip"
    Write-Host "Downloading LibreHardwareMonitor $($lhm.version) for the bridge ..."
    Invoke-WebRequest $lhm.url -OutFile $zip -UseBasicParsing
    if ((Get-Sha256 ([IO.File]::ReadAllBytes($zip))) -ne $lhm.sha256) { Remove-Item $zip; throw "The checksum of $($lhm.url) does not match lhm.json." }
    # .NET instead of Expand-Archive, for the same reason as in Get-Sha256.
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    if (Test-Path $lhmDir) { Remove-Item $lhmDir -Recurse -Force }
    [IO.Compression.ZipFile]::ExtractToDirectory($zip, $lhmDir)
    Remove-Item $zip
}
$framework = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
$bridge = Join-Path $release 'LhmBridge.exe'
# Only when its sources or the LHM version changed: this csc gives different bytes for the same source every time, and
# different bytes are "another version" for "Set up" - one admin prompt more for nothing. What it was built from stands in a
# file beside it: by their content, without the line ends, because git changes those and the time of a file.
$sources = 'bridge\LhmBridge.cs', 'bridge\Emergency.cs'
$from = ($sources | ForEach-Object { "$_ $(Get-Sha256 ([Text.Encoding]::UTF8.GetBytes(([IO.File]::ReadAllText((Resolve-Path $_).Path) -replace "`r", ''))))" }) -join "`n"
$from += "`nassets\icon.ico $(Get-Sha256 ([IO.File]::ReadAllBytes((Resolve-Path 'assets\icon.ico').Path)))"
$from += "`nLibreHardwareMonitor $($lhm.sha256)"
$builtFrom = "$bridge.sources"
if (-not (Test-Path $bridge) -or -not (Test-Path $builtFrom) -or [IO.File]::ReadAllText($builtFrom) -ne $from) {
    New-Item -ItemType Directory -Force $release | Out-Null
    if (Test-Path $builtFrom) { Remove-Item $builtFrom } # written again only after a build that worked
    & (Join-Path $framework 'csc.exe') /nologo /target:winexe /optimize+ "/out:$bridge" '/win32icon:assets\icon.ico' `
        "/r:$(Join-Path $lhmDir 'LibreHardwareMonitorLib.dll')" "/r:$(Join-Path $framework 'System.Web.Extensions.dll')" `
        "/r:$(Join-Path $framework 'Microsoft.CSharp.dll')" "/r:$(Join-Path $framework 'System.Core.dll')" `
        "/r:$(Join-Path $framework 'System.Management.dll')" $sources
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    [IO.File]::WriteAllText($builtFrom, $from)
}
$bridgeSum = Get-Sha256 ([IO.File]::ReadAllBytes($bridge))
if ($bridgeSum -notmatch '^[0-9A-F]{64}$') { throw "The checksum of $bridge could not be computed." }

# ---------- the program ----------
# The exe names the source file of every possible panic, and the libraries lie in the user folder (.cargo\registry): the
# compiler writes ~ instead, or everybody who gets the exe could read your Windows name in it. Passed with --config, never
# with the variable RUSTFLAGS: --config adds to .cargo\config.toml, RUSTFLAGS would replace it, and crt-static with it.
# The single quotes make it a TOML text in which a backslash is just a backslash.
$remap = @()
if ("$env:USERPROFILE".Contains("'")) {
    Write-Warning "The path of your user folder has a ' in it, so it cannot be taken out of the exe. The build goes on without that."
} elseif ($env:USERPROFILE) {
    $remap = @('--config', "target.x86_64-pc-windows-msvc.rustflags=['--remap-path-prefix=$($env:USERPROFILE)=~']")
}
$env:HARDWARE_MONITOR_BRIDGE_SHA256 = $bridgeSum # compiled into the exe (src\bridge.rs)
try { cargo build --release @remap } finally { $env:HARDWARE_MONITOR_BRIDGE_SHA256 = $null }
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE } # stop here, so that no old exe is installed after a failed build

foreach ($file in (Join-Path $release "$package.exe"), $bridge) {
    $found = Find-UserFolder $file
    if ($found -and $ForRelease) { throw $found }
    if ($found) { Write-Warning $found }
}

# ---------- into dist\ (or $Into) ----------
New-Item -ItemType Directory -Force $Into | Out-Null # only ever created, never deleted: dist\data\ is yours

# Windows locks a running exe: it cannot be overwritten or deleted, but it can be renamed. So the old one becomes
# "HardwareMonitor.<time>.old.exe" – it keeps running until the end of this script restarts it – and the new one
# takes its place. The program removes such files itself at its next start.
$installed = Join-Path $Into $exe
$running = @()
if (Test-Path $installed) {
    try {
        Copy-Item (Join-Path $release "$package.exe") $installed -Force # the usual case: the program is not running
    } catch {
        # Its processes, found by the path now – after the renaming it is another one.
        $full = (Resolve-Path $installed).Path
        $running = @(Get-Process | Where-Object { $_.Path -eq $full })
        $old = [IO.Path]::GetFileNameWithoutExtension($exe) + '.' + (Get-Date -Format 'HHmmss') + '.old.exe'
        Rename-Item $installed $old # it is running: put it aside
        Write-Host "$exe is running - the running version is now called $old."
        Copy-Item (Join-Path $release "$package.exe") $installed -Force
    }
} else {
    Copy-Item (Join-Path $release "$package.exe") $installed -Force
}
# What the Toolbox reads; written by the build script from Cargo.toml.
Copy-Item (Join-Path $release "$package.program.json") (Join-Path $Into 'program.json') -Force
Copy-Item 'README.md' (Join-Path $Into 'README.md') -Force
# The program in this repo's dist\ reads the repo's own detail_window.json (src\content.rs), any other the one beside it.
if ($Into -ne 'dist') { Copy-Item 'detail_window.json' $Into -Force }
# The bridge: only other bytes are copied, so the file keeps its time while it is the same.
$installedBridge = Join-Path $Into 'LhmBridge.exe'
$same = (Test-Path $installedBridge) -and
    [Linq.Enumerable]::SequenceEqual([IO.File]::ReadAllBytes((Resolve-Path $bridge)), [IO.File]::ReadAllBytes((Resolve-Path $installedBridge)))
if (-not $same) {
    Copy-Item $bridge $installedBridge -Force
}
Write-Host "Done: $installed, $installedBridge"

# ---------- the old version, if it was running: restarted, so that the new one runs ----------
# It is asked to quit over its pipe, like Quit in its tray menu – so it saves what it holds first – and the new one
# starts the way Windows starts it at login. The hello carries the look from data\settings.json: a hello with
# another look would change the program's language and theme.
if ($running) {
    $id = (Get-Content (Join-Path $Into 'program.json') -Raw | ConvertFrom-Json).id
    $look = $null
    try { $look = (Get-Content (Join-Path $Into 'data\settings.json') -Raw | ConvertFrom-Json)._toolbox } catch {}
    $hello = [ordered]@{ type = 'hello'; protocol = 1; want = @() }
    if ($look) { $hello.language = $look.language; $hello.theme = $look.theme; $hello.zoom = $look.zoom }
    $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', "windows-toolbox.$id", [IO.Pipes.PipeDirection]::InOut)
    try {
        $pipe.Connect(3000)
        $w = [IO.StreamWriter]::new($pipe, [Text.UTF8Encoding]::new($false))
        $w.NewLine = "`n"
        $w.WriteLine(($hello | ConvertTo-Json -Compress))
        $w.WriteLine('{"type":"quit"}')
        $w.Flush()
        # It waits up to 3 s for its work to end, then ends – an open window of it closes with it.
        $ended = @($running | Where-Object { -not $_.WaitForExit(15000) }).Count -eq 0
    } catch {
        $ended = $false
    } finally {
        $pipe.Dispose()
    }
    if (-not $ended) {
        Write-Host "The old version did not end - the new one runs from its next start."
    } elseif ([IO.Directory]::GetFiles('\\.\pipe\') -contains "\\.\pipe\windows-toolbox.$id") {
        # Something else started it again in the meantime (the Toolbox) – a second start would only open its window.
        Write-Host "The old version has ended, the new one is running."
    } else {
        Start-Process (Resolve-Path $installed).Path -ArgumentList '--autostart'
        Write-Host "The old version has ended, the new one is running."
    }
}
