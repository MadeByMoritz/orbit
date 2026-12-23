# Orbit 1.3.0

## Moritz Groove

Moritz Groove 1.100 ist die Ausweichschrift hinter Moritz Beat, Pulse, Rhythm und Code: Sie liefert die Zeichen, die ihnen fehlen – fremde Schriften (unter anderem Kyrillisch, Griechisch, Arabisch, Hebräisch, Japanisch, Chinesisch, Koreanisch, Thai, Devanagari), Mathematik und Symbole. Bisher standen dort leere Kästchen, etwa bei japanischen Namen in der Tastaturauswahl oder in Fenstertiteln.

- `orbit-fonts` bringt die sechs Schnitte als OpenType nach `/usr/share/fonts/opentype/pinkstaros/`. Das Paket wird dadurch rund 20 MB größer.
- Orbit Kit, Komet und die Fenstertitel fragen Moritz Groove vor jeder anderen Schrift des Systems. Die Schrift ist nicht in die Programme eingebettet; sie wird aus den installierten Schriften gelesen, sobald ein Zeichen fehlt.
- Für alle anderen Programme stellt die fontconfig-Regel Moritz Groove hinter die Moritz-Schriften.

Nicht jede Schrift der Welt ist enthalten (es fehlen unter anderem Bengalisch, Tamil und Tibetisch); dafür greift wie bisher eine andere installierte Schrift.

## Profilbilder

Zwölf neue Profilbilder: Astronaut, Bär, Hund, Fuchs, Frosch, Koala, Löwe, Eule, Panda, Pinguin, Hase und Tiger. Sie stehen in den Einstellungen vor den acht Zeichen der ersten Version.

Konten ohne eigenes Bild bekommen jetzt eines der zwölf neuen. Wer bisher das zugeteilte Zeichen hatte und nichts gewählt hat, sieht also nach dem Update ein anderes Bild; das alte lässt sich unter Einstellungen › Benutzer wieder wählen.

## Sicherheit

- **Komet: Text, der nur angezeigt wird, konnte Befehle auslösen.** Eine Antwort des Terminals auf eine Abfrage (XTGETTCAP) gab Inhalt der Abfrage als Eingabe zurück. Eine Datei, die jemand mit `cat` ansieht, oder die Ausgabe eines fremden Servers konnte so Text in die Befehlszeile schreiben und ausführen lassen. Das Terminal schickt nichts mehr zurück, was der Absender bestimmt.
- **Benachrichtigungen** mit einem Bild, das größer angegeben ist als geliefert, und mit überlangen Texten werden abgewiesen beziehungsweise gekürzt, statt den Benachrichtigungsdienst zu stören.
- **Fenstertitel**, die länger sind, als eine Nachricht an den Compositor fassen kann, werden gekürzt; bisher beendete ein solcher Titel das Programm.

## Behoben

- **Uhrzeit in Netzen ohne IPv6.** Die Zeitquellen in `/etc/chrony/sources.d/pinkstaros.sources` nannten denselben Rechner zweimal. Ohne IPv6 blieb für die gesicherte Quelle keine erreichbare Adresse, und die Uhr wurde nie gestellt. Die Datei nennt den Rechner jetzt einmal, und das Update startet den Zeitdienst einmal neu, damit er die Adresse neu nachschlägt. Wer die Datei selbst geändert hat, wird beim Update gefragt.
- **Sperrbildschirm.** Stürzte das Sperrprogramm ab, blieb der Bildschirm schwarz gesperrt, ohne dass sich ein Passwort eingeben ließ. Der Compositor startet es jetzt neu, bei wiederholtem Absturz mit wachsenden Pausen. Der Bildschirm bleibt dabei gesperrt.
- **Sitzungsende.** Starb der Prozess, der die Sitzung führt, lebten Teile der alten Sitzung weiter, und die nächste Anmeldung kam ohne Leiste. Was eine Sitzung zurücklässt, wird jetzt beendet.
- **Dateinamen, die kein gültiges UTF-8 sind,** lassen sich im Dateimanager öffnen.
- **Argumente, die kein gültiges UTF-8 sind,** beantworten die Programme mit ihrer Aufrufhilfe statt mit einem Absturz.
- **Bildschirmfoto eines Bereichs:** Ein bloßer Klick ohne Ziehen nimmt kein Bild von einem Pixel mehr auf.

## Für Programme auf Orbit Kit

`orbit_kit::text::GrooveFirst` legt die Reihenfolge der Ausweichschriften fest und kann für eigene `FontSystem` verwendet werden. Programme, die Orbit-Crates fest einbinden (DayBreak, Kosmos, Sanctuary), zeigen fremde Schriften auch mit älterem Stand, sobald `orbit-fonts` 1.3.0 installiert ist; die feste Reihenfolge bekommen sie mit diesem Stand.
