# Test end-to-end dei residui AppData e della quarantena, in completo isolamento.
# Usa un finto LOCALAPPDATA/APPDATA: nessun dato reale viene toccato.
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $projectRoot 'target\release\tergo.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    throw "Compila prima il binario: cargo build --release ($exe)"
}

$sandbox = Join-Path ([IO.Path]::GetTempPath()) ("tergo-orphans-" + [guid]::NewGuid().ToString('N'))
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

function Invoke-Tergo([string[]]$Arguments, [string]$InputText) {
    $previousLocal = $env:LOCALAPPDATA
    $previousRoaming = $env:APPDATA
    # Windows PowerShell 5.1 con 'Stop' trasforma lo stderr dei comandi nativi
    # (messaggi di errore attesi, es. nome ambiguo) in eccezioni: qui serve il codice.
    $ErrorActionPreference = 'Continue'
    try {
        $env:LOCALAPPDATA = $local
        $env:APPDATA = $roaming
        if ($null -ne $InputText) {
            $result = $InputText | & $exe @Arguments 2>&1 | Out-String
        } else {
            $result = & $exe @Arguments 2>&1 | Out-String
        }
        return [pscustomobject]@{ Output = $result; Code = $LASTEXITCODE }
    } finally {
        $env:LOCALAPPDATA = $previousLocal
        $env:APPDATA = $previousRoaming
    }
}

function Assert-Path([string]$path, [bool]$expected, [string]$label) {
    $exists = Test-Path -LiteralPath $path
    if ($exists -ne $expected) {
        throw "Verifica fallita su $label ($path): atteso exists=$expected, trovato $exists"
    }
}

function Get-QuarantineBatches {
    $q = Join-Path $local 'Tergo\Quarantena'
    if (-not (Test-Path -LiteralPath $q)) { return @() }
    return @(Get-ChildItem -LiteralPath $q -Directory -Force -ErrorAction SilentlyContinue)
}

function Get-CandidateRows([string]$text) {
    $rows = @()
    foreach ($line in ($text -split "`r?`n")) {
        if ($line -match '^\s*\d+\s+((Roaming|Local)\\[^\s]+)\s+') {
            $rows += $Matches[1]
        }
    }
    return $rows
}

