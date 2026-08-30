<div align="center">

<img src="assets/icon.png" width="112" alt="OwnSSH">

# OwnSSH

**Ein Desktop-Client für SSH und SFTP, der Ihre Server in einem Tresor verwahrt, den nur Ihre eigenen Geräte öffnen können.**

Terminals und Dateipanels in Tabs und teilbaren Layouts — dazu eine Ende-zu-Ende-verschlüsselte
Serverliste, die über einen Server, den Sie ohnehin besitzen, zwischen Ihren Rechnern synchronisiert.
Kein Konto, keine Cloud, kein Vermittler.

[![Lizenz](https://img.shields.io/badge/License-MIT-9ece6a?style=flat-square)](LICENSE)
![Plattformen](https://img.shields.io/badge/Windows%20%C2%B7%20macOS-16171f?style=flat-square)
![Electron](https://img.shields.io/badge/Electron-28-7aa2f7?style=flat-square&logo=electron&logoColor=white)
![React](https://img.shields.io/badge/React-19-7dcfff?style=flat-square&logo=react&logoColor=white)
![TypeScript](https://img.shields.io/badge/TypeScript-6-bb9af7?style=flat-square&logo=typescript&logoColor=white)

[English](README.md) · **Deutsch** · [Русский](README.ru.md)

</div>

<img src="assets/banner.svg" alt="OwnSSH-Fenster: Seitenleiste mit Servern, Terminal-Panel und SFTP-Panel nebeneinander" width="100%">

---

## Warum

Die meisten SSH-Clients verlangen, dass Sie Ihre Serverliste — Passwörter inklusive — der Cloud eines
Fremden anvertrauen, damit sie Ihnen zwischen Rechnern folgen kann. OwnSSH erledigt dieselbe Aufgabe
ohne Vermittler: Die Liste wird auf Ihrem Gerät verschlüsselt und reist als undurchsichtiger Blob über
**einen Server, der Ihnen bereits gehört**, zwischen Ihren Geräten. Der Host, auf dem dieser Blob
liegt, kann ihn nicht lesen — und könnte ihn auch nicht fälschen, wenn er es versuchte.

Alles Übrige ist der Teil, den man täglich benutzt: ein Terminal, das nicht abreißt, wenn man es durch
das Layout schiebt, und ein SFTP-Panel einen Tastendruck daneben.

---

## Funktionen

### Terminal

- Eine echte SSH-Shell pro Tab — [xterm.js](https://xtermjs.org) über
  [ssh2](https://github.com/mscdex/ssh2), das im Hauptprozess läuft.
- **Das Pty bekommt vom ersten Byte an die richtige Größe.** Gemessen wird vor dem Verbinden und
  nachdem die Schriften geladen sind, damit Vollbildprogramme — `htop`, `btop`, `vim`, `tmux` — korrekt
  starten, statt sich in die voreingestellten 80×24 zu quetschen.
- `Strg`+`Umschalt`+`C` / `Strg`+`Umschalt`+`V` kopieren und einfügen; ein einfaches `Strg`+`C` sendet
  weiterhin `SIGINT` an den entfernten Prozess. Eingefügtes läuft durch xterm, sodass ein mehrzeiliger
  Block geschlossen an der Eingabeaufforderung landet, statt zu zerfallen.
- Startverzeichnis je Server — es gilt sowohl für die Shell als auch für das SFTP-Panel.

### SFTP

- Ein Dateimanager-Tab als Gegenstück zu jedem Terminal.
- **Mehrfachauswahl**, die sich erwartungsgemäß verhält: Klick, `Strg`/`Cmd`+Klick und `Umschalt`+Klick
  für einen Bereich.
- **Dateien herausziehen** und irgendwo im Betriebssystem ablegen — die ganze Auswahl, nicht nur die
  Datei unter dem Mauszeiger.
- **Hochladen per Drag & Drop**, Ordner eingeschlossen. Rekursive Uploads nennen die aktuelle Datei und
  die verbleibenden Bytes, und `__pycache__` landet nie auf einem Server.
- **Eine entfernte Datei lokal öffnen**, im Editor Ihrer Wahl bearbeiten — OwnSSH bemerkt das Speichern
  und bietet an, sie zurückzuschreiben. Atomar: Auf dem Server liegt nie eine halb geschriebene Datei.
- Umbenennen, Ordner anlegen und rekursives Löschen hinter einer Rückfrage. Symlinks werden nicht aufgelöst.
- Beim Herunterladen einer Auswahl wird **einmal** nach dem Zielordner gefragt, nicht je Datei.

### Panels und Tabs

- Ein rekursiver Split-Baum: horizontal oder vertikal teilen, beliebig tief, mit eigenen Tabs je Panel.
- **Sitzungen überleben das Layout.** Ein Panel teilen, eines schließen oder einen Tab woandershin
  ziehen baut den Baum neu auf — das Terminal wird dabei nicht neu eingehängt und die SSH-Sitzung nicht
  getrennt.
- `Strg`+`Umschalt`+`E` (`Cmd`+`Umschalt`+`E` unter macOS) öffnet den **Gegenstück-Tab** desselben
  Servers in einem Split rechts daneben: SFTP aus einem Terminal, ein Terminal aus SFTP.
- Breitenverstellbare Seitenleiste, Farben und Symbole je Server sowie eine Warnung, wenn eine neue
  Karte einen bereits vorhandenen Server wiederholt.

### Sicherheit

- **Host-Keys werden geprüft.** Vertrauen bei der ersten Verbindung, SHA-256-Fingerabdrücke, abgelegt in
  `known_hosts.json`. Ein unbekannter Schlüssel öffnet einen Dialog mit dem Fingerabdruck und dem
  Befehl, mit dem er sich auf dem Server gegenprüfen lässt; ein *geänderter* Schlüssel öffnet einen
  roten Dialog mit beiden. Kein Fenster oder keine Antwort binnen zwei Minuten bedeutet Ablehnung —
  niemals stillschweigendes Vertrauen. Parallele Verbindungen zum selben Host laufen in einer einzigen
  Rückfrage zusammen.
- **Geheimnisse liegen in einem verschlüsselten Tresor.** AES-256-GCM mit zweckgebundenen
  HKDF-Unterschlüsseln, unter einem Hauptschlüssel, den das Betriebssystem versiegelt (DPAPI unter
  Windows, Keychain unter macOS).
- **Unlesbares wird nicht vernichtet.** Lässt sich der Tresor oder der Hauptschlüssel nicht öffnen, wird
  die Datei in `*.unreadable-<Zeitstempel>` umbenannt und die App startet leer — heilbar durch erneutes
  Koppeln mit Ihrem anderen Gerät, statt stillschweigend überschrieben zu werden.

### Synchronisation zwischen Ihren eigenen Geräten

- Die Serverliste synchronisiert über **ein Verzeichnis auf einem beliebigen Server aus Ihrer eigenen
  Liste** — über das SFTP, das Sie ohnehin schon eingerichtet haben. Kein Sync-Dienst, keine Anmeldung.
- **Der Host kann nichts davon lesen.** Die Einträge stecken im selben AEAD-Container wie der lokale
  Tresor, unter einem Schlüssel, der Ihre Geräte nie verlässt. Löschen kann er die Datei — das betrifft
  die Verfügbarkeit, nicht die Vertraulichkeit — lesen oder fälschen jedoch nicht.
- **Keine Sperren, keine Konflikte.** Jedes Gerät schreibt ausschließlich seine eigene
  `<GeräteID>.ovault` und liest die der anderen. Zusammengeführt wird nach Last-Write-Wins über
  `(updatedAt, updatedBy)`, was die Operation kommutativ und idempotent macht: Die Reihenfolge, in der
  die Dateien eintreffen, spielt keine Rolle, und zweimal synchronisieren ändert nichts. Löschungen sind
  Grabsteine, die 90 Tage bestehen bleiben.
- **Ein Rollback wird vor dem Entschlüsseln abgewiesen** — ein monotoner `seq`-Zähler im Klartext-Header
  ist über die Associated Data des AEAD an den Chiffretext gebunden, sodass eine alte, vom Host
  eingespielte Kopie zurückgewiesen wird.
- Der Hauptschlüssel wandert mit einer einzigen Zeichenkette `ownssh-pair-v1:…` auf ein zweites Gerät.
  Das Übernehmen eines Schlüssels **verschlüsselt neu**, was bereits auf dem Gerät liegt, statt es zu löschen.
- **Private Schlüssel bleiben zu Hause.** `privateKeyPath` und `passphrase` werden nie in eine
  Sync-Datei geschrieben.

---

## Installation

### Fertige Version herunterladen

Die aktuelle Windows-Version finden Sie unter [**Releases**](https://github.com/numberqq/ownssh/releases):

| Datei | Was es ist |
|---|---|
| `OwnSSH <Version>.exe` | Portabel — einfach starten, kein Installer |
| `OwnSSH-<Version>-win.zip` | Dieselbe App als ZIP-Archiv |

> Windows SmartScreen warnt vor einer unsignierten Anwendung — für dieses Projekt gibt es kein
> Code-Signing-Zertifikat. Wer das nicht auf Treu und Glauben hinnehmen möchte, baut aus dem Quellcode.

### Aus dem Quellcode bauen

Benötigt **Node.js 20+** und npm.

```bash
git clone https://github.com/numberqq/ownssh.git
```

```bash
cd ownssh && npm install
```

```bash
npm run dist
```

Die fertige Anwendung liegt anschließend in `release/`. Unter Windows genügt auch ein Doppelklick auf
**`build.bat`** — das Skript installiert bei Bedarf die Abhängigkeiten, baut, packt und kommt ohne
Administratorrechte aus.

<details>
<summary>Falls das Packen unter Windows beim Entpacken von <code>winCodeSign</code> fehlschlägt</summary>

electron-builder lädt ein Archiv mit Signierwerkzeugen herunter, das macOS-Symlinks enthält, und
Windows legt diese ohne erhöhte Rechte nicht an. `build.bat` erkennt das, entpackt das Paket selbst in
den Cache, in dem electron-builder es erwartet, und versucht es erneut — alles, was Windows
tatsächlich braucht, lässt sich problemlos extrahieren.

</details>

---

## Entwicklung

```bash
npm run dev        # Vite (Port 5173) + tsc für den Hauptprozess + Electron, parallel
```

```bash
npm run typecheck  # beide Programme: Renderer (tsconfig.json) und Main (tsconfig.main.json)
```

```bash
npm run build      # typecheck → Renderer-Bundle → Hauptprozess
```

Vite prüft von sich aus keine Typen, also **halten Sie beide tsconfigs grün** — `npm run typecheck` ist
die einzige automatische Absicherung in diesem Projekt. Es gibt keine Tests, keinen Linter und kein CI;
das ist für ein Projekt dieser Größe eine bewusste Entscheidung und kein übersehener Mangel.

---

## Tastenkürzel

| Kürzel | Aktion |
|---|---|
| `Strg`/`Cmd` + `Umschalt` + `E` | Gegenstück-Tab (Terminal ↔ SFTP) in einem Split rechts öffnen |
| `Strg` + `Umschalt` + `C` | Auswahl im Terminal kopieren |
| `Strg` + `Umschalt` + `V` | In das Terminal einfügen |
| `Strg` + `C` | Wird als `SIGINT` an den entfernten Prozess durchgereicht |
| Klick · `Strg`/`Cmd` + Klick · `Umschalt` + Klick | Einzeln wählen · zur Auswahl hinzufügen · Bereich wählen (SFTP) |

Der Bereich `Strg`+`Umschalt`+`*` wurde bewusst gewählt: Ein Terminal kann ihn nicht getrennt von
`Strg`+`*` ausdrücken, das Abfangen nimmt der entfernten Shell also nichts weg.

---

## Wie es aufgebaut ist

Drei Prozesse, wie in jeder Electron-Anwendung: Der Renderer zeichnet, `window.api` (ein Preload über
`contextBridge`) ist die einzige Brücke, und der Hauptprozess erledigt sämtliche Netzwerk- und
Dateisystemarbeit. `contextIsolation` ist aktiv, `nodeIntegration` abgeschaltet.

Zwei Arten von Verbindungen: Ein **Terminal** erhält eine eigene, exklusive SSH-Verbindung, solange sein
Tab geöffnet ist, während **SFTP** einen Pool nutzt, der über `(Host, Port, Benutzer, Hash der
Zugangsdaten)` adressiert wird, nach 30 Sekunden Leerlauf schließt und eine Operation einmal auf einer
frischen Verbindung wiederholt, falls die alte abreißt.

<details>
<summary><b>Projektstruktur</b></summary>

```
src/
  main/                    Node-Prozess — voller Zugriff auf System und Netzwerk
    index.ts               Fenster, sämtliche ipcMain-Handler, rekursiver Ordner-Upload
    ssh-config.ts          der EINZIGE Ort, an dem eine ssh2-ConnectConfig entsteht
    known-hosts.ts         TOFU-Prüfung des Host-Keys, known_hosts.json, Dialog im Renderer
    ssh-pool.ts            gepoolte SFTP-Verbindungen (withSftp)
    ssh-manager.ts         Shell-Sitzungen der Terminals + SFTP-Operationen über den Pool
    file-watcher.ts        entfernte Datei öffnen → beobachten → zurückschreiben
    vault-crypto.ts        das Format des verschlüsselten Containers (reines Node, kein Electron)
    vault.ts               Hauptschlüssel, Geräteidentität, Migration, fremden Schlüssel übernehmen
    pairing.ts             Format des Kopplungscodes (reines Node)
    sync-model.ts          Einträge, LWW-Merge, Grabsteine (reines Node)
    sync.ts                die Austauschschleife über SFTP
    store.ts               Server-CRUD auf dem Tresor
    preload.ts             contextBridge → window.api
  renderer/                React — kein Node-Zugriff
    App.tsx                Serverliste, Panel-Store, Warteschlange der Host-Key-Dialoge
    store/usePaneStore.ts  Baum aus Panels und Tabs (ein schlichter Hook, keine State-Bibliothek)
    tab-surfaces.ts        dauerhafte DOM-Container, die den Neuaufbau des Baums überdauern
    components/            PaneLayout, TabBar, Terminal, SftpView, Sidebar,
                           ServerForm, ServerIcon, HostKeyPrompt, SyncSettings
    styles.css             Design-Tokens + Komponentenklassen
  shared/types.ts          ServerConfig, SftpEntry, HostKeyRequest, SyncStatus, …
assets/
  icon.png                 1024×1024 — electron-builder erzeugt daraus .ico und .icns
  file-icon.png            das Ziehbild beim Herausziehen einer Datei
scripts/
  make-app-icon.js         zeichnet assets/icon.png neu
```

</details>

<details>
<summary><b>Konventionen, falls Sie einen Patch schicken</b></summary>

- Keine Semikolons, einfache Anführungszeichen, zwei Leerzeichen Einrückung. Kommentare auf Englisch,
  Abschnitte als `// ---- Section ----`.
- Komponenten sind `export default function Name()`, Arrow-Helfer stehen daneben in derselben Datei.
- **Alles Wiederkehrende wird zu einer Klasse in `styles.css`.** Inline-`style={{}}` bleibt dynamischen
  Werten vorbehalten. Neue Farben, Radien und Schatten laufen über die vorhandenen Tokens — nie ein
  roher Hex-Wert in einer Komponente.
- Dicktengleiche Schrift (`--font-mono`) für alles Technische: Hosts, Pfade, Fingerabdrücke, Größen, Zeiten.
- Zustand sind React-Hooks. Kein Redux, kein zustand, kein immer.
- **Eine neue SFTP-Operation nutzt `withSftp()`** aus `ssh-pool.ts`, niemals ein eigenes `new Client()`.
- **Eine Verbindung entsteht ausschließlich in `ssh-config.ts`.** Schreiben Sie nirgends eine zweite `ConnectConfig`.
- Jedes `window.api.on*` liefert eine Abmeldefunktion zurück, und das Cleanup des Effekts muss sie
  aufrufen. `removeAllListeners` niemals verwenden — auf diesen Kanälen sitzen alle Panels gleichzeitig.
- Eine Methode zu `window.api` hinzuzufügen heißt **drei** Dateien anzufassen: `preload.ts`,
  `global.d.ts` und den `ipcMain`-Handler in `index.ts`. Die Typen ergeben sich nicht von selbst.
- Geheimnisse laufen ausschließlich über `store.ts` → `vault.ts`. Was am Tresor vorbei geschrieben
  wird, synchronisiert nicht.

</details>

---

## Wovor das schützt — und wovor nicht

| Bedrohung | Ergebnis |
|---|---|
| Jemand belauscht das Netz zwischen Ihnen und dem Sync-Host | **Geschützt** — SSH mit geprüftem Host-Key über einem Ende-zu-Ende-verschlüsselten Container |
| Ein feindlicher oder kompromittierter Sync-Host | **Kann nicht lesen** (AEAD), **kann nicht fälschen** (kein Schlüssel), **kann löschen** — eine Frage der Verfügbarkeit, also Backup vorhalten. Eine eingespielte alte Kopie weist der `seq`-Zähler ab |
| Eine geleakte Kopplungszeichenkette | **Vollständige Kompromittierung** des Tresors und des darin genannten Hosts. Hauptschlüssel rotieren und alle SSH-Passwörter ändern |
| Ein gestohlener, ausgeschalteter Laptop | **Geschützt** — der Hauptschlüssel ist per DPAPI / Keychain versiegelt und an Ihr Systemkonto gebunden |
| Schadsoftware unter Ihrem Konto auf einem entsperrten Rechner | **Nicht geschützt, und nicht zu schützen.** Was Ihre Rechte hat, ruft dieselben APIs auf. Offen gesagt statt schöngeredet |
| Metadaten auf dem Sync-Host — Anzahl der Geräte, Dateigrößen, Schreibhäufigkeit | **Sichtbar.** Als Kompromiss akzeptiert |

**Bewusst nicht gebaut:** ein Sync-Dienst mit Benutzerkonten, jede selbst gestrickte Kryptografie (es
kommen nur AES-256-GCM, HKDF und scrypt aus `node:crypto` zum Einsatz), Synchronisation von
Terminal-Verlauf oder Logs sowie mehrbenutzerfähiges Teilen — das Verfahren ist symmetrisch und für die
Geräte eines einzelnen Besitzers gedacht.

---

## Stand und Fahrplan

Funktioniert bereits: Terminals, SFTP, das Panel-Layout, die Host-Key-Prüfung, der verschlüsselte
Tresor, die Gerätekopplung und die Synchronisation. Gebaut und täglich verwendet unter **Windows**; das
macOS-Ziel ist in `electron-builder` konfiguriert, wurde aber **nicht auf echter Hardware geprüft**.

- [ ] **Electron aktualisieren.** Version 28 erhält keine Sicherheitsupdates mehr. Mit dem Umstieg
      entfällt außerdem `File.path` in Drop-Handlern; dort wird `webUtils.getPathForFile` gebraucht.
- [ ] Ein geprüfter macOS-Build mit stabiler selbstsignierter Identität, damit `safeStorage` seinen
      Keychain-Eintrag behält.
- [ ] Sync-Oberfläche: Statusanzeige, Geräteliste mit letzter Aktivität und ein Protokoll der jüngsten
      Sync-Vorgänge.
- [ ] Export und Import des verschlüsselten Tresors als einzelne Datei — die Absicherung für den Fall,
      dass beide Rechner verloren gehen.
- [ ] Ein Verwaltungsbildschirm für vertraute Host-Keys. Die IPC-Kanäle gibt es, den Bildschirm nicht.
- [ ] Das Panel-Layout über Neustarts hinweg sichern. Derzeit lebt es nur im Speicher.

---

## Mitwirken

Issues und Pull Requests sind willkommen. Dies ist ein privates Projekt für den Alltag einer einzelnen
Person, deshalb hat der kleinste sinnvolle Patch die besten Aussichten — bitte eröffnen Sie vor
größeren Vorhaben zuerst ein Issue. Lesen Sie vorab die Konventionen weiter oben; sie sind der komplette
Styleguide.

---

## Danksagung

Gebaut auf [ssh2](https://github.com/mscdex/ssh2), [xterm.js](https://xtermjs.org),
[Electron](https://www.electronjs.org), [React](https://react.dev) und [Vite](https://vite.dev).
Die Farbpalette ist [Tokyo Night](https://github.com/enkia/tokyo-night-vscode-theme).

## Lizenz

[MIT](LICENSE) © numberqq
