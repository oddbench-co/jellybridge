# Embedded playback colour check (Linux)

Run from the checkout root. The first command is the regression test. The
second is an optional, independent check of the generated signals.

```sh
python3 scripts/colour/check.py
python3 scripts/colour/check.py --reference-only
python3 scripts/colour/check.py --hwdec auto-copy
python3 scripts/colour/check.py --fallback
python3 scripts/colour/check.py --failures
python3 scripts/colour/check.py --switch
python3 scripts/colour/check.py --presentation
python3 scripts/colour/check.py --next
python3 scripts/colour/check.py --resize --hwdec auto-copy
```

Use Python 3.10+, the pinned Rust toolchain with the locked crates cached,
libmpv.so.2, EGL 1.5 with libEGL.so and Mesa llvmpipe, x265 with 10-bit
and Dolby Vision support, mkvmerge with Dolby Vision support, ffmpeg and
ffprobe with HEVC and frame Dolby Vision side data. The reference additionally
needs xvfb-run, Xauth and mpv with Lua and gpu-next/OpenGL. Tested with x265
4.4, mkvmerge 103, FFmpeg 9.1, mpv 0.42, libplacebo 7.387 and Mesa 26.3.
Missing tools, missing metadata, timeouts and missing results fail the run.

For local Dolby Vision rendering, use a libmpv build whose FFmpeg includes
the libplacebo filter and a working Vulkan ICD. Add `--lib-dir DIR` to test
a specific directory containing libmpv.so.2 and its bundled libraries.
The embedded probe checks the requested library against /proc/self/maps.
The independent reference runs the system mpv executable.
`--hwdec auto-copy` allows copy-back decoding. Check the printed decoder
to see which device actually ran. Software decoding still uses Vulkan
for libplacebo.

`--fallback` disables the Vulkan driver in the probe, checks refusal under
a denied policy or disabled tone mapping, serves an authorized H.264 SDR transcode, then substitutes
an HDR remux that must be refused and checks SDR recovery. Both HLS sessions
must be stopped by ID. This test needs FFmpeg with libx264. All HTTP
responses are fixtures. It does not test a real Jellyfin encoder, a physical
HDR monitor or native Dolby Vision output.

`--failures` also needs libx264. Run the normal colour check first to confirm
local conversion works. Each case starts a fresh player with transcoding
allowed and checks the next SDR item on the same player.

- A 403 on a Profile 5 stream or 503 on an HDR10 stream must not start a
  transcode. The original, damaged Profile 5 control must still be refused
  when the server offers HLS.
- With Vulkan disabled, the server calls a real Profile 5 signal HDR10.
  The client must reject this fallback if the server still misses Dolby
  Vision. For this case and the damaged control, the fixture deliberately
  labels unconverted IPT pixels as BT.709 H.264. This exposes unsafe
  playback even when all output tags look correct.
- With Vulkan disabled, fail each of the policy, encoding settings,
  negotiation, playlist, segment and stop requests in turn. Check refusal
  before playback, cleanup after a failed segment and recovery after a
  failed stop. The stop check proves the client attempted the DELETE.

Additional cases cover a false Profile 8 compatible-base hint, missing RPU
confirmation at renegotiation, a 404, a dropped connection, invalid media,
and a 403 on the second static request. An SDR movie with a stale HDR10
hint must play directly. H.264 with unknown colour tags must be refused
even when the rendered output looks like SDR. Fixtures with silent AAC
exercise video-filter failure while the audio track can still play. Only
the file with verified raw metadata may proceed to the SDR rendition.

## Switching and frame counts

`--switch` plays same-size Main10 HDR10 and SDR clips in both orders to
EOF. It checks every sampled draw, including an HDR clip without server
hints and a second SDR switch on one player. This also runs on older
libmpv builds without the Dolby Vision filter.

`--presentation` adds silent AAC and a binary picture number at the top
and bottom of each 256×128 SDR, Profile 5 and HDR10 frame. The probe reads
the numbers from the final blit. It requires IDs 0 through 95 in order
at 24 fps by the end event. Repainting an already seen picture does not
advance the count. The probe stops drawing immediately on Ended. It repeats
the sequence without audio, then tests Profile 5 with AAC ending before
the final picture. The centre bars still use the standard colour tests.

`--next` requests the next item during the pending final swap and delays
its PlaybackInfo response by 280 ms. It exercises manual Next with autoplay
off and on, then natural autoplay. Each case must keep all 96 pictures
of both items, complete the old item before replacement, and request the
next stream exactly once.

`--resize` uses the same checks with 3840×2160 Profile 5 and alternates
between 1920×1080 and 1921×1080 six times at 250 ms intervals. A second
run holds 2048×1152, grows to 2050×1154 for 1.6 s, then returns. A third
run grows from 2050×1154 to 2304×1296 and back. On integrated Vulkan this
requires two live changes of the conversion size. All runs require
all steps, a maximum 150 ms between different pictures, null audio output,
zero VO and decoder drops, and A/V differences below 150 ms overall and
80 ms over the final 20 samples. This is a throughput test. Run it on an
otherwise idle machine with a suitable Vulkan device, and report any drops.