try {
    [void][IO.Directory]::CreateDirectory($local)
    [void][IO.Directory]::CreateDirectory($roaming)

    # --- Residui vecchi (60 giorni) ---
    New-SandboxFile $roaming '.minecraft\saves\world1\level.dat' 300
    New-SandboxFile $roaming '.minecraft\launcher_log.txt' 100
    New-SandboxFile $roaming 'Aseprite\aseprite.ini' 40
    New-SandboxFile $roaming 'Aseprite\files\brush.txt' 20
    New-SandboxFile $local 'SquareEnix\FINAL FANTASY XVI\big.psol' 1000
    # Cartelle che NON devono essere proposte:
    New-SandboxFile $roaming 'Microsoft\sistema.dat' 10          # produttore di sistema
    New-SandboxFile $roaming 'Notepad++\config.xml' 10          # app installata (evidenza reale)
    New-SandboxFile $roaming 'obsidian-updater\installer.exe' 10 # gestita dalla categoria updater
    Set-OldTimes $sandbox (Get-Date).AddDays(-60)

    # --- Cartella recente: non deve essere proposta ---
    New-SandboxFile $roaming 'RecentApp\data.bin' 500

    # 1. Anteprima: nessuna modifica.
    $preview = Invoke-Tergo @('--quarantine-orphans') $null
    if ($preview.Code -ne 2) { throw "Anteprima: exit code $($preview.Code) invece di 2`n$($preview.Output)" }
    $rows = Get-CandidateRows $preview.Output
    $expectedRows = @('Local\SquareEnix', 'Roaming\.minecraft', 'Roaming\Aseprite')
    foreach ($row in $expectedRows) {
        if ($rows -notcontains $row) { throw "Candidato atteso assente nell'anteprima: $row`n$($preview.Output)" }
    }
    if ($rows.Count -ne $expectedRows.Count) {
        throw "Candidati inattesi nell'anteprima: $($rows -join ', ')"
    }
    Assert-Path (Join-Path $roaming '.minecraft\launcher_log.txt') $true 'anteprima non sposta .minecraft'
    Assert-Path (Join-Path $local 'SquareEnix\FINAL FANTASY XVI\big.psol') $true 'anteprima non sposta SquareEnix'
    if ((Get-QuarantineBatches).Count -ne 0) { throw 'L''anteprima ha creato una quarantena!' }
    Write-Host '  [ok] anteprima: 3 candidati attesi, nessuna modifica' -ForegroundColor DarkGray

    # 2. Quarantena effettiva tramite schermata di revisione L (tutti preselezionati -> V -> SI).
    $moved = Invoke-Tergo @() "l`nv`nsi`n`nq`n"
    if ($moved.Code -ne 0) { throw "Quarantena: exit code $($moved.Code)`n$($moved.Output)" }
    if ($moved.Output -notmatch 'Quarantena completata') { throw "Output quarantena inatteso`n$($moved.Output)" }
    Assert-Path (Join-Path $roaming '.minecraft') $false '.minecraft in quarantena'
    Assert-Path (Join-Path $roaming 'Aseprite') $false 'Aseprite in quarantena'
    Assert-Path (Join-Path $local 'SquareEnix') $false 'SquareEnix in quarantena'
    Assert-Path (Join-Path $roaming 'RecentApp\data.bin') $true 'RecentApp resta'
    Assert-Path (Join-Path $roaming 'Notepad++\config.xml') $true 'Notepad++ resta'
    Assert-Path (Join-Path $roaming 'Microsoft\sistema.dat') $true 'Microsoft resta'
    Assert-Path (Join-Path $roaming 'obsidian-updater\installer.exe') $true 'obsidian-updater resta'
    $batches = Get-QuarantineBatches
    if ($batches.Count -ne 1) { throw "Atteso 1 lotto di quarantena, trovati $($batches.Count)" }
    $manifest = Join-Path $batches[0].FullName 'manifest.tsv'
    if (-not (Test-Path -LiteralPath $manifest)) { throw 'Manifest di quarantena mancante' }
    if ((Get-Content -LiteralPath $manifest).Count -ne 3) { throw 'Il manifest deve contenere 3 righe' }
    Write-Host '  [ok] quarantena: 3 cartelle spostate, manifest presente, il resto resta' -ForegroundColor DarkGray

    # 3. Ripristino tramite menu interattivo K (tutte -> ripristina -> SI).
    $restore = Invoke-Tergo @() "k`nt`nr`nSI`n`nq`n"
    if ($restore.Code -ne 0) { throw "Ripristino: exit code $($restore.Code)`n$($restore.Output)" }
    if ($restore.Output -notmatch 'Ripristino completato') { throw "Output ripristino inatteso`n$($restore.Output)" }
    Assert-Path (Join-Path $roaming '.minecraft\saves\world1\level.dat') $true '.minecraft ripristinato'
    Assert-Path (Join-Path $roaming 'Aseprite\aseprite.ini') $true 'Aseprite ripristinato'
    Assert-Path (Join-Path $local 'SquareEnix\FINAL FANTASY XVI\big.psol') $true 'SquareEnix ripristinato'
    if ((Get-QuarantineBatches).Count -ne 0) { throw 'La quarantena non e'' stata svuotata dopo il ripristino' }
    Write-Host '  [ok] ripristino interattivo: cartelle tornate al loro posto' -ForegroundColor DarkGray

    # 4. Nuova quarantena + eliminazione definitiva tramite K (E + ELIMINA).
    $moved2 = Invoke-Tergo @('--quarantine-orphans', '--yes') $null
    if ($moved2.Code -ne 0) { throw "Seconda quarantena fallita`n$($moved2.Output)" }
    $purge = Invoke-Tergo @() "k`nt`ne`nELIMINA`n`nq`n"
    if ($purge.Code -ne 0) { throw "Eliminazione: exit code $($purge.Code)`n$($purge.Output)" }
    if ($purge.Output -notmatch 'Eliminazione definitiva completata') { throw "Output eliminazione inatteso`n$($purge.Output)" }
    Assert-Path (Join-Path $roaming '.minecraft') $false '.minecraft eliminato definitivamente'
    Assert-Path (Join-Path $roaming 'Aseprite') $false 'Aseprite eliminato definitivamente'
    Assert-Path (Join-Path $local 'SquareEnix') $false 'SquareEnix eliminato definitivamente'
    Assert-Path (Join-Path $roaming 'RecentApp\data.bin') $true 'RecentApp resta dopo purge'
    Assert-Path (Join-Path $roaming 'Notepad++\config.xml') $true 'Notepad++ resta dopo purge'
    if ((Get-QuarantineBatches).Count -ne 0) { throw 'La quarantena non e'' stata rimossa dopo l''eliminazione' }
    Write-Host '  [ok] eliminazione definitiva: quarantena svuotata, file protetti intatti' -ForegroundColor DarkGray

    # 5. Elementi "in forse" (Adobe senza app registrata, 120 giorni): mai automatici.
    New-SandboxFile $roaming 'Adobe\prefs.dat' 30
    New-SandboxFile $local 'Adobe\cache.dat' 20
    $old = (Get-Date).AddDays(-120)
    foreach ($dir in @((Join-Path $roaming 'Adobe'), (Join-Path $local 'Adobe'))) {
        Set-OldTimes $dir $old
        [IO.Directory]::SetCreationTime($dir, $old)
        [IO.Directory]::SetLastWriteTime($dir, $old)
    }
    $ambiguous = Invoke-Tergo @('--quarantine-questionable', 'Adobe', '--yes') $null
    if ($ambiguous.Code -ne 2 -or $ambiguous.Output -notmatch 'ambiguo') { throw "Nome ambiguo non rifiutato`n$($ambiguous.Output)" }
    $unknown = Invoke-Tergo @('--quarantine-questionable', 'Roaming\NonEsiste', '--yes') $null
    if ($unknown.Code -ne 2) { throw "Nome sconosciuto non rifiutato`n$($unknown.Output)" }
    $qpreview = Invoke-Tergo @('--quarantine-questionable', 'Roaming\Adobe') $null
    if ($qpreview.Code -ne 2 -or $qpreview.Output -notmatch 'RISCHIO:') { throw "Anteprima in forse inattesa`n$($qpreview.Output)" }
    Assert-Path (Join-Path $roaming 'Adobe\prefs.dat') $true 'Adobe resta dopo rifiuti/anteprima'
    Assert-Path (Join-Path $local 'Adobe\cache.dat') $true 'Local Adobe resta dopo rifiuti/anteprima'
    if ((Get-QuarantineBatches).Count -ne 0) { throw 'Rifiuto/anteprima in forse ha creato una quarantena!' }
    $qmove = Invoke-Tergo @('--quarantine-questionable', 'roaming/adobe', '--yes') $null
    if ($qmove.Code -ne 0) { throw "Quarantena in forse da CLI fallita`n$($qmove.Output)" }
    Assert-Path (Join-Path $roaming 'Adobe') $false 'Roaming Adobe in quarantena (CLI)'
    Assert-Path (Join-Path $local 'Adobe\cache.dat') $true 'Local Adobe non nominato resta'
    Write-Host '  [ok] --quarantine-questionable: ambiguo/sconosciuto rifiutati, anteprima, solo il nominato spostato' -ForegroundColor DarkGray

    # 6. Stessa scelta dal menu: L -> F -> SI.
    $qmenu = Invoke-Tergo @() "l`nf`nSI`n`nq`n"
    if ($qmenu.Code -ne 0) { throw "Menu L -> F: exit code $($qmenu.Code)`n$($qmenu.Output)" }
    if ($qmenu.Output -notmatch 'Elementi in forse: decidi tu') { throw "Menu L -> F non mostrato`n$($qmenu.Output)" }
    Assert-Path (Join-Path $local 'Adobe') $false 'Local Adobe in quarantena (menu L -> F)'
    Assert-Path (Join-Path $roaming 'Notepad++\config.xml') $true 'Notepad++ resta dopo L -> F'
    Write-Host '  [ok] menu L -> F: elemento in forse spostato dopo SI' -ForegroundColor DarkGray

    Write-Host 'E2E ORPHANS OK: tutti i controlli superati.' -ForegroundColor Green
}
finally {
    Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue
}
