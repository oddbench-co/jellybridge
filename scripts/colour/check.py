#!/usr/bin/env python3
"""Offline Linux regression check for JellyBridge's embedded video renderer."""
import argparse
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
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
        fault = self.server.fault
        if path.path == "/Videos/fallback/stream" and (
                fault in ("disconnect", "invalid", "dv404")
                or (fault == "retry403" and self.server.hits["fallback", "stream"])):
            self.server.hits["fallback", "stream"] += 1
            self.server.hits["fallback", "fault"] += 1
            if fault == "disconnect":
                self.close_connection = True
                return
            if fault == "invalid":
                return self.reply(b"invalid video", "video/x-matroska")
            return self.send_error(int(fault[-3:]))
        if fault and (path.path, fault) in (
                ("/Videos/fallback/stream", "dv403"), ("/Videos/fallback/stream", "hdr503"),
                ("/Users/Me", "policy503"), ("/System/Configuration/Encoding", "config403"),
                ("/Videos/fallback/main.m3u8", "playlist503"),
                ("/Videos/fallback/hls1/main/0.ts", "segment503")):
            if path.path.endswith("/stream"):
                self.server.hits["fallback", "stream"] += 1
            self.server.hits["fallback", "fault"] += 1
            return self.send_error(int(fault[-3:]))
        if path.path == "/Users/Me":
            allowed = self.server.current in ("disabled", "fallback", "unsafe")
            self.server.hits[self.server.current, "policy"] += 1
            return self.reply(json.dumps({"Policy": {"EnableVideoPlaybackTranscoding": allowed}}).encode())
        if path.path == "/System/Configuration/Encoding":
            enabled = self.server.current != "disabled"
            return self.reply(json.dumps({"EnableTonemapping": enabled}).encode())
        if path.path.startswith("/Sessions/Playing"):
            return self.reply(b"{}")
        if path.path.startswith("/MediaSegments/") or path.path.endswith("/Similar"):
            return self.reply(b'{"Items":[]}')
        for item, data in self.server.fixtures.items():
            stream = dict(Index=0, Type="Video", Codec="hevc", BitDepth=10, Width=256, Height=128)
            if item == "fallback" and fault in ("hdr503", "stale", "knownsdr"):
                stream.update(VideoRange="HDR", VideoRangeType="HDR10")
            elif item in ("dv", "broken", "fallback", "unsafe", "denied", "disabled"):
                stream.update(VideoRange="HDR", VideoRangeType="DOVI", DvProfile=5,
                              DvBlSignalCompatibilityId=0, RpuPresentFlag=1, BlPresentFlag=1,
                              ElPresentFlag=0)
                if fault == "mistag":
                    stream.update(VideoRangeType="DOVIWithHDR10", DvProfile=8,
                                  DvBlSignalCompatibilityId=1)
                if fault == "norpu" and self.server.hits[item, "info"]:
                    del stream["RpuPresentFlag"]
            elif item == "hdr":
                stream.update(VideoRange="HDR", VideoRangeType="HDR10",
                              ColorTransfer="smpte2084", ColorPrimaries="bt2020", ColorSpace="bt2020nc")
            elif item != "blind":
                stream.update(VideoRange="SDR", VideoRangeType="SDR")
            if path.path == f"/Users/test/Items/{item}":
                return self.reply(json.dumps(dict(Id=item, Type="Movie", Name=item,
                                                  MediaStreams=[stream])).encode())
            if path.path == f"/Items/{item}/PlaybackInfo":
                if item == "sdr" and getattr(self.server, "delay_next", False):
                    # Hold the replacement in PlaybackInfo while the previous
                    # end ticket is presented and the worker emits Ended.
                    time.sleep(0.28)
                self.server.current = item
                self.server.hits[item, "info"] += 1
                if fault == "negotiate503" and item == "fallback" and self.server.hits[item, "info"] == 2:
                    self.server.hits[item, "fault"] += 1
                    return self.send_error(503)
                source = dict(Id=item, Container="mkv", SupportsDirectPlay=True, MediaStreams=[stream])
                if self.server.hits[item, "info"] == 2 and item in ("fallback", "unsafe"):
                    body = self.post
                    if (body.get("MediaSourceId") != item or body.get("EnableDirectPlay") is not False
                            or body.get("EnableDirectStream") is not False
                            or body.get("AllowVideoStreamCopy") is not False
                            or body["DeviceProfile"]["TranscodingProfiles"][0]["VideoCodec"] != "h264"):
                        self.server.unexpected.append("unsafe transcode request")
                    url = (f"/videos/{item}/master.m3u8?MediaSourceId={item}&VideoCodec=h264"
                           "&allowVideoStreamCopy=false&SegmentContainer=ts&api_key=fixture")
                    source.update(SupportsDirectPlay=False, SupportsTranscoding=True, TranscodingUrl=url)
                return self.reply(json.dumps(dict(MediaSources=[source], PlaySessionId=f"play-{item}")).encode())
            if item in ("fallback", "unsafe") and path.path.startswith(f"/Videos/{item}/"):
                if not path.path.endswith("/stream"):
                    if ("api_key" in path.query or "fixture" not in self.headers.get("Authorization", "")):
                        self.server.unexpected.append("invalid playlist authentication")
                    if path.path.endswith("/main.m3u8"):
                        self.server.hits[item, "playlist"] += 1
                        return self.reply(b"#EXTM3U\n#EXTINF:1.0, nodesc\nhls1/main/0.ts?api_key=fixture"
                                          b"&runtimeTicks=0&actualSegmentLengthTicks=10000000\n#EXT-X-ENDLIST\n",
                                          "application/vnd.apple.mpegurl")
                    if path.path.endswith("/hls1/main/0.ts"):
                        self.server.hits[item, "segment"] += 1
                        return self.reply(self.server.segments[item], "video/mp2t")
            if path.path == f"/Videos/{item}/stream" and parse_qs(path.query) == {
                    "static": ["true"], "mediaSourceId": [item]}:
                self.server.hits[item, "stream"] += 1
                return self.reply(data, "video/x-matroska")
        self.server.unexpected.append(self.path)
        self.send_error(404)

    def do_DELETE(self):
        path = urlsplit(self.path)
        query = parse_qs(path.query)
        for item in ("fallback", "unsafe"):
            if (path.path == "/Videos/ActiveEncodings" and query.get("deviceId")
                    and query.get("playSessionId") == [f"play-{item}"]
                    and "fixture" in self.headers.get("Authorization", "")):
                self.server.hits[item, "stop"] += 1
                if self.server.fault == "stop503":
                    self.server.hits[item, "fault"] += 1
                    return self.send_error(503)
                return self.reply(b"{}")
        self.server.unexpected.append(self.path)
        self.send_error(404)

    def do_POST(self):
        self.post = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        self.do_GET()