To require proportional conversion on an integrated GPU, append
`--integrated-icd /usr/share/vulkan/icd.d/radeon_icd.json` or the local
ICD path for that GPU. To require native 3840×2160 output from the filter
with NVIDIA EGL and Vulkan, append `--nvidia` instead. It uses the NVIDIA
GLVND and Vulkan manifests in `/usr/share` and needs EGL_EXT_platform_device.
That run checks a control swap, calls the Vulkan sizing query from a worker
thread, and checks another swap before playback. All modes check the return
value of every EGL pbuffer swap. This cannot verify physical scanout.

## What runs

The runner adds a test module to a temporary copy of the binary crate under
`target/` and builds it with `scripts/cargo-env.sh test --locked --offline`.
Only the build cache in `target/colour-probe/` persists. The probe has a
fresh home, temporary and config directories, no desktop display, a null audio
output and software decoding by default. It loads the system libmpv by default. No account or media
is needed. A loopback HTTP fixture supplies Jellyfin responses and
serves static streams for the standard sequence. It uses [Jellyfin's integer DV flags](https://github.com/jellyfin/jellyfin/blob/master/MediaBrowser.Model/Entities/MediaStream.cs).

The real `play_item_by_id` flow requests item details and PlaybackInfo,
prepares the proxy, configures the player and loads each item. One player
and one `RenderHost` survive the switches. The probe pumps draws in place
of the egui window and reads the final blit on a surfaceless EGL RGBA8
pbuffer. It leaves the colour options at the client's defaults.

1. Play SDR, Profile 5, HDR10, Profile 5 without a Jellyfin range/profile
   hint (`blind`), then SDR again. SDR swaps the halves and HDR10 reverses
   the bars to expose stale video. The probe restores their order for
   comparisons.
2. Play `broken`, with the Profile 5 configuration record intact but all
   RPU NALs removed, then check SDR recovery. The damaged item can be
   refused explicitly or rendered with correct colours. The intact items
   must render. A server transcode route is unavailable.
3. Sample up to five new draws per item. The last three must pass since
   the previous picture can survive a load event. More than two loads,
   PlaybackInfo requests or stream requests for these tiny clips signals a
   retry loop. Each item has a ten-second deadline.

SDR must match the generated RGB codes within six counts. HDR needs neutral
greys, separated midtones and a mapped 1000-nit highlight (at least 220/255,
versus about 192/255 for direct PQ). Each channel in the four coloured bars
must match the corresponding measured 4- or 80-nit grey. The tolerance is
32 counts or one third of the grey separation, whichever is smaller. This
allows different tone and gamut mapping curves.

At `0db501b`, the intact and RPU-stripped Profile 5 signals both rendered
the red bar as purple `[132,48,168]`. SDR and HDR10 passed. The
client command exited 1. The separate reference ran mpv gpu-next under
private Xvfb with a fixed 100-nit BT.709/BT.1886 target and dynamic peak
detection disabled. Its Profile 5 and HDR10 bars differed by at most one
count (limit eight), while the damaged control failed the colour check.
Reference success alone says nothing about the embedded renderer.

## Fixture provenance

`signals.py` generates 12-frame 256×128 Main 10 MKVs from eight synthetic
BT.709 linear RGB patches. No movie frames or extracted metadata are used.
HDR10 uses BT.2020 PQ Y′CbCr with mastering metadata. Profile 5 uses full-range
IPT with identity reshaping. Its matrices invert the
[Profile 5 RPU transforms](https://github.com/quietvoid/dovi_tool/blob/main/dolby_vision/src/rpu/profiles/profile5.rs)
and [HPE LMS conversion](https://github.com/haasn/libplacebo/blob/master/src/shaders/colorspace.c)
in reverse order around ST 2084. The HEVC primaries, transfer and matrix
are reset to unspecified. ffprobe verifies stream and decoded frame tags,
compatibility ID 0, no enhancement layer and parsed metadata on every frame.

The 160-byte constant is the first RPU from libdovi 3.4.0
`dovi_generate_from_json` with the following config. Encode it with
`dovi_write_unspec62_nalu`, replacing the leading `7c 01` with `00 00 00 01`
for x265.

```json
{"profile":"5","length":1,"shots":[{"start":0,"duration":1}],
 "level6":{"max_display_mastering_luminance":1000,"min_display_mastering_luminance":1,
           "max_content_light_level":1000,"max_frame_average_light_level":200}}
```

## Coverage limits

The standard check exercises an unknown display and an SDR output surface.
It cannot certify native output, hardware decoding, dynamic reshaping, 4K
throughput or a particular release bundle. Removing RPUs tests unavailable
metadata. The separate `--fallback` run disables Vulkan.

For capability-policy tests, keep this SDR expectation even when an HDR or
DV monitor is advertised but the application surface cannot signal it.
Verify missing conversion support produces a bounded safe alternative or
a clear refusal, followed by working SDR. Confirm native HDR or DV separately
with a negotiated surface, final output transfer and colour space, and the
corresponding compositor/display signalling. A decode label or source
profile alone cannot establish native output.
