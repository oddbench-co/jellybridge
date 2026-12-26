# Publishing to the Linux stores

See [Install JellyBridge on Linux](INSTALL-LINUX.md) for working installation
commands and [Releasing JellyBridge](RELEASING.md) for the release process.

## Signed Linux repositories

The independent `linux-packages` branch contains the public key, client
configuration and signed x86-64 repositories served by raw.githubusercontent.com.
Only the maintainer's machine has the signing key. Keep it outside all
checkouts. The GitHub Actions store jobs cannot update these repositories.

Build from a clean checkout with `scripts/build-linux.sh` and
`scripts/package-linux.sh`. Update a separate checkout of the package branch
using the same key as the installation guide.

For a packaging-only update use, for example,
`JELLYBRIDGE_PKGREL=2 scripts/package-linux.sh deb rpm arch`. Keep the old
artifacts available for clients with cached indexes. Update the Nix flake's
DEB path on the package branch and run `nix flake check` and `nix build`.
When the upstream version changes, also update the URL, version and SHA-256
in `Formula/jellybridge.rb` on main and run `brew test jellybridge`.

- For APT, put the DEB in `apt/`, run `apt-ftparchive packages .` there and
  write `Packages` and `Packages.gz`. Create `Release` with
  `apt-ftparchive release .` in a temporary file outside that directory.
  Clear-sign it as `InRelease` and add a detached armored `Release.gpg`.
- Sign the RPM with `rpmsign --addsign` before copying it into `rpm/`.
  Run `createrepo_c --update rpm`, sign `rpm/repodata/repomd.xml` with an
  armored detached signature and put the public key beside it as `repomd.xml.key`.
- In `arch/`, sign the package with a binary detached signature. Run
  `repo-add --include-sigs -s -k "$fingerprint" jellybridge.db.tar.gz <package>`.
  Replace the generated symlinks for the database, file list and signatures
  with copies of their targets so raw GitHub URLs return the actual bytes.
- For Flatpak, import the standalone bundle using
  `flatpak build-import-bundle --gpg-sign="$fingerprint" flatpak <bundle>`,
  then `flatpak build-update-repo --gpg-sign="$fingerprint" --generate-static-deltas flatpak`.
  Keep the signed summary, refs, objects and deltas together.

Verify signatures, test installs, then push the indexes and packages in one
commit. Verify again from clean clients using the public URLs. Use the same
signed RPM and pacman package for the GitHub release. Sign the checksum list
after all release files are in place.

## Other channels

The following are packaging targets. Store publication depends on account
access and review. A successful build alone does not establish a listing.

| Channel | Users run | What they get | Fed by |
| --- | --- | --- | --- |
| Snap Store | `sudo snap install jellybridge` | the portable bundle (bundled LGPL libmpv) in a strict snap | `publish.yml` → Snap Store, stable channel |
| AUR `jellybridge` | `yay -S jellybridge` | built from source against Arch's mpv | `publish.yml` → `scripts/aur.sh` |
| AUR `jellybridge-bin` | `yay -S jellybridge-bin` | the portable bundle, installs in seconds | same |
| Fedora COPR | `sudo dnf copr enable oddbench/jellybridge && sudo dnf install jellybridge` | built from source against Fedora's mpv | `publish.yml` → COPR build from the tagged spec |
| AppImage | download, make executable | the portable bundle; updates itself with AppImageUpdate | `release.yml` (`.AppImage` + `.zsync`) |
| Flathub | `flatpak install flathub co.oddbench.JellyBridge` | built from source on Flathub's builders | a manifest you write and submit by hand (below) |

## Automatic publishing

Publishing a stable GitHub release runs [Publish](../.github/workflows/publish.yml).
The workflow accepts the latest public `vMAJOR.MINOR.PATCH` release. Drafts,
prereleases and tag pushes alone do not publish to either store. Use a
maintainer account to publish the release on GitHub. Events created by the
workflow's own `GITHUB_TOKEN` do not start another workflow.

The Snap Store and COPR jobs run independently. Missing credentials fail the
affected job. A rerun skips a version already on Snap's stable channel or
in the latest successful COPR build. AUR publication remains optional and
is skipped when its SSH key is absent.

