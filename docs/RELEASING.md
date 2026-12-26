# Releasing Collie Barkup

Before enabling releases, set up tag rules for `v*` in the repository. Restrict
creation to release maintainers and prevent updates and deletions, including by
those maintainers. Use separate rulesets so permission to create a tag does
not grant permission to move or delete one. The workflow runs from the tagged
commit, so its own checks cannot enforce who can start a release.

Tag a commit already merged into `main` with `v` followed by the exact version
in `Cargo.toml`. Lightweight and annotated tags both work. The Release workflow
checks ancestry before building and tests both native images before publishing.

On first publication, GHCR may create a private package. The release job stops
until an anonymous pull of the version tag returns the exact verified image
index. An authorized maintainer must review the package and set
`ghcr.io/0cwa/collie-barkup` to **Public** in its package settings. The workflow
does not change visibility.

After correcting visibility or a transient publication failure, open the
original Release run in Actions and choose **Re-run failed jobs** within 30 days
of the original run, while the native artifacts are retained. This reuses the
tested files. Re-running all jobs can rebuild images with different digests,
which the manifest job refuses to substitute for an existing version. If the
artifacts expire or digests conflict, investigate and cut a new version instead
of moving the tag or overwriting the published image.
