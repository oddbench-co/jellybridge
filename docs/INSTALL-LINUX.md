# Install JellyBridge on Linux

JellyBridge is an open source Jellyfin desktop player under
[GPL-3.0-or-later](../LICENSE). These x86-64 packages come from
[Oddbench's signed repositories](https://github.com/oddbench-co/jellybridge/tree/linux-packages).
Choose one method. Future releases in that repository arrive with normal
package updates.

## Flatpak

Install for the current user and launch the app.

```sh
flatpak install --user --from https://raw.githubusercontent.com/oddbench-co/jellybridge/linux-packages/jellybridge.flatpakref
flatpak run co.oddbench.JellyBridge
```

The app comes from JellyBridge. Flatpak can also offer to install the
Freedesktop runtime from Flathub.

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

## Check the signing key for native packages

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

The [releases page](https://github.com/oddbench-co/jellybridge/releases)
also has the AppImage, standalone Flatpak, snap, native packages, portable
archive, source archives and signed checksums. Download `SHA256SUMS.txt`,
`SHA256SUMS.txt.asc` and your chosen file. From the directory containing
those files and the verified public key, check the signature and the file.

```sh
gpg --dearmor --output jellybridge.gpg jellybridge.asc
gpgv --keyring ./jellybridge.gpg SHA256SUMS.txt.asc SHA256SUMS.txt
sha256sum --check --ignore-missing SHA256SUMS.txt
```

Confirm that the file you chose appears with `OK` before installing.
