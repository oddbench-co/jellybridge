#!/usr/bin/env python3
"""Check a staged or extracted portable Linux bundle without playing media."""
import ctypes as ct
import json
from pathlib import Path
import subprocess
import sys


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def check(bundle):
    usr = bundle.resolve(strict=True) / "usr"
    directory = usr / "lib/jellybridge/lib"
    names = {"libmpv.so.2", "libva.so.2", "libva-drm.so.2"}
    require({path.name for path in directory.iterdir()} == names, "Unexpected bundle contents")
    for path in [usr / "bin/jellybridge", *sorted(directory.iterdir())]:
        deps = subprocess.check_output(["ldd", "-r", path], text=True, stderr=subprocess.STDOUT)
        require("not found" not in deps and "undefined symbol" not in deps, deps)

    # Use an absolute path and inspect loader mappings. A system libmpv,
    # FFmpeg or libplacebo could otherwise make a broken package look good.
    mpv = ct.CDLL(str(directory / "libmpv.so.2"))
    maps = {Path(line.split(maxsplit=5)[5]) for line in Path("/proc/self/maps").read_text().splitlines()
            if " /" in line}
    for name in sorted(names):
        require((directory / name) in maps, f"Wrong library loaded for {name}")
        print(directory / name)
    for path in maps:
        require(not path.name.startswith(("libavcodec.", "libavfilter.", "libplacebo.")),
                f"Expected a static codec and filter stack, loaded {path}")

    doc = usr / "share/doc/jellybridge/native-libraries.txt"
    versions = {row[0]: row[1] for row in map(str.split, doc.read_text().splitlines())}
    mpv.mpv_client_api_version.restype = ct.c_ulong
    api = mpv.mpv_client_api_version()
    print(f"libmpv API {api >> 16}.{api & 65535}")
    mpv.mpv_get_property_string.argtypes = [ct.c_void_p, ct.c_char_p]
    mpv.mpv_set_option_string.argtypes = [ct.c_void_p, ct.c_char_p, ct.c_char_p]
    mpv.mpv_terminate_destroy.restype = mpv.mpv_free.restype = None
    mpv.mpv_create.restype = ct.c_void_p
    mpv.mpv_get_property_string.restype = ct.c_void_p
    handle = ct.c_void_p(mpv.mpv_create())
    require(handle, "mpv_create failed")

    def read(name):
        value = ct.c_void_p(mpv.mpv_get_property_string(handle, name.encode()))
        require(value, f"Missing {name}")
        try:
            return ct.string_at(value).decode()
        finally:
            mpv.mpv_free(value)

    try:
        require(mpv.mpv_set_option_string(handle, b"config", b"no") == 0, "could not disable config")
        require(mpv.mpv_initialize(handle) == 0, "mpv_initialize failed")
        for prop, name in [("mpv-version", "mpv"), ("ffmpeg-version", "FFmpeg"),
                           ("libplacebo-version", "libplacebo")]:
            version = read(prop)
            print(f"{prop} = {version}")
            require(version.removeprefix("mpv ").split()[0].removeprefix("v") == versions[name],
                    f"Expected {name} {versions[name]}")
        flags = read("mpv-configuration").split()
        for flag in ("-Dgpl=false", "-Dgl=enabled", "-Dvaapi-drm=enabled", "-Dcuda-hwaccel=enabled"):
            require(flag in flags, f"Missing build flag {flag}")
        drivers = {row["driver"] for row in json.loads(read("decoder-list"))}
        required = {"hevc", "h264", "vp9", "libdav1d", "aac", "ac3", "eac3", "dca", "truehd"}
        require(required <= drivers, f"Missing decoders {required - drivers}")
        print(f"Found {len(drivers)} decoder drivers including " + ", ".join(sorted(required)))
    finally:
        mpv.mpv_terminate_destroy(handle)


if __name__ == "__main__":
    check(Path(sys.argv[1]) if len(sys.argv) > 1 else Path("target/linux/bundle"))
