#!/usr/bin/env bash
# Runs inside docker.io/library/ubuntu:22.04 (scripts/build-linux.sh).
# /src = the repository, /native = cache of sources and the built prefix.
set -euo pipefail

MPV=0.42.0
FFMPEG=8.1.3
DAV1D=1.5.4
LIBASS=0.17.5
LIBPLACEBO=7.387.0
LIBPLACEBO_COMMIT=275f7dea27924cdd34ab2e6c20e448b6bc4fab65
NVHEADERS=n13.0.19.0
DISPLAYINFO=0.2.0
LIBVA=2.24.1
LIBDRM=2.4.114
STAMP="mpv$MPV-ff$FFMPEG-dav1d$DAV1D-ass$LIBASS-pl$LIBPLACEBO-nv$NVHEADERS-di$DISPLAYINFO-va$LIBVA-drm$LIBDRM-r4"
PREFIX="/native/$STAMP/prefix"
SOURCES="/native/sources"
CHECKSUMS=/src/scripts/linux/native-sources.sha256
JOBS="$(nproc)"
export DEBIAN_FRONTEND=noninteractive

apt-get update -qq >/dev/null
apt-get install -y -qq --no-install-recommends \
    build-essential pkg-config curl ca-certificates xz-utils git nasm patchelf \
    python3-pip python3-jinja2 file imagemagick hwdata \
    libfreetype-dev libfribidi-dev libharfbuzz-dev libfontconfig-dev \
    libvulkan-dev glslang-dev spirv-tools libva-dev libdrm-dev libegl-dev libgl-dev liblcms2-dev zlib1g-dev \
    libpulse-dev libasound2-dev >/dev/null
# Ubuntu 22.04's meson is too old for mpv and libplacebo.
pip3 install -q --disable-pip-version-check 'meson==1.6.1' 'ninja==1.11.1.4' 2>/dev/null

export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig:$PREFIX/lib/x86_64-linux-gnu/pkgconfig:$PREFIX/share/pkgconfig"
export CFLAGS="-O2 -fPIC" CXXFLAGS="-O2 -fPIC"

fetch() { # url dest-name
    mkdir -p "$SOURCES"
    if [[ ! -s "$SOURCES/$2" ]]; then
        curl -fsSL --retry 3 -o "$SOURCES/$2.part" "$1"
        mv -f "$SOURCES/$2.part" "$SOURCES/$2"
    fi
    # Reject missing pins and mismatched downloads, including cache hits.
    (cd "$SOURCES"; awk -v file="$2" '$2 == file' "$CHECKSUMS" | sha256sum --strict -c -)
}

