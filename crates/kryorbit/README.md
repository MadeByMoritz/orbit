# Kryorbit

Der Schlüsselbund von Orbit. Kryorbit bewahrt die Schlüssel und Passwörter von
Programmen verschlüsselt auf und gibt sie über den Secret Service
(`org.freedesktop.secrets`) und das Secret-Portal heraus. Jedes Programm wird
einzeln erlaubt. Eine Freigabe öffnet nie ein anderes Programm.

Start über das Menü oder mit `kryorbit`. Ein unabhängiges Sicherheitsaudit gibt
es bisher nicht.

## Von GNOME Keyring umsteigen

1. **Übernahme** öffnen und **Alle Schlüssel übernehmen** wählen. Gesperrte
   Schlüsselbunde vorher dort entsperren. Kryorbit sichert zuerst die Dateien von
   GNOME Keyring, kopiert dann jeden Schlüssel mit Namen, Attributen, Dateityp und
   Zeitangaben und vergleicht das Ergebnis mit dem, was auf der Festplatte steht.
2. Der **Bericht** nennt gefundene, übernommene, übersprungene und fehlgeschlagene
   Schlüssel. Übersprungen wird, was schon vorhanden oder nur für die Sitzung
   gedacht ist. Jeder Fehler steht mit seinem Grund in einer eigenen Zeile.
3. Mit **Bekannte Programme freigeben …** Chrome, Chromium, ChatGPT und Claude
   ihre bisherigen Schlüssel zuordnen. Alle anderen Programme fragen selbst.
4. **Kryorbit jetzt verwenden** stellt die Sitzung um. Geöffnete Programme danach
   neu starten.

Die Originale bleiben unverändert. **Zurück zu GNOME Keyring** kopiert neue und
geänderte Schlüssel dorthin, auch die von Programmen ohne Freigabe, und stellt den
Dienst zurück. Dort wird nichts ersetzt.

Solange GNOME Keyring installiert ist, eigene Schlüssel hat und nichts gewählt
wurde, bleibt es der Dienst der Sitzung. Kryorbit weist einmal darauf hin. Ohne
GNOME Keyring übernimmt Kryorbit bei der Anmeldung von selbst.

### GNOME Keyring entfernen

Erst entfernen, wenn der Bericht keinen Fehler nennt und alle Programme nach einer
Neuanmeldung ihre Anmeldungen behalten haben:

```sh
sudo apt remove gnome-keyring libpam-gnome-keyring gnome-keyring-pkcs11
```

`remove` lässt `~/.local/share/keyrings` stehen. Mit
`sudo apt install gnome-keyring libpam-gnome-keyring` und **Zurück zu GNOME
Keyring** ist der alte Zustand wieder da. Eine zweite Kopie liegt in
`~/.local/share/kryorbit/backup/`. Beide sind mit dem Passwort des alten
Schlüsselbunds verschlüsselt, meist dem Anmeldepasswort.

## Freigaben

| Art | Verhalten |
| --- | --- |
| Master-Passwort | Eine Abfrage pro Sitzung und Programm. Endet mit der Bildschirmsperre. |
| Master-Passwort und 2FA | Wie oben, zusätzlich mit aktuellem Code. |
| Dauerhaft ohne Abfrage | Das Programm liest und speichert seine Schlüssel ohne Frage, auch nach einem Neustart. |

Ohne Abfrage gibt es nur für Programme, die dem System gehören, und für
Flatpaks. Shells, Python und andere Programme, die fremden Code ausführen, sind
ausgenommen. Chrome kann so ohne Passwort starten, während alles andere fragt.

Ein Programm ist an seiner ausführbaren Datei erkennbar, eine Sandbox-App an der
ID ihrer Sandbox. Namen, die ein Programm nur mitteilt, zählen nicht. Fragt ein
Programm nach einem übernommenen Schlüssel, der ihm nicht gehört, bietet der
Dialog eine Kopie an. Nach **Abbrechen** ruhen Nachfragen dieses Programms für
30 Sekunden.

