#!/usr/bin/env python3
"""Offline Linux regression check for JellyBridge's embedded video renderer."""
import argparse
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
from urllib.parse import urlsplit, parse_qs

sys.dont_write_bytecode = True
import signals

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
ITEMS = {"sdr": "sdr", "dv": "dv", "hdr": "hdr", "blind": "dv",
         "again": "sdr", "broken": "broken", "recovery": "sdr"}


def build(work):
    # The binary crate has no library target. Mount a test in a disposable
    # copy using the real modules, manifests, build script and lockfile.
    app = work / "rust/app"
    app.mkdir(parents=True)
    for path in ["Cargo.toml", "Cargo.lock", "rust/app/Cargo.toml", "rust/app/build.rs"]:
        shutil.copy(ROOT / path, work / path)
    (app / "assets").symlink_to(ROOT / "rust/app/assets")
    shutil.copytree(ROOT / "rust/app/src", app / "src")
    shutil.copy(HERE / "probe.rs", app / "src")
    with (app / "src/main.rs").open("a") as entry:
        entry.write("\n#[cfg(test)] mod probe;\n")
    output = subprocess.check_output([
        ROOT / "scripts/cargo-env.sh", "test", "--offline", "--locked",
        "--manifest-path", work / "Cargo.toml", "--target-dir", ROOT / "target/colour-probe",
        "--no-run", "--bin", "jellybridge", "--message-format=json-render-diagnostics",
    ], env=dict(os.environ, CARGO_PROFILE_TEST_DEBUG="0"))
    binary, = [msg["executable"] for msg in map(json.loads, output.splitlines())
               if msg.get("executable") and msg["target"]["name"] == "jellybridge"]
    return binary


class Origin(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body, mime="application/json"):
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = urlsplit(self.path)
        if path.path.startswith("/Sessions/Playing"):
            return self.reply(b"{}")
        if path.path.startswith("/MediaSegments/") or path.path.endswith("/Similar"):
            return self.reply(b'{"Items":[]}')
        for item, data in self.server.fixtures.items():
            stream = dict(Index=0, Type="Video", Codec="hevc", BitDepth=10, Width=256, Height=128)
            if item in ("dv", "broken"):
                stream.update(VideoRange="HDR", VideoRangeType="DOVI", DvProfile=5,
                              DvBlSignalCompatibilityId=0, RpuPresentFlag=1, BlPresentFlag=1,
                              ElPresentFlag=0)
            elif item == "hdr":
                stream.update(VideoRange="HDR", VideoRangeType="HDR10",
                              ColorTransfer="smpte2084", ColorPrimaries="bt2020", ColorSpace="bt2020nc")
            elif item != "blind":
                stream.update(VideoRange="SDR", VideoRangeType="SDR")
            if path.path == f"/Users/test/Items/{item}":
                return self.reply(json.dumps(dict(Id=item, Type="Movie", Name=item,
                                                  MediaStreams=[stream])).encode())
            if path.path == f"/Items/{item}/PlaybackInfo":
                self.server.hits[item, "info"] += 1
                source = dict(Id=item, Container="mkv", SupportsDirectPlay=True, MediaStreams=[stream])
                return self.reply(json.dumps(dict(MediaSources=[source])).encode())
            if path.path == f"/Videos/{item}/stream" and parse_qs(path.query) == {
                    "static": ["true"], "mediaSourceId": [item]}:
                self.server.hits[item, "stream"] += 1
                return self.reply(data, "video/x-matroska")
        self.server.unexpected.append(self.path)
        self.send_error(404)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.do_GET()


def play(work, binary, env):
    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        server.hits, server.unexpected = Counter(), []
        server.fixtures = {item: (work / f"{kind}.mkv").read_bytes() for item, kind in ITEMS.items()}
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            env.update(JELLYBRIDGE_HWDEC="no", JELLYBRIDGE_MUTE="1",
                       JELLYBRIDGE_MPV_OPTIONS="gpu-hwdec-interop=no",
                       FIXTURE_PORT=str(server.server_port), FIXTURE_ITEMS=",".join(ITEMS))
            probe = subprocess.run([binary, "--exact", "probe::playback_colours", "--nocapture"],
                                   cwd=work, env=env, timeout=90, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, text=True)
            if probe.returncode:
                raise SystemExit(probe.stdout)
            for line in probe.stdout.splitlines():
                if "Offscreen GL:" in line or "libmpv loaded ms=" in line:
                    print(line)
        finally:
            server.shutdown()
    if server.unexpected:
        raise SystemExit(f"Unexpected requests: {server.unexpected}")
    return json.loads((work / "results.json").read_text()), server.hits


def difference(a, b):
    return max(abs(x - y) for left, right in zip(a, b, strict=True)
               for x, y in zip(left, right, strict=True))


