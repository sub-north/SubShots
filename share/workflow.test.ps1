# Windows PowerShell 5.1. All Cloudflare and browser interactions are mocked.
$ErrorActionPreference='Stop'
. "$PSScriptRoot/../src-tauri/src/sharing.ps1"
. "$PSScriptRoot/../src-tauri/src/onboarding.ps1"
$root=Join-Path ([IO.Path]::GetTempPath()) ('subclips-test-'+[guid]::NewGuid())
$vault=Join-Path $root 'sharing.dpapi'
$objects=@{}
$script:challenge=''
function Assert($condition,$why) { if (!$condition) { throw $why } }
function Start-Process($url) {
    $p=[Web.HttpUtility]::ParseQueryString(([uri]$url).Query)
    Assert ($p['code_challenge_method'] -eq 'S256') 'Wrong PKCE method'
    $script:challenge=$p['code_challenge']
    if ($expectedRedirect) { Assert ($p['redirect_uri'] -ceq $expectedRedirect) 'Wrong browser callback' }
    $stale=[Net.Sockets.TcpClient]::new('127.0.0.1',42791)
    try {
        $invalid=[Text.Encoding]::ASCII.GetBytes("GET /callback?code=stale&state=wrong HTTP/1.1`r`n`r`n")
        $stale.GetStream().Write($invalid,0,$invalid.Length)
    } finally { $stale.Dispose() }
    $socket=[Net.Sockets.TcpClient]::new('127.0.0.1',42791)
    $request=[Text.Encoding]::ASCII.GetBytes("GET /callback?code=fixture&state=$($p['state']) HTTP/1.1`r`nHost: localhost`r`n`r`n")
    $socket.GetStream().Write($request,0,$request.Length)
    $script:browser=$socket
}
function Invoke-RestMethod($Uri,$Method,$ContentType,$Body,$Headers,$InFile,$TimeoutSec,$MaximumRedirection) {
    if ($Uri -eq "$auth/token") {
        $p=[Web.HttpUtility]::ParseQueryString($Body)
        if ($p['grant_type'] -eq 'refresh_token') {
            Assert ($p['refresh_token'] -ceq 'fixture-refresh') 'Wrong refresh token'
            return @{access_token='fixture-private-token';expires_in=3600;refresh_token='rotated-refresh'}
        }
        Assert ($p['code'] -ceq 'fixture') 'Accepted stale authorization response'
        if ($expectedRedirect) { Assert ($p['redirect_uri'] -ceq $expectedRedirect) 'Token redirect mismatch' }
        $sha=[Security.Cryptography.SHA256]::Create()
        try {Assert ((Base64Url ($sha.ComputeHash([Text.Encoding]::ASCII.GetBytes($p['code_verifier'])))) -ceq $script:challenge) 'Verifier mismatch'} finally {$sha.Dispose()}
        return @{access_token='fixture-private-token';expires_in=3600;refresh_token='fixture-refresh'}
    }
    Assert ($Headers.Authorization -eq 'Bearer fixture-private-token') 'Wrong linked account'
    $prefix='https://api.cloudflare.com/client/v4/accounts/' + ('a'*32) + '/r2/buckets/example/objects'
    Assert ($Uri.StartsWith($prefix)) 'Unexpected endpoint'
    $key=$Uri.Substring($prefix.Length).TrimStart('/')
    switch ($Method) {
        Get {return @{success=$true;result=@($objects.Values);result_info=@{}}}
        Put {$objects[$key]=@{key=$key;size=(Get-Item -LiteralPath $InFile).Length}}
        Delete {$objects.Remove($key)}
    }
    return @{success=$true}
}
try {
    foreach ($expectedRedirect in 'http://127.0.0.1:42791/callback','https://subclips-test.example.workers.dev/oauth/callback') {
        $env:SUBCLIPS_OAUTH_CALLBACK=$expectedRedirect
        $env:SUBCLIPS_OAUTH_CLIENT_ID='fixture-client-id';$env:SUBCLIPS_OAUTH_SCOPES='test-only'
        Assert (Test-PublisherConfig) 'Valid callback rejected'
        $trial=@{client='fixture-client-id';redirect=$expectedRedirect;scopes='test-only';token='';refresh='';until=0}
        Link-OAuth $trial
        Assert ($trial.token -ceq 'fixture-private-token') 'Local PKCE flow failed'
        $script:browser.Dispose()
    }
    $expectedRedirect=$null
    $env:SUBCLIPS_OAUTH_CALLBACK='http://example.com/callback'
    Assert (!(Test-PublisherConfig)) 'Accepted remote plaintext callback'
    $q=@{action='oauth';player='https://example.workers.dev';account=('a'*32);bucket='example';client='fixture-client-id'}
    $list=Execute $q
    Assert ($list.items.Count -eq 0) 'Link caused upload'
    Assert (!([Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($vault))).Contains('fixture-private-token')) 'Secret in plaintext'
    $saved=Read-Account
    $saved.until=1
    Save-Account $saved
    $null=Execute @{action='list'}
    Assert ((Read-Account).refresh -ceq 'rotated-refresh') 'Refresh rotation was lost'
    $file=Join-Path $root 'fixture.mp4'
    [IO.File]::WriteAllBytes($file,[byte[]](0..127))
    $uploaded=Execute @{action='upload';path=$file;days=1}
    $list=Execute @{action='list'}
    Assert ($list.items.Count -eq 1 -and $uploaded.url.EndsWith($list.items[0].id)) 'Missing share'
    $null=Execute @{action='limit';limitMiB=1}
    [IO.File]::WriteAllBytes($file,(New-Object byte[] 1048576))
    $blocked=$false
    try {Execute @{action='upload';path=$file;days=1}} catch {$blocked=$_.Exception.Message.Contains('limit')}
    Assert $blocked 'Quota allowed excess upload'
    $null=Execute @{action='delete';id=$list.items[0].id}
    Assert ($objects.Count -eq 0) 'Deletion failed'
    $q.action='fallback';$q.token='fixture-private-token'
    $null=Execute $q
    $null=Execute @{action='unlink'}
    Assert (!(Execute @{action='status'}).linked) 'Unlink failed'
    'PASS mocked PKCE, credential storage, upload, inventory, quota, deletion and fallback'
} finally {
    if($script:browser){$script:browser.Dispose()}
    if ([IO.Directory]::Exists($root)) {
        foreach ($name in 'fixture.mp4','sharing.dpapi') {[IO.File]::Delete((Join-Path $root $name))}
        [IO.Directory]::Delete($root)
    }
}
