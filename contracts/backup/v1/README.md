# Collie Barkup v1 Wire Contract

This directory defines the JSON schemas and canonical fixtures for Collie Barkup v1.

## Snapshot Members

Snapshot directories (`SignalBackups/signal-backup-<YYYY-MM-DD-HH-MM-SS>`) contain:

- Required members: `metadata`, `main`, `files`
- Optional member: `collie-settings` (bounded to 9 MiB / 9,437,184 bytes)

Member routes under `/v1/snapshots/{ts}`:

- `POST /v1/snapshots/{ts}`: create staging directory (`201`, `409` if already staged/finalized, `429` at concurrent stage cap, `507` if over quota)
- `DELETE /v1/snapshots/{ts}`: abort an incomplete staging directory and its member uploads (`204`, `404` if absent, `409` if already finalized; never deletes finalized snapshots)
- `PUT /v1/snapshots/{ts}/{member}`: upload `metadata`, `main`, `files`, or optional `collie-settings` (`204`, `413` if `collie-settings` exceeds 9 MiB or request exceeds 34 MiB)
- `POST /v1/snapshots/{ts}/uploads/{member}`: start a resumable member upload matching `snapshot-member-upload.schema.json` (`201`, `413` if `collie-settings` exceeds 9 MiB)
- `DELETE /v1/uploads/{id}`: abort an incomplete upload session (`204`, `404` if absent)
- `POST /v1/snapshots/{ts}/finalize`: validate required members (`metadata`, `main`, `files`), validate optional `collie-settings` if present, and publish atomically (`201` on publish, `200` on idempotent retry)
- `GET /v1/snapshots/{ts}/{member}`: stream finalized member with `Range` support (`200`/`206`/`416`, `404` when absent, including snapshots without `collie-settings`)
