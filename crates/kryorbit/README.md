# Kryorbit

Orbit Kit keyring manager for Linux. Start with `kryorbit` or the application menu.
The interface follows the Orbit language preference. The Debian package is
`kryorbit`. This first version has not had an independent security audit.

## Setup and recovery

Set a unique master passphrase of at least 15 characters. Choose optional
two-step verification before entering the password or enable it later. Scan
the locally generated QR code in a TOTP app, keep the separate one-use
recovery code offline and verify the current code. Do not share screenshots.
Using the recovery code with the password disables TOTP. Enroll again after
recovery. There is no master password reset. Back up the vault while closed.
Older copies remain accessible with the password they used at the time.

## Storage and limits

The private file is `$XDG_DATA_HOME/kryorbit/vault` (default
`~/.local/share/kryorbit/vault`). Version KRYORB01 uses libsodium Argon2id
(3 passes, 128 MiB) and XChaCha20-Poly1305. Each save generates a new 16-byte
salt and 24-byte nonce. The header is authenticated. Labels and bindings
are encrypted too. A private directory, advisory lock and atomic replacement
protect normal operations. The app asks again for the master password for
changes, disclosure, system keyring operations and key delivery.

TOTP is a local check at unlock and for protected actions. Its seed and replay counter are inside the
vault. Anyone with a copy and the master password can decrypt the file
offline. Local TOTP cannot stop file rollback, a compromised account,
screen capture, or a malicious recipient. Use disk encryption and a trusted
session. No integration with a remote authentication server is implied.

## Programs

Add a key with a name, secret and optional canonical absolute path to a
trusted, system-owned ELF program. Choose Launch in Kryorbit and explicitly
select whether to share. For a shared launch, the child receives
`KRYORBIT_FD` containing a decimal socket descriptor. Read the raw bytes
until EOF (maximum 1024), close immediately and wipe the buffer after use.
Mark the descriptor close-on-exec before starting other processes. Never log
the key. The value is absent from arguments and environment. Without an automatic grant, ordinary
launches receive nothing from Kryorbit. Re-check the executable after an
update before saving a new binding. Unlinking or deleting cannot recall
previously delivered data. Rotate the key at its source if necessary.

## Start ohne Abfrage

1. Chrome vollständig beenden. Unter „Schlüsselbunde der Sitzung“ den passenden
   Eintrag suchen. Der bisherige Dienst kann eine Entsperrung verlangen.
   Die App-Zuordnung stammt aus den Metadaten und kann fehlen.
2. „Kopieren …“ und „Google Chrome auswählen“ anklicken. Die Kopie mit dem
   Master-Passwort und gegebenenfalls einem aktuellen Einmalcode bestätigen.
   Das Original bleibt erhalten. Änderungen werden nicht synchronisiert.
3. Unter „Meine Schlüssel“ die Kopie öffnen und „Ohne Abfrage starten …“
   bestätigen. Nach einem Programmupdate die Bindung erneut prüfen.
4. Über das Orbit-Menü oder den zusätzlichen Kryorbit-Eintrag starten.
   Links, Desktop-Aktionen und laufende Browser umgehen diesen Startweg.
   Zum Widerrufen die App schließen und die Freigabe in Kryorbit entfernen.
   Bereits übermittelte Daten bleiben bei der App.

Für einen kopierten Schlüssel startet Kryorbit einen eigenen, nur lesbaren
Secret Service auf einem privaten D-Bus. Nur der gestartete Prozess erhält
den Wert. Der normale Sitzungsdienst bleibt für andere Programme aktiv.
Pro Programm ist eine automatische Zuordnung möglich. Chrome und Chromium
benötigen den passenden Eintrag mit dem Schema chrome_libsecret_os_crypt_password_v2.
Programme mit mehreren Schlüsseln, Schreibzugriff, Hilfsprozessen oder
Desktop-Portalen können auf diesem Startweg eingeschränkt sein.

Die automatische Freigabe speichert eine separate, mit systemd-creds --user
verschlüsselte Kopie. Sie funktioniert bei geschlossenem Tresor ohne TOTP.
Prozesse mit denselben Benutzerrechten können diese Kopie entschlüsseln.
Nur auf einem vertrauenswürdigen Konto aktivieren. Programmname und Pfad
sind in den Startdateien sichtbar. Die Freigabe schützt weder vor einem
kompromittierten Konto noch vor Zugriff über den ursprünglichen Dienst.
