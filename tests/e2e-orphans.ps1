# Test end-to-end dei residui AppData e della quarantena, in completo isolamento.
# Usa un finto LOCALAPPDATA/APPDATA: nessun dato reale viene toccato.
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $projectRoot 'target\release\slimclean.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    throw "Compila prima il binario: cargo build --release ($exe)"
}

$sandbox = Join-Path ([IO.Path]::GetTempPath()) ("slimclean-orphans-" + [guid]::NewGuid().ToString('N'))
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

function Invoke-Slimclean([string[]]$Arguments, [string]$InputText) {
    $previousLocal = $env:LOCALAPPDATA
    $previousRoaming = $env:APPDATA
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
    $q = Join-Path $local 'SlimClean\Quarantena'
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
    $preview = Invoke-Slimclean @('--quarantine-orphans') $null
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
    $moved = Invoke-Slimclean @() "l`nv`nsi`n`nq`n"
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
    $restore = Invoke-Slimclean @() "k`nt`nr`nSI`n`nq`n"
    if ($restore.Code -ne 0) { throw "Ripristino: exit code $($restore.Code)`n$($restore.Output)" }
    if ($restore.Output -notmatch 'Ripristino completato') { throw "Output ripristino inatteso`n$($restore.Output)" }
    Assert-Path (Join-Path $roaming '.minecraft\saves\world1\level.dat') $true '.minecraft ripristinato'
    Assert-Path (Join-Path $roaming 'Aseprite\aseprite.ini') $true 'Aseprite ripristinato'
    Assert-Path (Join-Path $local 'SquareEnix\FINAL FANTASY XVI\big.psol') $true 'SquareEnix ripristinato'
    if ((Get-QuarantineBatches).Count -ne 0) { throw 'La quarantena non e'' stata svuotata dopo il ripristino' }
    Write-Host '  [ok] ripristino interattivo: cartelle tornate al loro posto' -ForegroundColor DarkGray

    # 4. Nuova quarantena + eliminazione definitiva tramite K (E + ELIMINA).
    $moved2 = Invoke-Slimclean @('--quarantine-orphans', '--yes') $null
    if ($moved2.Code -ne 0) { throw "Seconda quarantena fallita`n$($moved2.Output)" }
    $purge = Invoke-Slimclean @() "k`nt`ne`nELIMINA`n`nq`n"
    if ($purge.Code -ne 0) { throw "Eliminazione: exit code $($purge.Code)`n$($purge.Output)" }
    if ($purge.Output -notmatch 'Eliminazione definitiva completata') { throw "Output eliminazione inatteso`n$($purge.Output)" }
    Assert-Path (Join-Path $roaming '.minecraft') $false '.minecraft eliminato definitivamente'
    Assert-Path (Join-Path $roaming 'Aseprite') $false 'Aseprite eliminato definitivamente'
    Assert-Path (Join-Path $local 'SquareEnix') $false 'SquareEnix eliminato definitivamente'
    Assert-Path (Join-Path $roaming 'RecentApp\data.bin') $true 'RecentApp resta dopo purge'
    Assert-Path (Join-Path $roaming 'Notepad++\config.xml') $true 'Notepad++ resta dopo purge'
    if ((Get-QuarantineBatches).Count -ne 0) { throw 'La quarantena non e'' stata rimossa dopo l''eliminazione' }
    Write-Host '  [ok] eliminazione definitiva: quarantena svuotata, file protetti intatti' -ForegroundColor DarkGray

    Write-Host 'E2E ORPHANS OK: tutti i controlli superati.' -ForegroundColor Green
}
finally {
    Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue
}
