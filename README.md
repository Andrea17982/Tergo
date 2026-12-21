# ![Tergo · Windows](assets/hero.svg)

Tergo cerca file temporanei, cache e residui di app disinstallate su Windows. Prima di scegliere cosa eliminare, puoi vedere quanto spazio recupereresti e perché alcuni file restano sul disco.

## Prima scansione

Apri **Tutto in uno** in `tergo-gui.exe` oppure esegui questi comandi in PowerShell dalla cartella di `tergo.exe`. Entrambi leggono i file senza modificarli.

```powershell
.\tergo.exe --scan
.\tergo.exe --explain
```

La soglia predefinita per cache e file temporanei è di **sette giorni**. Tergo controlla sia la data di creazione sia quella dell’ultima modifica. Salta i file in uso e i collegamenti simbolici.

## Cosa puoi recuperare

Puoi ripristinare i residui di AppData dalla **Quarantena**. Lo spazio si libera quando la svuoti. La pulizia delle cache e l’eliminazione delle sessioni di OpenCode e Lumen sono definitive.

## Compilazione

Servono Rust MSVC e Windows SDK. Per l’interfaccia grafica occorre Rust 1.90 o successivo.

```powershell
cargo build --release
cargo build --profile gui --features gui --bin tergo-gui
```

Trovi i due eseguibili in `target\release` e `target\gui`. Il progetto usa `target-cpu=native`. Per usare Tergo su un altro PC, ricompilalo su quella macchina.

[Comandi e opzioni](GUIDA.md#avvio-rapido) · [Controlli di sicurezza](GUIDA.md#controlli-prima-della-pulizia) · [Test](GUIDA.md#test-e-portabilità)
