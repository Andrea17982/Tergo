<div align="center">
  <img src="assets/hero.svg" width="880" alt="Tergo · Windows">
  <p><a href="https://github.com/Andrea17982/Tergo/releases/latest">Download</a> · <a href="GUIDA.md">Guide (IT)</a> · <a href="README.it.md">Italiano</a></p>
</div>

**Tergo** shows how much disk space Windows caches and temporary files take up. It also explains why it skipped a file, for example if it was created recently or is still in use.

## First scan

Open **Tutto in uno** in `tergo-gui.exe` to see the estimated space you could reclaim. Select **Modifica** beside a group to review its contents before starting a cleanup.

Prefer PowerShell? Run these commands from the folder containing `tergo.exe`. Both are read-only.

```powershell
.\tergo.exe --scan
.\tergo.exe --explain
```

By default, Tergo skips caches and temporary files created or modified in the last seven days. Use `--explain` to see why it protected a particular AppData folder.

## What you can undo

Leftover AppData folders go into quarantine. If an app needs one back, open **Quarantena** and restore it. The files still occupy disk space until you empty the quarantine. After 30 days Tergo asks whether to delete them. You can postpone that decision for another 30 days.

**Clearing caches and deleting OpenCode or Lumen sessions is permanent.** Review those selections before confirming.

[Command reference (IT)](GUIDA.md#avvio-rapido) · [Safety checks (IT)](GUIDA.md#controlli-prima-della-pulizia)
