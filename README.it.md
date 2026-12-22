<div align="center">
  <img src="assets/hero.svg" width="880" alt="Tergo · Windows">
  <p><a href="https://github.com/Andrea17982/Tergo/releases/latest">Scarica</a> · <a href="GUIDA.md">Guida</a> · <a href="README.md">English</a></p>
</div>

**Tergo** misura lo spazio occupato da cache e file temporanei su Windows. Per ogni file escluso puoi vedere il motivo, per esempio se è troppo recente o ancora in uso.

## Prima scansione

Apri **Tutto in uno** in `tergo-gui.exe` per vedere quanto spazio potresti recuperare. Seleziona **Modifica** accanto a un gruppo per controllare le singole voci prima di avviare la pulizia.

Se preferisci PowerShell, esegui questi comandi dalla cartella di `tergo.exe`. Entrambi leggono i file senza modificarli.

```powershell
.\tergo.exe --scan
.\tergo.exe --explain
```

Per impostazione predefinita Tergo salta cache e file temporanei creati o modificati negli ultimi sette giorni. Con `--explain` puoi vedere perché ha protetto una specifica cartella di AppData.

## Cosa puoi recuperare

I residui di AppData finiscono in quarantena. Se scopri che un’app usa ancora una cartella, apri **Quarantena** e ripristinala. I file occupano spazio finché non svuoti la quarantena. Dopo 30 giorni Tergo ti chiede se eliminarli. Puoi rimandare la decisione di altri 30 giorni.

**La pulizia della cache e l’eliminazione delle sessioni di OpenCode o Lumen sono definitive.** Controlla queste voci prima di confermare.

[Comandi](GUIDA.md#avvio-rapido) · [Controlli di sicurezza](GUIDA.md#controlli-prima-della-pulizia)
