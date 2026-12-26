# JellyBridge for deb-get

This branch holds an external deb-get repository for the x86-64 Linux
build of [JellyBridge](https://github.com/oddbench-co/jellybridge), an
open source Jellyfin player licensed under GPL-3.0-or-later.

The package definition configures Oddbench's signed APT repository.
Deb-get downloads this branch on each refresh, so the binaries and
repository metadata live separately on the linux-packages branch.

See the [installation guide](https://github.com/oddbench-co/jellybridge/blob/main/docs/INSTALL-LINUX.md#deb-get).
