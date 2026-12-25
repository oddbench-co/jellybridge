"""Tiny, synthetic, matched HEVC test signals. See README.md for derivation."""
import json
from pathlib import Path
import struct
import subprocess

# One no-reshape Profile 5 RPU generated with libdovi 3.4.0, in x265's
# start-code-prefixed format. The same static scene repeats in every frame.
RPU = bytes.fromhex("""
    00000001190809004061b6506f003ff801ffc00fffd000000800000680000040
    0000340000030200000301a2000031f06912000fc5b04432000010bea5700000
    0300008000000300800000042b9fea3fea3fea342b9fea3fea3fea342b9ffff0
    00000300000300000300064200f80e1530100a0000030000030000030024180f
    a000040fa00320a0301c004004000209007fc000450b01000003009fabbe9c80
""")
FRAMES = 12
NUMBERED_FRAMES = 96
# Linear BT.709 RGB in cd/m². The SDR reference clips highlights at 100.
BARS = [(0, 0, 0), (4, 4, 4), (80, 80, 80), (1000, 1000, 1000),
        (80, 4, 4), (4, 80, 4), (4, 4, 80), (80, 80, 4)]


def pq(nits):
    v = (nits / 10000) ** (2610 / 16384)
    return ((3424 / 4096 + 2413 / 128 * v) / (1 + 2392 / 128 * v)) ** (2523 / 32)


def sdr(nits):
    return min(nits / 100, 1) ** (1 / 2.4)


def order(kind, bars):
    # Distinct, self-inverse permutations expose stale video on switches even
    # when tone mapping happens to produce exactly the same colours.
    if kind == "sdr":
        return bars[4:] + bars[:4]
    return bars[::-1] if kind == "hdr" else bars


def encode(kind, rgb):
    r, g, b = rgb
    if kind == "dv":
        # Invert the RPU linear matrix and HPE LMS -> BT.2020 matrix,
        # combined with BT.709 -> BT.2020. Apply PQ, then invert the RPU's
        # nonlinear matrix to encode full-range IPT.
        long = pq(.304868*r + .631335*g + .063860*b)
        medium = pq(.155782*r + .742616*g + .101664*b)
        short = pq(.026437*r + .133053*g + .840564*b)
        i = .400128*long + .399890*medium + .199981*short
        p = 4.455344*long - 4.851464*medium + .396120*short
        t = .805668*long + .357179*medium - 1.162847*short
        return round(1024*i), round(512 + 1024*p), round(512 + 1024*t)
    if kind == "hdr":
        r, g, b = (pq(.627404*r + .329283*g + .043313*b),
                   pq(.069097*r + .919540*g + .011362*b),
                   pq(.016391*r + .088013*g + .895595*b))
        kr, kb = .2627, .0593
    else:
        r, g, b = map(sdr, rgb)
        kr, kb = .2126, .0722
    y = kr*r + (1 - kr - kb)*g + kb*b
    return round(64 + 876*y), round(512 + 448*(b-y)/(1-kb)), round(512 + 448*(r-y)/(1-kr))


def verify(path, *, count=None):
    video_only = ["-select_streams", "v"] if count else []
    data = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", *video_only, "-show_streams", "-show_frames", "-of", "json", path,
    ], timeout=15))
    stream, = data["streams"]
    frames = data["frames"]
    kind = path.stem
    count = count or FRAMES
    if (stream["codec_name"], stream["profile"], stream["pix_fmt"], len(frames)) != (
            "hevc", "Main 10", "yuv420p10le", count):
        raise ValueError(f"{kind}: expected {count} HEVC Main 10 frames")
    if kind in ("dv", "broken"):
        cfg, = [s for s in stream["side_data_list"] if "dv_profile" in s]
        if (cfg["dv_profile"], cfg["rpu_present_flag"], cfg["el_present_flag"],
                cfg["bl_present_flag"], cfg["dv_bl_signal_compatibility_id"]) != (5, 1, 0, 1, 0):
            raise ValueError(f"{kind}: expected single-layer Profile 5, got {cfg}")
    expected = {"sdr": ("bt709", "bt709", "bt709"),
                "hdr": ("bt2020", "smpte2084", "bt2020nc")}.get(kind, ("unknown",) * 3)
    for obj in [stream, *frames]:
        tags = tuple(obj.get(k, "unknown") for k in ("color_primaries", "color_transfer", "color_space"))
        if tags != expected:
            raise ValueError(f"{kind}: expected {expected}, got {tags}")
        if obj["color_range"] != ("pc" if kind in ("dv", "broken") else "tv"):
            raise ValueError(f"{kind}: incorrect signal range")
    for frame in frames:
        side = {s["side_data_type"] for s in frame.get("side_data_list", [])}
        for name in ("Dolby Vision Metadata", "Dolby Vision RPU Data"):
            if (name in side) != (kind == "dv"):
                raise ValueError(f"{kind}: unexpected frame side data {side}")
        if kind == "hdr" and "Mastering display metadata" not in side:
            raise ValueError("missing HDR10 mastering metadata")


