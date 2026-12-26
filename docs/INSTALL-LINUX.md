# Install JellyBridge on Linux

JellyBridge is an open source Jellyfin desktop player under
[GPL-3.0-or-later](../LICENSE). Choose one installation method for your
x86-64 Linux desktop. Oddbench publishes the packages through the Snap Store,
Fedora COPR and [project repositories](https://github.com/oddbench-co/jellybridge/tree/linux-packages).
For individual files, visit [Download JellyBridge](https://jellybridge.oddbench.co/download#files)
and follow the [verification instructions](#direct-downloads) for your download.

## Snap Store

On systems with snapd, install the [stable snap](https://snapcraft.io/jellybridge).

```sh
sudo snap install jellybridge
```

## Fedora COPR

The [Oddbench COPR build](https://copr.fedorainfracloud.org/coprs/oddbench/jellybridge/)
uses Fedora's mpv and codecs. For playback with bundled codecs, use Flatpak,
the snap or the [project RPM](#fedora).

```sh
sudo dnf copr enable oddbench/jellybridge
sudo dnf install jellybridge
```

## Flatpak

Install for the current user and launch the app.

```sh
flatpak install --user --from https://raw.githubusercontent.com/oddbench-co/jellybridge/linux-packages/jellybridge.flatpakref
flatpak run co.oddbench.JellyBridge
```

The app comes from JellyBridge. Flatpak can also offer to install the
Freedesktop runtime from Flathub.

To browse the app in a software center with Flatpak support, add the
[JellyBridge repository](https://raw.githubusercontent.com/oddbench-co/jellybridge/linux-packages/jellybridge.flatpakrepo)
and refresh the catalog. You can check the listing in a terminal.

```sh
flatpak remote-add --user --if-not-exists jellybridge https://raw.githubusercontent.com/oddbench-co/jellybridge/linux-packages/jellybridge.flatpakrepo
flatpak update --user --appstream jellybridge
flatpak search JellyBridge
```

## Void Linux

Use the signed XBPS repository on **x86-64 glibc** systems. When XBPS
prompts to import the Oddbench RSA key, check that its fingerprint is
`84:8b:a3:42:0b:e6:df:03:88:61:25:79:74:87:23:e8`. Stop if it differs.
XBPS uses a separate key from the OpenPGP key below.

```sh
sudo mkdir -p /etc/xbps.d
echo 'repository=https://raw.githubusercontent.com/oddbench-co/jellybridge/linux-packages/xbps' | sudo tee /etc/xbps.d/20-jellybridge.conf
sudo xbps-install -S jellybridge
```

## Gentoo

The [project overlay](https://github.com/oddbench-co/jellybridge/tree/gentoo)
provides `media-video/jellybridge-bin` for amd64 glibc desktops. The
package uses the testing keyword `~amd64`. It needs X11 support in
libglvnd and libxkbcommon, including on systems that also use Wayland.

```sh
sudo mkdir -p /etc/portage/repos.conf
curl -fsSLo jellybridge.conf https://raw.githubusercontent.com/oddbench-co/jellybridge/gentoo/jellybridge.conf
sudo install -m 644 jellybridge.conf /etc/portage/repos.conf/jellybridge.conf
sudo emaint sync -r jellybridge
```

On stable systems, add `media-video/jellybridge-bin ~amd64` to
`/etc/portage/package.accept_keywords` or to a file inside it if it is
a directory. Then run `sudo emerge --ask media-video/jellybridge-bin`.

## Pacstall

On Ubuntu 22.04+, Debian 12+ or a compatible derivative, add the
[project's Pacstall repository](https://github.com/oddbench-co/jellybridge/tree/linux-packages/packages/jellybridge-deb).
Review the pacscript when prompted. It checks the SHA-256 of the DEB.

```sh
pacstall -A https://github.com/oddbench-co/jellybridge/tree/linux-packages @oddbench
pacstall -I jellybridge-deb@oddbench
```

## deb-get

With deb-get 0.5.0 or newer, add the
[Oddbench definition](https://github.com/oddbench-co/jellybridge/blob/deb-get/50-oddbench/packages/jellybridge)
on Ubuntu 22.04+, Debian 12+ or a compatible derivative. This sets up the
same signed APT repository as the manual instructions below. Use only one
of these methods.

```sh
echo 'https://raw.githubusercontent.com/oddbench-co/jellybridge/deb-get/50-oddbench' | sudo tee /etc/deb-get/50-oddbench.repo
sudo deb-get update --repos-only
sudo deb-get install jellybridge
```

## Zero Install

On a desktop with glibc 2.35 or later, run the signed feed without a
system-wide installation. On X11 you need the XKB bridge, such as
`libxkbcommon-x11-0` on Debian or Ubuntu. Trust the signing key for
`raw.githubusercontent.com` only if its fingerprint matches
`2D8F 7691 0788 C0A7 474C  CB31 E8FE 478A 04F7 5C39`.

```sh
0install run https://raw.githubusercontent.com/oddbench-co/jellybridge/linux-packages/0install/JellyBridge.xml
```

## Nix

On x86-64 NixOS with flakes enabled, use the project's
[Nix flake](https://github.com/oddbench-co/jellybridge/blob/linux-packages/flake.nix).

```sh
nix profile install github:oddbench-co/jellybridge/linux-packages
```

To try it without installing, use `nix run github:oddbench-co/jellybridge/linux-packages`.

## Homebrew on Linux

The [project tap](../Formula/jellybridge.rb) uses the portable release and
your desktop's graphics, audio and font libraries. It needs glibc 2.35 or
newer. On minimal X11 desktops, install the distribution's XKB support
for X11 as well, such as `libxkbcommon-x11-0` on Debian or Ubuntu.

```sh
brew tap oddbench-co/jellybridge https://github.com/oddbench-co/jellybridge.git
brew install oddbench-co/jellybridge/jellybridge
jellybridge
```

## Check the signing key for AppImage, APT, RPM and pacman

For the commands below, use a terminal with curl and GnuPG installed.
Download the public key in a temporary directory.

```sh
repo=https://raw.githubusercontent.com/oddbench-co/jellybridge/linux-packages
cd "$(mktemp -d)" || exit 1
curl -fsSLo jellybridge.asc "$repo/jellybridge.asc"
gpg --show-keys --fingerprint jellybridge.asc
```

Check that the primary fingerprint matches
`2D8F 7691 0788 C0A7 474C  CB31 E8FE 478A 04F7 5C39`.
If it differs, stop. In the same terminal, follow the instructions for
your distribution.

## AppImage

Use the [project AppImage](https://github.com/oddbench-co/jellybridge/tree/linux-packages/appimage)
on glibc 2.35 or later. This build bundles the X11 keyboard libraries
missing from some minimal desktops. After the signing key check above,
download and verify the image in the same directory.

```sh
curl -fsSLO "$repo/appimage/JellyBridge-x86_64.AppImage"
curl -fsSLO "$repo/appimage/SHA256SUMS.txt"
curl -fsSLO "$repo/appimage/SHA256SUMS.txt.asc"
gpg --dearmor --output jellybridge.gpg jellybridge.asc
gpgv --keyring ./jellybridge.gpg SHA256SUMS.txt.asc SHA256SUMS.txt &&
  sha256sum --check --ignore-missing SHA256SUMS.txt
```

After a good signature and `JellyBridge-x86_64.AppImage: OK`, copy it
to your home directory and run it. AppImageUpdate can use the matching
`.zsync` file for later updates.

```sh
install -Dm755 JellyBridge-x86_64.AppImage "$HOME/Applications/JellyBridge-x86_64.AppImage"
"$HOME/Applications/JellyBridge-x86_64.AppImage"
```

## Debian, Ubuntu and Mint

```sh
sudo install -d -m 755 /etc/apt/keyrings
sudo install -m 644 jellybridge.asc /etc/apt/keyrings/jellybridge.asc
curl -fsSLo jellybridge.sources "$repo/jellybridge.sources"
sudo install -m 644 jellybridge.sources /etc/apt/sources.list.d/jellybridge.sources
sudo apt update
sudo apt install jellybridge
```

## Fedora

```sh
sudo rpm --import jellybridge.asc
curl -fsSLo jellybridge.repo "$repo/jellybridge.repo"
sudo install -m 644 jellybridge.repo /etc/yum.repos.d/jellybridge.repo
sudo dnf install jellybridge
```

Check the same fingerprint if DNF prompts for the repository metadata key.

## openSUSE

```sh
sudo rpm --import jellybridge.asc
sudo zypper addrepo --refresh --gpgcheck "$repo/rpm/" jellybridge
sudo zypper refresh jellybridge
sudo zypper install jellybridge
```

## Arch Linux

The pacman package uses Arch's mpv. Check the key fingerprint above before
trusting this key in the system pacman keyring.

```sh
sudo pacman-key --add jellybridge.asc
sudo pacman-key --lsign-key 2D8F76910788C0A7474CCB31E8FE478A04F75C39
```

Add this section once at the end of `/etc/pacman.conf`.

```ini
[jellybridge]
SigLevel = Required DatabaseRequired
Server = https://raw.githubusercontent.com/oddbench-co/jellybridge/linux-packages/arch
```

Run `sudo pacman -Syu jellybridge`.

## Direct downloads

The [download page](https://jellybridge.oddbench.co/download#files) includes
packaging fixes published after the original v0.1.0 release. Use the
checksums that match where the file came from.

- For the updated AppImage, follow [AppImage](#appimage).
- For DEB, RPM and Arch revision 2, use [native package checksums](#native-package-checksums).
- For the Flatpak bundle, portable archive and original release assets,
  use [GitHub release checksums](#github-release-checksums).

### Native package checksums

Start with the [signing key check](#check-the-signing-key-for-appimage-apt-rpm-and-pacman).
Copy your downloaded package into the temporary directory with
`jellybridge.asc`. Keep the original file name. For revision 2 of 0.1.0,
run these commands in the same terminal.

```sh
sums=SHA256SUMS-0.1.0-2.txt
curl -fsSLO "$repo/$sums"
curl -fsSLO "$repo/$sums.asc"
gpg --dearmor --output jellybridge.gpg jellybridge.asc
gpgv --keyring ./jellybridge.gpg "$sums.asc" "$sums" &&
  sha256sum --check --ignore-missing "$sums"
```

Check for a good signature and an `OK` line naming your package before
following the [installation commands](https://jellybridge.oddbench.co/docs/installation).

### GitHub release checksums

The [releases page](https://github.com/oddbench-co/jellybridge/releases)
also has the AppImage, standalone Flatpak, snap, native packages, portable
archive, source archives and signed checksums. Download `SHA256SUMS.txt`,
`SHA256SUMS.txt.asc` and your chosen file. From the directory containing
those files and the verified public key, check the signature and the file.

```sh
gpg --dearmor --output jellybridge.gpg jellybridge.asc
gpgv --keyring ./jellybridge.gpg SHA256SUMS.txt.asc SHA256SUMS.txt &&
  sha256sum --check --ignore-missing SHA256SUMS.txt
```

Confirm that the file you chose appears with `OK` before installing.
