//! Source hints come from PlaybackInfo. Only decoded frames can tell us
//! whether the selected decoder actually delivered the Dolby Vision RPU.
//! The OpenGL render API uses mpv's legacy gl_video, which restores the
//! original base-layer matrix. Do the reshaping *before* that renderer.

use serde::Deserialize;

use super::libmpv::Mpv;

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub(super) struct Metadata {
    bit_depth: Option<u8>,
    dv_profile: Option<u8>,
    dv_bl_signal_compatibility_id: Option<u8>,
    rpu_present_flag: Option<u8>,
    video_range_type: Option<String>,
    video_range: Option<String>,
    color_transfer: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Auto,
    Hdr,
    DolbyVision {
        compatible_base: bool,
    },
    ServerSdr,
}

impl Metadata {
    /// Jellyfin's EncodingHelper chooses the RPU-aware path specifically
    /// for VideoRangeType.DOVI. A profile number alone is not enough here.
    pub fn server_can_map(&self, original: Source) -> bool {
        if self.bit_depth.unwrap_or_default() < 10
            || !self
                .video_range
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("hdr"))
        {
            return false;
        }
        let dovi = self
            .video_range_type
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("dovi"))
            && self.rpu_present_flag == Some(1)
            && self.dv_profile == Some(5)
            && self.dv_bl_signal_compatibility_id.unwrap_or(0) == 0;
        match original {
            Source::DolbyVision {
                compatible_base: false,
            } => dovi,
            Source::Hdr
            | Source::DolbyVision {
                compatible_base: true,
            } => {
                dovi || matches!(
                    self.source(),
                    Source::Hdr
                        | Source::DolbyVision {
                            compatible_base: true
                        }
                )
            }
            Source::Auto | Source::ServerSdr => false,
        }
    }

    pub fn source(&self) -> Source {
        let range = self
            .video_range_type
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let transfer = self
            .color_transfer
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if self.dv_profile.is_some_and(|p| p > 0)
            || self.rpu_present_flag == Some(1)
            || range.starts_with("dovi")
            || range.starts_with("dolbyvision")
        {
            // Profile 5 is IPTPQc2 even with absent or contradictory tags.
            let compatible_base = self.dv_profile != Some(5)
                && (matches!(self.dv_bl_signal_compatibility_id, Some(1 | 2 | 4))
                    || self.dv_profile == Some(7)
                    || range.starts_with("doviwithhdr10")
                    || range.starts_with("doviwithel")
                    || matches!(range.as_str(), "doviwithhlg" | "doviwithsdr"));
            Source::DolbyVision { compatible_base }
        } else if range.starts_with("hdr")
            || range == "hlg"
            || matches!(
                transfer.as_str(),
                "smpte2084" | "pq" | "arib-std-b67" | "hlg"
            )
            || self
                .video_range
                .as_deref()
                .is_some_and(|v| v.eq_ignore_ascii_case("hdr"))
        {
            Source::Hdr
        } else {
            Source::Auto
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Output {
    #[default]
    Sdr,
    Limited,
    Hdr10,
}

// Keep a common working size for small windows and 1080p, with one
// block of resize headroom. Larger viewports grow in long-edge blocks.
const BASE_WIDTH: i64 = 2048;
const BASE_HEIGHT: i64 = 1152;
const BLOCK: i64 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConversionSize {
    width: i64,
    height: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct Picture {
    width: i64,
    height: i64,
    display_width: i64,
    display_height: i64,
    shader_cache: Option<&'static str>,
}

fn version_pair(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim_start_matches(['n', 'v']).split(['.', '-']);
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn filter_path(path: &str) -> bool {
    // The path passes through both mpv's option parser and lavfi. Decline
    // the optimization if either could interpret it as filter syntax.
    path.starts_with('/')
        && path
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/_-.".contains(&c))
}

fn shader_cache(mpv: &Mpv) -> Option<&'static str> {
    // Cache compiled shader programs across Vulkan reconfiguration. Older
    // libplacebo builds omit the lavfi option altogether. Unknown versions
    // and unwritable cache directories must still allow conversion.
    let ffmpeg = version_pair(&mpv.get_string("ffmpeg-version").ok()?)?;
    let placebo = version_pair(&mpv.get_string("libplacebo-version").ok()?)?;
    if ffmpeg < (8, 1) || placebo < (7, 351) {
        return None;
    }
    static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        let path = super::session::cache_subdirectory("shaders").ok()?;
        let path = path.to_str()?;
        filter_path(path).then(|| format!(":shader_cache={path}/"))
    })
    .as_deref()
}

impl Picture {
    // Read before filtering. MPV's display dimensions account for the
    // stream's pixel aspect ratio, unlike the stored image dimensions.
    pub fn scalable(mpv: &Mpv, output: Output) -> Option<Self> {
        if output == Output::Hdr10 || (!cfg!(target_os = "linux") && !super::render::software_gl())
        {
            return None;
        }
        let picture = Self {
            width: mpv.get_i64("video-params/w").ok()?,
            height: mpv.get_i64("video-params/h").ok()?,
            display_width: mpv.get_i64("video-params/dw").ok()?,
            display_height: mpv.get_i64("video-params/dh").ok()?,
            shader_cache: None,
        };
        picture.base_scale()?;
        #[cfg(target_os = "linux")]
        if super::vulkan::prefer_native_size() {
            return None;
        }
        Some(Self {
            shader_cache: shader_cache(mpv),
            ..picture
        })
    }

    fn base_scale(self) -> Option<f64> {
        if self.width <= 0
            || self.height <= 0
            || self.display_width <= 0
            || self.display_height <= 0
        {
            return None;
        }
        let scale =
            (BASE_WIDTH as f64 / self.width as f64).min(BASE_HEIGHT as f64 / self.height as f64);
        (scale < 1.).then_some(scale)
    }

    /// None means native. Compute coverage in display pixels, then apply
    /// that scale to the stored picture so non-square pixels stay correct.
    pub fn conversion(
        self,
        (width, height): (i32, i32),
        letterbox: bool,
        current: Option<ConversionSize>,
    ) -> Option<ConversionSize> {
        let base = self.base_scale()?;
        if width <= 0 || height <= 0 {
            return None;
        }
        let x = f64::from(width) / self.display_width as f64;
        let y = f64::from(height) / self.display_height as f64;
        // mpv can expand either display dimension for non-square pixels.
        // Cover the displayed rectangle along both stored sample axes.
        let display_scale = if letterbox { x.min(y) } else { x.max(y) };
        let required = display_scale
            * (self.display_width as f64 / self.width as f64)
                .max(self.display_height as f64 / self.height as f64);
        if required >= 1. {
            return None;
        }
        let edge = self.width.max(self.height);
        let blocks = edge as f64 / BLOCK as f64;
        let target =
            BLOCK * ((required * blocks).ceil() as i64).max((base * blocks).floor() as i64 + 1);
        if target >= edge {
            return None;
        }
        // Never undersize on growth. On shrink, keep a slightly larger
        // working surface to avoid reopening Vulkan at every boundary.
        if let Some(size) = current {
            let previous = size.width.max(size.height);
            if previous >= target && previous - target <= previous / 16 {
                return current;
            }
        }
        let even = |axis| 2 * (axis as f64 * target as f64 / (edge as f64 * 2.)).ceil() as i64;
        Some(ConversionSize {
            width: even(self.width),
            height: even(self.height),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Direct,
    ProbeSoftware,
    ReshapeCopy,
    ReshapeSoftware,
    CompatibleBase,
    Server,
}

#[derive(Debug, Default)]
pub struct Frame {
    pub decoder: String,
    embedded: bool,
    profile: Option<i64>,
    matrix: String,
    transfer: String,
    primaries: String,
    out_matrix: String,
    out_transfer: String,
    out_primaries: String,
    codec: String,
    pixel_format: String,
    pub has_video: bool,
    legacy: bool,
}

impl Frame {
    pub fn read(mpv: &Mpv) -> Self {
        let property = |name| mpv.get_string(name).unwrap_or_default();
        Self {
            decoder: property("hwdec-current"),
            embedded: property("current-vo") == "libmpv",
            profile: mpv
                .get_i64("current-tracks/video/dolby-vision-profile")
                .ok(),
            // video-dec-params precedes mpv's colour guessing.
            matrix: property("video-dec-params/colormatrix"),
            transfer: property("video-dec-params/gamma"),
            primaries: property("video-dec-params/primaries"),
            out_matrix: property("video-out-params/colormatrix"),
            out_transfer: property("video-out-params/gamma"),
            out_primaries: property("video-out-params/primaries"),
            codec: property("current-tracks/video/codec"),
            pixel_format: mpv
                .get_string("video-dec-params/hw-pixelformat")
                .unwrap_or_else(|_| property("video-dec-params/pixelformat")),
            has_video: mpv.get_i64("vid").is_ok(),
            legacy: mpv.client_minor() < 3,
        }
    }

    pub fn has_output(&self) -> bool {
        !self.out_matrix.is_empty()
    }

    fn dovi(&self) -> bool {
        self.matrix == "dolbyvision"
    }

    // Keep this evidence for the entire item. In particular a failed filter
    // can end the next playlist entry without reporting any video properties.
    pub fn evidence(&self, hint: Source) -> Source {
        match hint {
            Source::ServerSdr
            | Source::DolbyVision {
                compatible_base: false,
            } => hint,
            _ if self.profile == Some(5) => Source::DolbyVision {
                compatible_base: false,
            },
            _ if self.dovi()
                || self.out_matrix == "dolbyvision"
                || self.profile.is_some_and(|p| p > 0) =>
            {
                Source::DolbyVision {
                    compatible_base: matches!(self.profile, Some(7 | 8))
                        && matches!(
                            hint,
                            Source::DolbyVision {
                                compatible_base: true
                            }
                        ),
                }
            }
            Source::Auto if matches!(self.transfer.as_str(), "pq" | "hlg") => Source::Hdr,
            _ => hint,
        }
    }

    fn output_matches(&self, output: Output) -> bool {
        match output {
            Output::Sdr | Output::Limited => {
                self.out_matrix == "bt.709"
                    && self.out_transfer == "bt.1886"
                    && self.out_primaries == "bt.709"
            }
            Output::Hdr10 => {
                self.out_matrix == "bt.2020-ncl"
                    && self.out_transfer == "pq"
                    && self.out_primaries == "bt.2020"
            }
        }
    }
}

impl Route {
    pub fn first(source: Source) -> Self {
        // Inspect one paused unfiltered frame even with a Dolby Vision hint.
        // Otherwise failed Vulkan init hides missing RPUs or a stale hint.
        if source == Source::ServerSdr {
            Self::Server
        } else {
            Self::Direct
        }
    }

    pub fn reshape(self) -> bool {
        matches!(self, Self::ReshapeCopy | Self::ReshapeSoftware)
    }

    pub fn filter(
        output: Output,
        picture: Option<Picture>,
        conversion: Option<ConversionSize>,
    ) -> String {
        let color = match output {
            Output::Sdr | Output::Limited => {
                "colorspace=bt709:color_primaries=bt709:color_trc=bt709"
            }
            Output::Hdr10 => "colorspace=bt2020nc:color_primaries=bt2020:color_trc=smpte2084",
        };
        let format = if output == Output::Limited {
            "yuv420p"
        } else {
            "yuv420p10le"
        };
        // A live vf replacement frees libplacebo's queued lookahead.
        // Keep the lavfi stage identical across resizes. mpv drains it
        // before reconfiguring for a change of input sample aspect. Use
        // the upstream display width to convey the requested scale, then
        // restore the source DAR before any frame reaches the renderer.
        let (input, size, restore) = if let Some(picture) = picture
            && output != Output::Hdr10
        {
            let width = conversion.map_or(picture.width, |size| size.width);
            (
                format!("format=dw={width}:dh={},", picture.height),
                format!(
                    "{}:w='min(iw,round(iw*sar))':h=ih:force_original_aspect_ratio=decrease:force_divisible_by=2",
                    picture.shader_cache.unwrap_or_default()
                ),
                format!(
                    ",setdar=dar={}/{}:max=65535",
                    picture.display_width, picture.display_height
                ),
            )
        } else {
            (String::new(), String::new(), String::new())
        };
        // mpv passes zero-duration AVFrames. buffersrc then closes at
        // the last PTS, which libplacebo treats as an exclusive bound.
        // Advance the coincident EOF by one timebase tick (1 us), leaving
        // normal frame timestamps and variable frame rates intact.
        format!(
            "{input}lavfi=[sidedata=mode=select:type=DOVI_METADATA,setpts='PTS+eq(PTS,PREV_INPTS)',libplacebo=apply_dolbyvision=1:format={format}:range=tv:{color}{size}{restore}]"
        )
    }

    /// Scoped to one playlist entry. No colour or hardware override survives.
    pub fn options(
        self,
        output: Output,
        picture: Option<Picture>,
        conversion: Option<ConversionSize>,
    ) -> String {
        let mut options = String::from("pause=yes");
        if output == Output::Hdr10 {
            options.push_str(",target-prim=bt.2020,target-trc=pq");
        }
        match self {
            Self::ReshapeCopy | Self::ReshapeSoftware => {
                let hwdec = if self == Self::ReshapeCopy {
                    "auto-copy"
                } else {
                    "no"
                };
                let filter = Self::filter(output, picture, conversion);
                options.push_str(&format!(",hwdec={hwdec},vf=[{filter}]"));
            }
            Self::ProbeSoftware => options.push_str(",hwdec=no"),
            Self::CompatibleBase => options.push_str(",vf=format=dolbyvision=no"),
            Self::Direct | Self::Server => {}
        }
        options
    }

    pub fn unavailable(self, source: Source) -> Result<Self, Failure> {
        match (self, source) {
            (Self::ReshapeCopy, _) => Ok(Self::ReshapeSoftware),
            (
                Self::ReshapeSoftware,
                Source::DolbyVision {
                    compatible_base: true,
                },
            ) => Ok(Self::CompatibleBase),
            (Self::Server, _) => Err(Failure::UnsafeServer),
            (Self::Direct | Self::ProbeSoftware, _) => Err(Failure::Stream),
            _ => Err(Failure::LocalColor(source)),
        }
    }

    /// Ok(None) releases the first frame. Every other result either advances
    /// to a distinct local attempt or returns to playback negotiation.
    pub fn verify(
        self,
        source: Source,
        frame: &Frame,
        output: Output,
        software: bool,
    ) -> Result<Option<Self>, Failure> {
        let source = frame.evidence(source);
        let compatible = matches!(
            source,
            Source::DolbyVision {
                compatible_base: true
            }
        );
        let fallback = || self.unavailable(source).map(Some);
        if matches!(self, Self::Direct | Self::ProbeSoftware) {
            if matches!(source, Source::DolbyVision { .. }) {
                if frame.dovi() {
                    return Ok(Some(if software || self == Self::ProbeSoftware {
                        Self::ReshapeSoftware
                    } else {
                        Self::ReshapeCopy
                    }));
                }
                if self == Self::Direct && !software && !matches!(frame.decoder.as_str(), "" | "no")
                {
                    return Ok(Some(Self::ProbeSoftware));
                }
                return if compatible && !matches!(frame.transfer.as_str(), "" | "auto") {
                    Ok(Some(Self::CompatibleBase))
                } else {
                    Err(Failure::MissingMetadata)
                };
            }
            // E.g. 0.35 can expose a real Profile 5 stream as untagged
            // Main 10 with guessed BT.601 output, even with the RPU intact.
            if frame.legacy
                && frame.codec == "hevc"
                && matches!(frame.pixel_format.as_str(), "yuv420p10" | "p010")
                && matches!(frame.matrix.as_str(), "" | "auto")
                && matches!(frame.transfer.as_str(), "" | "auto")
            {
                return Err(Failure::UnknownColor);
            }
            if !frame.has_video && source == Source::Auto {
                return Ok(None); // audio-only item
            }
        }
        // With audio, failed filter initialization can leave only an audio
        // track. The raw entry has already proved the RPU in that case.
        // A decoded frame with missing metadata is different and unsafe.
        if self == Self::ReshapeSoftware
            && !compatible
            && !frame.dovi()
            && (frame.has_video || frame.profile.is_some() || !frame.matrix.is_empty())
        {
            return Err(Failure::MissingMetadata);
        }
        if !frame.embedded || !frame.has_output() {
            return fallback();
        }
        if matches!(self, Self::Direct | Self::CompatibleBase)
            && output == Output::Limited
            && matches!(frame.transfer.as_str(), "pq" | "hlg")
        {
            return Err(Failure::LocalColor(source));
        }
        match self {
            Self::ReshapeSoftware | Self::ReshapeCopy => {
                let decoder_ok = matches!(frame.decoder.as_str(), "" | "no")
                    || (self == Self::ReshapeCopy && frame.decoder.ends_with("-copy"));
                if !decoder_ok || !frame.dovi() || !frame.output_matches(output) {
                    return fallback();
                }
            }
            Self::Server => {
                // Refuse a remux, an HDR stream or guessed SDR colour.
                if frame.codec != "h264"
                    || !matches!(frame.pixel_format.as_str(), "yuv420p" | "yuvj420p" | "nv12")
                    || frame.profile.is_some()
                    || frame.matrix != "bt.709"
                    || frame.transfer != "bt.1886"
                    || frame.primaries != "bt.709"
                    || !frame.output_matches(Output::Sdr)
                {
                    return Err(Failure::UnsafeServer);
                }
            }
            Self::CompatibleBase if !compatible || frame.out_matrix == "dolbyvision" => {
                return fallback();
            }
            // Before the renderer, an unfiltered frame must still carry
            // the decoder's known transfer. In particular 0.37 can retain
            // the previous item's HDR output on a same-size SDR stream.
            Self::Direct
                if matches!(frame.transfer.as_str(), "pq" | "hlg" | "bt.1886" | "srgb")
                    && frame.transfer != frame.out_transfer =>
            {
                return Err(Failure::StaleOutput);
            }
            Self::Direct
                if source == Source::Hdr && matches!(frame.transfer.as_str(), "" | "auto") =>
            {
                return fallback();
            }
            _ => {}
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("The stream could not be played.")]
    Stream,
    #[error("The player could not start: {0}")]
    Startup(String),
    #[error("This version of libmpv could not identify the colour of the 10-bit HEVC stream.")]
    UnknownColor,
    #[error("The video output retained a different colour transfer from the decoded video.")]
    StaleOutput,
    #[error(
        "Dolby Vision or HDR conversion failed and Jellyfin could not confirm an SDR transcode."
    )]
    LocalColor(Source),
    #[error("The server refused or could not serve the stream (HTTP {0}).")]
    Http(u16),
    #[error("The connection to the media server failed.")]
    Network,
    #[error("Timed out opening the video stream.")]
    Timeout,
    #[error("Jellyfin did not provide a verified SDR video stream.")]
    UnsafeServer,
    #[error(
        "The decoder did not provide the required Dolby Vision metadata or a verified base layer."
    )]
    MissingMetadata,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const P5: Source = Source::DolbyVision {
        compatible_base: false,
    };
    const HDR_BASE: Source = Source::DolbyVision {
        compatible_base: true,
    };

    fn source(value: serde_json::Value) -> Source {
        serde_json::from_value::<Metadata>(value).unwrap().source()
    }

    fn mapped() -> Frame {
        Frame {
            embedded: true,
            has_video: true,
            profile: Some(5),
            decoder: "vaapi-copy".into(),
            matrix: "dolbyvision".into(),
            transfer: "pq".into(),
            primaries: "bt.2020".into(),
            out_matrix: "bt.709".into(),
            out_transfer: "bt.1886".into(),
            out_primaries: "bt.709".into(),
            ..Default::default()
        }
    }

    #[test]
    fn stale_transfer_must_not_reach_the_window_or_trigger_a_transcode() {
        for (transfer, other) in [("bt.1886", "pq"), ("pq", "bt.1886"), ("hlg", "pq")] {
            let frame = Frame {
                profile: None,
                matrix: "bt.709".into(),
                transfer: transfer.into(),
                out_transfer: other.into(),
                ..mapped()
            };
            assert_eq!(
                Route::Direct.verify(Source::Auto, &frame, Output::Sdr, false),
                Err(Failure::StaleOutput)
            );
        }
    }

    #[test]
    fn optional_shader_cache_needs_recognized_versions_and_literal_paths() {
        assert_eq!(version_pair("v7.387.0"), Some((7, 387)));
        assert_eq!(version_pair("n8.1.3"), Some((8, 1)));
        assert_eq!(version_pair("git-master"), None);
        assert!(filter_path("/home/example/.cache/jellybridge/shaders"));
        for path in ["relative", "/tmp/bad:opts", "/tmp/bad],vf=", "/tmp/quote'"] {
            assert!(!filter_path(path));
        }
    }

    #[test]
    fn conversion_size_depends_on_the_displayed_picture() {
        let uhd = Picture {
            width: 3840,
            height: 2160,
            display_width: 3840,
            display_height: 2160,
            shader_cache: None,
        };
        let size = |width, height| Some(ConversionSize { width, height });
        let small = size(2080, 1170);
        for viewport in [(1921, 1080), (2048, 1152), (2049, 1152), (2050, 1154)] {
            assert_eq!(uhd.conversion(viewport, true, None), small);
        }
        assert_eq!(uhd.conversion((3840, 2160), true, small), None);
        assert_eq!(uhd.conversion((0, 0), true, None), None);
        assert_eq!(uhd.conversion((3440, 1440), true, small), size(2560, 1440));
        assert_eq!(uhd.conversion((3440, 1440), false, small), size(3456, 1944));
        let larger = uhd.conversion((2561, 1442), true, small);
        assert_eq!(larger, size(2592, 1458));
        assert_eq!(uhd.conversion((2560, 1440), true, larger), larger);
        assert_eq!(uhd.conversion((1920, 1080), true, larger), small);
        let anamorphic = Picture {
            display_width: 2880,
            ..uhd
        };
        assert_eq!(
            anamorphic.conversion((1600, 1200), true, None),
            size(2144, 1206)
        );
        assert_eq!(anamorphic.conversion((1536, 1200), true, None), small);
        let expanded = Picture {
            display_height: 2880,
            ..uhd
        };
        for picture in [anamorphic, expanded] {
            assert_eq!(
                picture.conversion((1600, 1200), true, None),
                size(2144, 1206)
            );
            assert_eq!(picture.conversion((3840, 2160), true, small), None);
        }
        let hd = Picture {
            width: 1920,
            height: 1080,
            display_width: 1920,
            display_height: 1080,
            shader_cache: None,
        };
        assert_eq!(hd.conversion((256, 128), true, None), None);
    }

    #[test]
    fn profile_5_wins_over_missing_or_contradictory_colour_tags() {
        assert_eq!(source(json!({"Codec":"hevc","BitDepth":10})), Source::Auto);
        assert_eq!(source(json!({"DvProfile":5,"ColorTransfer":null})), P5);
        assert_eq!(
            source(json!({"DvProfile":5,"DvBlSignalCompatibilityId":1,
            "VideoRangeType":"DOVIWithHDR10"})),
            P5
        );
        assert_eq!(source(json!({"RpuPresentFlag":1})), P5);
        assert_eq!(source(json!({"VideoRangeType":"DOVI"})), P5);
        assert_eq!(
            source(json!({"DvProfile":8,"DvBlSignalCompatibilityId":1})),
            HDR_BASE
        );
        assert_eq!(source(json!({"VideoRangeType":"HDR10Plus"})), Source::Hdr);
        assert_eq!(source(json!({"ColorTransfer":"arib-std-b67"})), Source::Hdr);
    }

    #[test]
    fn blind_load_checks_the_decoder_before_releasing_a_frame() {
        let mut frame = mapped();
        frame.profile = None;
        assert_eq!(
            Route::Direct.verify(Source::Auto, &frame, Output::Sdr, false),
            Ok(Some(Route::ReshapeCopy))
        );
        assert_eq!(
            Route::ReshapeCopy.verify(Source::Auto, &frame, Output::Sdr, false),
            Ok(None)
        );
        frame.decoder = "vaapi".into();
        assert_eq!(
            Route::ReshapeCopy.verify(P5, &frame, Output::Sdr, false),
            Ok(Some(Route::ReshapeSoftware))
        );
        frame.decoder = "no".into();
        frame.out_matrix = "dolbyvision".into();
        assert_eq!(
            Route::ReshapeSoftware.verify(P5, &frame, Output::Sdr, true),
            Err(Failure::LocalColor(P5))
        );
        frame.profile = Some(5);
        frame.matrix = "auto".into();
        assert_eq!(
            Route::ReshapeSoftware.verify(HDR_BASE, &frame, Output::Sdr, true),
            Err(Failure::MissingMetadata)
        );
        assert_eq!(
            Route::ReshapeSoftware.unavailable(P5),
            Err(Failure::LocalColor(P5))
        );
        assert_eq!(
            Route::ReshapeSoftware.unavailable(HDR_BASE),
            Ok(Route::CompatibleBase)
        );
        assert_eq!(
            Route::CompatibleBase.unavailable(HDR_BASE),
            Err(Failure::LocalColor(HDR_BASE))
        );
    }

    #[test]
    fn decoder_evidence_survives_a_filter_failure_and_a_conflicting_base_hint() {
        let mut frame = mapped();
        for hint in [Source::Auto, Source::Hdr, HDR_BASE, P5] {
            let raw = Route::first(hint);
            assert_eq!(raw, Route::Direct);
            let source = frame.evidence(hint);
            assert_eq!(source, P5);
            assert_eq!(Frame::default().evidence(source), P5);
            assert_eq!(
                Route::ReshapeSoftware.verify(source, &Frame::default(), Output::Sdr, true),
                Err(Failure::LocalColor(P5))
            );
            assert_eq!(
                Route::ReshapeSoftware.unavailable(source),
                Err(Failure::LocalColor(P5))
            );
        }
        frame.matrix = "auto".into();
        frame.out_matrix.clear();
        frame.decoder = "vaapi".into();
        assert_eq!(
            Route::Direct.verify(HDR_BASE, &frame, Output::Sdr, false),
            Ok(Some(Route::ProbeSoftware))
        );
        for route in [Route::ProbeSoftware, Route::ReshapeSoftware] {
            assert_eq!(
                route.verify(P5, &frame, Output::Sdr, false),
                Err(Failure::MissingMetadata)
            );
        }
    }

    #[test]
    fn a_stale_hint_is_not_a_colour_failure() {
        let mut frame = Frame {
            decoder: "no".into(),
            profile: None,
            matrix: "bt.709".into(),
            transfer: "bt.1886".into(),
            codec: "hevc".into(),
            pixel_format: "yuv420p10".into(),
            ..mapped()
        };
        assert_eq!(
            Route::Direct.verify(Source::Hdr, &frame, Output::Sdr, false),
            Ok(None)
        );
        frame.transfer = "auto".into();
        frame.matrix = "auto".into();
        assert_eq!(
            Route::Direct.verify(Source::Hdr, &frame, Output::Sdr, false),
            Err(Failure::Stream)
        );
        frame.legacy = true;
        assert_eq!(
            Route::Direct.verify(Source::Auto, &frame, Output::Sdr, false),
            Err(Failure::UnknownColor)
        );
        assert_eq!(
            Route::Direct.verify(HDR_BASE, &frame, Output::Sdr, false),
            Err(Failure::MissingMetadata)
        );
    }

    const SMALL: Option<ConversionSize> = Some(ConversionSize {
        width: 2048,
        height: 1152,
    });

    #[test]
    fn only_a_smaller_viewport_limits_the_converted_sdr_frame() {
        for route in [Route::ReshapeCopy, Route::ReshapeSoftware] {
            let picture = Some(Picture {
                width: 3840,
                height: 2160,
                display_width: 2880,
                display_height: 2160,
                shader_cache: Some(":shader_cache=/tmp/shaders/"),
            });
            let small = route.options(Output::Sdr, picture, SMALL);
            let native = route.options(Output::Sdr, picture, None);
            assert!(small.contains("format=dw=2048:dh=2160"));
            assert!(small.contains(":shader_cache=/tmp/shaders/:w="));
            assert!(small.contains("min(iw,round(iw*sar))"));
            assert!(small.contains("setdar=dar=2880/2160"));
            assert!(native.contains("format=dw=3840:dh=2160"));
            // mpv can drain and retain only an identical lavfi stage.
            assert_eq!(
                small.split_once(",lavfi=").unwrap().1,
                native.split_once(",lavfi=").unwrap().1
            );
            assert!(small.contains("force_original_aspect_ratio=decrease"));
            assert!(!route.options(Output::Sdr, None, None).contains(":w="));
            assert!(!route.options(Output::Hdr10, picture, SMALL).contains(":w="));
        }
        assert_eq!(Route::Direct.options(Output::Sdr, None, SMALL), "pause=yes");
    }

    #[test]
    fn matching_output_is_required_and_only_pq_drawables_get_pq() {
        let mut frame = mapped();
        assert_eq!(Output::default(), Output::Sdr);
        let sdr = Route::ReshapeSoftware.options(Output::default(), None, SMALL);
        assert!(sdr.contains("apply_dolbyvision=1") && sdr.contains("color_trc=bt709"));
        assert!(!sdr.contains("target-trc=pq"));
        let hdr = Route::ReshapeCopy.options(Output::Hdr10, None, SMALL);
        assert!(hdr.contains("target-trc=pq") && hdr.contains("color_trc=smpte2084"));
        assert_eq!(
            Route::ReshapeCopy.verify(P5, &frame, Output::Hdr10, false),
            Ok(Some(Route::ReshapeSoftware))
        );
        frame.out_matrix = "bt.2020-ncl".into();
        frame.out_transfer = "pq".into();
        frame.out_primaries = "bt.2020".into();
        assert_eq!(
            Route::ReshapeCopy.verify(P5, &frame, Output::Hdr10, false),
            Ok(None)
        );
        frame.profile = None;
        frame.matrix.clone_from(&frame.out_matrix);
        for output in [Output::Hdr10, Output::Sdr] {
            assert_eq!(
                Route::Direct.verify(Source::Hdr, &frame, output, false),
                Ok(None)
            );
            assert!(
                !Route::first(Source::Hdr)
                    .options(output, None, None)
                    .contains("vf=")
            );
        }
        assert_eq!(
            Route::Direct.verify(Source::Hdr, &frame, Output::Limited, false),
            Err(Failure::LocalColor(Source::Hdr))
        );
        assert_eq!(
            Route::first(Source::Auto).options(Output::Sdr, None, None),
            "pause=yes"
        );
    }

    #[test]
    fn only_a_recognized_source_and_real_sdr_decode_allow_server_fallback() {
        let mut info: Metadata =
            serde_json::from_value(json!({"DvProfile":5,"BitDepth":10,"RpuPresentFlag":1,
            "VideoRange":"HDR","VideoRangeType":"DOVI"}))
            .unwrap();
        assert!(info.server_can_map(P5));
        assert!(!info.server_can_map(Source::Auto));
        info.rpu_present_flag = None;
        assert!(!info.server_can_map(P5));
        info.rpu_present_flag = Some(1);
        info.dv_profile = Some(8);
        assert!(!info.server_can_map(P5));
        info.dv_profile = Some(5);
        info.video_range_type = Some("DOVIInvalid".into());
        assert!(!info.server_can_map(P5));
        let mut frame = Frame {
            profile: None,
            codec: "h264".into(),
            pixel_format: "yuv420p".into(),
            matrix: "bt.709".into(),
            transfer: "bt.1886".into(),
            primaries: "bt.709".into(),
            ..mapped()
        };
        let verify = |f: &Frame| Route::Server.verify(Source::ServerSdr, f, Output::Sdr, false);
        assert_eq!(verify(&frame), Ok(None));
        frame.transfer = "auto".into();
        assert_eq!(verify(&frame), Err(Failure::UnsafeServer));
        assert_eq!(verify(&mapped()), Err(Failure::UnsafeServer));
        assert_eq!(
            Route::Server.unavailable(Source::ServerSdr),
            Err(Failure::UnsafeServer)
        );
    }
}
