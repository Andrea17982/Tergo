# Test end-to-end isolato: esegue slimclean.exe contro un finto LOCALAPPDATA
# temporaneo. Nessun file reale dell'utente viene toccato.
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $projectRoot 'target\release\slimclean.exe'
if (-not (Test-Path -LiteralPath $exe)) {
    throw "Compila prima il binario: cargo build --release ($exe)"
}

$sandbox = Join-Path ([IO.Path]::GetTempPath()) ("slimclean-e2e-" + [guid]::NewGuid().ToString('N'))
$outside = Join-Path ([IO.Path]::GetTempPath()) ("slimclean-e2e-outside-" + [guid]::NewGuid().ToString('N'))

function New-File([string]$relative, [int]$bytes) {
    $full = Join-Path $sandbox $relative
    $dir = Split-Path -Parent $full
    if (-not (Test-Path -LiteralPath $dir)) { [void][IO.Directory]::CreateDirectory($dir) }
    [IO.File]::WriteAllBytes($full, [byte[]]::new($bytes))
    return $full
}

function Assert-Exists([string]$relative) {
    $full = Join-Path $sandbox $relative
    if (-not (Test-Path -LiteralPath $full)) { throw "ATTESO PRESENTE ma manca: $relative" }
}
function Assert-Missing([string]$relative) {
    $full = Join-Path $sandbox $relative
    if (Test-Path -LiteralPath $full) { throw "ATTESO RIMOSSO ma esiste ancora: $relative" }
}

try {
    [void][IO.Directory]::CreateDirectory($sandbox)
    [void][IO.Directory]::CreateDirectory($outside)
    [IO.File]::WriteAllText((Join-Path $outside 'sentinel.txt'), 'intoccabile')

    # --- File vecchi (verranno datati indietro) ---
    [void](New-File 'Temp\old.txt' 1000)
    [void](New-File 'Temp\old-dir\child.tmp' 700)
    [void](New-File 'app-updater\installer.exe' 5000)
    [void](New-File 'app-updater\pending\Setup-2.0.exe' 3000)
    [void](New-File 'app-updater\keep.txt' 100)
    [void](New-File 'empty-updater\installer.exe' 2000)
    [void](New-File 'CrashDumps\crash.dmp' 4000)
    [void](New-File 'Microsoft\Windows\INetCache\Content.IE5\old.cache' 900)
    [void](New-File 'uv\cache\archive-v0\pkg-a\wheel.whl' 2500)
    [void](New-File 'npm-cache\_cacache\content.bin' 3500)
    [void](New-File 'Google\Chrome\User Data\Default\Cache\Cache_Data\f_000001' 1800)

    # Data indietro di 10 giorni su file e cartelle (prima dei file recenti).
    $old = (Get-Date).AddDays(-10)
    Get-ChildItem -LiteralPath $sandbox -Recurse -Force |
        Sort-Object { $_.FullName.Length } -Descending |
        ForEach-Object {
            if ($_.PSIsContainer) {
                [IO.Directory]::SetCreationTime($_.FullName, $old)
                [IO.Directory]::SetLastWriteTime($_.FullName, $old)
            } else {
                [IO.File]::SetCreationTime($_.FullName, $old)
                [IO.File]::SetLastWriteTime($_.FullName, $old)
            }
        }

    # --- File recenti: devono essere protetti dalla soglia 24 h ---
    [void](New-File 'Temp\recent.txt' 500)
    [void](New-File 'CrashDumps\recent.dmp' 600)
    [void](New-File 'uv\cache\skip\new.dat' 800)

    $previousLocal = $env:LOCALAPPDATA
    $output = ''
    $exitCode = $null
    try {
        $env:LOCALAPPDATA = $sandbox
        $output = & $exe --clean --yes --all --age-hours 24 2>&1 | Out-String
        $exitCode = $LASTEXITCODE
    } finally {
        $env:LOCALAPPDATA = $previousLocal
    }

    if ($exitCode -ne 0) { throw "Exit code inatteso: $exitCode`n$output" }

    # Temp: vecchi rimossi, recente intatto
    Assert-Missing 'Temp\old.txt'
    Assert-Missing 'Temp\old-dir'
    Assert-Exists 'Temp\recent.txt'

    # Updater: solo artefatti autorizzati; keep.txt resta e la radice resta
    Assert-Missing 'app-updater\installer.exe'
    Assert-Missing 'app-updater\pending'
    Assert-Exists 'app-updater\keep.txt'
    Assert-Exists 'app-updater'
    Assert-Missing 'empty-updater'

    # Dump: vecchio rimosso, recente protetto
    Assert-Missing 'CrashDumps\crash.dmp'
    Assert-Exists 'CrashDumps\recent.dmp'

    # INetCache e cache sviluppatore
    Assert-Missing 'Microsoft\Windows\INetCache\Content.IE5\old.cache'
    Assert-Missing 'uv\cache\archive-v0'
    Assert-Missing 'npm-cache\_cacache'
    Assert-Exists 'uv\cache\skip\new.dat'

    # Chrome: se in esecuzione la cache viene saltata per sicurezza; se chiuso viene pulita.
    $chromeRunning = @(Get-Process -Name chrome -ErrorAction SilentlyContinue).Count -gt 0
    if ($chromeRunning) {
        Assert-Exists 'Google\Chrome\User Data\Default\Cache\Cache_Data\f_000001'
    } else {
        Assert-Missing 'Google\Chrome\User Data\Default\Cache\Cache_Data\f_000001'
        Assert-Exists 'Google\Chrome\User Data\Default'
    }

    # File sentinella fuori dal sandbox
    if (-not (Test-Path -LiteralPath (Join-Path $outside 'sentinel.txt'))) {
        throw 'Il file sentinella fuori dal sandbox e stato toccato!'
    }

    if ($output -notmatch 'Pulizia completata') { throw "Output inatteso:`n$output" }
    Write-Host 'E2E OK: tutti i controlli superati.' -ForegroundColor Green
    Write-Host $output
}
finally {
    Remove-Item -LiteralPath $sandbox -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $outside -Recurse -Force -ErrorAction SilentlyContinue
}
