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
            && self.rpu_present_flag != Some(0);
        match original {
            Source::Auto
            | Source::DolbyVision {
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
            Source::ServerSdr => false,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Direct,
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
    has_video: bool,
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
        }
    }

    pub fn has_output(&self) -> bool {
        !self.out_matrix.is_empty()
    }

    fn dovi(&self) -> bool {
        self.matrix == "dolbyvision"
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
    pub fn first(source: Source, software: bool) -> Self {
        match source {
            Source::Auto | Source::Hdr => Self::Direct,
            Source::DolbyVision { .. } if software => Self::ReshapeSoftware,
            Source::DolbyVision { .. } => Self::ReshapeCopy,
            Source::ServerSdr => Self::Server,
        }
    }

    /// Scoped to one playlist entry by loadfile. No colour or hardware
    /// override survives into the next episode. Keep source resolution.
    pub fn options(self, output: Output) -> String {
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
                let color = match output {
                    Output::Sdr | Output::Limited => {
                        "colorspace=bt709:color_primaries=bt709:color_trc=bt709"
                    }
                    Output::Hdr10 => {
                        "colorspace=bt2020nc:color_primaries=bt2020:color_trc=smpte2084"
                    }
                };
                let format = if output == Output::Limited {
                    "yuv420p"
                } else {
                    "yuv420p10le"
                };
                // The inner [] quote lavfi, the outer [] keep the graph's
                // comma inside the loadfile option. Never feed an unreshaped
                // Profile 5 frame through if a later RPU is missing.
                options.push_str(&format!(",hwdec={hwdec},vf=[lavfi=[sidedata=mode=select:type=DOVI_METADATA,libplacebo=apply_dolbyvision=1:format={format}:range=tv:{color}]]"));
            }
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
            (Self::Direct, Source::Auto) => Err(Failure::Stream),
            _ => Err(Failure::LocalColor),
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
        let compatible = matches!(
            source,
            Source::DolbyVision {
                compatible_base: true
            }
        ) && frame.profile != Some(5);
        let fallback = || {
            if self == Self::ReshapeSoftware && !compatible {
                Err(Failure::LocalColor)
            } else {
                self.unavailable(source).map(Some)
            }
        };
        if self == Self::Direct
            && (frame.dovi()
                || frame.out_matrix == "dolbyvision"
                || frame.profile.is_some_and(|p| p > 0))
        {
            return Ok(Some(if software {
                Self::ReshapeSoftware
            } else {
                Self::ReshapeCopy
            }));
        }
        if matches!(self, Self::Direct | Self::CompatibleBase)
            && output == Output::Limited
            && matches!(frame.out_transfer.as_str(), "pq" | "hlg")
        {
            return Err(Failure::LocalColor);
        }
        if self == Self::Direct && !frame.has_video && source == Source::Auto {
            return Ok(None); // audio-only item
        }
        if !frame.embedded || !frame.has_output() {
            return fallback();
        }
        match self {
            Self::ReshapeSoftware | Self::ReshapeCopy => {
                if self == Self::ReshapeSoftware
                    && frame.profile == Some(5)
                    && !frame.matrix.is_empty()
                    && !frame.dovi()
                {
                    return Err(Failure::MissingMetadata);
                }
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
            Self::Direct
                if source == Source::Hdr && !matches!(frame.transfer.as_str(), "pq" | "hlg") =>
            {
                return fallback();
            }
            _ => {}
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Failure {
    #[error("The stream could not be played.")]
    Stream,
    #[error(
        "Dolby Vision or HDR conversion failed and Jellyfin could not confirm an SDR transcode."
    )]
    LocalColor,
    #[error("Jellyfin did not provide a verified SDR video stream.")]
    UnsafeServer,
    #[error(
        "The Profile 5 video is missing decoded Dolby Vision metadata and has no safe base layer."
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
            Err(Failure::LocalColor)
        );
        frame.profile = Some(5);
        frame.matrix = "auto".into();
        assert_eq!(
            Route::ReshapeSoftware.verify(HDR_BASE, &frame, Output::Sdr, true),
            Err(Failure::MissingMetadata)
        );
        assert_eq!(
            Route::ReshapeSoftware.unavailable(P5),
            Err(Failure::LocalColor)
        );
        assert_eq!(
            Route::ReshapeSoftware.unavailable(HDR_BASE),
            Ok(Route::CompatibleBase)
        );
        assert_eq!(
            Route::CompatibleBase.unavailable(HDR_BASE),
            Err(Failure::LocalColor)
        );
    }

    #[test]
    fn matching_output_is_required_and_only_pq_drawables_get_pq() {
        let mut frame = mapped();
        assert_eq!(Output::default(), Output::Sdr);
        let sdr = Route::first(P5, true).options(Output::default());
        assert!(sdr.contains("apply_dolbyvision=1") && sdr.contains("color_trc=bt709"));
        assert!(!sdr.contains("target-trc=pq"));
        let hdr = Route::first(P5, false).options(Output::Hdr10);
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
                !Route::first(Source::Hdr, false)
                    .options(output)
                    .contains("vf=")
            );
        }
        assert_eq!(
            Route::Direct.verify(Source::Hdr, &frame, Output::Limited, false),
            Err(Failure::LocalColor)
        );
        assert_eq!(
            Route::first(Source::Auto, false).options(Output::Sdr),
            "pause=yes"
        );
    }

    #[test]
    fn only_a_recognized_source_and_real_sdr_decode_allow_server_fallback() {
        let mut info: Metadata = serde_json::from_value(json!({"DvProfile":5,"BitDepth":10,
            "VideoRange":"HDR","VideoRangeType":"DOVI"}))
        .unwrap();
        assert!(info.server_can_map(P5));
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
