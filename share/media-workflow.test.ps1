param([Parameter(Mandatory)][string]$Clip,[Parameter(Mandatory)][string]$FFprobe)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/../src-tauri/src/sharing.ps1"
$root=Join-Path ([IO.Path]::GetTempPath()) ('subclips-media-'+[guid]::NewGuid())
[IO.Directory]::CreateDirectory($root) | Out-Null
$vault=Join-Path $root 'sharing.dpapi'
function Invoke-RestMethod($Uri,$Method,$Headers,$TimeoutSec,$MaximumRedirection,$InFile,$ContentType) {
    $prefix='https://api.cloudflare.com/client/v4/accounts/'+('a'*32)+'/r2/buckets/example'
    if (!$Uri.StartsWith($prefix+'/objects')) { throw 'Unexpected external request in fixture' }
    $p=@{Uri=$origin+$Uri.Substring($prefix.Length);Method=$Method;Headers=$Headers;TimeoutSec=10;MaximumRedirection=0}
    if($InFile){$p.InFile=$InFile;$p.ContentType=$ContentType}
    Microsoft.PowerShell.Utility\Invoke-RestMethod @p
}
try {
    $portFile=Join-Path $root 'port'
    $server=Start-Process (Get-Command node.exe).Source -ArgumentList ('"'+$PSScriptRoot+'/http-fixture.mjs"'),('"'+$portFile+'"') -WindowStyle Hidden -PassThru
    $deadline=[DateTime]::UtcNow.AddSeconds(10)
    do {Start-Sleep -Milliseconds 100;if(Test-Path $portFile){$port=[IO.File]::ReadAllText($portFile).Trim()}} until ($port -or $server.HasExited -or [DateTime]::UtcNow -gt $deadline)
    if ($port -notmatch '^\d+$') {throw 'Loopback fixture failed to start'}
    $origin="http://127.0.0.1:$port"
    $null=Execute @{action='fallback';player='https://player.example';account=('a'*32);bucket='example';token='fixture-token'}
    $result=Execute @{action='upload';days=1;path=(Resolve-Path -LiteralPath $Clip).Path}
    $watch=$origin+([uri]$result.url).AbsolutePath
    $page=Microsoft.PowerShell.Utility\Invoke-WebRequest -UseBasicParsing -Uri $watch
    $video=[regex]::Match($page.Content,'src="(/media/[^"]+)"').Groups[1].Value
    if (!$video) {throw 'No playable URL'}
    $argsProbe=@('-v','error','-count_frames','-select_streams','v:0','-show_entries','stream=codec_name,width,height,nb_read_frames','-of','json')
    $local=& $FFprobe @argsProbe $Clip
    if($LASTEXITCODE){throw 'Local clip decode failed'}
    $remote=& $FFprobe @argsProbe ($origin+$video)
    if($LASTEXITCODE -or ($local -join '') -ne ($remote -join '')){throw 'Uploaded media differs from local decoded stream'}
    $id=([uri]$result.url).Segments[-1]
    $null=Execute @{action='delete';id=$id}
    foreach($url in $watch,($origin+$video)) {
        try {Microsoft.PowerShell.Utility\Invoke-WebRequest -UseBasicParsing -Uri $url | Out-Null;throw 'Deleted share remained accessible'}
        catch [Net.WebException] {if ([int]$_.Exception.Response.StatusCode -ne 404){throw}}
    }
    "PASS mock object API: uploaded trimmed MP4, opened watch page, decoded media, deleted share and observed 404"
}finally{
    if($server -and !$server.HasExited){$server.Kill();$server.WaitForExit()}
    foreach($name in 'port','sharing.dpapi'){[IO.File]::Delete((Join-Path $root $name))}
    [IO.Directory]::Delete($root)
}