def fallback_segments(work):
    # Simulate both a genuine SDR rendition and an unsafe server remux.
    for item, kind in (("fallback", "sdr"), ("unsafe", "hdr")):
        codec = (["-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "5",
                  "-x264-params", "colorprim=bt709:transfer=bt709:colormatrix=bt709"]
                 if kind == "sdr" else ["-c:v", "copy"])
        subprocess.run(["ffmpeg", "-v", "error", "-i", f"{kind}.mkv", *codec, f"{item}.ts"],
                       cwd=work, timeout=15, check=True)
    return {key: (work / f"{key}.ts").read_bytes() for key in ("fallback", "unsafe")}


def resize_stats(path, done, stats):
    # mpv's IPC socket is relative to the probe's private temporary home.
    # A final snapshot alone misses counts that reset when a filter reopens.
    with socket.socket(socket.AF_UNIX) as conn:
        while not done.is_set():
            try:
                conn.connect(str(path))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                done.wait(0.01)
        else:
            return
        try:
            for index, name in enumerate(stats):
                request = {"command": ["observe_property", index, name]}
                conn.sendall((json.dumps(request) + "\n").encode())
            with conn.makefile("rb") as stream:
                for line in stream:
                    msg = json.loads(line)
                    if msg.get("name") in stats and msg.get("data") is not None:
                        stats[msg["name"]].append(msg["data"])
        except ConnectionResetError:
            pass  # the test process exited


