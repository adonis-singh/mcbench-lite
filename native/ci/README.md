# native/ci

This folder holds the source copies of the workflows. GitHub runs the files under `.github/workflows/` in `adonis-singh/mcbench-lite`. Keep the two copies in sync. Day-to-day checks run locally with `native/check.sh`.

| File | Started by | What it does | Secrets | Enabling it takes |
|---|---|---|---|---|
| `native.yml` | pull requests and pushes to `main` that touch `native/`, `core/` or `renderer/` | fmt, clippy, test and doc of the workspace and of the build child on the six runners | none | copying it |
| `candidate.yml` | every push to `main`, manual run on `main`, or a `trial-*` tag | builds the app and runs platform tests | none | both VM hosts online |
| `release.yml` | a `v*` tag or a manual run | promotes a successful candidate for the tagged commit to a draft. On `main` a manual run only checks the handoff | `MINISIGN_KEY`, `REPO_GPG_KEY` | release environment restricted to version tags |
| `pages.yml` | a release being published, or by hand with a tag | deploys the `site` artifact of the release workflow's successful run for that tag to GitHub Pages | none | Pages set to deploy from GitHub Actions |
| `publish-aur.yml` | by hand only, with a published release's tag | pushes `PKGBUILD` and `.SRCINFO` from that run's `aur` artifact to `ssh://aur@aur.archlinux.org/mcbench-lite-bin.git`, after checking the AUR's Ed25519 host key against its published fingerprint | `AUR_SSH_KEY` | an AUR account and the secret |

## Build and promote

Push the version bump, release notes and any changed locks to public `main`. The owner’s push starts `candidate.yml`. The MacBook Air and workhorse poll for queued candidate jobs every 30 seconds. Each job gets a disposable VM and a runner label specific to the run and attempt. The Mac builds and tests the Apple silicon archive. Workhorse builds SwiftShader and Linux x86_64. Keep both machines awake and online for those jobs. GitHub hosts the remaining jobs.

The Minecraft bundle, guest archives and SwiftShader use caches keyed by their build inputs. A miss runs the full recipe. The workflow checks the pinned hashes and sizes before use, extracts the WSL userland from the verified guest and checks the Linux build child's libraries. Mac and Windows also cache Cargo dependencies. Six Linux installation routes run on separate workers against copies of the same two staged versions. Both Mac installers and the Windows installer are tested before promotion.

Tag that exact commit `v<version>`. The release workflow waits for its candidate if necessary. Only successful owner runs on `main` in this repository qualify. If the run failed, rerun it before retrying the release. If artifacts expired, start a new candidate on the same main commit. A trial tag can exercise builds and tests with an unpublished sandbox lock and cannot be promoted.

The tag workflow downloads the two Linux payloads, tested Mac and Windows assets and feed tool from one run. It packages Linux with the release key, signs the repositories and update feed, and compares the Mac archives, their checksums and the Windows installer with the final release tar. Only the draft job has repository write access. Publishing remains a separate owner action. Run `release.yml` manually on `main` to check the downloads without using signing keys or creating a draft.

## The winget pull request

The release's `winget` artifact (and `release/winget/` in the `release` artifact) holds the three manifest files of `adonis-singh.mcbench-lite` for that version, whose installer addresses are the versioned release assets. After publishing the release, the owner forks `microsoft/winget-pkgs`, adds the three files under `manifests/a/adonis-singh/mcbench-lite/<version>/`, checks them with `winget validate --manifest <that folder>` on a Windows machine, and opens the pull request. Microsoft's checks then install the package from the release; a reviewer merges it.
