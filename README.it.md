<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/readme/title-dark.svg">
    <img src="docs/readme/title.svg" width="880" alt="Tergo">
  </picture>
  <p><a href="https://github.com/Andrea17982/Tergo/releases/latest">Scarica per Windows</a> · <a href="GUIDA.md">Guida</a> · <a href="README.md">English</a></p>
</div>

**Tergo** misura lo spazio occupato da cache e file temporanei su Windows. Per ogni file escluso puoi vedere il motivo, per esempio se è troppo recente o ancora in uso.

### Prima scansione

Apri **Tutto in uno** in `tergo-gui.exe` oppure esegui questi comandi in PowerShell dalla cartella di `tergo.exe`. Entrambi leggono i file senza modificarli.

```powershell
.\tergo.exe --scan
.\tergo.exe --explain
```

Per impostazione predefinita Tergo salta cache e file temporanei più recenti di sette giorni. Puoi ripristinare i residui di AppData finché non svuoti la quarantena. **La pulizia della cache e l’eliminazione delle sessioni di OpenCode o Lumen sono definitive.**
