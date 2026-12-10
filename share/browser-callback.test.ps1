param([string]$Edge="${env:ProgramFiles(x86)}/Microsoft/Edge/Application/msedge.exe")
$ErrorActionPreference='Stop'
. "$PSScriptRoot/../src-tauri/src/sharing.ps1"
$dir=Join-Path ([IO.Path]::GetTempPath()) ('subclips-callback-'+[guid]::NewGuid())
[IO.Directory]::CreateDirectory($dir) | Out-Null
function Start-Process($url) {
    $params=[Web.HttpUtility]::ParseQueryString(([uri]$url).Query)
    $script:challenge=$params['code_challenge']
    $script:browser=Microsoft.PowerShell.Management\Start-Process $Edge -PassThru -WindowStyle Hidden -ArgumentList @(
        '--headless=new','--disable-background-networking','--no-first-run','--disable-gpu','--dump-dom',
        ('"--user-data-dir='+$dir+'/profile-'+$trial+'"'),('"'+$origin+'/mock-consent?'+([uri]$url).Query.Substring(1)+'"'))
}
function Token($form) {
    if ($form.code -ne 'browser-fixture-code' -or $form.redirect_uri -cne $trialRedirect) {throw 'Browser callback mismatch'}
    $sha=[Security.Cryptography.SHA256]::Create()
    try {
        if ((Base64Url ($sha.ComputeHash([Text.Encoding]::ASCII.GetBytes($form.code_verifier)))) -cne $challenge) {throw 'Wrong verifier'}
    } finally {$sha.Dispose()}
    @{access_token='test';expires_in=300}
}
try {
    $file=Join-Path $dir 'port'
    $server=Microsoft.PowerShell.Management\Start-Process (Get-Command node.exe).Source -ArgumentList ('"'+$PSScriptRoot+'/http-fixture.mjs"'),('"'+$file+'"') -PassThru -WindowStyle Hidden
    $deadline=[DateTime]::UtcNow.AddSeconds(10)
    while (![IO.File]::Exists($file) -and [DateTime]::UtcNow -lt $deadline) {Start-Sleep -Milliseconds 100}
    $origin='http://127.0.0.1:'+([IO.File]::ReadAllText($file)).Trim()
    $trial=0
    foreach ($trialRedirect in 'http://127.0.0.1:42791/callback','https://callback.example.workers.dev/oauth/callback') {
        $trial++
        $a=@{redirect=$trialRedirect;client='fixture-client';token='';refresh='';until=0}
        Link-OAuth $a
        if ($a.token -cne 'test') {throw 'No token after browser callback'}
        if (!$browser.WaitForExit(10000)) {throw 'Browser fixture timed out'}
    }
    'PASS real browser redirects for direct loopback and publisher relay with mock issuer and token exchange'
} finally {
    if ($browser -and !$browser.HasExited) {$browser.Kill()}
    if ($server -and !$server.HasExited) {$server.Kill();$server.WaitForExit()}
    $resolved=[IO.Path]::GetFullPath($dir)
    $tmp=[IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\')
    if ([IO.Path]::GetDirectoryName($resolved) -eq $tmp -and [IO.Path]::GetFileName($resolved) -match '^subclips-callback-[0-9a-f-]{36}$') {
        [IO.Directory]::Delete($resolved,$true)
    }
}
