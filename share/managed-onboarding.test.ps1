$ErrorActionPreference='Stop'
. "$PSScriptRoot/../src-tauri/src/sharing.ps1"
. "$PSScriptRoot/../src-tauri/src/onboarding.ps1"
$dir=Join-Path ([IO.Path]::GetTempPath()) ('subclips-managed-'+[guid]::NewGuid())
$vault=Join-Path $dir 'test.dpapi'
$env:SUBCLIPS_OAUTH_CLIENT_ID='public-client-test'
$env:SUBCLIPS_OAUTH_CALLBACK='https://publisher.invalid/oauth/callback'
$env:SUBCLIPS_OAUTH_SCOPES='fixture-scopes'
$env:SUBCLIPS_PLAYER_MODULE=Get-Content "$PSScriptRoot/player.mjs" -Raw
$id='a'*32
$other='b'*32
$script:multiple=$true
$script:billing=$false
$script:domain=''
$script:scheduleFails=$true
$script:writes=@()
function Assert($ok,$why) { if (!$ok) { throw $why } }
function Fail-Code($code) { $ex=[Exception]::new('fixture'); $ex.Data['code']=$code;throw $ex }
function Link-OAuth($a) { Assert ($a.redirect -eq $env:SUBCLIPS_OAUTH_CALLBACK) 'callback'; $a.token='test-only' }
function Start-Process($url) { $script:opened=$url }
function Inventory($a) { Assert ($a.token -eq 'test-only') 'DPAPI roundtrip'; @{items=@()} }
function Test-PlayerDeployment($a) { Assert ($a.player.EndsWith('.workers.dev')) 'Missing public player' }
function Cloud-Api($a,$method,$path,$body=$null) {
    if ($method -ne 'GET') { $script:writes+= "$method $path" }
    if ($path -like '/accounts?page=*') {
        if ($multiple -and $path.Contains('page=2&')) { return @{result=@(@{id=$other;name='Second'});result_info=@{total_count=2}} }
        return @{result=@(@{id=$id;name='First'});result_info=@{total_count=1+[int]$multiple}}
    }
    Assert ($path.StartsWith("/accounts/$id/")) 'Used an unselected account'
    if ($path.Contains('r2/buckets?')) { if (!$billing) {Fail-Code 10042};return @{result=@()} }
    if ($path.EndsWith('/workers/subdomain')) {
        if ($method -eq 'GET' -and !$script:domain) { Fail-Code 10007 }
        if ($method -eq 'PUT') {$script:domain=$body.subdomain}
        return @{result=@{subdomain=$script:domain}}
    }
    if ($body -is [Net.Http.MultipartFormDataContent]) {
        $multipart=$body.ReadAsStringAsync().GetAwaiter().GetResult()
        Assert ($multipart.Contains('application/javascript+module') -and $multipart.Contains('r2_bucket')) 'Malformed worker binding'
    }
    if ($path.EndsWith('/schedules') -and $scheduleFails) { $script:scheduleFails=$false;throw 'fixture interruption' }
    @{success=$true}
}
try {
    $null=Execute @{action='signup'}
    Assert ($opened -eq 'https://dash.cloudflare.com/sign-up') 'Signup URL'
    $s=Execute @{action='connect'}
    Assert ($s.stage -eq 'select' -and $s.accounts.Count -eq 2) 'Account pagination'
    try { $null=Execute @{action='select';account='unlisted'}; throw 'Unexpected selection' } catch {Assert ($_.Exception.Message -like 'Choose*') 'Selection validation'}
    $s=Execute @{action='select';account=$id}
    Assert ($s.stage -eq 'billing') 'Missing billing gate'
    $null=Execute @{action='billing'}
    Assert ($opened -eq "https://dash.cloudflare.com/$id/r2/overview") 'Wrong billing account'
    $script:billing=$true
    $s=Execute @{action='recheck'}
    Assert ($s.stage -eq 'approve' -and !(Execute @{action='status'}).linked) 'Wrong pending status'
    try { $null=Execute @{action='provision';approved=$false}; throw 'Unexpected setup' } catch {Assert ($_.Exception.Message -like 'Complete*') 'Missing approval gate'}
    Assert (!$writes.Count) 'Wrote before approval'
    try { $null=Execute @{action='provision';approved=$true};throw 'Expected failure' } catch {if ($_.Exception.Message -ne 'fixture interruption') {throw}}
    $pending=Read-Account
    Assert ($pending.step -eq 'schedule' -and $pending.stage -eq 'setup') 'Did not checkpoint'
    $s=Execute @{action='provision';approved=$true}
    Assert ($s.linked -and $writes.Count -eq 6) 'Retry repeated completed operations'
    $null=Execute @{action='unlink'}
    $script:multiple=$false
    $script:writes=@()
    $s=Execute @{action='connect'}
    Assert ($s.linked -and !$writes.Count -and (Read-Account).bucket -eq $pending.bucket) 'Relink duplicated resources'
    $null=Execute @{action='unlink'}
    [IO.File]::Delete("$vault.$id.resources")
    $script:domain='existing'
    $script:writes=@()
    $s=Execute @{action='connect'}
    Assert ($s.stage -eq 'approve' -and $s.account -eq $id) 'Single account not discovered'
    $s=Execute @{action='provision';approved=$true}
    Assert ($s.linked -and $writes.Count -eq 4 -and (Read-Account).player.EndsWith('.existing.workers.dev')) 'Did not reuse existing subdomain'
    'PASS mocked discovery, billing and resource approval, private bucket, player deployment, retry and reconnection'
} finally {
    if ([IO.Directory]::Exists($dir)) {[IO.File]::Delete("$vault.$id.resources");[IO.File]::Delete($vault);[IO.Directory]::Delete($dir)}
}