After rotating credentials, run a read-only check from the repository root.
It checks both stores against the current release and skips the AUR.

```bash
gh workflow run publish.yml --ref main \
  -f tag="$(gh release view --json tagName --jq .tagName)" \
  -f channels=snap,copr -f verify_only=true
```

Manual runs default to verification. To retry a failed publication, choose
the affected channel under **Actions → Publish → Run workflow** on `main`
and uncheck **Check release files and store access without publishing**.
Automatic runs publish without this manual step.

Before tagging, update the following files. The Release workflow checks
their versions against `rust/app/Cargo.toml`.

| File | Field |
| --- | --- |
| `packaging/linux/co.oddbench.JellyBridge.metainfo.xml` | the first `<release version="…">` (also the snap's version and description) |
| `packaging/arch/PKGBUILD`, `packaging/arch/PKGBUILD-bin` | `pkgver` |
| `packaging/copr/jellybridge.spec` | `Version` (add a `%changelog` entry too) |

## Credential renewal

Two user timers on the maintainer's Linux desktop check the expiry dates
hourly. They run a separately installed copy of the renewal helper outside
the checkout. They need a running user session and a signed-in GitHub CLI
with permission to update the two environments and run **Publish**.

- COPR renewal starts 45 days before expiry. The helper uses the COPR token
  API, saves the replacement encrypted with `systemd-creds --user`, checks
  build permission and updates all three environment secrets. A pending
  replacement survives an interrupted GitHub update.
- Snap renewal starts 60 days before expiry. When Chromium is active the
  helper opens a tab in the current browser and selects Ubuntu SSO with Orca.
  Complete the sign-in in that tab if Ubuntu One requests it. The helper
  checks the account, permissions, stable channel and JellyBridge access
  before replacing the exported credential. It retries on a later day.

After each rotation, the helper runs **Publish** in verification mode for the
affected store. The desktop reports failures. The Monday
[expiry check](../.github/workflows/store-credentials.yml) independently
fails when either date is missing or within 21 days. It only reads the
repository variables `COPR_EXPIRES` and `SNAP_STORE_EXPIRES` (UTC dates in
`YYYY-MM-DD` format).

Check the timers and recent results on the configured desktop with

```bash
systemctl --user list-timers 'jellybridge-renew@*'
journalctl --user -u jellybridge-renew@copr -u jellybridge-renew@snap -n 20
```

The manual steps below are for recovery. Before replacing credentials by
hand, pause the relevant timer and resync its local state and GitHub expiry
date before restarting it. Generating a COPR token invalidates the old one.

## Snap Store

`snap/snapcraft.yaml` wraps `target/linux/bundle` (the output of
`scripts/build-linux.sh`), so the snap is the same binary and libmpv as the
.deb. `release.yml` builds it with `snapcore/action-build` and attaches
`jellybridge_<version>_amd64.snap` to the release; the publish job uploads
that file to the **stable** channel. Strict confinement with the GNOME
extension: `network`, `audio-playback`, `opengl`, `wayland`/`x11`,
`desktop` and `screen-inhibit-control` (so the screen stays on while a
video plays). No `home` access: the app streams from the server and keeps
its config and cache in its own snap directory.

The job checks the snap against `SHA256SUMS.txt` and verifies the name,
version, amd64 architecture and `GPL-3.0-or-later` license. It checks the
current stable version before uploading and confirms the version afterwards.

The registered snap uses a scoped login in the `snap-store` GitHub environment.
To rotate it, use Snapcraft 8.14.5 with Candid, matching the pinned Canonical
image in the workflow. Run these commands from the repository root on Linux
and complete the Ubuntu One sign-in in the browser.

```bash
(
  set -eu
  umask 077
  private=$(mktemp -d)
  trap 'rm -f "$private/login" && rmdir "$private"' EXIT
  SNAPCRAFT_STORE_AUTH=candid snapcraft export-login --snaps jellybridge --channels stable \
    --acls package_access,package_push,package_update,package_release \
    --expires "$(date -u -d '+1 year' +%FT%TZ)" "$private/login"
  gh secret set --env snap-store SNAPCRAFT_STORE_CREDENTIALS < "$private/login"
)
```

The first upload goes through the store's automatic review (interfaces used
are all auto-connected ones, so no manual review is expected). Later
releases appear in `snap refresh` within hours.

