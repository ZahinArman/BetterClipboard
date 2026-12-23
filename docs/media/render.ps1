# Renders the release page and README figures from docs/media/src/figures.html with headless Edge.
# Usage: powershell -File docs/media/render.ps1
$ErrorActionPreference = 'Stop'
$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$page = ([Uri](Join-Path $here 'src\figures.html')).AbsoluteUri
$edgeProfile = Join-Path $env:TEMP 'bc-figures-edge'
$sizes = @{ banner = '960,480'; search = '960,284' }
foreach ($view in 'banner', 'search') {
    foreach ($theme in 'dark', 'light') {
        $out = Join-Path $here "$view-$theme.png"
        $edgeArgs = @('--headless=new', '--disable-gpu', '--hide-scrollbars', '--no-first-run',
            "--user-data-dir=$edgeProfile", '--force-device-scale-factor=2', "--window-size=$($sizes[$view])",
            '--virtual-time-budget=2000', "--screenshot=$out", "${page}?view=$view&theme=$theme")
        Start-Process -FilePath $edge -ArgumentList $edgeArgs -Wait -WindowStyle Hidden
        "$out $((Get-Item $out).Length) bytes"
    }
}