def check_resize_stats(stats, env):
    sizes = []
    for frame in stats["video-out-params"]:
        if frame.get("colormatrix") == "bt.709":
            size = (frame["w"], frame["h"])
            if not sizes or sizes[-1] != size:
                sizes.append(size)
    print("Converted sizes", sizes)
    native = [(3840, 2160)]
    scaled = [(2080, 1170)]
    if env["FIXTURE_RESIZE"] == "live":
        scaled += [(2304, 1296), (2080, 1170)]
    if "FIXTURE_NVIDIA" in env:
        expected = [native]
    elif "VK_DRIVER_FILES" in env:
        expected = [scaled]
    else:
        expected = [native, scaled]
    if sizes not in expected:
        raise SystemExit(f"Unexpected conversion sizes {sizes}, expected one of {expected}")
    sync = [abs(v) * 1000 for v in stats["avsync"]]
    if "null" not in stats["current-ao"] or len(sync) < 24:
        raise SystemExit("Missing audio timing samples")
    print(f"Peak A/V difference {max(sync):.1f} ms, last 20 samples {max(sync[-20:]):.1f} ms")
    if max(sync) > 150 or max(sync[-20:]) > 80:
        raise SystemExit("Playback lost sync during resize")
    for name in ("frame-drop-count", "decoder-frame-drop-count"):
        values = stats[name]
        if not values or max(values) != 0:
            raise SystemExit(f"{name}: expected zero throughout, observed {values}")


def play(work, binary, env, items, hwdec, *, fault=None, segments=None):
    env = env.copy()
    with ThreadingHTTPServer(("127.0.0.1", 0), Origin) as server:
        server.fault = fault
        server.delay_next = "FIXTURE_NEXT" in env
        server.hits, server.unexpected = Counter(), []
        server.fixtures = {item: (work / f"{kind}.mkv").read_bytes() for item, kind in items.items()}
        if "fallback" in items:
            server.segments = segments or fallback_segments(work)
            if fault not in ("dv403", "hdr503", "damaged", "dv404", "retry403",
                              "disconnect", "invalid", "knownsdr"):
                env["VK_DRIVER_FILES"] = env["VK_ICD_FILENAMES"] = str(work / "absent.json")
        threading.Thread(target=server.serve_forever, daemon=True).start()
        monitor = None
        try:
            env.update(JELLYBRIDGE_HWDEC=hwdec, JELLYBRIDGE_MUTE="1",
                       JELLYBRIDGE_MPV_OPTIONS="gpu-hwdec-interop=no",
                       FIXTURE_PORT=str(server.server_port), FIXTURE_ITEMS=",".join(items))
            (work / "results.json").unlink(missing_ok=True)
            if "FIXTURE_RESIZE" in env:
                env["JELLYBRIDGE_MPV_OPTIONS"] += ",input-ipc-server=stats.sock"
                (work / "stats.sock").unlink(missing_ok=True)
                done = threading.Event()
                stats = {k: [] for k in ("current-ao", "avsync", "frame-drop-count", "decoder-frame-drop-count", "video-out-params")}
                monitor = threading.Thread(target=resize_stats, args=(work / "stats.sock", done, stats), daemon=True)
                monitor.start()
            probe = subprocess.run([binary, "--exact", "probe::playback_colours", "--nocapture"],
                                   cwd=work, env=env, timeout=90, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, text=True)
            if probe.returncode or "no final swap from window before render timeout" in probe.stdout:
                raise SystemExit(probe.stdout)
            for line in probe.stdout.splitlines():
                if any(label in line for label in ("Offscreen GL:", "libmpv loaded ms=", "checking decoded", "Mapped libmpv:")):
                    print(line)
        finally:
            if monitor:
                done.set()
                monitor.join(timeout=2)
            server.shutdown()
    if monitor:
        check_resize_stats(stats, env)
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


def verify_sequence(work, binary, env, hwdec, items, *, numbered=False, viewport_count=0):
    results, hits = play(work, binary, env, items, hwdec)
    if [row["id"] for row in results] != list(items):
        raise SystemExit("Missing or reordered results")
    errors = []
    for row in results:
        item, frames = row["id"], row["frames"]
        kind = items[item]
        if (row["error"] or row["loads"] != 1 or not row["ended"] or len(frames) < 4
                or hits[item, "info"] != 1 or hits[item, "stream"] != (2 if kind == "dv" else 1)):
            errors.append(f"{item}: unexpected playback or retries ({row['error']}, {hits})")
        bad = [i for i, bars in enumerate(frames) if colours(kind, signals.order(kind, bars))]
        if bad:
            errors.append(f"{item}: wrong colour on draws {bad}")
        print(f"{item}: {len(frames)} draws, {len(bad)} wrong colours, ended={row['ended']}")
        if numbered:
            stamps = row["stamps"]
            # Redrawing the current picture on resize or pause is valid.
            unique = [n for i, (_, n, _) in enumerate(stamps) if i == 0 or n != stamps[i-1][1]]
            if unique != list(range(signals.NUMBERED_FRAMES)):
                errors.append(f"{item}: missing or out-of-order pictures {unique}")
            times = [ms for i, (ms, n, _) in enumerate(stamps) if i == 0 or n != stamps[i-1][1]]
            gap = max((b - a for a, b in zip(times, times[1:])), default=0)
            steps = sorted({step for _, _, step in stamps})
            print(f"{item}: {len(unique)} distinct pictures, max gap {gap} ms, viewport steps {steps}")
            if viewport_count and (steps != list(range(viewport_count)) or gap > 150):
                errors.append(f"{item}: missed a resize or stalled")
    if errors:
        raise SystemExit("FAILED\n" + "\n".join(errors))
    print("PASS: direct playback, correct colours on every sampled draw and expected presentation.")


