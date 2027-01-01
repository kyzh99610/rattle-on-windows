# Builds a Rattle program that has the SQLite database in it, and runs it.
#
#   powershell -ExecutionPolicy Bypass -File sqlite.ps1
#
# It needs `rattle-win` in this folder or in the PATH, after `rattle-win setup` and `rattle-win setup zig`. It downloads
# SQLite's source, which is 3 MB, into the folder `sqlite\c`.
$ErrorActionPreference = 'Stop'

$rattle = if (Test-Path .\rattle-win.exe) { (Resolve-Path .\rattle-win.exe).Path } else { (Get-Command rattle-win).Source }
$crate = "$PSScriptRoot\sqlite"
if (-not (Test-Path "$crate\c\sqlite3.c")) {
    $name = 'sqlite-amalgamation-3550000'
    $archive = "$crate\c\$name.zip"
    curl.exe --fail --location --output $archive "https://www.sqlite.org/2026/$name.zip"
    if ($LASTEXITCODE) { throw 'SQLite could not be downloaded' }
    if ((Get-FileHash $archive).Hash -ne 'c3408626159420e3096ff78825648787eb92e3e1250ecbae1ea096cfeb1fd782') { throw "$archive isn't the file that this example was made with" }
    & "$env:SystemRoot\System32\tar.exe" -xf $archive -C "$crate\c" --strip-components 1 "$name/sqlite3.c" "$name/sqlite3.h"
    if ($LASTEXITCODE) { throw 'SQLite could not be unpacked' }
    Remove-Item $archive
}

# Nothing is proved here: SQLite is C code, and the program promises nothing about it.
Push-Location $crate
try { & $rattle run --unproved . } finally { Pop-Location }
if ($LASTEXITCODE) { throw 'the program did not work' }
