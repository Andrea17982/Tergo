# Test end-to-end della pulizia sessioni AI concluse, in completo isolamento:
# usa un finto USERPROFILE/APPDATA/LOCALAPPDATA temporaneo. Nessun dato reale
# (Claude Code, Codex, OpenCode, Lumen) viene toccato.
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $projectRoot 'target\release\slimclean.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    throw "Compila prima il binario: cargo build --release ($exe)"
}

$sandbox = Join-Path ([IO.Path]::GetTempPath()) ("slimclean-sessions-" + [guid]::NewGuid().ToString('N'))
$homeDir = Join-Path $sandbox 'Home'
$local = Join-Path $sandbox 'Local'
$roaming = Join-Path $sandbox 'Roaming'
$project = Join-Path $sandbox 'ProgettoPulito'
$dirtyProject = Join-Path $sandbox 'ProgettoSporco'

function New-TextFile([string]$path, [string]$text) {
    $dir = Split-Path -Parent $path
    if (-not (Test-Path -LiteralPath $dir)) { [void][IO.Directory]::CreateDirectory($dir) }
    [IO.File]::WriteAllText($path, $text)
}

function Set-OldTimes([string]$path, [datetime]$when) {
    $item = Get-Item -LiteralPath $path -Force
    if ($item.PSIsContainer) {
        [IO.Directory]::SetCreationTime($item.FullName, $when)
        [IO.Directory]::SetLastWriteTime($item.FullName, $when)
    } else {
        [IO.File]::SetCreationTime($item.FullName, $when)
        [IO.File]::SetLastWriteTime($item.FullName, $when)
    }
}

function Invoke-Slimclean([string[]]$Arguments) {
    $previousUser = $env:USERPROFILE
    $previousLocal = $env:LOCALAPPDATA
    $previousRoaming = $env:APPDATA
    try {
        $env:USERPROFILE = $homeDir
        $env:LOCALAPPDATA = $local
        $env:APPDATA = $roaming
        # Gli errori di utilizzo scrivono su stderr: non devono diventare
        # eccezioni PowerShell, il codice di uscita viene controllato dal test.
        $ErrorActionPreference = 'Continue'
        $output = & $exe @Arguments 2>&1 | Out-String
        return [pscustomobject]@{ Output = $output; Code = $LASTEXITCODE }
    } finally {
        $env:USERPROFILE = $previousUser
        $env:LOCALAPPDATA = $previousLocal
        $env:APPDATA = $previousRoaming
    }
}

function Assert-Contains([string]$text, [string]$needle, [string]$label) {
    if ($text -notlike "*$needle*") { throw "ATTESO '$needle' in $label, ottenuto:`n$text" }
}

function Assert-PathExists([string]$path, [string]$label) {
    if (-not (Test-Path -LiteralPath $path)) { throw "ATTESO PRESENTE ($label): $path" }
}

function Assert-PathMissing([string]$path, [string]$label) {
    if (Test-Path -LiteralPath $path) { throw "ATTESO RIMOSSO ($label): $path" }
}

