param([string]$Edge = "${env:ProgramFiles(x86)}/Microsoft/Edge/Application/msedge.exe")
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    node --input-type=module -e "import {build} from 'vite'; await build({build:{outDir:'src-tauri/target/sharing-ui-test',rollupOptions:{input:'share/onboarding-test.html'}}})"
    if ($LASTEXITCODE) { throw 'Could not build the browser fixture' }
    $dir = (Resolve-Path 'src-tauri/target/sharing-ui-test').Path
    $page = [uri]::new((Join-Path $dir 'share/onboarding-test.html')).AbsoluteUri
    $profile = Join-Path $dir 'edge-test'
    $marker = & $Edge --headless=new --disable-gpu --disable-background-networking --no-first-run "--user-data-dir=$profile" --virtual-time-budget=7000 --dump-dom $page 2>$null |
        Select-String -Pattern '<output id="result">([^<]*)</output>' |
        ForEach-Object { $_.Matches[0].Groups[1].Value }
    if ($marker -ne 'PASS') { throw "Onboarding UI test failed: $marker" }
    'PASS onboarding controls, trim selection, clipboard and confirmed deletion with mocked IPC'
} finally { Pop-Location }
