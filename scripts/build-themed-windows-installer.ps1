param(
    [Parameter(Mandatory)][string]$GeneratedScript,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$Makensis = (Join-Path $env:LOCALAPPDATA 'tauri/NSIS/makensis.exe')
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot -Parent
$source = (Resolve-Path -LiteralPath $GeneratedScript).Path
$output = [IO.Path]::GetFullPath($OutputDirectory)
$setup = Join-Path $output 'Secpar-Windows-x64-setup.exe'
if (Test-Path -LiteralPath $setup) { throw "Theme build output already exists ($setup)" }
New-Item -Path $output -ItemType Directory -Force | Out-Null

function Replace-TemplateAnchor([string]$Template, [string]$Old, [string]$New) {
    $offset = $Template.IndexOf($Old, [StringComparison]::Ordinal)
    if ($offset -lt 0 -or $offset -ne $Template.LastIndexOf($Old, [StringComparison]::Ordinal)) {
        throw "Expected one matching Tauri NSIS template block ($Old)"
    }
    $Template.Replace($Old, $New)
}

$template = [IO.File]::ReadAllText($source) -replace "`r`n", "`n"
$theme = Join-Path $repo 'host/src-tauri/installer/theme.nsh'
$sidebar = Join-Path $output 'secpar-sidebar.bmp'
$template = Replace-TemplateAnchor $template '!include MUI2.nsh' @'
!include MUI2.nsh
!define MUI_BGCOLOR "11151C"
!define MUI_TEXTCOLOR "E6EAF2"
'@
$template = Replace-TemplateAnchor $template '!insertmacro MUI_RESERVEFILE_LANGDLL' (
    '!insertmacro MUI_RESERVEFILE_LANGDLL' + "`n" + ('!include "{0}"' -f $theme))
$template = Replace-TemplateAnchor $template '!insertmacro MUI_PAGE_WELCOME' @'
!define MUI_PAGE_CUSTOMFUNCTION_SHOW SecparThemeWelcome
!define MUI_WELCOMEPAGE_TITLE "Install Secpar"
!define MUI_WELCOMEPAGE_TEXT "Connect to your computers, or let your paired devices connect to this PC."
!insertmacro MUI_PAGE_WELCOME
'@
$template = Replace-TemplateAnchor $template '!define MUI_FINISHPAGE_NOAUTOCLOSE' ''
$template = Replace-TemplateAnchor $template '!insertmacro MUI_PAGE_FINISH' @'
!define MUI_PAGE_CUSTOMFUNCTION_SHOW SecparThemeFinish
!define MUI_FINISHPAGE_TITLE "Secpar is ready"
!define MUI_FINISHPAGE_TEXT "Select Finish to open Secpar."
!insertmacro MUI_PAGE_FINISH
'@
foreach ($definition in @(@('SIDEBARIMAGE', $sidebar), @('OUTFILE', $setup))) {
    $name, $value = $definition
    $matches = [regex]::Matches($template, '(?m)^!define ' + $name + ' "[^"\n]*"$')
    if ($matches.Count -ne 1) { throw "Expected one template definition ($name)" }
    $template = Replace-TemplateAnchor $template $matches[0].Value ('!define {0} "{1}"' -f $name, $value)
}

Add-Type -AssemblyName System.Drawing
$bitmap = [Drawing.Bitmap]::new(164, 314, [Drawing.Imaging.PixelFormat]::Format24bppRgb)
$graphics = [Drawing.Graphics]::FromImage($bitmap)
$triangle = [Drawing.Image]::FromFile((Join-Path $repo 'assets/branding/secpar-icon.png'))
try {
    $graphics.Clear([Drawing.ColorTranslator]::FromHtml('#11151C'))
    $graphics.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $scale = 72.0 / [math]::Max($triangle.Width, $triangle.Height)
    $graphics.DrawImage($triangle, 38, 40, [int]($triangle.Width * $scale), [int]($triangle.Height * $scale))
    $bitmap.Save($sidebar, [Drawing.Imaging.ImageFormat]::Bmp)
} finally {
    $triangle.Dispose()
    $graphics.Dispose()
    $bitmap.Dispose()
}

Get-ChildItem -LiteralPath (Split-Path $source -Parent) -Filter '*.nsh' | Copy-Item -Destination $output
[IO.File]::WriteAllText((Join-Path $output 'installer.nsi'), $template, [Text.UTF8Encoding]::new($true))
Push-Location $output
try {
    & $Makensis /V2 installer.nsi
    if ($LASTEXITCODE -or !(Test-Path -LiteralPath $setup)) { throw 'Themed installer build failed' }
} finally {
    Pop-Location
}
Write-Output $setup