try {
    [void][IO.Directory]::CreateDirectory($sandbox)
    [void][IO.Directory]::CreateDirectory($homeDir)
    [void][IO.Directory]::CreateDirectory($local)
    [void][IO.Directory]::CreateDirectory($roaming)
    [void][IO.Directory]::CreateDirectory($project)

    $old = (Get-Date).AddDays(-10)

    # --- Claude Code: sessione conclusa (vecchia), con cartelle collegate ---
    $claudeRoot = Join-Path $homeDir '.claude'
    $claudeProjects = Join-Path $claudeRoot 'projects'
    $claudeProj = Join-Path $claudeProjects 'M--sandbox-progetto'
    $oldId = 'old-11111111-2222-3333-4444-555555555555'
    $oldJsonl = Join-Path $claudeProj ($oldId + '.jsonl')
    $cwdEscaped = $project.Replace('\', '\\')
    $dirtyEscaped = $dirtyProject.Replace('\', '\\')
    New-TextFile $oldJsonl ('{"type":"user","cwd":"' + $cwdEscaped + '","message":"vecchia"}')
    New-TextFile (Join-Path (Join-Path $claudeProj $oldId) 'subagents\agent-1.jsonl') '{"subagent":true}'
    New-TextFile (Join-Path $claudeRoot "file-history\$oldId\snapshot.txt") 'contenuto'
    New-TextFile (Join-Path $claudeRoot "session-env\$oldId\env.json") '{}'

    # --- Claude Code: sessione recente (protetta dalla grazia 24h) ---
    $recentId = 'recent-aaaa'
    $recentJsonl = Join-Path $claudeProj ($recentId + '.jsonl')
    New-TextFile $recentJsonl ('{"type":"user","cwd":"' + $cwdEscaped + '"}')

    # --- Claude Code: sessione attiva (mappa sessioni con PID vivo) ---
    $activeId = 'active-bbbb'
    $activeJsonl = Join-Path $claudeProj ($activeId + '.jsonl')
    New-TextFile $activeJsonl ('{"type":"user","cwd":"' + $cwdEscaped + '"}')
    $mapFile = Join-Path $claudeRoot "sessions\$PID.json"
    New-TextFile $mapFile ('{"pid":' + $PID + ',"sessionId":"' + $activeId + '","status":"idle"}')

    # --- Claude Code: sessione di un progetto git con modifiche non committate ---
    [void][IO.Directory]::CreateDirectory($dirtyProject)
    New-TextFile (Join-Path $dirtyProject 'file.txt') 'versione 1'
    & git -C $dirtyProject init -q 2>$null
    if ($LASTEXITCODE -ne 0) { throw 'git init non riuscito: il test richiede git nel PATH' }
    & git -C $dirtyProject config user.email 'test@example.invalid'
    & git -C $dirtyProject config user.name 'SlimClean Test'
    & git -C $dirtyProject add 'file.txt'
    & git -C $dirtyProject commit -q -m 'init'
    Set-Content -LiteralPath (Join-Path $dirtyProject 'file.txt') -Value 'modifica non committata'
    $dirtyId = 'dirty-cccc'
    $dirtyJsonl = Join-Path $claudeProj ($dirtyId + '.jsonl')
    New-TextFile $dirtyJsonl ('{"type":"user","cwd":"' + $dirtyEscaped + '"}')

    # --- Claude Code: transcript senza cwd (fail-closed) ---
    $nocwdId = 'nocwd-dddd'
    $nocwdJsonl = Join-Path $claudeProj ($nocwdId + '.jsonl')
    New-TextFile $nocwdJsonl '{"type":"user","message":"senza cwd"}'

    # --- Codex: sessione recente (protetta dalla grazia) ---
    $codexJsonl = Join-Path $homeDir '.codex\sessions\2026\12\17\rollout-recent.jsonl'
    New-TextFile $codexJsonl ('{"type":"session_meta","payload":{"cwd":"' + $cwdEscaped + '"}}')

    # Backdate: tutte le sessioni "vecchie" e le loro cartelle collegate.
    foreach ($p in @(
        $oldJsonl,
        (Join-Path (Join-Path $claudeProj $oldId) 'subagents\agent-1.jsonl'),
        (Join-Path (Join-Path $claudeProj $oldId) 'subagents'),
        (Join-Path $claudeProj $oldId),
        (Join-Path $claudeRoot "file-history\$oldId\snapshot.txt"),
        (Join-Path $claudeRoot "file-history\$oldId"),
        (Join-Path $claudeRoot "session-env\$oldId\env.json"),
        (Join-Path $claudeRoot "session-env\$oldId"),
        $activeJsonl,
        $dirtyJsonl,
        $nocwdJsonl,
        $mapFile
    )) {
        Set-OldTimes $p $old
    }

    # ---------------- Anteprima (sola lettura) ----------------
    $r = Invoke-Slimclean @('--sessions')
    if ($r.Code -ne 2) { throw "Anteprima --sessions: atteso codice 2, ottenuto $($r.Code)`n$($r.Output)" }
    Assert-Contains $r.Output 'Anteprima: nessuna sessione' 'anteprima --sessions'
    Assert-Contains $r.Output 'Claude Code' 'anteprima --sessions'
    Assert-Contains $r.Output '1 idonee' 'anteprima --sessions'
    Assert-Contains $r.Output 'attiva in questo momento' 'anteprima --sessions'
    Assert-Contains $r.Output 'progetto con modifiche non committate' 'anteprima --sessions'
    Assert-Contains $r.Output 'cwd non rilevato' 'anteprima --sessions'
    Assert-Contains $r.Output 'aggiornata nelle ultime 24 ore' 'anteprima --sessions'
    Assert-PathExists $oldJsonl 'anteprima non deve spostare nulla'
    Assert-PathExists (Join-Path $claudeProj $oldId) 'anteprima non deve spostare nulla'

    # ---------------- Esecuzione ----------------
    $r = Invoke-Slimclean @('--sessions', '--yes')
    if ($r.Code -ne 0) { throw "--sessions --yes: atteso codice 0, ottenuto $($r.Code)`n$($r.Output)" }
    Assert-Contains $r.Output 'Pulizia sessioni AI terminata' 'esecuzione --sessions'
    Assert-Contains $r.Output 'Quarantena (reversibile con K): 4 elementi' 'esecuzione --sessions'

    # La sessione conclusa e i suoi file collegati sono stati spostati.
    Assert-PathMissing $oldJsonl 'transcript sessione conclusa'
    Assert-PathMissing (Join-Path $claudeProj $oldId) 'cartella sessione conclusa'
    Assert-PathMissing (Join-Path $claudeRoot "file-history\$oldId") 'file-history sessione conclusa'
    Assert-PathMissing (Join-Path $claudeRoot "session-env\$oldId") 'session-env sessione conclusa'

    # Tutto il resto e' rimasto intatto.
    Assert-PathExists $recentJsonl 'sessione recente'
    Assert-PathExists $activeJsonl 'sessione attiva'
    Assert-PathExists $dirtyJsonl 'sessione di progetto modificato'
    Assert-PathExists $nocwdJsonl 'sessione senza cwd'
    Assert-PathExists $mapFile 'mappa sessioni attive'
    Assert-PathExists $codexJsonl 'sessione Codex recente'
    Assert-PathExists (Join-Path $dirtyProject 'file.txt') 'file di progetto intatto'
    $dirtyContent = Get-Content -LiteralPath (Join-Path $dirtyProject 'file.txt') -Raw
    if ($dirtyContent.Trim() -ne 'modifica non committata') { throw 'Il file di progetto e'' stato modificato!' }

    # Quarantena: un lotto con manifest di 4 righe, ognuna con sorgente assoluta.
    $quarantineRoot = Join-Path $local 'SlimClean\Quarantena'
    $batches = @(Get-ChildItem -LiteralPath $quarantineRoot -Directory -ErrorAction Stop | Where-Object { $_.Name -like 'batch-*' })
    if ($batches.Count -ne 1) { throw "Atteso 1 lotto di quarantena, trovati $($batches.Count)" }
    $batch = $batches[0].FullName
    $manifest = Join-Path $batch 'manifest.tsv'
    Assert-PathExists $manifest 'manifest quarantena'
    $lines = @(Get-Content -LiteralPath $manifest | Where-Object { $_.Trim() -ne '' })
    if ($lines.Count -ne 4) { throw "Atteso manifest con 4 elementi, trovati $($lines.Count)`n$($lines -join "`n")" }
    foreach ($line in $lines) {
        $cols = $line -split "`t"
        if ($cols.Count -ne 5) { throw "Manifest non valido: $line" }
        if ($cols[2] -notlike '*.jsonl' -and $cols[2] -notlike '*old-*') {
            throw "Sorgente inattesa nel manifest: $($cols[2])"
        }
    }

    # ---------------- Seconda anteprima: piu' nulla da pulire ----------------
    $r = Invoke-Slimclean @('--sessions')
    if ($r.Code -ne 0) { throw "Anteprima dopo pulizia: atteso codice 0, ottenuto $($r.Code)`n$($r.Output)" }
    Assert-Contains $r.Output 'Nessuna sessione AI conclusa da pulire' 'anteprima dopo pulizia'

    # ---------------- Combinazioni non valide ----------------
    $bad = Invoke-Slimclean @('--sessions', '--clean')
    if ($bad.Code -ne 2) { throw "--sessions --clean: atteso codice 2, ottenuto $($bad.Code)" }
    $bad = Invoke-Slimclean @('--sessions', '--full')
    if ($bad.Code -ne 2) { throw "--sessions --full: atteso codice 2, ottenuto $($bad.Code)" }
    $bad = Invoke-Slimclean @('--sessions', '--elevate')
    if ($bad.Code -ne 2) { throw "--sessions --elevate: atteso codice 2, ottenuto $($bad.Code)" }
    $bad = Invoke-Slimclean @('--yes')
    if ($bad.Code -ne 2) { throw "--yes da solo: atteso codice 2, ottenuto $($bad.Code)" }

    Write-Host 'E2E sessioni: TUTTI I CONTROLLI SUPERATI'
} finally {
    if (Test-Path -LiteralPath $sandbox) {
        Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue
    }
}
