param([Parameter(Mandatory)][string]$Clip,[Parameter(Mandatory)][string]$FFprobe)
$ErrorActionPreference='Stop'
. "$PSScriptRoot/../src-tauri/src/sharing.ps1"
. "$PSScriptRoot/../src-tauri/src/onboarding.ps1"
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
    # Substitute only the host in this test process. Production uses a fixed HTTPS API origin.
    $clientBody=(Get-Command Cloud-Api).ScriptBlock.ToString().Replace('https://api.cloudflare.com', $origin)
    Set-Item Function:Cloud-Api ([scriptblock]::Create($clientBody))
    $a=@{token='fixture-token';bucket='test-bucket'}
    if ((Cloud-Api $a GET '/accounts').result_info.total_count -ne 1) {throw 'Account discovery transport failed'}
    try {$null=Cloud-Api $a GET '/accounts/example/r2/buckets';throw 'Expected missing subscription'}
    catch {if ($_.Exception.Data['code'] -ne 10042) {throw}}
    $env:SUBCLIPS_PLAYER_MODULE=Get-Content "$PSScriptRoot/player.mjs" -Raw
    $form=Player-Form $a
    try {$null=Cloud-Api $a PUT '/accounts/example/workers/scripts/test' $form} finally {$form.Dispose()}
    $null=Cloud-Api $a PUT '/accounts/example/workers/scripts/test/schedules' @(@{cron='17 * * * *'})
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
