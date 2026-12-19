# Publisher configuration and the player module come from the desktop binary.
function Setup-Status($a) {
    @{linked=($a.stage -eq 'ready');stage=$a.stage;accounts=@($a.accounts);account=$a.account}
}
function Remember-Resources($a) {
    if (!$a.stage -or !$a.account -or !$a.bucket) { return }
    # Preserve only the resource locator so relinking can recover the same clips.
    $vault="$vault.$($a.account).resources"
    Save-Account @{account=$a.account;bucket=$a.bucket;player=$a.player;step=$a.step}
}
function Restore-Resources($a) {
    $vault="$vault.$($a.account).resources"
    if (![IO.File]::Exists($vault)) { return }
    $saved=Read-Account
    if ($saved.account -cne $a.account -or $saved.bucket -cnotmatch '^subclips-[a-f0-9]{32}$') { throw 'Invalid saved resource location.' }
    $a.bucket=$saved.bucket; $a.player=$saved.player; $a.step=$saved.step
}
function Test-PublisherConfig {
    $callback=$env:SUBCLIPS_OAUTH_CALLBACK
    $validRedirect=$callback -ceq 'http://127.0.0.1:42791/callback' -or $callback -cmatch '^https://[a-z0-9.-]+/oauth/callback$'
    return ($env:SUBCLIPS_OAUTH_CLIENT_ID -match '^[\w-]{12,128}$' -and
        $validRedirect -and
        ![string]::IsNullOrWhiteSpace($env:SUBCLIPS_OAUTH_SCOPES))
}
function Test-PlayerDeployment($a) {
    $page=Invoke-WebRequest -UseBasicParsing -Uri ($a.player+'/.well-known/subclips-player') -MaximumRedirection 0 -TimeoutSec 20
    if ($page.Content -cne 'subclips-player-v1') { throw 'The public player is still unavailable. Resume setup to check again.' }
}
function Cloud-Api($a, $method, $path, $body=$null) {
    $handler=[Net.Http.HttpClientHandler]::new()
    $handler.AllowAutoRedirect=$false
    $http=[Net.Http.HttpClient]::new($handler)
    $message=[Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::new($method),"https://api.cloudflare.com/client/v4$path")
    try {
        $message.Headers.Authorization=[Net.Http.Headers.AuthenticationHeaderValue]::new('Bearer',$a.token)
        if ($body -is [Net.Http.HttpContent]) { $message.Content=$body }
        elseif ($null -ne $body) {
            $json=ConvertTo-Json -InputObject $body -Depth 8 -Compress
            $message.Content=[Net.Http.StringContent]::new($json,[Text.Encoding]::UTF8,'application/json')
        }
        $response=$http.SendAsync($message).GetAwaiter().GetResult()
        $payload=$response.Content.ReadAsStringAsync().GetAwaiter().GetResult() | ConvertFrom-Json
        if (!$response.IsSuccessStatusCode -or !$payload.success) {
            $code=($payload.errors | Select-Object -First 1).code
            $ex=[Exception]::new("Cloudflare rejected $method $path (HTTP $([int]$response.StatusCode), code $code).")
            $ex.Data['status']=[int]$response.StatusCode
            $ex.Data['code']=[int]$code
            throw $ex
        }
        return $payload
    } finally { if ($response) {$response.Dispose()}; $message.Dispose(); $http.Dispose() }
}
function Connect-Publisher {
    if ([IO.File]::Exists($vault)) { throw 'Resume setup or disconnect before linking another account.' }
    if (!(Test-PublisherConfig)) { throw 'Public Sub Shots account linking is awaiting publisher registration. Local recording is available.' }
    $a=@{client=$env:SUBCLIPS_OAUTH_CLIENT_ID;redirect=$env:SUBCLIPS_OAUTH_CALLBACK;scopes=$env:SUBCLIPS_OAUTH_SCOPES
        token='';refresh='';until=0;accounts=@();account='';bucket='';player='';limitMiB=1024;stage='select';step='bucket'}
    Link-OAuth $a
    $page=1
    $seen=0
    do {
        $reply=Cloud-Api $a GET "/accounts?page=$page&per_page=50"
        foreach ($entry in $reply.result) {
            if ($entry.id -cmatch '^[0-9a-f]{32}$') { $a.accounts+=@{id=$entry.id;name=$entry.name} }
        }
        $count=@($reply.result).Count
        $seen+=$count
        $more=if ($null -ne $reply.result_info.total_count) { $seen -lt $reply.result_info.total_count } else { $count -ge 50 }
        if ($more -and !$count) { throw 'Cloudflare returned an incomplete account list. Retry linking.' }
        $page++
    } while ($more)
    if (!$a.accounts.Count) { throw 'Cloudflare returned no accessible accounts. Verify your account and try linking again.' }
    Save-Account $a
    if ($a.accounts.Count -eq 1) { return Select-CloudAccount $a $a.accounts[0].id }
    Setup-Status $a
}
function Select-CloudAccount($a,$id) {
    if ($id -notin @($a.accounts | ForEach-Object {$_.id})) { throw 'Choose an account from the list.' }
    $base="/accounts/$id"
    try {
        $null=Cloud-Api $a GET "$base/r2/buckets?per_page=1"
        $a.stage='approve'
    } catch {
        if ($_.Exception.Data['code'] -ne 10042) { throw }
        $a.stage='billing'
    }
    $a.account=$id
    if (!$a.bucket) { Restore-Resources $a }
    if (!$a.bucket) { $a.bucket='subclips-'+[Guid]::NewGuid().ToString('N') }
    Save-Account $a
    if ($a.stage -eq 'approve' -and $a.step -eq 'verify') {
        $a.stage='setup'
        Save-Account $a
        return Provision-Sharing $a
    }
    Setup-Status $a
}
function Player-Form($a) {
    if (!$env:SUBCLIPS_PLAYER_MODULE) { throw 'Missing embedded player.' }
    $form=[Net.Http.MultipartFormDataContent]::new()
    $metadata=@{main_module='player.mjs';compatibility_date='2026-06-01'
        bindings=@(@{type='r2_bucket';name='CLIPS';bucket_name=$a.bucket})}
    $form.Add([Net.Http.StringContent]::new(($metadata | ConvertTo-Json -Depth 5),[Text.Encoding]::UTF8,'application/json'),'metadata')
    $form.Add([Net.Http.StringContent]::new($env:SUBCLIPS_PLAYER_MODULE,[Text.Encoding]::UTF8,'application/javascript+module'),'player.mjs','player.mjs')
    return ,$form
}
function Provision-Sharing($a) {
    $base="/accounts/$($a.account)"
    $scriptPath="$base/workers/scripts/$($a.bucket)"
    # A persisted random name isolates this installation. Only advance a checkpoint after success.
    if ($a.step -eq 'bucket') {
        try { $null=Cloud-Api $a POST "$base/r2/buckets" @{name=$a.bucket} }
        catch {
            # A request may have reached R2 before the process exited.
            if ($_.Exception.Data['status'] -ne 409) { throw }
            $existing=Cloud-Api $a GET "$base/r2/buckets/$($a.bucket)"
            if ($existing.result.name -cne $a.bucket) { throw 'Could not verify the storage name.' }
        }
        $a.step='hostname'; Save-Account $a
    }
    if ($a.step -eq 'hostname') {
        try { $domain=(Cloud-Api $a GET "$base/workers/subdomain").result.subdomain }
        catch {
            if ($_.Exception.Data['code'] -ne 10007 -and $_.Exception.Data['status'] -ne 404) { throw }
            $domain=$null
        }
        if (!$domain) { $domain=(Cloud-Api $a PUT "$base/workers/subdomain" @{subdomain=$a.bucket}).result.subdomain }
        if ($domain -cnotmatch '^[a-z0-9][a-z0-9-]{0,62}$') { throw 'Cloudflare did not return a player hostname.' }
        $a.player="https://$($a.bucket).$domain.workers.dev"
        $a.step='script'; Save-Account $a
    }
    if ($a.step -eq 'script') {
        $form=Player-Form $a
        try { $null=Cloud-Api $a PUT $scriptPath $form } finally { $form.Dispose() }
        $a.step='schedule'; Save-Account $a
    }
    if ($a.step -eq 'schedule') {
        $null=Cloud-Api $a PUT "$scriptPath/schedules" @(@{cron='17 * * * *'})
        $a.step='publish'; Save-Account $a
    }
    if ($a.step -eq 'publish') {
        $null=Cloud-Api $a POST "$scriptPath/subdomain" @{enabled=$true;previews_enabled=$false}
        $a.step='verify'; Save-Account $a
    }
    $null=Inventory $a
    Test-PlayerDeployment $a
    $a.stage='ready'
    Save-Account $a
    Setup-Status $a
}
function Continue-Setup($a,$q) {
    switch ($q.action) {
        'select' { if ($a.stage -eq 'select') { return Select-CloudAccount $a $q.account } }
        'billing' {
            if ($a.stage -eq 'billing') {
                Start-Process "https://dash.cloudflare.com/$($a.account)/r2/overview"
                return Setup-Status $a
            }
        }
        'recheck' { if ($a.stage -eq 'billing') { return Select-CloudAccount $a $a.account } }
        'provision' {
            if ($a.stage -in 'approve','setup' -and $q.approved -is [bool] -and $q.approved) {
                $a.stage='setup'; Save-Account $a
                return Provision-Sharing $a
            }
        }
    }
    throw 'Complete the current onboarding step first.'
}
