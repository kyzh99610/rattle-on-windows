# Gets Rattle's verified ray tracer, checks its proofs on this PC, and draws a picture with it.
#
#   powershell -ExecutionPolicy Bypass -File ray-tracer.ps1 [SCENE] [WIDTH] [HEIGHT]
#
# SCENE is room, stairs, town, hall or desk. It needs `rattle-win` in this folder or in the PATH, after `rattle-win setup`.
# Everything goes in a new folder `ray-tracer` here. It downloads 134 MB, and the proofs take a few minutes, but only once.
param([ValidateSet('room', 'stairs', 'town', 'hall', 'desk')] $Scene = 'room', [int] $Width = 1280, [int] $Height = 640)
$ErrorActionPreference = 'Stop'

$rattle = if (Test-Path .\rattle-win.exe) { (Resolve-Path .\rattle-win.exe).Path } else { (Get-Command rattle-win).Source }
$here = (New-Item -ItemType Directory -Force ray-tracer).FullName
$source = "$here\source"
$crates = "$here\crates"

# The commit that the toolchain is from. Git can't check it out here, since Windows doesn't allow some of its file names.
$commit = '3237c1496bb7566637d2bacf51c67d8c984d4e56'
$from = "$source\rattle-$commit\rattle\examples\ray_tracer"
if (-not (Test-Path $source)) {
    $tar = "$env:SystemRoot\System32\tar.exe"
    $archive = "$here\rattle.tar.gz"
    curl.exe --fail --location --output $archive "https://github.com/anthropics/rattle/archive/$commit.tar.gz"
    if ($LASTEXITCODE) { throw 'The source of Rattle could not be downloaded' }
    New-Item -ItemType Directory "$source-new" -Force | Out-Null

    # Nine files are links, which Windows may not let you make. So they get a copy of the real file.
    $links = & $tar -tvf $archive '*/examples/ray_tracer/*' | Where-Object { $_ -match '^l.* (rattle-\S+) -> (\S+)$' } | ForEach-Object { , @($Matches[1], $Matches[2]) }
    & $tar -xf $archive -C "$source-new" ($links | ForEach-Object { '--exclude', $_[0] }) '*/examples/ray_tracer/*'
    if ($LASTEXITCODE) { throw 'The source of Rattle could not be unpacked' }
    foreach ($link in $links) { Copy-Item (Join-Path (Split-Path "$source-new\$($link[0])") $link[1]) "$source-new\$($link[0])" }
    Rename-Item "$source-new" $source
    Remove-Item $archive
}

# Lays its crates side by side, with a deps.txt for each in place of its Bazel file.
function Add-Crate($name) {
    $to = "$crates\$name"
    if (Test-Path $to) { return }
    # These two have a version for each kind of processor. AVX2 is the one that most have.
    $folder = if ($name -in 'width', 'machine') { "$from\avx2\$name" } else { "$from\$name" }
    foreach ($part in 'src', 'specs', 'lemmas', 'proofs') {
        if (Test-Path "$folder\$part") { Copy-Item -Recurse "$folder\$part" (New-Item -ItemType Directory -Force $to).FullName }
    }
    $uses = if ([IO.File]::ReadAllText("$folder\BUILD.bazel") -match '(?s)deps = \[(.*?)\]') {
        [regex]::Matches($Matches[1], '//examples/ray_tracer[:/](\w+)') | ForEach-Object { $_.Groups[1].Value }
    }
    [IO.File]::WriteAllText("$to\deps.txt", (($uses | ForEach-Object { "../$_`n" }) -join ''))
    foreach ($one in $uses) { Add-Crate $one }
}
Add-Crate claim
Add-Crate demo

# `demo` only writes the scene, so it needs no proof. `claim` is the program whose proof is about the picture.
& $rattle build --unproved --release "$crates\demo"
if ($LASTEXITCODE) { throw 'demo was not built' }
& $rattle build --release "$crates\claim"
if ($LASTEXITCODE) { throw 'claim was not proved' }

# PowerShell would change the bytes that go from one program to another, and cmd doesn't.
$picture = "$here\$Scene"
cmd /c "`"`"$crates\demo\target\unproved\release\demo.exe`" save $Scene $Width $Height > `"$picture.scene`"`""
$time = Measure-Command { cmd /c "`"`"$crates\claim\target\release\claim.exe`" < `"$picture.scene`" > `"$picture.ppm`"`"" }
if ($LASTEXITCODE) { throw 'claim could not draw the scene' }

Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System.Drawing; using System.Drawing.Imaging; using System.IO; using System.Runtime.InteropServices;
public static class Ppm {
    public static void Save(string from, string to) {
        byte[] all = File.ReadAllBytes(from);
        int start = System.Array.IndexOf(all, (byte)'\n') + 1;
        string[] head = System.Text.Encoding.ASCII.GetString(all, 0, start).Split(' ');
        int width = int.Parse(head[1]), height = int.Parse(head[2]);
        using (Bitmap image = new Bitmap(width, height, PixelFormat.Format24bppRgb)) {
            BitmapData data = image.LockBits(new Rectangle(0, 0, width, height), ImageLockMode.WriteOnly, image.PixelFormat);
            byte[] row = new byte[width * 3];
            for (int y = 0; y < height; y++) {
                for (int x = 0; x < width * 3; x += 3)
                    for (int c = 0; c < 3; c++) row[x + 2 - c] = all[start + y * width * 3 + x + c];
                Marshal.Copy(row, 0, data.Scan0 + y * data.Stride, row.Length);
            }
            image.UnlockBits(data);
            image.Save(to, ImageFormat.Png);
        }
    }
}
'@
[Ppm]::Save("$picture.ppm", "$picture.png")
"Drawn in {0:N1} s: $picture.png" -f $time.TotalSeconds
