<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/title-dark.svg">
    <img src="docs/readme/title.svg" width="880" alt="Tergo">
  </picture>
  <p><a href="https://github.com/Andrea17982/Tergo/releases/latest">Download for Windows</a> · <a href="GUIDA.md">Guide (IT)</a> · <a href="README.it.md">Italiano</a></p>
</div>

**Tergo** shows how much disk space Windows caches and temporary files take up. It also explains why it skipped a file, for example if it was created recently or is still in use.

### First scan

Open **Tutto in uno** in `tergo-gui.exe` or run these read-only commands in PowerShell from the folder containing `tergo.exe`.

```powershell
.\tergo.exe --scan
.\tergo.exe --explain
```

By default, Tergo skips caches and temporary files less than seven days old. You can restore leftover AppData folders from quarantine until you empty it. **Clearing caches and deleting OpenCode or Lumen sessions is permanent.**