def colours(kind, bars):
    if kind == "sdr":
        expected = [[round(255 * signals.sdr(v)) for v in rgb] for rgb in signals.BARS]
        delta = difference(bars, expected)
        if delta > 6:
            return f"SDR max channel error {delta} > 6"
        return
    # Different renderers can use different tone curves. Measure the rendered
    # neutral ramp, then compare the four coloured patches against its levels.
    neutral = [sum(rgb) / 3 for rgb in bars[:4]]
    black, dark, light, peak = neutral
    if any(max(rgb) - min(rgb) > 5 for rgb in bars[:4]):
        return "tinted grays"
    errors = []
    if not (black <= 8 and 10 <= dark <= 100 and dark + 60 <= light < peak and peak >= 220):
        errors.append("expected an SDR tone-mapped ramp")
    expected = [[light if value == 80 else dark for value in rgb] for rgb in signals.BARS[4:]]
    delta = difference(bars[4:], expected)
    limit = min(32, (light - dark) / 3)
    if delta > limit:
        errors.append(f"colour bar error {delta:.1f} > {limit:.1f}")
    return ", ".join(errors)


def verify_playback(results, hits):
    if [r["id"] for r in results] != list(ITEMS):
        raise SystemExit("Missing or reordered results")
    errors = []
    for row in results:
        item, loads, frames, error = (row[k] for k in ("id", "loads", "frames", "error"))
        frames = [signals.order(ITEMS[item], bars) for bars in frames]
        info, streams = hits[item, "info"], hits[item, "stream"]
        print(f"{item:<9} info={info} streams={streams} loads={loads} "
              f"frames={len(frames)} RGB={frames[-1] if frames else None}")
        if max(info, streams, loads) > 2:
            errors.append(f"{item}: repeated fallback")
        if item == "broken" and error and info and streams:
            # Explicit refusal is safe when the RPU is gone. The previous
            # SDR picture can be blitted again at FileLoaded.
            print(f"  refused damaged input: {error}")
            if all(max(map(max, f)) <= 8 or not colours("sdr", signals.order("sdr", f))
                   for f in frames):
                continue
        if error or min(info, streams, loads) < 1 or len(frames) < 4:
            errors.append(f"{item}: playback failed ({error or 'insufficient evidence'})")
            continue
        for bars in frames[-3:]:
            failure = colours(ITEMS[item], bars)
            if failure:
                errors.append(f"{item}: {failure}")
                break
    if errors:
        raise SystemExit("FAILED\n" + "\n".join(errors))
    print("PASS: JellyBridge rendered the SDR, HDR10 and Profile 5 sequence on the SDR surface.")


def reference(work, env):
    # This is an independent fixture sanity check, never a JellyBridge pass.
    (work / "grab.lua").write_text("""
mp.register_event("playback-restart", function()
    mp.add_timeout(0.1, function()
        mp.commandv("screenshot-to-file", os.getenv("GRAB_FILE"), "window")
        mp.commandv("quit")
    end)
end)
""")
    bars = {}
    for kind in ("dv", "hdr", "broken"):
        image = work / f"{kind}.png"
        subprocess.run([
            "xvfb-run", "-a", "-s", "-screen 0 640x480x24 -nolisten tcp",
            "mpv", "--no-config", "--no-audio", "--no-osc", "--no-input-default-bindings",
            "--vo=gpu-next", "--gpu-api=opengl", "--gpu-context=x11egl", "--gpu-sw",
            "--hwdec=no", "--gpu-hwdec-interop=no", "--target-trc=bt.1886",
            "--target-prim=bt.709", "--hdr-compute-peak=no", "--target-peak=100",
            "--script=grab.lua", "--msg-level=all=error", f"{kind}.mkv",
        ], env=dict(env, GRAB_FILE=image), cwd=work, check=True, timeout=20)
        rgb = subprocess.check_output([
            "ffmpeg", "-v", "error", "-i", image, "-pix_fmt", "rgb24", "-f", "rawvideo", "-",
        ], timeout=15)
        if len(rgb) != 256 * 128 * 3:
            raise SystemExit("Reference window size changed")
        row = rgb[256*64*3:256*65*3]
        bars[kind] = signals.order(kind, [list(row[x*3:x*3+3]) for x in range(16, 256, 32)])
        print(f"gpu-next {kind}: {bars[kind]}")
    delta = difference(bars["dv"], bars["hdr"])
    if (delta > 8 or colours("dv", bars["dv"]) or colours("hdr", bars["hdr"])
            or not colours("broken", bars["broken"])):
        raise SystemExit("Reference failed to distinguish the matched signals and damaged input")
    print(f"Reference only: Profile 5 vs HDR10 max RGB difference {delta}. JellyBridge was not run.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference-only", action="store_true",
                        help="validate signals separately using mpv gpu-next under Xvfb")
    args = parser.parse_args()
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as directory:
        work = Path(directory)
        signals.generate(work)
        vendor = work / "mesa.json"
        vendor.write_text(json.dumps({"file_format_version": "1.0.0",
                                      "ICD": {"library_path": "libEGL_mesa.so.0"}}))
        env = dict(HOME=work, TMPDIR=work, PATH=os.environ["PATH"], NO_PROXY="*",
                   XDG_CONFIG_HOME=work / "config", XDG_CACHE_HOME=work / "cache",
                   __EGL_VENDOR_LIBRARY_FILENAMES=vendor,
                   LIBGL_ALWAYS_SOFTWARE="1", GALLIUM_DRIVER="llvmpipe")
        if args.reference_only:
            reference(work, env)
        else:
            verify_playback(*play(work, build(work), env))


if __name__ == "__main__":
    main()
