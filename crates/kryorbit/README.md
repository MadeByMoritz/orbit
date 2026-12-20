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

TOTP is a local check at unlock. Its seed and replay counter are inside the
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
the key. The value is absent from arguments and environment. Ordinary
launches receive nothing from Kryorbit. Re-check the executable after an
update before saving a new binding. Unlinking or deleting cannot recall
previously delivered data. Rotate the key at its source if necessary.

The System keyrings page requests collection lock or unlock via the session
Secret Service. Its own prompts remain authoritative. Kryorbit does not
import secrets, take over the service or enforce access policies on other
clients. Locking this window leaves system keyrings in their existing state.
