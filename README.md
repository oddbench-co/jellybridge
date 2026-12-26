# JellyBridge Linux packages

This branch serves the signed x86-64 packages for JellyBridge, an open source
Jellyfin desktop client licensed under **GPL-3.0-or-later**.

See the [installation instructions](https://github.com/oddbench-co/jellybridge/blob/main/docs/INSTALL-LINUX.md)
for APT, DNF, Zypper, pacman and Flatpak. The [source code](https://github.com/oddbench-co/jellybridge/tree/main)
and [release downloads](https://github.com/oddbench-co/jellybridge/releases) are on GitHub.

The JellyBridge Linux Packages public key fingerprint is
`2D8F 7691 0788 C0A7 474C  CB31 E8FE 478A 04F7 5C39`.

## Nix

The included flake repackages the x86-64 release for NixOS. With flakes
enabled, run `nix run github:oddbench-co/jellybridge/linux-packages` or
install with `nix profile install github:oddbench-co/jellybridge/linux-packages`.