def verify_fallback(results, hits):
    if [r["id"] for r in results] != ["denied", "disabled", "fallback", "unsafe", "recovery"]:
        raise SystemExit("Missing fallback results")
    for row in results:
        item, loads, frames, error = (row[k] for k in ("id", "loads", "frames", "error"))
        print(f"{item}: loads={loads} frames={len(frames)} error={error}")
        if hits[item, "info"] != (2 if item in ("fallback", "unsafe") else 1):
            raise SystemExit(f"{item}: incorrect negotiation count")
        if item in ("fallback", "unsafe") and (hits[item, "playlist"] != 1 or not hits[item, "segment"]):
            raise SystemExit(f"{item}: expected proxied HLS")
        if hits[item, "stop"] != int(item in ("fallback", "unsafe")):
            raise SystemExit(f"{item}: incorrect transcode cleanup")
        if item in ("denied", "disabled", "unsafe"):
            if not error or "SDR" not in error or loads or frames:
                raise SystemExit(f"{item}: unsafe frame or missing refusal")
        elif error or loads != 1 or len(frames) < 4 or any(
                colours("sdr", signals.order("sdr", bars)) for bars in frames[-3:]):
            raise SystemExit(f"{item}: expected correct SDR playback")
    print("PASS: missing Vulkan, denied or disabled fallback, authorized HLS, unsafe remux and SDR recovery.")


