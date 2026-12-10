$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = New-Object System.Text.UTF8Encoding($false)
[Console]::OutputEncoding = [Console]::InputEncoding
Add-Type -AssemblyName System.Security,System.Web,System.Net.Http
$auth = 'https://dash.cloudflare.com/oauth2'
$vault = Join-Path $env:LOCALAPPDATA 'SubClips/sharing.dpapi'
function Save-Account($account) {
    $dir = [IO.Path]::GetDirectoryName($vault)
    [IO.Directory]::CreateDirectory($dir) | Out-Null
    $bytes = [Text.Encoding]::UTF8.GetBytes(($account | ConvertTo-Json -Compress))
    $encrypted = [Security.Cryptography.ProtectedData]::Protect($bytes,$null,'CurrentUser')
    $tmp = Join-Path $dir ([Guid]::NewGuid().ToString())
    try {
        [IO.File]::WriteAllBytes($tmp,$encrypted)
        if ([IO.File]::Exists($vault)) { [IO.File]::Replace($tmp,$vault,[System.Management.Automation.Language.NullString]::Value) }
        else { [IO.File]::Move($tmp,$vault) }
    } finally { [IO.File]::Delete($tmp) }
}
function Read-Account {
    if (![IO.File]::Exists($vault)) { throw 'Link a Cloudflare account first.' }
    $bytes = [Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($vault),$null,'CurrentUser')
    [Text.Encoding]::UTF8.GetString($bytes) | ConvertFrom-Json
}
function Base64Url($bytes) { [Convert]::ToBase64String($bytes).TrimEnd('=').Replace('+','-').Replace('/','_') }
function Nonce {
    $bytes = New-Object byte[] 32
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    try { $rng.GetBytes($bytes); Base64Url $bytes } finally { $rng.Dispose() }
}
function Query($pairs) {
    ($pairs.GetEnumerator() | ForEach-Object { [uri]::EscapeDataString($_.Key)+'='+[uri]::EscapeDataString($_.Value) }) -join '&'
}
function Token($form) {
    Invoke-RestMethod "$auth/token" -Method Post -ContentType 'application/x-www-form-urlencoded' -Body (Query $form) -TimeoutSec 30 -MaximumRedirection 0
}
function Set-Tokens($a,$tokens) {
    if (!$tokens.access_token) { throw 'Cloudflare did not issue an access token.' }
    $a.token = $tokens.access_token
    if ($tokens.refresh_token) { $a.refresh = $tokens.refresh_token }
    $a.until = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds() + [int]$tokens.expires_in
}
function Link-OAuth($a) {
    $verifier = Nonce
    $state = Nonce
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $challenge = Base64Url ($sha.ComputeHash([Text.Encoding]::ASCII.GetBytes($verifier))) } finally { $sha.Dispose() }
    $redirect = if ($a.redirect) { $a.redirect } else { $a.player + '/oauth/callback' }
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 42791)
    $listener.ExclusiveAddressUse = $true
    $listener.Start()
    try {
        $argsAuth=@{client_id=$a.client;response_type='code';redirect_uri=$redirect;state=$state;code_challenge=$challenge;code_challenge_method='S256'}
        if ($a.scopes) { $argsAuth.scope=$a.scopes }
        $url = "$auth/auth?" + (Query $argsAuth)
        Start-Process $url
        $deadline = [DateTime]::UtcNow.AddMinutes(4)
        while ([DateTime]::UtcNow -lt $deadline) {
            if (!$listener.Pending()) { Start-Sleep -Milliseconds 150; continue }
            $socket=$listener.AcceptTcpClient()
            try {
                $socket.ReceiveTimeout=2000
                $stream=$socket.GetStream()
                $reader=[IO.StreamReader]::new($stream)
                $first=$reader.ReadLine()
                if ($first -notmatch '^GET (/callback\?[^ ]{1,8192}) HTTP/1\.[01]$') { continue }
                $params=[Web.HttpUtility]::ParseQueryString(([uri]("http://127.0.0.1"+$Matches[1])).Query)
                if ($params['state'] -cne $state) { continue }
                $response=[Text.Encoding]::ASCII.GetBytes("HTTP/1.1 200 OK`r`nConnection: close`r`nCache-Control: no-store`r`nContent-Type: text/plain`r`n`r`nReturn to Sub Clips.")
                $stream.Write($response,0,$response.Length)
                if (!$params['code']) { throw 'Authorization was declined.' }
                Set-Tokens $a (Token @{grant_type='authorization_code';client_id=$a.client;redirect_uri=$redirect;code=$params['code'];code_verifier=$verifier})
                return
            } finally { $socket.Dispose() }
        }
        throw 'Cloudflare authorization timed out.'
    } finally { $listener.Stop() }
}
function Request-R2($a,$method,$suffix,$file) {
    $url = "https://api.cloudflare.com/client/v4/accounts/$($a.account)/r2/buckets/$($a.bucket)/objects" + $suffix
    $params = @{Uri=$url; Method=$method; Headers=@{Authorization="Bearer $($a.token)"}; TimeoutSec=300; MaximumRedirection=0}
    if ($file) { $params.InFile=$file; $params.ContentType='video/mp4' }
    $reply=Invoke-RestMethod @params
    if ($reply -and !$reply.success) { throw 'Cloudflare rejected the object operation.' }
    $reply
}
function Inventory($a) {
    $items=@()
    $cursor=''
    do {
        $query='?prefix=subclips%2F'
        if ($cursor) { $query+='&cursor='+[uri]::EscapeDataString($cursor) }
        $reply=Request-R2 $a Get $query $null
        foreach ($item in $reply.result) {
            if ($item.key -cmatch '^subclips/([0-9]{10}-[0-9a-f]{32})\.mp4$') {
                $items+=@{id=$Matches[1];bytes=[long]$item.size}
            }
        }
        $next=[string]$reply.result_info.cursor
        if ($next -and $next -eq $cursor) { throw 'Cloudflare returned an invalid page cursor.' }
        $cursor=$next
    } while ($cursor)
    @{items=$items; player=$a.player; bucket=$a.bucket; limitMiB=$a.limitMiB}
}
function Execute($q) {
    $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $mutex=[Threading.Mutex]::new($false,"Local\SubClips-Sharing-$sid")
    try {
        try { $held=$mutex.WaitOne(0) } catch [Threading.AbandonedMutexException] { $held=$true }
        if (!$held) { throw 'Another sharing operation is in progress.' }
        return Execute-Locked $q
    } finally {
        if ($held) { $mutex.ReleaseMutex() }
        $mutex.Dispose()
    }
}
function Execute-Locked($q) {
    if ($q.action -eq 'unlink') {
        if ([IO.File]::Exists($vault)) { Remember-Resources (Read-Account); [IO.File]::Delete($vault) }
        return @{linked=$false;publisherReady=(Test-PublisherConfig)}
    }
    if ($q.action -eq 'status') {
        if (![IO.File]::Exists($vault)) { return @{linked=$false;publisherReady=(Test-PublisherConfig)} }
        $saved=Read-Account
        if ($saved.stage -and $saved.stage -ne 'ready') { return Setup-Status $saved }
        return @{linked=$true}
    }
    if ($q.action -eq 'signup') { Start-Process 'https://dash.cloudflare.com/sign-up'; return @{opened=$true} }
    if ($q.action -eq 'connect') { return Connect-Publisher }
    if ($q.action -in 'oauth','fallback') {
        if ($q.account -cnotmatch '^[a-f0-9]{32}$' -or $q.bucket -cnotmatch '^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$') { throw 'Check the account ID and bucket name.' }
        if ($q.player -cnotmatch '^https://[a-z0-9.-]+$') { throw 'Enter the HTTPS origin of your deployed player.' }
        $a=@{account=$q.account;bucket=$q.bucket;player=$q.player;token=$q.token;refresh='';until=0;client=$q.client;limitMiB=1024}
        if ($q.action -eq 'oauth') { if ($q.client -notmatch '^[\w-]{12,128}$') { throw 'Enter the registered public client ID.' }; Link-OAuth $a }
        $listing=Inventory $a
        Save-Account $a
        return $listing
    }
    $a=Read-Account
    if ($a.until -and $a.until -lt ([DateTimeOffset]::UtcNow.ToUnixTimeSeconds()+60)) {
        if (!$a.refresh) { throw 'Your Cloudflare session expired. Link again.' }
        Set-Tokens $a (Token @{grant_type='refresh_token';client_id=$a.client;refresh_token=$a.refresh})
        Save-Account $a
    }
    switch ($q.action) {
        { $a.stage -and $a.stage -ne 'ready' } { return Continue-Setup $a $q }
        'list' { return Inventory $a }
        'limit' {
            $limit=[int]$q.limitMiB
            if ($limit -lt 1 -or $limit -gt 10240) { throw 'Choose a storage limit from 1 to 10240 MiB.' }
            $a.limitMiB=$limit; Save-Account $a; return Inventory $a
        }
        'delete' {
            if ($q.id -cnotmatch '^[0-9]{10}-[0-9a-f]{32}$') { throw 'Invalid share ID.' }
            Request-R2 $a Delete ("/subclips/"+$q.id+'.mp4') $null | Out-Null
            return Inventory $a
        }
        'upload' {
            $days=[int]$q.days
            if ($days -lt 1 -or $days -gt 30) { throw 'Choose an expiry from 1 to 30 days.' }
            $size=(Get-Item -LiteralPath $q.path).Length
            $list=Inventory $a
            $used=0L; foreach ($item in $list.items) { $used+=$item.bytes }
            if ($size -le 0 -or $size -gt 300000000 -or $used+$size -gt $a.limitMiB*1MB) { throw 'Clip exceeds the upload or storage limit. Trim it or free space.' }
            $id=[DateTimeOffset]::UtcNow.AddDays($days).ToUnixTimeSeconds().ToString()+'-'+[Guid]::NewGuid().ToString('N')
            Request-R2 $a Put ("/subclips/"+$id+'.mp4') $q.path | Out-Null
            return @{url=$a.player+'/watch/'+$id}
        }
        default { throw 'Unknown sharing operation.' }
    }
}

