Add-Type -AssemblyName System.Drawing

$dir = Join-Path $PSScriptRoot "..\src-tauri\icons"
New-Item -ItemType Directory -Path $dir -Force | Out-Null

function Draw-Icon($size) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.Clear([System.Drawing.Color]::FromArgb(15, 17, 23))
    $brush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(91, 140, 255))
    $pad = [int]($size * 0.18)
    $d = $size - ($pad * 2)
    $g.FillEllipse($brush, $pad, $pad, $d, $d)
    $pen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 255, 255), [Math]::Max(1, $size / 16))
    $cx = $size / 2
    $r = [int]($size * 0.10)
    $g.DrawEllipse($pen, $cx - $r, $cx - $r, $r * 2, $r * 2)
    $g.Dispose()
    $pen.Dispose()
    $brush.Dispose()
    return $bmp
}

foreach ($spec in @(@(32, "32x32.png"), @(128, "128x128.png"), @(256, "128x128@2x.png"))) {
    $bmp = Draw-Icon $spec[0]
    $bmp.Save((Join-Path $dir $spec[1]), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

$bmp = Draw-Icon 256
$hicon = $bmp.GetHicon()
$ico = [System.Drawing.Icon]::FromHandle($hicon)
$fs = [System.IO.File]::Create((Join-Path $dir "icon.ico"))
$ico.Save($fs)
$fs.Close()
$bmp.Dispose()

Get-ChildItem $dir | ForEach-Object { "{0}  {1} bytes" -f $_.Name, $_.Length }