Building and testing without the store: `scripts/build-linux.sh && snapcraft
pack` on a machine with snapcraft (LXD builds), or
`scripts/package-linux.sh snap`, which builds in a container like the other
packages; then `sudo snap install --dangerous jellybridge_*.snap`. The VM
harness installs it the same way: `scripts/vm-test/run-guest.sh ubuntu-2404
snap` (see `docs/rust-port/platform-matrix.md`).

## AUR

Two packages, both maintained from this repository:

- `jellybridge` (`packaging/arch/PKGBUILD`): builds from the tag's source
  tarball with Arch's Rust and depends on Arch's `mpv`, which is current and
  has the full FFmpeg. `scripts/package-linux.sh arch` builds exactly this
  PKGBUILD from a tarball of the checked-out commit.
- `jellybridge-bin` (`packaging/arch/PKGBUILD-bin`): unpacks the release's
  `jellybridge-<version>-x86_64.tar.gz`, so it installs without compiling and
  brings its own libmpv.

`scripts/aur.sh prepare <version> <dir>` downloads both release files,
writes PKGBUILDs with their checksums and generates `.SRCINFO`;
`scripts/aur.sh push` commits them to `ssh://aur@aur.archlinux.org/<name>.git`
(the first push creates the package). The AUR host key is pinned in the
script. The publish job runs both in an Arch container.

One-time setup:

1. Create an account on https://aur.archlinux.org and add an SSH public key
   to it (My Account → SSH Public Key). Use a key made for this purpose:
   `ssh-keygen -t ed25519 -f aur -C aur@jellybridge -N ''`.
2. Add the private key (`aur`, the whole file) as the repository secret
   `AUR_SSH_PRIVATE_KEY`.

Pushing by hand from an Arch machine: `scripts/aur.sh prepare 0.1.0 /tmp/aur
&& scripts/aur.sh push 0.1.0 /tmp/aur`.

## Fedora COPR

`packaging/copr/jellybridge.spec` builds from source in COPR's chroots. COPR
builds without network, so the crates come from
`jellybridge-<version>-vendor.tar.xz`, which `release.yml` produces with
`scripts/vendor-crates.sh` and attaches to the release. The package depends
on Fedora's `mpv-libs`; Fedora's own FFmpeg (`ffmpeg-free`) does not decode
H.264 or HEVC, so the description tells users to swap in RPM Fusion's FFmpeg.
Users who want everything included can use the release .rpm, the snap or
the AppImage instead.

One-time setup:

1. Sign in to https://copr.fedorainfracloud.org with a Fedora account and
   create the project `jellybridge` (so it is `oddbench/jellybridge`; set the
   repository variable `COPR_PROJECT` if the owner differs). Enable the
   chroots `fedora-<current>-x86_64`, `fedora-<current-1>-x86_64` and
   `fedora-rawhide-x86_64`. Description and instructions can repeat the RPM
   Fusion note from the spec.
