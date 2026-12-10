# Windows PowerShell 5.1+; inspect finalized synthetic captures only. The
# previous save's native banner appears in the beginning of the next clip.
param([Parameter(Mandatory)][string]$Trial, [string]$FFmpeg='ffmpeg')
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$storage = [Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]
$streamType = [Windows.Storage.Streams.IRandomAccessStream,Windows.Storage.Streams,ContentType=WindowsRuntime]
$decoderType = [Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$bitmapType = [Windows.Graphics.Imaging.SoftwareBitmap,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$ocrType = [Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]
$textType = [Windows.Media.Ocr.OcrResult,Windows.Foundation,ContentType=WindowsRuntime]
$asTask = [System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.IsGenericMethod -and $_.GetParameters().Count -eq 1 -and
    $_.GetGenericArguments().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
} | Select-Object -First 1
function Await-WinRT($op,[type]$type) {
    $task = $asTask.MakeGenericMethod($type).Invoke($null,@($op))
    $task.Wait()
    $task.Result
}
$ocr = $ocrType::TryCreateFromUserProfileLanguages()
if (!$ocr) { throw 'Windows OCR requires an installed recognition language' }
$clips = @(Get-ChildItem -LiteralPath "$Trial/clipflow" -Filter '*.mp4' | Sort-Object Name)
for ($i=1; $i -lt $clips.Count; $i++) {
    $crop = Join-Path (Resolve-Path $Trial).Path "notice-$i.png"
    & $FFmpeg -loglevel error -y -nostdin -ss 1 -i $clips[$i].FullName -vf 'crop=720:480:iw-720:ih-480' -frames:v 1 $crop
    if ($LASTEXITCODE -ne 0) { throw "Could not decode $($clips[$i].Name)" }
    $file = Await-WinRT ($storage::GetFileFromPathAsync($crop)) $storage
    $stream = Await-WinRT ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) $streamType
    try {
        $decoder = Await-WinRT ($decoderType::CreateAsync($stream)) $decoderType
        $bitmap = Await-WinRT ($decoder.GetSoftwareBitmapAsync()) $bitmapType
        try {
            $text = (Await-WinRT ($ocr.RecognizeAsync($bitmap)) $textType).Text
        } finally { $bitmap.Dispose() }
    } finally { $stream.Dispose() }
    $id = $clips[$i - 1].BaseName -replace '\D',''
    if ($text -match 'Clip saved' -and ($text -replace '\D','').Contains($id)) {
        [pscustomobject]@{banner=$text; confirmedFile=$clips[$i - 1].Name; evidence=$crop} |
            ConvertTo-Json | Set-Content -Encoding UTF8 "$Trial/notification-ocr.json"
        exit 0
    }
}
throw 'No matching saved-clip banner was read. Inspect notice-*.png for visual evidence.'
