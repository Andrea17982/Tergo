# Test end-to-end della pulizia completa guidata (--full) in completo isolamento.
# Le risposte sono: riavvio UAC NO, Fase 1 SI, Fase 2 SI, Cestino NO, Pulizia disco NO, Fase 5 sessioni AI SI,
# elemento in forse (Adobe) SI. USERPROFILE, APPDATA, LOCALAPPDATA e PATH sono
# finti: nessun dato reale (sessioni AI, Docker, Cestino) puo' essere toccato.
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $projectRoot 'target\release\tergo.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    throw "Compila prima il binario: cargo build --release ($exe)"
}

$sandbox = Join-Path ([IO.Path]::GetTempPath()) ("tergo-full-" + [guid]::NewGuid().ToString('N'))
$homeDir = Join-Path $sandbox 'Home'
$local = Join-Path $sandbox 'Local'
$roaming = Join-Path $sandbox 'Roaming'

function New-SandboxFile([string]$root, [string]$relative, [int]$bytes) {
    $full = Join-Path $root $relative
    $dir = Split-Path -Parent $full
    if (-not (Test-Path -LiteralPath $dir)) { [void][IO.Directory]::CreateDirectory($dir) }
    [IO.File]::WriteAllBytes($full, [byte[]]::new($bytes))
}

function Set-OldTimes([string]$root, [datetime]$when) {
    Get-ChildItem -LiteralPath $root -Recurse -Force |
        Sort-Object { $_.FullName.Length } -Descending |
        ForEach-Object {
            if ($_.PSIsContainer) {
                [IO.Directory]::SetCreationTime($_.FullName, $when)
                [IO.Directory]::SetLastWriteTime($_.FullName, $when)
            } else {
                [IO.File]::SetCreationTime($_.FullName, $when)
                [IO.File]::SetLastWriteTime($_.FullName, $when)
            }
        }
}

function Assert-Path([string]$path, [bool]$expected, [string]$label) {
    $exists = Test-Path -LiteralPath $path
    if ($exists -ne $expected) { throw "Verifica fallita su $label ($path): atteso $expected, trovato $exists" }
}