Liegt ein Programm nach einer Aktualisierung an einem anderen Ort, fragt der
Dialog, ob es die Schlüssel der alten Version übernehmen darf, und nennt diese. Eine
dauerhafte Freigabe endet dabei. Solange die alte Version noch da ist, gelten
beide als verschiedene Programme.

Bei dauerhafter Freigabe wird der Schlüssel des Programms mit `systemd-creds
--user` an Rechner und Konto gebunden. Auf Nachfrage erhält ihn kein anderes
Programm. Schadcode im selben Konto kann ihn trotzdem öffnen oder sich als ein
erlaubtes Programm ausgeben, etwa mit einer nachgebauten Sandbox. Die Freigaben
trennen Programme voneinander, sie ersetzen keine Sandbox.

## Für Programme

Unterstützt sind Suchen, Lesen, Anlegen, Ersetzen, Ändern und Löschen, auch mit
Binärwerten, Sperren und Entsperren mit Dialog, die Sammlungen `default` und
`session` sowie die Verfahren `plain` und
`dh-ietf1024-sha256-aes128-cbc-pkcs7`. libsecret, Chrome und Chromium arbeiten
damit unverändert. Eigene Sammlungen werden angenommen und in der einen
Sammlung des Programms geführt. Ein Wert darf 256 KiB groß sein.

Ersetzte und gelöschte Werte bleiben im Tresor erhalten und lassen sich in der
Ansicht des Programms wiederherstellen, bis zu 5 je Schlüssel und 64 je Programm.

## Master-Passwort und 2FA

Das Master-Passwort hat mindestens 12 Zeichen. Es lässt sich nicht
zurücksetzen. Unter **Sicherheit** kommt auf Wunsch ein zeitbasierter Code
dazu. Den Wiederherstellungscode getrennt aufbewahren. Er gilt einmal und
schaltet 2FA ab.

Der zweite Faktor schützt die Bedienung. Wer Tresordatei und Master-Passwort hat,
kann sie ohne Code entschlüsseln. Eine Festplattenverschlüsselung bleibt sinnvoll.

## Dateien

Alles liegt in `~/.local/share/kryorbit` (`$XDG_DATA_HOME/kryorbit`).

| Datei | Inhalt |
| --- | --- |
| `vault` | Übernommene Schlüssel, 2FA und ein Zufallsschlüssel je Programm. Argon2id (3 Durchläufe, 128 MiB) und XChaCha20-Poly1305. |
| `apps/` | Die Schlüssel je Programm, mit dessen Zufallsschlüssel verschlüsselt. |
| `index` | Welchem Programm welche Einträge gehören. Programmnamen sind lesbar, Attribute nur als gesalzene Prüfsummen. |
| `service` | `kryorbit` oder `gnome`. |
| `backup/` | Sicherungen von GNOME Keyring und dem Tresor von Orbit 1.1.5 bis 1.1.7. |

Der Tresor älterer Versionen wird beim ersten Entsperren übernommen. Für eine
eigene Sicherung den ganzen Ordner kopieren. Dauerhafte Freigaben gelten auf
einem anderen Rechner nicht und werden dort neu erteilt.

`kryorbit --status` zeigt Dienst, Tresor und Freigaben ohne Schlüsselnamen und
Werte. Meldungen des Dienstes: `journalctl --user -u kryorbit`.

## Aufbau

`orbit-session` startet `kryorbit.service` vor allen Programmen. Den Tresor
öffnet nur das Fenster oder der Dialog, beide sind eigene Prozesse. Der Dienst
erhält ausschließlich den Schlüssel des Programms, das gerade erlaubt wurde, und
kennt das Master-Passwort nie.

## Prüfen

Beide Skripte arbeiten mit eigenem Bus und Wegwerfdaten unter `/tmp`:

```sh
cargo test -p kryorbit
dev/kryorbit/isolated.sh <Testprogramm> --ignored --exact migrate::tests::from_gnome_keyring
dev/kryorbit/session.sh target/debug/kryorbit target/debug/orbit-session <Befehl>
```

`isolated.sh` stellt einen Bus und GNOME Keyring bereit, `session.sh` eine ganze
Sitzung mit systemd, D-Bus-Aktivierung und Compositor ohne Bildschirm.
