<div align="center">
  <img src="assets/hero.svg" width="880" alt="Tergo · Windows">
  <p><a href="https://github.com/Andrea17982/Tergo/releases/latest">Download</a> · <a href="GUIDA.md">Guide (IT)</a> · <a href="README.it.md">Italiano</a></p>
</div>

**Tergo** shows how much disk space Windows caches and temporary files take up. It also explains why it skipped a file, for example if it was created recently or is still in use.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/tergo-en-dark.png">
    <img src="docs/readme/tergo-en.png" width="880" alt="All in one with sample scan results">
  </picture>
</p>

## First scan

Download and open [tergo-gui.exe](https://github.com/Andrea17982/Tergo/releases/latest/download/tergo-gui.exe). The first scan starts automatically and leaves your files untouched. Choose **EN** or **IT** next to the logo, even after the tour ends. Tergo remembers your language when you reopen it.

**All in one** shows how much space you could reclaim. Select **Edit** beside a group to review individual items. **Clean all** shows the planned actions and asks for confirmation before proceeding.

By default, Tergo skips caches and temporary files created or modified in the last seven days. Change the age limit in **Safe cleanup**. Open **AppData leftovers → Protected folders** to see why a folder was skipped.

## What you can undo

Leftover AppData folders go into quarantine. If an app needs one back, open **Quarantine** and restore it. The files still occupy disk space until you empty the quarantine. After 30 days Tergo asks whether to delete them. You can postpone that decision for another 30 days.

**Clearing caches and deleting OpenCode or Lumen sessions is permanent.** Review those selections before confirming.

[Guide (IT)](GUIDA.md#avvio-rapido) · [Safety checks (IT)](GUIDA.md#controlli-prima-della-pulizia)