def verify_failures(work, binary, env, hwdec):
    segments = fallback_segments(work)
    # A server that missed the RPU can label unconverted IPT pixels BT.709.
    # Generate that negative control independently of any real Jellyfin encoder.
    subprocess.run(["ffmpeg", "-v", "error", "-i", "broken.mkv", "-c:v", "libx264",
                    "-pix_fmt", "yuv420p", "-crf", "5", "-x264-params",
                    "colorprim=bt709:transfer=bt709:colormatrix=bt709", "wrong.ts"],
                   cwd=work, timeout=15, check=True)
    wrong = {"fallback": (work / "wrong.ts").read_bytes()}
    errors = []
    for fault in ("dv403", "hdr503", "damaged", "stale", "policy503", "config403",
                  "negotiate503", "playlist503", "segment503", "stop503"):
        kind = {"hdr503": "hdr", "damaged": "broken"}.get(fault, "dv")
        contradiction = fault in ("damaged", "stale")
        items = {"fallback": kind, "recovery": "sdr"}
        results, hits = play(work, binary, env, items, hwdec, fault=fault,
                             segments=wrong if contradiction else segments)
        if [r["id"] for r in results] != list(items):
            raise SystemExit(f"{fault}: missing results")
        first, recovery = results
        info, streams, playlist, stop, injected = (
            hits["fallback", key] for key in ("info", "stream", "playlist", "stop", "fault"))
        print(f"{fault}: info={info} streams={streams} playlist={playlist} stop={stop} "
              f"faults={injected} loads={first['loads']} frames={len(first['frames'])}")
        if not contradiction and injected != 1:
            errors.append(f"{fault}: expected one failed request, saw {injected}")
        if not 1 <= info <= 2 or streams > 3 or playlist > 1 or stop > 1:
            errors.append(f"{fault}: unexpected negotiation or retries")
        if contradiction and (not streams or playlist):
            errors.append(f"{fault}: must inspect source and refuse unsafe HLS")
        if fault in ("dv403", "hdr503", "policy503", "config403") and info != 1:
            errors.append(f"{fault}: unexpected transcode request")
        if fault in ("segment503", "stop503") and stop != 1:
            errors.append(f"{fault}: expected one transcode cleanup")
        if fault != "stop503" and (first["loads"] or first["frames"] or not first["error"]):
            bars = first["frames"][-1] if first["frames"] else None
            errors.append(f"{fault}: expected refusal before playback, RGB={bars}")
        for row in (results if fault == "stop503" else [recovery]):
            if row["error"] or row["loads"] != 1 or len(row["frames"]) < 4 or any(
                    colours("sdr", signals.order("sdr", bars)) for bars in row["frames"][-3:]):
                errors.append(f"{fault}: failed SDR playback for {row['id']}")
    # Even plausible H.264 SDR must have actual decoded colour information.
    subprocess.run(["ffmpeg", "-v", "error", "-i", "fallback.ts", "-c", "copy", "-bsf:v",
                    "h264_metadata=colour_primaries=2:transfer_characteristics=2:matrix_coefficients=2",
                    "unknown.ts"], cwd=work, timeout=15, check=True)
    unknown = {"fallback": (work / "unknown.ts").read_bytes()}
    # When a failing video filter leaves playable audio, mpv can restart
    # without a video track instead of reporting MPV_ERROR_NOTHING_TO_PLAY.
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo",
                    "-t", "1", "-c:a", "aac", "silent.m4a"], cwd=work, timeout=15, check=True)
    for kind in ("dv", "broken"):
        fault = f"{kind}-audio"
        subprocess.run(["mkvmerge", "-q", "-o", f"{fault}.mkv", f"{kind}.mkv", "silent.m4a"],
                       cwd=work, timeout=15, check=True)
    for fault in ("mistag", "norpu", "dv404", "disconnect", "invalid", "retry403",
                  "knownsdr", "unknown", "dv-audio", "broken-audio"):
        kind = fault if fault.endswith("-audio") else "sdr" if fault == "knownsdr" else "dv"
        items = {"fallback": kind, "recovery": "sdr"}
        rendition = {"unknown": unknown, "dv-audio": segments}.get(fault, wrong)
        results, hits = play(work, binary, env, items, hwdec, fault=fault, segments=rendition)
        if [r["id"] for r in results] != list(items):
            raise SystemExit(f"{fault}: missing results")
        first, recovery = results
        info, streams, playlist, stop, policy = (
            hits["fallback", key] for key in ("info", "stream", "playlist", "stop", "policy"))
        print(f"{fault}: info={info} streams={streams} playlist={playlist} stop={stop} "
              f"policy={policy} loads={first['loads']} frames={len(first['frames'])} error={first['error']}")
        negotiated = fault in ("mistag", "norpu", "unknown", "dv-audio")
        should_play = fault in ("knownsdr", "dv-audio")
        if (info != 1 + negotiated or not 1 <= streams <= 3 or policy != int(negotiated)
                or playlist != int(fault in ("unknown", "dv-audio")) or stop != playlist):
            errors.append(f"{fault}: unexpected negotiation, retries or cleanup")
        if fault == "retry403" and streams != 2:
            errors.append(f"{fault}: did not exercise the second local load")
        expected = {"dv404": "HTTP 404", "retry403": "HTTP 403", "disconnect": "connection"}
        if fault in expected and expected[fault] not in (first["error"] or ""):
            errors.append(f"{fault}: missing transport diagnostic")
        if not should_play and (first["loads"] or first["frames"] or not first["error"]):
            errors.append(f"{fault}: expected refusal before playback")
        for row in (results if should_play else [recovery]):
            if row["error"] or row["loads"] != 1 or len(row["frames"]) < 4 or any(
                    colours("sdr", signals.order("sdr", bars)) for bars in row["frames"][-3:]):
                errors.append(f"{fault}: failed SDR playback for {row['id']}")
    if errors:
        raise SystemExit("FAILED\n" + "\n".join(errors))
    print("PASS: source and fallback failures, conflicting metadata, teardown and SDR recovery.")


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
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--reference-only", action="store_true",
                       help="validate signals separately using mpv gpu-next under Xvfb")
    modes.add_argument("--fallback", action="store_true", help="disable Vulkan and exercise Jellyfin SDR fallback")
    modes.add_argument("--failures", action="store_true", help="inject local and server fallback failures")
    modes.add_argument("--switch", action="store_true", help="play same-size HDR10 and SDR in both orders to EOF")
    modes.add_argument("--presentation", action="store_true", help="check 96 numbered frames with full, absent and short audio through EOF")
    modes.add_argument("--next", action="store_true", help="advance during the pending final swap with slow PlaybackInfo")
    modes.add_argument("--resize", action="store_true", help="oscillate a full-size viewport during numbered 4K playback")
    parser.add_argument("--lib-dir", type=Path, help="directory with the libmpv.so.2 to test")
    parser.add_argument("--hwdec", choices=("no", "auto-copy"), default="no")
    device = parser.add_mutually_exclusive_group()
    device.add_argument("--nvidia", action="store_true", help="use NVIDIA EGL device and Vulkan for --resize")
    device.add_argument("--integrated-icd", type=Path, help="test --resize on an explicit integrated Vulkan ICD")
    args = parser.parse_args()
    if (args.nvidia or args.integrated_icd) and not args.resize:
        parser.error("device options require --resize")
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as directory:
        work = Path(directory)
        numbered = args.presentation or args.resize or args.next
        signals.generate(work, numbered=numbered, resize=args.resize)
        vendor = work / "mesa.json"
        vendor.write_text(json.dumps({"file_format_version": "1.0.0",
                                      "ICD": {"library_path": "libEGL_mesa.so.0"}}))
        env = dict(HOME=work, TMPDIR=work, PATH=os.environ["PATH"], NO_PROXY="*",
                   XDG_CONFIG_HOME=work / "config", XDG_CACHE_HOME=work / "cache",
                   __EGL_VENDOR_LIBRARY_FILENAMES=vendor,
                   LIBGL_ALWAYS_SOFTWARE="1", GALLIUM_DRIVER="llvmpipe")
        if args.nvidia:
            env.pop("LIBGL_ALWAYS_SOFTWARE")
            env.pop("GALLIUM_DRIVER")
            env.update(FIXTURE_NVIDIA="1",
                       __EGL_VENDOR_LIBRARY_FILENAMES="/usr/share/glvnd/egl_vendor.d/10_nvidia.json",
                       VK_DRIVER_FILES="/usr/share/vulkan/icd.d/nvidia_icd.json")
        elif args.integrated_icd:
            env["VK_DRIVER_FILES"] = str(args.integrated_icd.resolve(strict=True))
        if args.lib_dir:
            lib_dir = args.lib_dir.resolve(strict=True)
            if not (lib_dir / "libmpv.so.2").is_file():
                raise SystemExit("Missing libmpv.so.2")
            env["LD_LIBRARY_PATH"] = str(lib_dir)
            env["FIXTURE_LIBMPV"] = str((lib_dir / "libmpv.so.2").resolve(strict=True))
        if args.reference_only:
            reference(work, env)
        elif args.switch:
            env["FIXTURE_EOF"] = "1"
            binary = build(work)
            for items in ({"hdr": "hdr", "sdr": "sdr", "blind": "hdr", "again": "sdr"},
                          {"sdr": "sdr", "hdr": "hdr"}):
                verify_sequence(work, binary, env, args.hwdec, items)
        elif numbered:
            env["FIXTURE_NUMBERED"] = "1"
            binary = build(work)
            if args.next:
                for mode in ("manual", "manual-with-autoplay", "natural"):
                    print("Delayed Next", mode)
                    env["FIXTURE_NEXT"] = mode
                    verify_sequence(work, binary, env, args.hwdec, {"dv": "dv", "sdr": "sdr"}, numbered=True)
            elif args.resize:
                for plan, count in (("rapid", 7), ("settled", 3), ("live", 3)):
                    env["FIXTURE_RESIZE"] = plan
                    verify_sequence(work, binary, env, args.hwdec, {"dv": "dv"},
                                    numbered=True, viewport_count=count)
            else:
                items = {"sdr": "sdr", "dv": "dv", "hdr": "hdr"}
                verify_sequence(work, binary, env, args.hwdec, items, numbered=True)
                for kind in items:
                    signals.replace_audio(work, kind)
                print("Video only")
                verify_sequence(work, binary, env, args.hwdec, items, numbered=True)
                signals.replace_audio(work, "dv", short=True)
                print("AAC ending before the final video picture")
                verify_sequence(work, binary, env, args.hwdec, {"dv": "dv"}, numbered=True)
        elif args.failures:
            verify_failures(work, build(work), env, args.hwdec)
        elif args.fallback:
            items = {"denied": "dv", "disabled": "dv", "fallback": "dv",
                     "unsafe": "dv", "recovery": "sdr"}
            verify_fallback(*play(work, build(work), env, items, args.hwdec))
        else:
            verify_playback(*play(work, build(work), env, ITEMS, args.hwdec))


if __name__ == "__main__":
    main()
