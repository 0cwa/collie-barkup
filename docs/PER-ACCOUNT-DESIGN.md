# Per-account backup isolation

`pair create --isolated` creates a fresh random server namespace and a one-use
bootstrap. Redeeming it issues a credential scoped to that namespace. Keep the
bootstrap and resulting pairing exclusively in the corresponding account's
encrypted storage; the server cannot enforce client storage isolation. Never
put pairings in shared preferences, logs, notifications, or a cover-visible
account list. Each account needs its own backup encryption keys as well.

All inventory, media, upload, snapshot, and prune operations using that
credential operate within its namespace. Namespaces do not share media, upload
sessions, retention or snapshot timestamps. Revoking a device credential does
not delete its backup or revoke another credential. The server operator can
issue another one-use bootstrap for the same namespace with `pair create
--restore-device <device-id>` even when that device is revoked. This command
requires access to the private server state. It does not expose a namespace
list to paired clients. The operator's `devices list` is administrative and
can reveal all pairings to the server operator.

Before shredding, retain the device ID, server location, and backup decryption
keys in a separately protected recovery copy. The server holds ciphertext and
credential hashes, and cannot reconstruct lost decryption keys. Protect the
recovery copy from a cover view. Redeeming a fresh bootstrap gives access to
existing ciphertext, but cannot recover data or keys that were never backed up.
Revoked credentials stay revoked; revoke all credentials for a namespace
individually if required.

Legacy pairings and `BARKUP_TOKEN` continue to use the original shared v1
namespace. They are not isolated accounts. There is no automatic migration;
clients must enroll an isolated pairing and upload a new backup. The static
credential does not grant API access to isolated namespaces. The private server
state and filesystem still reveal namespace counts to their operator.
`BARKUP_MAX_BYTES` applies separately to isolated namespaces; provision a
separate aggregate disk limit. Traffic timing, sizes, IP addresses, server
operator records, and OS artifacts can link activity: opaque namespace names
alone do not provide network or forensic unlinkability.
