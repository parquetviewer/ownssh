<div align="center">

<img src="assets/icon.png" width="112" alt="OwnSSH">

# OwnSSH

**Ein Desktop-Client für SSH und SFTP, der Ihre Server in einem Tresor verwahrt, den nur Ihre eigenen Geräte öffnen können.**

Terminals und Dateipanels in Tabs und teilbaren Layouts — dazu eine Ende-zu-Ende-verschlüsselte
Serverliste, die über einen Server, den Sie ohnehin besitzen, zwischen Ihren Rechnern synchronisiert.
Kein Abo, keine Cloud, kein Vermittler.

[![Lizenz](https://img.shields.io/badge/License-MIT-1b1b1d?style=flat-square)](LICENSE)
![Plattformen](https://img.shields.io/badge/Windows%20%C2%B7%20macOS-1b1b1d?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-2024-5cc8be?style=flat-square&logo=rust&logoColor=white)
![egui](https://img.shields.io/badge/egui-0.37-5cc8be?style=flat-square)
![Tokio](https://img.shields.io/badge/Tokio-1-5cc8be?style=flat-square)

[English](README.md) · **Deutsch** · [Русский](README.ru.md)

</div>

<img src="assets/banner.svg" alt="OwnSSH-Fenster: Seitenleiste mit Servern, Terminal-Panel und SFTP-Panel nebeneinander" width="100%">

---

## Warum

Dieses Projekt ist aus dem Ärger über [Termius](https://termius.com) entstanden. Ein durchaus fähiger
Client — aber genau die eine Funktion, die in dem Moment wichtig wird, in dem ein zweiter Rechner
dazukommt, nämlich dass die Serverliste einem folgt, steckt hinter einem Abo. Und folgen tut sie einem
durch die Cloud eines Fremden.

Für Software zu bezahlen ist völlig in Ordnung. Dafür zu bezahlen, dass man einem Unternehmen seine
Hostliste, seine Benutzernamen und seine Passwörter überlässt, ist ein schlechteres Geschäft, als es
aussieht.

OwnSSH erledigt dieselbe Aufgabe ohne beides. Die Liste wird auf Ihrem Gerät verschlüsselt und reist
als undurchsichtiger Blob zwischen Ihren Geräten — über **einen Server, der Ihnen bereits gehört**,
einen aus Ihrer eigenen Liste, über die SFTP-Verbindung, die Sie ohnehin schon haben. Der Host, auf dem
dieser Blob liegt, kann ihn nicht lesen und könnte ihn auch nicht fälschen, wenn er es versuchte. Es
gibt kein Konto anzulegen, nichts zu verlängern und keinen Dritten auf dem Weg.

Alles Übrige ist der Teil, den man täglich benutzt: ein Terminal, das nicht abreißt, wenn man es durch
das Layout schiebt, ein SFTP-Panel einen Tastendruck daneben und ein Panel mit einem Ordner dieses
Rechners, in das sich all das ablegen lässt.

---

## Funktionen

### Terminal

- Eine echte SSH-Shell pro Tab — [russh](https://github.com/Eugeny/russh) für die Verbindung und [alacritty_terminal](https://github.com/alacritty/alacritty) als Terminal-Emulator.
- **Das Pty bekommt vom ersten Byte an die richtige Größe.** Gemessen wird vor dem Verbinden und
  nachdem die Schriften geladen sind, damit Vollbildprogramme — `htop`, `btop`, `vim`, `tmux` — korrekt
  starten, statt sich in die voreingestellten 80×24 zu quetschen.
- `Strg`+`Umschalt`+`C` / `Strg`+`Umschalt`+`V` kopieren und einfügen; ein einfaches `Strg`+`C` sendet
  weiterhin `SIGINT` an den entfernten Prozess. Eingefügtes wird als Bracketed Paste eingewickelt, wenn die Shell es verlangt, sodass ein mehrzeiliger
  Block geschlossen an der Eingabeaufforderung landet, statt zu zerfallen.
- Startverzeichnis je Server — es gilt sowohl für die Shell als auch für das SFTP-Panel.

### SFTP

- Ein Dateimanager-Tab als Gegenstück zu jedem Terminal.
- **Mehrfachauswahl**, die sich erwartungsgemäß verhält: Klick, `Strg`/`Cmd`+Klick und `Umschalt`+Klick
  für einen Bereich.
- **Ordner werden ebenfalls heruntergeladen**, rekursiv. Der Baum wird zuerst vollständig durchlaufen,
  damit der Fortschrittsbalken etwas aussagt; die Zeile nennt die Datei, die gerade läuft, und die noch
  ausstehenden Bytes.
- **Hochladen per Drag & Drop**, Ordner eingeschlossen. Rekursive Uploads berichten genauso.
- **Abhängigkeiten und Build-Caches reisen in keine Richtung** — `node_modules`, `venv` / `.venv`,
  `__pycache__`, `.next`, `.pytest_cache` und Ähnliches bleiben in jeder Tiefe einer Übertragung
  zurück: nicht auf einen Server, nicht herunter, nicht zwischen Servern. Sie werden am Ziel per Befehl
  neu erzeugt (`npm install`, `pip install -r requirements.txt`), kosten Minuten auf der Leitung und
  enthalten, wo immer sie landen, Binärdateien für einen anderen Rechner. Wählt man einen davon allein
  aus, nennt die App den Grund, statt einen Speichern-Dialog zu öffnen. Namen, die echte Daten sein
  können — `build`, `dist`, `env` —, werden weiterhin übertragen.
- **Eine entfernte Datei lokal öffnen**, im Editor Ihrer Wahl bearbeiten — OwnSSH bemerkt das Speichern
  und bietet an, sie zurückzuschreiben. Atomar: Auf dem Server liegt nie eine halb geschriebene Datei.
- Umbenennen, Ordner anlegen und rekursives Löschen hinter einer Rückfrage. Symlinks werden nicht aufgelöst.
- Beim Herunterladen einer Auswahl wird **einmal** nach dem Zielordner gefragt, nicht je Datei.

### Nichts wird geholt, bevor Sie es ablegen

Etwas aus einem SFTP-Panel herauszuziehen überträgt zunächst gar nichts. Der Drag trägt nur eine
Beschreibung dessen, was Sie aufgenommen haben; wo er landet, entscheidet den Rest:

| Abgelegt auf | Was passiert |
|---|---|
| einem **lokalen Ordner-Panel** | Wird in diesen Ordner heruntergeladen |
| dem SFTP-Panel **eines anderen Servers** | Wird dorthin kopiert, weitergereicht über diesen Rechner — die Bytes der Quelle fließen direkt ins Ziel, ohne Ihre Platte zu berühren |
| einem anderen Ordner **desselben Servers** | Dieselbe Weiterleitung. SFTP kennt keine Möglichkeit, einen Host um eine eigene Kopie zu bitten, also läuft es trotzdem hier durch |

In jedem Fall beginnt es beim Ablegen, mit Fortschritt und Konfliktabfrage. Lassen Sie ihn anderswo
los, ist kein einziges Byte geflossen. Einträge zurück in den Ordner zu legen, aus dem sie stammen,
oder einen Ordner in seinen eigenen Baum, wird abgelehnt statt sich selbst zu überschreiben.

Ziehen **aus dem Fenster** auf den Desktop oder in den Explorer wird nicht unterstützt (die GUI-Bibliothek kann keinen
System-Drag starten): Nutzen Sie die Download-Schaltfläche. Ziehen zwischen Panels und Ablegen von Dateien aus dem
System **in** ein Panel funktionieren.

### Lokale Ordner

- **Jeder Ordner dieses Rechners lässt sich in einem eigenen Panel öffnen** — über das Ordnersymbol in
  der Seitenleiste oder das Kontextmenü eines Tabs, für einen Split rechts neben dem Server, an dem Sie
  gerade arbeiten.
- Dieselbe Liste, Sortierung, Mehrfachauswahl, dasselbe Umbenennen, Löschen und Ordneranlegen wie auf
  der entfernten Seite; unter Windows steht neben dem Pfadfeld eine Laufwerksauswahl.
- Ziehen Sie Dateien zwischen einem lokalen Panel und jedem anderen — Ablegen auf einer Ordnerzeile legt sie hinein.
- Legen Sie Dateien aus dem System **hinein**, um sie dorthin zu kopieren.

### Wenn schon etwas da ist

Jede Übertragung, die etwas überschreiben könnte, fragt einmal für den gesamten Satz, bevor sich etwas bewegt:

| | |
|---|---|
| **Beide behalten** | Die ankommende Kopie wird zu `report (2).txt`; ein Ordner behält seinen ganzen Namen — aus `my.backup` wird `my.backup (2)`, nicht `my (2).backup` |
| **Ersetzen** | Überschreiben, was da ist |
| **Diese überspringen** | Nur übertragen, was mit nichts kollidiert |
| **Abbrechen** | Es bewegt sich nichts |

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
  HKDF-Unterschlüsseln, unter einem Hauptschlüssel, den der Anmeldeinformationsspeicher des Betriebssystems hält (Windows-Anmeldeinformationsverwaltung,
  Keychain unter macOS).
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

Den aktuellen Build gibt es auf der Seite [**Releases**](https://github.com/numberqq/ownssh/releases). Es ist
eine einzelne ausführbare Datei — starten, fertig, ohne Installer und ohne Laufzeitumgebung.

> Windows SmartScreen warnt vor einer unsignierten Anwendung. Hinter diesem Projekt steht kein
> Code-Signing-Zertifikat — wer das nicht einfach glauben möchte, baut aus dem Quellcode.

### Aus dem Quellcode bauen

Benötigt wird ein stabiles **Rust** ([rustup.rs](https://rustup.rs)); unter Windows das MSVC-Target mit den
Visual Studio Build Tools.

```bash
git clone https://github.com/numberqq/ownssh.git
```

```bash
cd ownssh && cargo build --release
```

Das Ergebnis ist `target/release/ownssh` (`ownssh.exe` unter Windows). Weiter muss nichts gepackt werden.

### Umstieg von der Electron-Version

Das Tresorformat, der Kopplungscode und die Sync-Dateien sind unverändert, beide Versionen können also
denselben Sync-Ordner benutzen. So wechseln Sie: In der alten App **Sync → Reveal pairing code**; in der neuen
**Sync (Schaltfläche ⇅) → Use the key of another device**, Code einfügen und **Adopt** drücken, denselben
Sync-Server und -Ordner wählen und **Sync now** drücken — die Serverliste kommt über den gemeinsamen Ordner.
Die neue App legt ihre Daten in `%APPDATA%\OwnSSH` ab und ihren Hauptschlüssel in der
Windows-Anmeldeinformationsverwaltung (Keychain unter macOS); die Dateien der alten rührt sie nicht an.

---

## Einstellungen

Das Zahnrad oben links in der Seitenleiste:

- **Verbindungs-Proxy (SOCKS5).** Jede SSH-Verbindung geht über einen lokalen SOCKS5-Proxy, wenn einer lauscht
  (standardmäßig `127.0.0.1:2081`), sonst direkt. Ob er lauscht, wird pro Verbindung durch einen einfachen
  Versuch am Port entschieden; Starten oder Stoppen des Proxys gilt also ab der nächsten Verbindung. Nur ein
  geschlossener Port bedeutet „kein Proxy“: Hat etwas die Verbindung angenommen, wird ein Fehler so gemeldet,
  wie er ist, und nicht stillschweigend direkt wiederholt. Verbindungen zu diesem Rechner nutzen ihn nie.
  Adresse und Port lassen sich ändern, der Proxy lässt sich abschalten.

---

## Entwicklung

```bash
cargo run                      # Debug-Build, öffnet das Fenster
```

```bash
cargo test                     # Unit-Tests, Ende-zu-Ende-Tests, Fenstertests ohne Bildschirm
```

```bash
cargo test -- --ignored        # zusätzlich der Test, der einen echten Proxy auf 127.0.0.1:2081 braucht
```

Die Tests brauchen kein Netzwerk. `tests/e2e.rs` lässt den echten Client gegen einen **SSH + SFTP-Server im
selben Prozess** laufen, der ein temporäres Verzeichnis bereitstellt: Anmeldung, Hostschlüssel-Abfrage,
Auflistung, Übertragungen, Kopieren zwischen Servern und Synchronisation zweier Geräte. `tests/ui_drag.rs`
steuert das echte Fenster über egui-Frames mit synthetischer Mauseingabe. Kryptografie, Kopplungscodes und Sync
werden gegen Vektoren der ursprünglichen Node-Implementierung geprüft, die Formate bleiben also byte-genau
kompatibel.

Entwicklungshilfen: `OWNSSH_DATA_DIR` zeigt auf ein anderes Datenverzeichnis, `OWNSSH_DEMO=1` füllt das Fenster
mit Beispielinhalt, `OWNSSH_SCREENSHOT=file.png` speichert ein Bild und beendet das Programm.

---

## Tastenkürzel

| Kürzel | Aktion |
|---|---|
| `Strg`/`Cmd` + `Umschalt` + `E` | Begleit-Tab (Terminal ↔ SFTP) in einem Split rechts öffnen |
| `Strg` + `Umschalt` + `C` | Terminal-Auswahl kopieren |
| `Strg` + `Umschalt` + `V` · `Strg` + `V` | Ins Terminal einfügen |
| `Strg` + `C` | Wird als `SIGINT` an den entfernten Prozess durchgereicht |
| Klick · `Strg`/`Cmd` + Klick · `Umschalt` + Klick | Eines wählen · zur Auswahl hinzufügen · Bereich wählen (Dateipanels) |
| `Entf` · `F2` · `Strg` + `A` · `Rücktaste` | Löschen · umbenennen · alles wählen · übergeordneter Ordner (Dateipanels) |

`Strg`+`Umschalt`+`*` wurde bewusst gewählt: Ein Terminal kann es nicht von `Strg`+`*` unterscheiden, das
Abfangen nimmt der entfernten Shell also nichts weg.

---

## Wie es aufgebaut ist

Ein nativer Prozess. Die Oberfläche zeichnet [egui](https://github.com/emilk/egui) im Hauptthread; Netzwerk und
Dateiarbeit laufen auf einer [tokio](https://tokio.rs)-Laufzeit, beide sprechen über Kanäle und einen
Weck-Callback miteinander — die Oberfläche wartet nie auf eine Verbindung.

Zwei Arten von Verbindungen: Ein **Terminal** bekommt für die Lebensdauer seines Tabs eine eigene SSH-Verbindung,
**SFTP** teilt sich einen Pool mit dem Schlüssel `(Host, Port, Benutzer, Hash der Zugangsdaten)`, der nach 30
Sekunden Leerlauf schließt und eine Operation einmal auf einer frischen Verbindung wiederholt, falls die alte
abgerissen ist.

<details>
<summary><b>Projektstruktur</b></summary>

```
src/
  main.rs                  Fenster, Laufzeit, Sperre gegen einen zweiten Start
  lib.rs                   alles, was nicht Pixel ist
  core.rs                  ein Zugriffspunkt: Tresor, Hostschlüssel, SFTP-Pool, Dateiwächter, Sync-Takt
  applog.rs                ownssh.log im Datenordner
  net/
    ssh.rs                 der EINZIGE Ort, an dem eine SSH-Verbindung entsteht (Proxy, Hostschlüssel, Login)
    proxy.rs               SOCKS5-Route und Proxy-Einstellungen
    known_hosts.rs         TOFU-Prüfung der Hostschlüssel, known_hosts.json, die Rückfrage
    sftp.rs                gepoolte SFTP-Verbindungen und einzelne Operationen
    transfer.rs            rekursive Übertragungen: Baum ablaufen, dann bewegen; Namen bei Konflikten
  files/
    local_fs.rs            die lokale Hälfte eines Dateipanels
    file_watcher.rs        entfernte Datei öffnen → beobachten → zurückschicken
    unique_name.rs         die „Beide behalten“-Namensregel, für beide Seiten gemeinsam
  terminal/
    terminal.rs            SSH-pty-Sitzung, die einen alacritty_terminal-Emulator speist
    stream_filter.rs       verhindert, dass der Emulator bei DECCOLM / DECSTR den Bildschirm löscht
  storage/
    vault.rs               Hauptschlüssel, Geräteidentität, Sicherung, Übernahme eines fremden Schlüssels
    crypto.rs              das Format des verschlüsselten Containers (AES-256-GCM, HKDF)
    durable.rs             Schreiben, das Absturz und Stromausfall übersteht
    key_backup.rs          die zweite Kopie des Hauptschlüssels
  devices/
    lan_pair.rs            „Gerät verbinden“: Kopplung im lokalen Netz mit sechsstelligem Code
    pairing.rs             das Format des Kopplungscodes
    sync.rs                die Austauschschleife über SFTP
    sync_model.rs          Datensätze, LWW-Merge, Tombstones (rein)
  ui/
    app.rs                 Fenster: Seitenleiste, Split-Baum, Tabs, Dialoge
    layout.rs              der Baum aus Panels und Tabs (rein, mit Tests)
    term_view.rs           Terminal zeichnen, Tastatur und Maus → Bytes
    box_draw.rs            Rahmen- und Blockzeichen, selbst gezeichnet
    file_pane.rs           ein Dateipanel über zwei Dateisysteme
    sidebar.rs             Serverliste / Kacheln, Suche
    dialogs.rs             Serverformular, Sync, Einstellungen, Hostschlüssel-Abfrage
    theme.rs               Palette, Schriften, gezeichnete Icons
    widgets.rs             Dialoge, Knöpfe, Fortschritt, die Servermarke (siehe DESIGN.md)
    transfers.rs           alle Übertragungen des Fensters, egal wo gestartet
    server_order.rs        Reihenfolge der Server: angeheftet, dann zuletzt geöffnet
    window_sizes.rs        gemerkte Fenstergrößen
tests/
  e2e.rs                   echter Client gegen einen SSH + SFTP-Server im Prozess
  ui_drag.rs               das echte Fenster, gesteuert mit synthetischer Eingabe
assets/
  icon.png                 Fenstericon
  banner.svg               README-Banner
```

</details>

<details>
<summary><b>Konventionen, falls Sie einen Patch schicken</b></summary>

- Rust im Stil von `cargo fmt`, Kommentare auf Englisch, und ein Kommentar sagt *warum*, nicht was.
- **Eine Verbindung wird nur in `ssh.rs` gebaut.** Keine andere Art von Sitzung an anderer Stelle öffnen.
- **Eine neue SFTP-Operation läuft über `SftpPool::with_sftp`**, nicht über eine eigene Verbindung.
- Alles, was nicht Pixel ist, gehört in die Bibliothek und bekommt einen Unit-Test; die Oberfläche bleibt dünn.
- **`Response::dnd_release_payload` nicht direkt aufrufen** — `ui::take_drop` verwenden. egui entfernt die
  Nutzlast, bevor es den Typ prüft; eine Abfrage mit dem falschen Typ zerstört also fremdes Ziehen.
- Icons auf Schaltflächen werden gezeichnet (`theme::paint_icon`), nicht getippt: Keine Schrift garantiert das Zeichen.
- Geheimnisse laufen nur über `vault.rs`. Was am Tresor vorbei geschrieben wird, wird nicht synchronisiert.

</details>

---

## Wovor das schützt — und wovor nicht

| Bedrohung | Ergebnis |
|---|---|
| Jemand belauscht das Netz zwischen Ihnen und dem Sync-Host | **Geschützt** — SSH mit geprüftem Host-Key über einem Ende-zu-Ende-verschlüsselten Container |
| Ein feindlicher oder kompromittierter Sync-Host | **Kann nicht lesen** (AEAD), **kann nicht fälschen** (kein Schlüssel), **kann löschen** — eine Frage der Verfügbarkeit, also Backup vorhalten. Eine eingespielte alte Kopie weist der `seq`-Zähler ab |
| Eine geleakte Kopplungszeichenkette | **Vollständige Kompromittierung** des Tresors und des darin genannten Hosts. Hauptschlüssel rotieren und alle SSH-Passwörter ändern |
| Ein gestohlener, ausgeschalteter Laptop | **Geschützt** — der Hauptschlüssel ist liegt im Anmeldeinformationsspeicher des Betriebssystems und ist an Ihr Systemkonto gebunden |
| Schadsoftware unter Ihrem Konto auf einem entsperrten Rechner | **Nicht geschützt, und nicht zu schützen.** Was Ihre Rechte hat, ruft dieselben APIs auf. Offen gesagt statt schöngeredet |
| Metadaten auf dem Sync-Host — Anzahl der Geräte, Dateigrößen, Schreibhäufigkeit | **Sichtbar.** Als Kompromiss akzeptiert |

**Bewusst nicht gebaut:** ein Sync-Dienst mit Benutzerkonten, jede selbst gestrickte Kryptografie (es
kommen nur AES-256-GCM, HKDF-SHA256 aus den RustCrypto-Crates zum Einsatz), Synchronisation von
Terminal-Verlauf oder Logs sowie mehrbenutzerfähiges Teilen — das Verfahren ist symmetrisch und für die
Geräte eines einzelnen Besitzers gedacht.

---

## Stand und Fahrplan

Funktioniert bereits: Terminals, SFTP, das Panel-Layout, die Host-Key-Prüfung, der verschlüsselte
Tresor, die Gerätekopplung, die Synchronisation und die SOCKS5-Proxy-Einstellung. Gebaut und verwendet unter **Windows**;
unter macOS wird derselbe Code gebaut, er wurde aber **nicht auf echter Hardware geprüft**.

- [ ] Ein geprüfter macOS-Build.
- [ ] Dateien aus dem Fenster in den Explorer ziehen (braucht eine native Drag-Quelle).
- [ ] Sync-Oberfläche: Statusanzeige, Geräteliste mit letzter Aktivität und ein Protokoll der jüngsten
      Sync-Vorgänge.
- [ ] Export und Import des verschlüsselten Tresors als einzelne Datei — die Absicherung für den Fall,
      dass beide Rechner verloren gehen.
- [ ] Ein Verwaltungsbildschirm für vertraute Host-Keys.
- [ ] Das Panel-Layout über Neustarts hinweg sichern. Derzeit lebt es nur im Speicher.

---

## Mitwirken

Issues und Pull Requests sind willkommen. Dies ist ein privates Projekt für den Alltag einer einzelnen
Person, deshalb hat der kleinste sinnvolle Patch die besten Aussichten — bitte eröffnen Sie vor
größeren Vorhaben zuerst ein Issue. Lesen Sie vorab die Konventionen weiter oben; sie sind der komplette
Styleguide.

---

## Danksagung

Gebaut auf [russh](https://github.com/Eugeny/russh), [egui](https://github.com/emilk/egui),
[alacritty_terminal](https://github.com/alacritty/alacritty) und [tokio](https://tokio.rs).
Die Farbpalette ist [Tokyo Night](https://github.com/enkia/tokyo-night-vscode-theme).

## Lizenz

[MIT](LICENSE) © numberqq