try {
    [void][IO.Directory]::CreateDirectory($homeDir)
    [void][IO.Directory]::CreateDirectory($local)
    [void][IO.Directory]::CreateDirectory($roaming)

    # Vecchi (120 giorni): devono rientrare nelle fasi automatiche o in forse.
    New-SandboxFile $local 'Temp\old.tmp' 1000
    New-SandboxFile $local 'Temp\sub\old2.tmp' 500
    New-SandboxFile $local 'old-updater\installer.exe' 400
    New-SandboxFile $local 'uv\cache\old.pkg' 2000
    New-SandboxFile $roaming 'Aseprite\aseprite.ini' 100
    New-SandboxFile $roaming 'Adobe\old.dat' 3000
    Set-OldTimes $sandbox (Get-Date).AddDays(-120)

    # Sessione Claude Code conclusa (vecchia) nel finto USERPROFILE: la Fase 5
    # deve spostarla in quarantena; il progetto non e' un repo git.
    $claudeProject = Join-Path $sandbox 'ClaudeProject'
    [void][IO.Directory]::CreateDirectory($claudeProject)
    $claudeRoot = Join-Path $homeDir '.claude'
    $claudeProj = Join-Path $claudeRoot 'projects\M--full-test'
    [void][IO.Directory]::CreateDirectory($claudeProj)
    [void][IO.Directory]::CreateDirectory((Join-Path $claudeRoot 'sessions'))
    $oldClaude = Join-Path $claudeProj 'full-old-1111.jsonl'
    $cwdEscaped = $claudeProject.Replace('\', '\\')
    [IO.File]::WriteAllText($oldClaude, '{"type":"user","cwd":"' + $cwdEscaped + '"}')
    [IO.File]::SetCreationTime($oldClaude, (Get-Date).AddDays(-120))
    [IO.File]::SetLastWriteTime($oldClaude, (Get-Date).AddDays(-120))

    # Recente: non deve essere toccato.
    New-SandboxFile $local 'Temp\recent.tmp' 300
    New-SandboxFile $roaming 'RecentApp\data.bin' 250

    $previousUser = $env:USERPROFILE
    $previousLocal = $env:LOCALAPPDATA
    $previousRoaming = $env:APPDATA
    $previousPath = $env:PATH
    # Il Cestino reale puo' essere vuoto o pieno (o 0 in sandbox): adatta le
    # risposte in modo deterministico senza svuotarlo mai.
    $rbItems = 0
    try {
        $shell = New-Object -ComObject Shell.Application
        $rbFolder = $shell.Namespace(10)
        if ($null -ne $rbFolder) { $rbItems = @($rbFolder.Items()).Count }
    } catch {
        $rbItems = 0
    }
    $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
    if ($isAdmin) { throw 'e2e-full.ps1 va eseguito da utente standard (non amministratore)' }
    # Ordine dei prompt (utente standard): riavvio UAC (NO), Fase 1 (SI), Fase 2 (SI),
    # [Cestino (NO) se pieno], Pulizia disco senza admin (NO), Fase 5 (SI), Fase 6 Adobe (SI).
    $answers = if ($rbItems -gt 0) { "NO`nSI`nSI`nNO`nNO`nSI`nSI`n" } else { "NO`nSI`nSI`nNO`nSI`nSI`n" }
    $output = ''
    $code = $null
    try {
        $env:USERPROFILE = $homeDir
        $env:LOCALAPPDATA = $local
        $env:APPDATA = $roaming
        # PATH minimo: senza docker/git/opencode reali, cosi' la Fase 4 non tocca
        # Docker e il test resta identico su qualunque PC.
        $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
        $output = $answers | & $exe --full 2>&1 | Out-String
        $code = $LASTEXITCODE
    } finally {
        $env:USERPROFILE = $previousUser
        $env:LOCALAPPDATA = $previousLocal
        $env:APPDATA = $previousRoaming
        $env:PATH = $previousPath
    }
    if ($code -ne 0) { throw "--full: exit code $code`n$output" }
    if ($output -notmatch 'Pulizia completa guidata') { throw "Intestazione mancante`n$output" }
    if ($output -notmatch 'RISCHIO: cartella di produttore noto \(Adobe\)') { throw "Domanda in forse Adobe mancante`n$output" }
    if ($rbItems -gt 0) {
        if ($output -notmatch 'Cestino lasciato intatto') { throw "Il Cestino non doveva essere svuotato`n$output" }
    } else {
        if ($output -notmatch 'Cestino: già vuoto\.') { throw "Riga Cestino vuoto mancante`n$output" }
    }
    if ($output -notmatch 'Riavviare come amministratore\?') { throw "Proposta di riavvio UAC mancante`n$output" }
    if ($output -notmatch 'Pulizia disco di Windows saltata') { throw "Pulizia disco senza admin non proposta`n$output" }
    if ($output -notmatch 'Docker non attivo o non installato') { throw "Docker non doveva essere rilevato nel PATH finto`n$output" }
    if ($output -notmatch 'Fase 5 - Sessioni AI concluse') { throw "Fase 5 sessioni AI mancante`n$output" }
    if ($output -notmatch 'Pulizia sessioni AI terminata') { throw "Pulizia sessioni AI non eseguita`n$output" }
    if ($output -notmatch 'Quarantena completata') { throw "Quarantena non eseguita`n$output" }
    if ($output -notmatch 'Riepilogo pulizia completa') { throw "Riepilogo mancante`n$output" }

    # Fase 1: temp e updater puliti, recente intatto, Aseprite in quarantena.
    Assert-Path (Join-Path $local 'Temp\old.tmp') $false 'Temp old.tmp eliminato'
    Assert-Path (Join-Path $local 'Temp\sub\old2.tmp') $false 'Temp sub old2.tmp eliminato'
    Assert-Path (Join-Path $local 'Temp\recent.tmp') $true 'Temp recente resta'
    Assert-Path (Join-Path $local 'old-updater') $false 'cartella updater eliminata'
    Assert-Path (Join-Path $roaming 'Aseprite') $false 'Aseprite in quarantena'

    # Fase 2: cache sviluppatore pulita.
    Assert-Path (Join-Path $local 'uv\cache\old.pkg') $false 'cache uv vecchia eliminata'

    # Fase 5: sessione Claude Code conclusa spostata in quarantena.
    Assert-Path $oldClaude $false 'sessione Claude conclusa in quarantena'

    # Fase 6: Adobe (in forse) spostata in quarantena dopo risposta SI; RecentApp resta.
    Assert-Path (Join-Path $roaming 'Adobe') $false 'Adobe in quarantena dopo SI'
    Assert-Path (Join-Path $roaming 'RecentApp\data.bin') $true 'RecentApp resta'

    # Quarantena: 3 elementi totali (Aseprite + sessione Claude + Adobe), manifest presenti.
    $qroot = Join-Path $local 'Tergo\Quarantena'
    $manifestItems = 0
    if (Test-Path -LiteralPath $qroot) {
        foreach ($batch in Get-ChildItem -LiteralPath $qroot -Directory) {
            $manifest = Join-Path $batch.FullName 'manifest.tsv'
            if (Test-Path -LiteralPath $manifest) {
                $manifestItems += @(Get-Content -LiteralPath $manifest | Where-Object { $_ }).Count
            }
        }
    }
    if ($manifestItems -ne 3) { throw "Attesi 3 elementi in quarantena, trovati $manifestItems`n$output" }

    Write-Host '  [ok] Fasi 1, 2 e 5 eseguite; Cestino saltato; Docker non rilevato (PATH finto); elemento in forse in quarantena' -ForegroundColor DarkGray
    Write-Host '  [ok] recente intatto, 3 elementi in quarantena con manifest, riepilogo presente' -ForegroundColor DarkGray
    Write-Host 'E2E FULL OK: tutti i controlli superati.' -ForegroundColor Green
}
finally {
    if (Test-Path -LiteralPath $sandbox) {
        Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue
    }
}
