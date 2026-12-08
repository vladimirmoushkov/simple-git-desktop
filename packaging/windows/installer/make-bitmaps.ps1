#requires -Version 7.4
<#
.SYNOPSIS
  Writes the installer's banner (493 x 58) and dialog (493 x 312) bitmaps from the app icon and the palette.

.DESCRIPTION
  Banner.bmp  top of every inner wizard page. WixUI draws the page title and description over its left part in
              black, so it stays white; the icon sits at the right.
  Dialog.bmp  Welcome, Finish and maintenance pages. WixUI draws the title and text over it from x = 180 px, so
              only the left panel carries anything: a near-white band with the icon.

  Both are 24-bit BMP files at 96 DPI. Windows Installer stretches them to the dialog size (2x at 200 % scaling),
  so keep them flat: solid fills, the icon, no gradients, no thin detail.

  Colours come from design/palette.json (light theme). The icon comes from src/SimpleGit.Desktop/Assets/
  SimpleGitDesktop.ico, using the frame made for each size: the 40 px compact graph in the banner and the 96 px full
  graph in the dialog, drawn 1:1. Change the layout values below and run the script again; it rewrites the two files next to
  it, and with -Preview it also renders mock wizard pages at 100, 150 and 200 % (bitmaps stretched with nearest
  neighbour, as StretchBlt does) so the art can be checked against where WixUI puts its text.

.EXAMPLE
  pwsh packaging/windows/installer/make-bitmaps.ps1
  pwsh packaging/windows/installer/make-bitmaps.ps1 -Preview artifacts/installer-preview
#>
[CmdletBinding()]
param([string] $Preview)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.Drawing

$root = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$palette = (Get-Content (Join-Path $root 'design/palette.json') -Raw | ConvertFrom-Json).light
$iconPath = Join-Path $root 'src/SimpleGit.Desktop/Assets/SimpleGitDesktop.ico'

# ---------------------------------------------------------------- layout (pixels at 100 %)
$Layout = @{
    Background  = $palette.SurfaceBg   # white: WixUI draws black text on it
    Panel       = $palette.PanelBg     # left band of the dialog bitmap
    PanelEdge   = $palette.Line        # 1 px line between the band and the text area; $null for none
    PanelWidth  = 164                  # WixUI's text starts at 135 dialog units = 180 px
    DialogIcon  = 96                   # icon size in the band: the .ico must have a frame of this size
    DialogIconTop = 48
    ProductName = $null                # e.g. 'Simple Git Desktop' to print the name under the icon
    NameColor   = $palette.Text
    BannerIcon  = 40                   # icon size in the banner: the .ico must have a frame of this size
    BannerIconRight = 12               # gap to the right edge
}

function ConvertTo-Color([string] $hex) {
    $value = $hex.TrimStart('#')
    if ($value.Length -eq 8) { $value = $value.Substring(2) }   # #AARRGGBB -> opaque
    [System.Drawing.Color]::FromArgb(255, [Convert]::ToInt32($value.Substring(0, 2), 16),
        [Convert]::ToInt32($value.Substring(2, 2), 16), [Convert]::ToInt32($value.Substring(4, 2), 16))
}

