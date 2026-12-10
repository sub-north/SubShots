# Reuse the exact Blender command for a recorder-off control and each capture build.
param(
    [Parameter(Mandatory)][string]$Trial,
    [string]$Blender = 'C:/Program Files/Blender Foundation/Blender 5.2/blender.exe',
    [ValidateRange(1,500)][int]$Frames = 36
)
$ErrorActionPreference = 'Stop'
$directory = (New-Item -ItemType Directory -Force -Path $Trial).FullName
$result = Join-Path $directory 'render.json'
if (Test-Path -LiteralPath $result) { throw 'Render evidence already exists' }
$renderer = (Resolve-Path -LiteralPath $Blender).Path
if (Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue) {
    nvidia-smi.exe --query-gpu=name,driver_version,pci.bus_id --format=csv |
        Out-File (Join-Path $directory 'render-adapter.csv')
}
$arguments = @(
    '--background', '--factory-startup', '--disable-autoexec', '--offline-mode',
    '--gpu-backend', 'vulkan', '--threads', '4', '--python-exit-code', '21',
    '--python', "`"$PSScriptRoot/offscreen-render.py`"", '--', "`"$result`"", '--frames', $Frames
)
try {
    # The independent raster workload stays offscreen. Every condition captures
    # the same synthetic motion on the desktop, including the no-recorder control.
    $presents = Join-Path $directory 'source-presents.csv'
    $sourceArgs = @("`"$PSScriptRoot/motion.py`"", "`"$presents`"", '330', '--fullscreen')
    $motion = Start-Process (Get-Command python.exe).Source -WindowStyle Hidden -PassThru `
        -ArgumentList $sourceArgs -RedirectStandardError (Join-Path $directory 'source.stderr.log')
    $ready = [Diagnostics.Stopwatch]::StartNew()
    while (!(Test-Path -LiteralPath $presents) -or (Get-Item $presents).Length -lt 1024) {
        if ($motion.HasExited -or $ready.Elapsed.TotalSeconds -gt 10) { throw 'Motion source failed' }
        Start-Sleep -Milliseconds 200
    }
    $process = Start-Process $renderer -WindowStyle Hidden -PassThru -ArgumentList $arguments `
        -RedirectStandardOutput (Join-Path $directory 'blender.log') `
        -RedirectStandardError (Join-Path $directory 'blender.stderr.log')
    if (!$process.WaitForExit(300000)) { throw 'Blender exceeded the five-minute trial limit' }
    if ($motion.HasExited -or $process.ExitCode -ne 0 -or !(Test-Path -LiteralPath $result)) {
        throw "Blender render failed ($($process.ExitCode)); inspect $directory/blender.stderr.log and blender.log"
    }
} finally {
    foreach ($child in @($process, $motion)) {
        if ($child -and !$child.HasExited) { Stop-Process -InputObject $child }
    }
}
