# Build the desktop app beside its configuration. Run from any folder.
[CmdletBinding()]
param([switch]$DesktopShortcut)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Push-Location $root
try {
    $metadata = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot read the Cargo workspace.' }
    $release = Join-Path $metadata.target_directory 'release'
    New-Item -ItemType Directory -Force -Path $release | Out-Null
    $sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $rc = Get-ChildItem "$sdk\*\x64\rc.exe" | Sort-Object FullName | Select-Object -Last 1
    if (-not $rc) { throw 'Install the Windows SDK resource compiler with Visual Studio Build Tools.' }
    $resource = Join-Path $release 'anvil-icon.res'
    Push-Location "$PSScriptRoot\packaging"
    try {
        & $rc.FullName /nologo /fo $resource Anvil.rc
        if ($LASTEXITCODE -ne 0) { throw 'Could not compile the icon.' }
    } finally {
        Pop-Location
    }

    # Microsoft's C runtime goes inside Anvil.exe: a new PC may not have it,
    # and then Anvil couldn't even start to set itself up.
    $flags = $env:RUSTFLAGS
    $env:RUSTFLAGS = "$flags -C target-feature=+crt-static".Trim()
    try {
        cargo rustc --release --locked -p anvil-gui --bin anvil-gui -- -C "link-arg=$resource"
        if ($LASTEXITCODE -ne 0) { throw 'The Anvil release build failed.' }
    } finally {
        $env:RUSTFLAGS = $flags
    }
    $app = Join-Path $root 'Anvil.exe'
    # Windows can rename a running program but cannot write over its image.
    $running = Get-Process -Name Anvil -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $app }
    if ($running) {
        $dist = Join-Path $root 'dist'
        New-Item -ItemType Directory -Force -Path $dist | Out-Null
        $id = [guid]::NewGuid().ToString('N')
        $next = Join-Path $dist "Anvil-next-$id.exe"
        $previous = Join-Path $dist "Anvil-previous-$id.exe"
        Copy-Item -LiteralPath "$release\anvil-gui.exe" -Destination $next
        Move-Item -LiteralPath $app -Destination $previous
        try {
            Move-Item -LiteralPath $next -Destination $app
        } catch {
            Move-Item -LiteralPath $previous -Destination $app
            throw
        }
        Write-Output "Reopen Anvil to use this build. Previous version: $previous"
    } else {
        Copy-Item -LiteralPath "$release\anvil-gui.exe" -Destination $app
    }
    Write-Output $app
    if ($DesktopShortcut) {
        $desktop = [Environment]::GetFolderPath('DesktopDirectory')
        $link = Join-Path $desktop 'Anvil.lnk'
        $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
        if ((Test-Path -LiteralPath $link) -and $shortcut.TargetPath -ne $app) {
            throw "Another shortcut already uses $link"
        }
        $shortcut.TargetPath = $app
        $shortcut.WorkingDirectory = $root
        $shortcut.IconLocation = "$app,0"
        $shortcut.Save()
        Write-Output $link
    }
} finally {
    Pop-Location
}