# Static libraries carry their own dependencies in Libs.private; mpv links
# them into one shared libmpv, so promote those to plain Libs/Requires.
promote_private() {
    for pc in "$PREFIX"/lib/pkgconfig/*.pc "$PREFIX"/lib/x86_64-linux-gnu/pkgconfig/*.pc; do
        [[ -f "$pc" ]] || continue
        python3 - "$pc" <<'PY'
import sys, re
path = sys.argv[1]
lines = open(path).read().splitlines()
fields = {}
for i, l in enumerate(lines):
    m = re.match(r'^(Libs|Libs\.private|Requires|Requires\.private):(.*)$', l)
    if m: fields[m.group(1)] = (i, m.group(2).strip())
for base in ('Libs', 'Requires'):
    if base + '.private' in fields:
        pi, pv = fields[base + '.private']
        if base in fields:
            bi, bv = fields[base]
            joiner = ', ' if base == 'Requires' and bv and pv else ' '
            lines[bi] = f'{base}: {bv}{joiner}{pv}'.rstrip()
        else:
            lines.append(f'{base}: {pv}')
        lines[pi] = f'{base}.private:'
open(path, 'w').write('\n'.join(lines) + '\n')
PY
    done
}

# Each native step runs once per $STAMP: a finished step leaves a marker, a
# failed one prints the end of its log.
step() { # name, then the command
    local name="$1"; shift
    [[ -e "/native/$STAMP/done/$name" ]] && return
    echo "  $name"
    mkdir -p "/native/$STAMP/done" "/native/$STAMP/logs"
    # An if/! condition on the subshell also disables errexit *inside*
    # each step. A failed verification must stop before unpacking/building.
    set +e
    (set -e; cd /native/work; "$@") > "/native/$STAMP/logs/$name.log" 2>&1
    local status=$?
    set -e
    if ((status != 0)); then
        echo "step $name failed:" >&2; tail -40 "/native/$STAMP/logs/$name.log" >&2; exit 1
    fi
    touch "/native/$STAMP/done/$name"
}

nvheaders() {
    fetch "https://github.com/FFmpeg/nv-codec-headers/archive/refs/tags/$NVHEADERS.tar.gz" "nv-$NVHEADERS.tar.gz"
    rm -rf "nv-codec-headers-$NVHEADERS" && tar xf "$SOURCES/nv-$NVHEADERS.tar.gz"
    make -C "nv-codec-headers-$NVHEADERS" PREFIX="$PREFIX" install
}

dav1d() {
    fetch "https://code.videolan.org/videolan/dav1d/-/archive/$DAV1D/dav1d-$DAV1D.tar.gz" "dav1d-$DAV1D.tar.gz"
    rm -rf "dav1d-$DAV1D" && tar xf "$SOURCES/dav1d-$DAV1D.tar.gz"
    meson setup "dav1d-$DAV1D/build" "dav1d-$DAV1D" --prefix="$PREFIX" --libdir=lib --buildtype=release \
        --default-library=static -Denable_tools=false -Denable_tests=false
    ninja -C "dav1d-$DAV1D/build" install
}

ffmpeg() {
    fetch "https://ffmpeg.org/releases/ffmpeg-$FFMPEG.tar.xz" "ffmpeg-$FFMPEG.tar.xz"
    rm -rf "ffmpeg-$FFMPEG" && tar xf "$SOURCES/ffmpeg-$FFMPEG.tar.xz"
    cd "ffmpeg-$FFMPEG"
    # LGPL only: no --enable-gpl / --enable-nonfree. Decoders, demuxers,
    # parsers and filters stay complete; encoders and muxers are not used by a
    # player. Hardware decoding through VA-API and NVDEC, both loaded from the
    # host's drivers at run time.
    ./configure --prefix="$PREFIX" --enable-static --disable-shared --enable-pic \
        --disable-programs --disable-doc --disable-avdevice --disable-autodetect \
        --disable-encoders --disable-muxers --enable-encoder=mjpeg,png --enable-muxer=image2 \
        --enable-libplacebo --enable-vulkan --enable-libdav1d --enable-zlib --enable-iconv --enable-vaapi --enable-libdrm \
        --enable-ffnvcodec --enable-nvdec --enable-cuvid \
        --extra-cflags="-I$PREFIX/include" --extra-ldflags="-L$PREFIX/lib"
    grep -qx "#define CONFIG_GPL 0" config.h
    grep -qx "#define CONFIG_NONFREE 0" config.h
    grep -qx "#define CONFIG_LIBPLACEBO_FILTER 1" config_components.h || return 1
    grep -qx "#define CONFIG_SIDEDATA_FILTER 1" config_components.h || return 1
    grep -qx "#define CONFIG_SETPTS_FILTER 1" config_components.h || return 1
    make -j"$JOBS" && make install
}

libass() {
    fetch "https://github.com/libass/libass/releases/download/$LIBASS/libass-$LIBASS.tar.xz" "libass-$LIBASS.tar.xz"
    rm -rf "libass-$LIBASS" && tar xf "$SOURCES/libass-$LIBASS.tar.xz"
    cd "libass-$LIBASS"
    ./configure --prefix="$PREFIX" --enable-static --disable-shared --with-pic
    make -j"$JOBS" && make install
}

# VA-API's loader is bundled (shared, next to libmpv) instead of taken from
# the host: some distributions keep it out of the default repositories (Ubuntu
# 22.04 ships it in universe, which its live session lacks). A newer libva
# loads older drivers, and the drivers themselves always come from the host,
# so the search path lists every distribution's driver folder.
libva() {
    fetch "https://github.com/intel/libva/archive/refs/tags/$LIBVA.tar.gz" "libva-$LIBVA.tar.gz"
    rm -rf "libva-$LIBVA" && tar xf "$SOURCES/libva-$LIBVA.tar.gz"
    meson setup "libva-$LIBVA/build" "libva-$LIBVA" --prefix="$PREFIX" --libdir=lib --buildtype=release \
        -Ddriverdir=/usr/lib/x86_64-linux-gnu/dri:/usr/lib64/dri:/usr/lib/dri:/usr/lib64/dri-freeworld:/usr/lib64/dri-nonfree:/usr/local/lib/dri \
        -Dwith_x11=no -Dwith_glx=no -Dwith_wayland=no -Denable_docs=false
    ninja -C "libva-$LIBVA/build" install
}

# mpv's DRM support (needed for VA-API through the render node) requires it.
displayinfo() {
    fetch "https://gitlab.freedesktop.org/emersion/libdisplay-info/-/archive/$DISPLAYINFO/libdisplay-info-$DISPLAYINFO.tar.gz" \
        "libdisplay-info-$DISPLAYINFO.tar.gz"
    rm -rf "libdisplay-info-$DISPLAYINFO" && tar xf "$SOURCES/libdisplay-info-$DISPLAYINFO.tar.gz"
    meson setup "libdisplay-info-$DISPLAYINFO/build" "libdisplay-info-$DISPLAYINFO" --prefix="$PREFIX" --libdir=lib \
        --buildtype=release --default-library=static
    ninja -C "libdisplay-info-$DISPLAYINFO/build" install
}

verify_libplacebo() {
    local repo="$SOURCES/libplacebo-$LIBPLACEBO"
    [[ "$(git -C "$repo" rev-parse HEAD)" == "$LIBPLACEBO_COMMIT" ]]
    [[ -z "$(git -C "$repo" status --porcelain --ignore-submodules=none)" ]]
    git -C "$repo" submodule status --recursive | awk '/^[^ ]/ { exit 1 }'
}

libplacebo() {
    [[ -d "$SOURCES/libplacebo-$LIBPLACEBO" ]] || git clone -q -c advice.detachedHead=false --depth 1 \
        --branch "v$LIBPLACEBO" --recurse-submodules --shallow-submodules \
        https://code.videolan.org/videolan/libplacebo.git "$SOURCES/libplacebo-$LIBPLACEBO"
    verify_libplacebo
    rm -rf libplacebo-build
    meson setup libplacebo-build "$SOURCES/libplacebo-$LIBPLACEBO" --prefix="$PREFIX" --libdir=lib --buildtype=release \
        --default-library=static -Dvulkan=enabled -Dvk-proc-addr=enabled -Dopengl=enabled -Dshaderc=disabled -Dglslang=enabled -Dprefer_static=true \
        -Dlcms=enabled -Ddemos=false -Dtests=false
    ninja -C libplacebo-build install
    grep -qx '#define PL_HAVE_DOVI 1' "$PREFIX/include/libplacebo/config.h"
    # FFmpeg's Vulkan filter needs recent headers. Use libplacebo's pinned
    # Vulkan-Headers submodule with the host loader and driver.
    cp -R "$SOURCES/libplacebo-$LIBPLACEBO/3rdparty/Vulkan-Headers/include/." "$PREFIX/include/"
    # FFmpeg and mpv are C linkers, glslang is C++ and the static SPIR-V
    # optimizer also references the core SPIR-V library.
    promote_private
    # FFmpeg's configure moves bare .a paths ahead of -lplacebo, breaking link order.
    sed -Ei 's@/usr/lib/x86_64-linux-gnu/lib([^ ]+)\.a@-l\1@g; /^Libs:/s/$/ -lstdc++ -lpthread -lm/; s/-lSPIRV-Tools -lSPIRV-Tools-opt/-lSPIRV-Tools-opt -lSPIRV-Tools/' "$PREFIX/lib/pkgconfig/libplacebo.pc"
}

# mpv 0.42 needs drmModeCreateDumbBuffer, missing from Jammy's libdrm.
# Link just the portable ioctl helpers into libmpv. No GPU drivers or
# replacement libdrm.so are installed. libva-drm still uses the host ABI.
libdrm() {
    fetch "https://dri.freedesktop.org/libdrm/libdrm-$LIBDRM.tar.xz" "libdrm-$LIBDRM.tar.xz"
    rm -rf "libdrm-$LIBDRM" && tar xf "$SOURCES/libdrm-$LIBDRM.tar.xz"
    cd "libdrm-$LIBDRM"
    meson setup build --prefix="$PREFIX" --libdir=lib --buildtype=release \
        --default-library=static --auto-features=disabled -Dtests=false
    ninja -C build install
    for file in xf86drm*.c; do
        sed -n '/Copyright/,/\*\//p' "$file"
    done > "$PREFIX/libdrm-copyright"
}

mpv() {
    promote_private
    fetch "https://github.com/mpv-player/mpv/archive/refs/tags/v$MPV.tar.gz" "mpv-$MPV.tar.gz"
    rm -rf "mpv-$MPV" mpv-build && tar xf "$SOURCES/mpv-$MPV.tar.gz"
    # Every optional feature off, then only what an embedded player needs:
    # the OpenGL render API with EGL (VA-API dmabuf import), VA-API through
    # the DRM render node (works under X11 and Wayland alike), CUDA/NVDEC,
    # PulseAudio (PipeWire serves it) and ALSA, and ICC profiles.
    meson setup mpv-build "mpv-$MPV" --prefix="$PREFIX" --libdir=lib --buildtype=release \
        --auto-features=disabled -Dlibmpv=true -Dcplayer=false -Dgpl=false -Dtests=false \
        -Dgl=enabled -Dplain-gl=enabled -Degl=enabled -Dvaapi=enabled -Dvaapi-drm=enabled -Ddrm=enabled \
        -Dcuda-hwaccel=enabled -Dcuda-interop=enabled -Dpulse=enabled -Dalsa=enabled \
        -Dlcms2=enabled -Diconv=enabled -Dzlib=enabled \
        -Dc_link_args="-Wl,--exclude-libs,ALL -Wl,-Bsymbolic"
    grep -qx '#define HAVE_GPL 0' mpv-build/config.h
    ninja -C mpv-build install
}

build_native() {
    mkdir -p /native/work "$PREFIX"
    step nvheaders nvheaders
    step libva libva
    step dav1d dav1d
    step libplacebo libplacebo
    step ffmpeg ffmpeg
    step libass libass
    step displayinfo displayinfo
    step libdrm libdrm
    step mpv mpv
}

echo "native libraries ($STAMP): finished steps are reused"
build_native

# The app, with the toolchain pinned in rust-toolchain.toml.
export PATH="/root/.cargo/bin:$PATH" RUSTUP_HOME=/root/.rustup CARGO_HOME=/root/.cargo
command -v rustup >/dev/null || curl -fsSL https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain none >/dev/null
cd /src
CARGO_TARGET_DIR=/src/target/linux/cargo cargo build --release --locked -p jellybridge-app 2>&1 \
    | sed -nE '/^(error|warning)|-->|Finished/p'
BIN=/src/target/linux/cargo/release/jellybridge
[[ -x "$BIN" ]]

BUNDLE=/src/target/linux/bundle
rm -rf "$BUNDLE" && mkdir -p "$BUNDLE/usr/bin" "$BUNDLE/usr/lib/jellybridge/lib"
install -m755 "$BIN" "$BUNDLE/usr/bin/jellybridge"
install -m644 "$(readlink -f "$PREFIX/lib/libmpv.so.2")" "$BUNDLE/usr/lib/jellybridge/lib/libmpv.so.2"
for lib in libva.so.2 libva-drm.so.2; do
    install -m644 "$(readlink -f "$PREFIX/lib/$lib")" "$BUNDLE/usr/lib/jellybridge/lib/$lib"
done
for lib in "$BUNDLE"/usr/lib/jellybridge/lib/*.so.*; do
    strip --strip-unneeded "$lib"
    # Each bundled library finds its siblings at runtime. The loader
    # expands $ORIGIN, so it must reach patchelf literally.
    # shellcheck disable=SC2016
    patchelf --set-rpath '$ORIGIN' "$lib"
    chmod 755 "$lib"
done
LINUX=/src/packaging/linux
install -Dm644 "$LINUX/co.oddbench.JellyBridge.desktop" "$BUNDLE/usr/share/applications/co.oddbench.JellyBridge.desktop"
install -Dm644 "$LINUX/co.oddbench.JellyBridge.metainfo.xml" "$BUNDLE/usr/share/metainfo/co.oddbench.JellyBridge.metainfo.xml"
for size in 32 48 64 128 256 512; do
    mkdir -p "$BUNDLE/usr/share/icons/hicolor/${size}x${size}/apps"
    convert /src/rust/app/assets/icon.png -resize "${size}x${size}" \
        "$BUNDLE/usr/share/icons/hicolor/${size}x${size}/apps/co.oddbench.JellyBridge.png"
done
install -Dm644 /src/LICENSE "$BUNDLE/usr/share/doc/jellybridge/LICENSE"
install -Dm644 /src/THIRD-PARTY-NOTICES.md "$BUNDLE/usr/share/doc/jellybridge/THIRD-PARTY-NOTICES.md"
printf 'mpv %s (LGPL, -Dgpl=false)\nFFmpeg %s (LGPL)\ndav1d %s\nlibass %s\nlibplacebo %s\nnv-codec-headers %s\n' \
    "$MPV" "$FFMPEG" "$DAV1D" "$LIBASS" "$LIBPLACEBO" "$NVHEADERS" > "$BUNDLE/usr/share/doc/jellybridge/native-libraries.txt"

# libplacebo statically links the Vulkan shader compiler and optimizer.
DOC="$BUNDLE/usr/share/doc/jellybridge"
for pkg in glslang-dev spirv-tools; do
    dpkg-query -W -f='${Package} ${Version}\n' "$pkg" >> "$DOC/native-libraries.txt"
    install -m644 "/usr/share/doc/$pkg/copyright" "$DOC/$pkg-copyright"
done
PL="$SOURCES/libplacebo-$LIBPLACEBO"
printf 'libdrm %s (core)\nlibva %s\nlibdisplay-info %s\n' "$LIBDRM" "$LIBVA" "$DISPLAYINFO" >> "$DOC/native-libraries.txt"
(cd "$SOURCES"; sha256sum --strict -c "$CHECKSUMS")
install -m644 "$CHECKSUMS" "$DOC/"
verify_libplacebo
{
    echo "libplacebo $LIBPLACEBO_COMMIT"
    git -C "$PL" submodule status --recursive
} > "$DOC/libplacebo-sources.txt"
install -m644 "$PREFIX/libdrm-copyright" "$DOC/"
install -m644 "$PL/3rdparty/fast_float/LICENSE-MIT" "$DOC/fast_float-LICENSE-MIT"
VKH="$PL/3rdparty/Vulkan-Headers"
install -m644 "$VKH/LICENSE.md" "$DOC/Vulkan-Headers-LICENSE.md"
install -m644 "$VKH/LICENSES/"*.txt "$DOC/"

# Evidence the policy asks for: what the bundle needs from the host, and the
# newest glibc symbol it uses.
REPORT=/src/target/linux/bundle-report
rm -rf "$REPORT" && mkdir -p "$REPORT"
for f in "$BUNDLE/usr/bin/jellybridge" "$BUNDLE"/usr/lib/jellybridge/lib/*.so.*; do
    name="$(basename "$f")"
    ldd -r "$f" > "$REPORT/$name.ldd.txt" 2>&1
    readelf -d "$f" > "$REPORT/$name.dynamic.txt"
    readelf --version-info "$f" > "$REPORT/$name.versions.txt"
    readelf -d "$f" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' > "$REPORT/$name.needed.txt"
done
objdump -T "$BUNDLE/usr/bin/jellybridge" "$BUNDLE"/usr/lib/jellybridge/lib/*.so.* \
    | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1 > "$REPORT/glibc-floor.txt"
echo "glibc floor: $(cat "$REPORT/glibc-floor.txt")"
echo "libmpv needs: $(tr '\n' ' ' < "$REPORT/libmpv.so.2.needed.txt")"
dpkg --compare-versions "$(sed 's/^GLIBC_//' "$REPORT/glibc-floor.txt")" le 2.35
python3 /src/scripts/linux/check-bundle.py "$BUNDLE" | tee "$REPORT/runtime.txt"