2. Copy the three values from the [COPR API page](https://copr.fedorainfracloud.org/api/)
   into the `fedora-copr` environment secrets `COPR_LOGIN`, `COPR_USERNAME`
   and `COPR_TOKEN`. Rotate them together before the expiry shown on the page.

The job checks the spec's name, version and license and the availability of
the vendored crates. It checks build permission with COPR, submits the spec
URL pinned to the release commit and waits for COPR to finish. COPR builds
the source RPM and binary packages. For a manual build from a local checkout,
run `scripts/copr.sh submit 0.1.0 /tmp/copr` on Fedora with the desired version.

## AppImage

The AppImage carries update information
(`gh-releases-zsync|oddbench-co|jellybridge|latest|JellyBridge-*-x86_64.AppImage.zsync`),
and `release.yml` publishes the matching `.zsync` file, so AppImageUpdate and
AppImageLauncher fetch new releases as deltas. The AppImage can also be
listed on https://appimage.github.io: fork `AppImage/appimage.github.io`, add
`data/JellyBridge` containing the repository URL, and open a pull request;
their bot tests the latest release's AppImage. Do this once the first
release is public.

## Flathub

Flathub is the one channel this repository does not feed automatically, and
the manifest is not in the tree. Flathub's policy, as of October 2026,
requires that manifests contain no AI-generated or AI-assisted content and
that no AI tool opens or automates a submission pull request; it also asks
that AI-assisted material in the application be disclosed in the submission.
So the manifest and the submission are yours to write. What it needs:

- The app id `co.oddbench.JellyBridge` is domain-based, so verification is a
  token at `https://oddbench.co/.well-known/org.flathub.VerifiedApps.txt`
  (or a `_flathub.oddbench.co` TXT record), from the Flathub developer portal
  after acceptance. The file is served by the `oddbench-website` repository.
- Runtime `org.freedesktop.Platform` at the latest version (26.08 at the time
  of writing) with the `org.freedesktop.Sdk.Extension.rust-stable` SDK
  extension; the toolchain file in the repository is ignored by the
  extension's cargo, and the crate needs Rust 1.98 or newer.
- Builds are offline: the crates are declared from `Cargo.lock` with
  `flatpak-cargo-generator.py` from `flatpak/flatpak-builder-tools`
  (`python3 flatpak-cargo-generator.py Cargo.lock -o cargo-sources.json`;
  there are no git dependencies, so it runs without network).
- libmpv has to be built from source in the manifest; the recipe that the
  release bundle uses (versions, LGPL configuration, the static FFmpeg, dav1d,
  libass and libplacebo) is `scripts/linux/build-in-container.sh`, and the
  Flathub manifests of `io.mpv.Mpv` and Celluloid show the same libraries as
  Flatpak modules. The app loads `libmpv.so.2` from the default library path,
  which includes `/app/lib`.
- Permissions the app needs: `--share=network`, `--share=ipc`,
  `--socket=wayland`, `--socket=fallback-x11`, `--socket=pulseaudio`,
  `--device=dri`; the idle inhibitor uses the portal
  (`org.freedesktop.portal.Inhibit`), which needs no extra permission.
- The metainfo and desktop file in `packaging/linux/` already carry what
  Flathub lists: screenshots, release notes, branding, OARS rating, links.
- Submission is a pull request to `flathub/flathub` against the `new-pr`
  branch containing the manifest, `cargo-sources.json` and `flathub.json`
  (with `"only-arches": ["x86_64"]` until an aarch64 build is tested), after
  `flatpak-builder-lint` passes.

## Not done yet, and why

- **Ubuntu PPA**: Launchpad builds need Debian source packages signed with a
  GPG key, vendored crates and a libmpv built inside the package (Ubuntu
  22.04's libmpv is too old). The project already provides a signed APT repository and a Flatpak remote.
- **openSUSE (OBS)**: the COPR spec could be built on the Open Build
  Service with `libmpv2` in place of `mpv-libs`; openSUSE's mpv also needs
  Packman for full codecs. The signed RPM repository works with Zypper.
- **Nixpkgs, Debian, Fedora proper**: distribution maintainers package from
  the source tarball; the vendor tarball and `packaging/` give them what
  they need. Worth starting once the release cadence is steady.

## Secrets

Under **Settings → Environments**, limit both store environments to the
`main` branch and tags matching `v*`. Each job reads only its own environment.
Use the [verification run](#automatic-publishing) after changing a secret.

| Secret | GitHub scope | Where it comes from |
| --- | --- | --- |
| `SNAPCRAFT_STORE_CREDENTIALS` | `snap-store` environment | `snapcraft export-login` |
| `AUR_SSH_PRIVATE_KEY` | Repository | the private key whose public half is in the AUR account |
| `COPR_LOGIN`, `COPR_USERNAME`, `COPR_TOKEN` | `fedora-copr` environment | https://copr.fedorainfracloud.org/api/ |
