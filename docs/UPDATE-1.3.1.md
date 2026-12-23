# Orbit 1.3.1

## Komet behält seinen Prompt

Nach `su`, `sudo -i`, `sudo -s` oder einem einfachen `bash` in Komet stand wieder der Prompt von Debian da (`root@rechner:~#`, bei Benutzern grün). Den Haken dagegen gibt es seit 1.1, er musste aber von Hand eingeschaltet werden (`install-su.sh`), und eine frische Installation tat das nie.

- Das Paket `orbit-komet` schaltet ihn jetzt beim Einrichten selbst ein und beim Entfernen wieder aus. Dafür kommt eine Zeile ans Ende von `/etc/bash.bashrc`; die Fassung davor liegt als `/etc/bash.bashrc.before-orbit-komet` daneben.
- Erkannt wird die Shell, die Komet geöffnet hat, an ihrer Befehlszeile statt an den Namen `su` und `komet`. Damit zählen auch `sudo -i`, `sudo -s` und `bash`, und das eingebaute Terminal von MoritzEdit Neo ist mit abgedeckt.
- Wer in Komet den klassischen Prompt gewählt hat, behält ihn überall.

Offene Fenster von Komet merken davon nichts; in neuen Shells gilt es sofort. Zsh und fish sind nicht betroffen: Dort bleibt es beim Prompt der ersten Shell.

## Eine Uhr, die ihre Zeit verloren hat

Ein Rechner mit leerer Uhrenbatterie startet mit einer Uhrzeit weit in der Vergangenheit. PinkStarOS fragt seine Nameserver verschlüsselt und prüft ihr Zertifikat, und es holt die Zeit von einem Server, der sich ausweist. Mit einer solchen Uhr gilt jedes Zertifikat als „noch nicht gültig“: Kein Name wird aufgelöst, und der Zeitdienst findet seine Server nie. Zu sehen war nur „das Internet geht nicht“.

Neu ist `orbit-clock-rescue` im Paket `orbit-netd`:

- Es verbindet sich mit den Nameservern und prüft ihr Zertifikat wie jedes andere Programm. Scheitert die Prüfung nur daran, dass die Uhr den Beginn der Gültigkeit noch nicht erreicht hat, und stimmt sonst alles (Kette bis zu einer Zertifizierungsstelle des Systems, Name, Besitz des Schlüssels), dann ist dieser Beginn sicher vorbei. Die Uhr wird dorthin vorgestellt.
- Von dort an antworten die Nameserver, und chrony holt die genaue Zeit. Im Versuch stand eine Maschine auf dem 1. Januar 2001; 25 Sekunden nach dem Lauf stimmte die Uhr.
- Die Uhr wird nie zurückgestellt und nur dann angefasst, wenn kein Nameserver sie so annimmt, wie sie ist. Ein gefälschtes Zertifikat bewegt nichts, ein altes echtes höchstens bis zu seinem eigenen Beginn.
- Es läuft einmal 45 Sekunden nach dem Start und jedes Mal, wenn NetworkManager eine Verbindung aufbaut, und endet sofort, wenn die Uhr schon gestellt ist. `orbit-clock-rescue --dry-run` zeigt, was es tun würde.

Dazu gehört eine Einstellung für chrony (`/etc/chrony/conf.d/pinkstaros.conf`, `nocerttimecheck 1`): Beim ersten Stellen der Uhr nach einem Start prüft chrony die Daten des Zertifikats der Zeitquelle nicht, wohl aber Kette und Name. Das Update startet chrony dafür einmal neu.

Nicht abgedeckt ist eine Uhr, die in der Zukunft steht: Dann sind die Zertifikate „abgelaufen“, und zurückgestellt wird nichts. Abhilfe von Hand: `sudo date -s "JJJJ-MM-TT HH:MM"`.