def replace_audio(work: Path, kind: str, *, short=False):
    # Reuse the exact same numbered pictures. Trim only the audio input
    # so the last video PTS falls after the final AAC packet.
    audio = ["-t", str(NUMBERED_FRAMES / 24 - .1), "-i", "silent.m4a"] if short else []
    tracks = ["-map", "1:a"] if short else []
    video = work / f"{kind}.mkv"
    subprocess.run(["ffmpeg", "-v", "error", "-i", video, *audio, "-map", "0:v",
                    *tracks, "-c", "copy", "remux.mkv"], cwd=work, timeout=15, check=True)
    (work / "remux.mkv").replace(video)
    verify(video, count=NUMBERED_FRAMES)


def generate(work: Path, *, numbered=False, resize=False):
    count = NUMBERED_FRAMES if numbered else FRAMES
    (work / "rpu.bin").write_bytes(RPU * count)
    if numbered:
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo",
                        "-t", str(count / 24), "-c:a", "aac", "silent.m4a"],
                       cwd=work, timeout=15, check=True)
    settings = {
        "sdr": "--colorprim bt709 --transfer bt709 --colormatrix bt709",
        "hdr": "--colorprim bt2020 --transfer smpte2084 --colormatrix bt2020nc "
               "--master-display G(8500,39850)B(6550,2300)R(35400,14600)WP(15635,16450)L(10000000,1) "
               "--max-cll 1000,200",
        "dv": "--range full --dolby-vision-profile 5 --dolby-vision-rpu rpu.bin "
              "--vbv-bufsize 8000 --vbv-maxrate 8000",
    }
    for kind, options in settings.items():
        if resize and kind != "dv":
            continue
        width, height = (3840, 2160) if resize else (256, 128)
        planes = zip(*(encode(kind, rgb) for rgb in order(kind, BARS)))
        # Every frame has the original colour bars at the centre. Numbered
        # runs also carry the frame index in black/white strips at both edges.
        black, white = (encode(kind, BARS[i]) for i in (0, 3))
        parts = []
        for i, plane in enumerate(planes):
            w, h = (width, height) if i == 0 else (width // 2, height // 2)
            band = h // 8 if numbered else 0
            patches = [struct.pack("<H", sample) * (w // 8) for sample in plane]
            digits = [struct.pack("<H", sample) * (w // 8) for sample in (black[i], white[i])]
            parts.append((digits, band, b"".join(patches) * (h - 2 * band)))
        hevc = f"{kind}.hevc"
        command = [
            "x265", "--input", "-", "--output", hevc, "--frames", str(count),
            "--input-res", f"{width}x{height}", "--fps", "24" if numbered else "12",
            "--input-depth", "10", "--output-depth", "10", "--crf", "5",
            "--preset", "ultrafast", "--pools", "3" if resize else "none",
            "--frame-threads", "2" if resize else "1", "--no-info", "--log-level", "error",
            "--no-progress", "--bframes", "0", *options.split(),
        ]
        if numbered:
            # Stream large frames without allocating a multi-gigabyte clip.
            with subprocess.Popen(command, cwd=work, stdin=subprocess.PIPE) as encoder:
                with encoder.stdin as stream:
                    for index in range(count):
                        for digits, band, body in parts:
                            stripe = b"".join(digits[(index >> bit) & 1] for bit in range(8)) * band
                            stream.write(stripe)
                            stream.write(body)
                            stream.write(stripe)
                if encoder.wait(timeout=15):
                    raise RuntimeError(f"{kind}: x265 failed")
        else:
            subprocess.run(command, input=b"".join(body for _, _, body in parts) * count,
                           cwd=work, check=True, timeout=15)
        if kind == "dv":
            # Make VUI explicitly unspecified even when x265 stamps IPT-C2.
            subprocess.run([
                "ffmpeg", "-v", "error", "-i", hevc, "-c", "copy", "-bsf:v",
                "hevc_metadata=colour_primaries=2:transfer_characteristics=2:matrix_coefficients=2",
                "untagged.hevc",
            ], cwd=work, check=True, timeout=15)
            hevc = "untagged.hevc"
        audio = ["silent.m4a"] if numbered else []
        subprocess.run(["mkvmerge", "-q", "-o", f"{kind}.mkv", hevc, *audio],
                       cwd=work, check=True, timeout=15)
        if numbered:
            verify(work / f"{kind}.mkv", count=count)
    if numbered:
        return
    # Keep the container record, remove every RPU NAL. The IPT pixels alone
    # are not a usable SDR or HDR10 fallback.
    subprocess.run(["ffmpeg", "-v", "error", "-i", "dv.mkv", "-c", "copy",
                    "-bsf:v", "filter_units=remove_types=62", "broken.mkv"],
                   cwd=work, check=True, timeout=15)
    for kind in [*settings, "broken"]:
        verify(work / f"{kind}.mkv")
