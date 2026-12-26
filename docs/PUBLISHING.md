# Publishing to the Linux stores

See [Install JellyBridge on Linux](INSTALL-LINUX.md) for working installation
commands and [Releasing JellyBridge](RELEASING.md) for the release process.

## Signed Linux repositories

The independent `linux-packages` branch contains the public key, client
configuration and signed x86-64 repositories served by raw.githubusercontent.com.
Keep the OpenPGP and XBPS private signing keys on the maintainer's machine,
outside all checkouts. The GitHub Actions store jobs cannot update these
repositories.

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
- For Void Linux, run `scripts/package-linux.sh xbps` and copy the new
  `.xbps` into `xbps/`. From there, run `xbps-rindex -a <package>`,
  `xbps-rindex --privkey "$key" --sign --signedby "Oddbench <support@oddbench.co>" .`
  and `xbps-rindex --privkey "$key" --sign-pkg <package>`. XBPS uses a
  dedicated RSA key. Publish the package, its `.sig2` and `x86_64-repodata`.
  Check the key fingerprint and install with a clean glibc Void client.
- For Zero Install, add a version to `0install/JellyBridge.xml` with the
  signed release tarball's size and digest. Run
  `0install digest --algorithm=sha256new <archive> <top-level-directory>`
  to compute the digest after extraction. Replace the feed's trailing
  Base64 signature with a fresh detached OpenPGP signature of the XML,
  keep the public key alongside it and test with `0install run`.
- For Pacstall, update `packages/jellybridge-deb/jellybridge-deb.pacscript`
  to match the signed DEB and SHA-256. Regenerate `.SRCINFO` and the matching
  entry in `srclist`. The [upstream submission](https://github.com/pacstall/pacstall-programs/pull/9805)
  is separate from the project repository.

Verify signatures, test installs, then push the indexes and packages in one
commit. Verify again from clean clients using the public URLs. Use the same
signed RPM and pacman package for the GitHub release. Sign the checksum list
after all release files are in place.

## Package definitions on separate branches

- The [deb-get branch](https://github.com/oddbench-co/jellybridge/tree/deb-get)
  contains `50-oddbench/manifest` and `50-oddbench/packages/jellybridge`.
  Keep the directory name in sync with the client configuration. Deb-get
  downloads the whole GitHub branch archive on every refresh. The definition
  uses the signed APT repository and needs no per-version update.
- The [Gentoo branch](https://github.com/oddbench-co/jellybridge/tree/gentoo)
  is a Portage overlay. Rename the ebuild under `media-video/jellybridge-bin`
  for the new version. Regenerate its `Manifest` from the verified release
  tarball with `ebuild <file> manifest`, then test dependency resolution,
  `ebuild <file> clean package` and a sync from the published overlay.

## Other channels

The following are packaging targets. Store publication depends on account
access and review. A successful build alone does not establish a listing.

| Channel | Users run | What they get | Fed by |
| --- | --- | --- | --- |
| Snap Store | `sudo snap install jellybridge` | the portable bundle (bundled LGPL libmpv) in a strict snap | `publish.yml` → Snap Store, stable channel |
| AUR `jellybridge` | `yay -S jellybridge` | built from source against Arch's mpv | `publish.yml` → `scripts/aur.sh` |
| AUR `jellybridge-bin` | `yay -S jellybridge-bin` | the portable bundle, installs in seconds | same |
| Fedora COPR | `sudo dnf copr enable oddbench/jellybridge && sudo dnf install jellybridge` | built from source against Fedora's mpv | `publish.yml` → COPR build from the tagged spec |
| AppImage | [verify and run](INSTALL-LINUX.md#appimage) | portable bundle with X11 keyboard support | release assets and the project repository |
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

Store maintenance runs on GitHub-hosted runners in a separate private
repository. COPR supports unattended token rotation. Snapcraft needs a new
Ubuntu One authorization when the exported login expires. A maintainer can
approve the private renewal run from a phone. Both jobs verify the new
access before the next release.

The public workflow uses [a small helper](../scripts/store-access.py) to
read the current encrypted credential for its store. Only the publishing
command receives the decrypted value. Store output is suppressed in the
public log, including when a command fails. Use the store dashboard or
private maintenance workflow to investigate a failure.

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

The exported login is limited to JellyBridge, the stable channel and
the access, push, update and release permissions. Keep the Snapcraft
version used for renewal compatible with the pinned publishing image.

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
2. Configure access in the private maintenance workflow. Issuing another
   token on the COPR API page invalidates the current one.

The job checks the spec's name, version and license and the availability of
the vendored crates. It checks build permission with COPR, submits the spec
URL pinned to the release commit and waits for COPR to finish. COPR builds
the source RPM and binary packages. For a manual build from a local checkout,
run `scripts/copr.sh submit 0.1.0 /tmp/copr` on Fedora with the desired version.

## AppImage

The AppImage carries update information
(`gh-releases-zsync|oddbench-co|jellybridge|latest|JellyBridge-*-x86_64.AppImage.zsync`),
and `release.yml` publishes the matching `.zsync` file, so AppImageUpdate and
AppImageLauncher can fetch new releases as deltas.

The [AppImageHub submission](https://github.com/AppImage/appimage.github.io/pull/14567)
and [AM/AppMan request](https://github.com/ivan-hc/AM/issues/3222) refer to
the stable URL on `linux-packages`. For each version, also run
`JELLYBRIDGE_PKGREL=2 scripts/package-linux.sh appimage` to build
`JellyBridge-x86_64.AppImage` with a direct update URL. Copy the file
and its `.zsync` into `appimage/` on the package branch. Regenerate
`SHA256SUMS.txt` there and sign it as `SHA256SUMS.txt.asc`. Check startup
on a minimal X11 desktop without the system XKB bridge. Leave previous
GitHub release assets intact.

## Flathub

The project Flatpak remote is separate from Flathub. The
[Flathub requirements](https://docs.flathub.org/docs/for-app-authors/requirements)
require a human to write the manifest without AI assistance and submit the
pull request manually. Disclose AI assistance in the application itself
when submitting.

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

The `snap-store` and `fedora-copr` environments allow deployment from
`main` and release tags matching `v*`. Each environment has its own
read-only deploy key (`STORE_READ_KEY`), encryption key (`STORE_STATE_KEY`)
and remote name (`STORE_REMOTE`). Run the [verification check](#automatic-publishing)
after changing them. Do not copy these values into issues or release assets.

The optional AUR job reads the repository secret `AUR_SSH_PRIVATE_KEY`.