function New-Canvas([int] $width, [int] $height) {
    $bitmap = [System.Drawing.Bitmap]::new($width, $height, [System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
    $bitmap.SetResolution(96, 96)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $graphics.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $graphics.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $graphics.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $graphics.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    return $bitmap, $graphics
}

function Add-Icon($graphics, $icon, [int] $x, [int] $y, [int] $size) {
    $attributes = [System.Drawing.Imaging.ImageAttributes]::new()
    $attributes.SetWrapMode([System.Drawing.Drawing2D.WrapMode]::TileFlipXY)   # no dark fringe at the edges
    $graphics.DrawImage($icon, [System.Drawing.Rectangle]::new($x, $y, $size, $size), 0, 0, $icon.Width, $icon.Height,
        [System.Drawing.GraphicsUnit]::Pixel, $attributes)
    $attributes.Dispose()
}

<# The .ico's own frame of exactly this size (the icon is drawn differently per size band), as an image. #>
function Get-IconFrame([string] $path, [int] $size) {
    $bytes = [System.IO.File]::ReadAllBytes($path)
    $count = [BitConverter]::ToUInt16($bytes, 4)
    for ($i = 0; $i -lt $count; $i++) {
        $entry = 6 + 16 * $i
        $width = if ($bytes[$entry] -eq 0) { 256 } else { [int]$bytes[$entry] }
        if ($width -ne $size) { continue }
        $length = [BitConverter]::ToUInt32($bytes, $entry + 8)
        $offset = [BitConverter]::ToUInt32($bytes, $entry + 12)
        $stream = [System.IO.MemoryStream]::new($bytes, $offset, $length)
        return [System.Drawing.Image]::FromStream($stream)
    }
    throw "$path has no $size px frame"
}

function Save-Bmp($bitmap, [string] $path) {
    $bitmap.Save($path, [System.Drawing.Imaging.ImageFormat]::Bmp)
    Write-Host ("{0}  {1}x{2}  {3:N0} bytes" -f $path, $bitmap.Width, $bitmap.Height, (Get-Item $path).Length)
}

$bannerIcon = Get-IconFrame $iconPath $Layout.BannerIcon
$dialogIcon = Get-IconFrame $iconPath $Layout.DialogIcon
try {
    # Banner
    $banner, $g = New-Canvas 493 58
    $g.Clear((ConvertTo-Color $Layout.Background))
    $size = $Layout.BannerIcon
    Add-Icon $g $bannerIcon (493 - $Layout.BannerIconRight - $size) ([int]((58 - $size) / 2)) $size
    $g.Dispose()
    Save-Bmp $banner (Join-Path $PSScriptRoot 'Banner.bmp')

    # Dialog
    $dialog, $g = New-Canvas 493 312
    $g.Clear((ConvertTo-Color $Layout.Background))
    $brush = [System.Drawing.SolidBrush]::new((ConvertTo-Color $Layout.Panel))
    $g.FillRectangle($brush, 0, 0, $Layout.PanelWidth, 312)
    $brush.Dispose()
    if ($Layout.PanelEdge) {
        $brush = [System.Drawing.SolidBrush]::new((ConvertTo-Color $Layout.PanelEdge))
        $g.FillRectangle($brush, $Layout.PanelWidth, 0, 1, 312)
        $brush.Dispose()
    }
    $size = $Layout.DialogIcon
    Add-Icon $g $dialogIcon ([int](($Layout.PanelWidth - $size) / 2)) $Layout.DialogIconTop $size
    if ($Layout.ProductName) {
        $font = [System.Drawing.Font]::new('Segoe UI Semibold', 10, [System.Drawing.GraphicsUnit]::Point)
        $format = [System.Drawing.StringFormat]::new()
        $format.Alignment = [System.Drawing.StringAlignment]::Center
        $brush = [System.Drawing.SolidBrush]::new((ConvertTo-Color $Layout.NameColor))
        $g.DrawString($Layout.ProductName, $font, $brush,
            [System.Drawing.RectangleF]::new(8, $Layout.DialogIconTop + $size + 12, $Layout.PanelWidth - 16, 40), $format)
        $brush.Dispose(); $format.Dispose(); $font.Dispose()
    }
    $g.Dispose()
    Save-Bmp $dialog (Join-Path $PSScriptRoot 'Dialog.bmp')
} finally { $bannerIcon.Dispose(); $dialogIcon.Dispose() }

if (-not $Preview) { return }

# ---------------------------------------------------------------- previews
# Mock WixUI pages: positions in dialog units from WixUI's WelcomeDlg and InstallDirDlg (370 x 270 units; one unit is
# 4/3 px at 100 %), dialog face #F0F0F0, Tahoma as in WixUI's text styles. Only for judging the art, not a screenshot.
New-Item -ItemType Directory -Force $Preview | Out-Null
$Preview = (Resolve-Path $Preview).Path
$bannerBmp = [System.Drawing.Bitmap]::new((Join-Path $PSScriptRoot 'Banner.bmp'))
$dialogBmp = [System.Drawing.Bitmap]::new((Join-Path $PSScriptRoot 'Dialog.bmp'))
$black = [System.Drawing.Brushes]::Black

function Draw-Text($g, [string] $text, [double] $x, [double] $y, [double] $w, [double] $h, [double] $u, [float] $points, [bool] $bold) {
    $style = if ($bold) { [System.Drawing.FontStyle]::Bold } else { [System.Drawing.FontStyle]::Regular }
    $font = [System.Drawing.Font]::new('Tahoma', [float]($points * $u / (4.0 / 3.0)), $style, [System.Drawing.GraphicsUnit]::Point)
    $g.DrawString($text, $font, $black, [System.Drawing.RectangleF]::new($x * $u, $y * $u, $w * $u, $h * $u))
    $font.Dispose()
}
function Draw-Button($g, [string] $text, [double] $x, [double] $u) {
    $rect = [System.Drawing.Rectangle]::new([int]($x * $u), [int](243 * $u), [int](56 * $u), [int](17 * $u))
    $g.FillRectangle([System.Drawing.Brushes]::WhiteSmoke, $rect)
    $g.DrawRectangle([System.Drawing.Pens]::DarkGray, $rect)
    $font = [System.Drawing.Font]::new('Tahoma', [float](8 * $u / (4.0 / 3.0)), [System.Drawing.GraphicsUnit]::Point)
    $format = [System.Drawing.StringFormat]::new(); $format.Alignment = 'Center'; $format.LineAlignment = 'Center'
    $g.DrawString($text, $font, $black, [System.Drawing.RectangleF]$rect, $format)
    $format.Dispose(); $font.Dispose()
}
function New-Page([double] $u) {
    $page = [System.Drawing.Bitmap]::new([int](370 * $u), [int](270 * $u))
    $g = [System.Drawing.Graphics]::FromImage($page)
    $g.Clear([System.Drawing.Color]::FromArgb(240, 240, 240))
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::ClearTypeGridFit
    return $page, $g
}
function Draw-Stretched($g, $bitmap, [double] $w, [double] $h, [double] $u) {
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::NearestNeighbor
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::Half
    $g.DrawImage($bitmap, [System.Drawing.Rectangle]::new(0, 0, [int]($w * $u), [int]($h * $u)))
}
function Draw-Bottom($g, [double] $u, [string] $next) {
    $g.FillRectangle([System.Drawing.Brushes]::DarkGray, 0, [int](234 * $u), [int](370 * $u), [Math]::Max(1, [int]($u * 0.75)))
    Draw-Button $g 'Back' 180 $u; Draw-Button $g $next 236 $u; Draw-Button $g 'Cancel' 304 $u
}

foreach ($scale in 100, 150, 200) {
    $u = 4.0 / 3.0 * $scale / 100
    $page, $g = New-Page $u
    Draw-Stretched $g $dialogBmp 370 234 $u
    Draw-Text $g 'Welcome to the Simple Git Desktop Setup Wizard' 135 20 220 60 $u 12 $false
    Draw-Text $g 'The Setup Wizard will install Simple Git Desktop on your computer. Click Next to continue or Cancel to exit the Setup Wizard.' 135 80 220 60 $u 8 $false
    Draw-Bottom $g $u 'Next'
    $g.Dispose(); $page.Save((Join-Path $Preview "welcome-$scale.png"), [System.Drawing.Imaging.ImageFormat]::Png); $page.Dispose()

    $page, $g = New-Page $u
    Draw-Stretched $g $bannerBmp 370 44 $u
    $g.FillRectangle([System.Drawing.Brushes]::DarkGray, 0, [int](44 * $u), [int](370 * $u), [Math]::Max(1, [int]($u * 0.75)))
    Draw-Text $g 'Destination Folder' 15 6 200 15 $u 9 $true
    Draw-Text $g 'Click Next to install to the default folder or click Change to choose another.' 25 23 280 15 $u 8 $false
    Draw-Text $g 'Install Simple Git Desktop to:' 20 60 290 30 $u 8 $false
    Draw-Text $g 'C:\Users\you\AppData\Local\Programs\Simple Git Desktop\' 20 80 320 18 $u 8 $false
    Draw-Bottom $g $u 'Next'
    $g.Dispose(); $page.Save((Join-Path $Preview "folder-$scale.png"), [System.Drawing.Imaging.ImageFormat]::Png); $page.Dispose()

    $page, $g = New-Page $u
    Draw-Stretched $g $dialogBmp 370 234 $u
    Draw-Text $g 'Completed the Simple Git Desktop Setup Wizard' 135 20 220 60 $u 12 $false
    Draw-Text $g 'Click the Finish button to exit the Setup Wizard.' 135 70 220 40 $u 8 $false
    Draw-Text $g '[x] Launch Simple Git Desktop' 135 190 220 40 $u 8 $false
    Draw-Bottom $g $u 'Finish'
    $g.Dispose(); $page.Save((Join-Path $Preview "finish-$scale.png"), [System.Drawing.Imaging.ImageFormat]::Png); $page.Dispose()
}
$bannerBmp.Dispose(); $dialogBmp.Dispose()
Write-Host "previews: $Preview"
