# Copyright 2026 Oddbench
# Distributed under the terms of the GNU General Public License v2

EAPI=8

inherit desktop xdg

DESCRIPTION="Native Jellyfin desktop player with embedded mpv"
HOMEPAGE="https://jellybridge.oddbench.co"
SRC_URI="https://github.com/oddbench-co/jellybridge/releases/download/v${PV}/jellybridge-${PV}-x86_64.tar.gz"
S="${WORKDIR}/jellybridge-${PV}-x86_64"

LICENSE="GPL-3+"
SLOT="0"
KEYWORDS="~amd64"

RDEPEND="
	dev-libs/fribidi
	dev-libs/wayland
	media-libs/alsa-lib
	media-libs/fontconfig
	media-libs/freetype
	media-libs/harfbuzz
	media-libs/lcms:2
	media-libs/libglvnd[X]
	media-libs/libpulse
	>=sys-libs/glibc-2.35
	virtual/zlib
	x11-libs/libdrm
	x11-libs/libX11
	x11-libs/libXcursor
	x11-libs/libXi
	x11-libs/libxkbcommon[X]
	x11-libs/libXrandr
	x11-themes/hicolor-icon-theme
"

QA_PREBUILT="opt/jellybridge/bin/jellybridge opt/jellybridge/lib/jellybridge/lib/*.so.*"

src_install() {
	# Keep the release's relative RUNPATH and its private mpv libraries together.
	into /opt/jellybridge
	dobin usr/bin/jellybridge
	exeinto /opt/jellybridge/lib/jellybridge/lib
	doexe usr/lib/jellybridge/lib/*.so.*
	dosym -r /opt/jellybridge/bin/jellybridge /usr/bin/jellybridge
	domenu usr/share/applications/co.oddbench.JellyBridge.desktop
	insinto /usr/share
	doins -r usr/share/icons usr/share/metainfo
	dodoc -r usr/share/doc/jellybridge/.
}
