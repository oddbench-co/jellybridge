//! Infrastructure services: media playback pipeline (mpv worker, token-hiding
//! loopback proxy, GL render bridge) and Jellyfin playback preparation.

pub mod artwork;
pub mod color;
pub mod dns;
pub mod home_snapshot;
pub mod keep_awake;
pub mod libmpv;
pub mod playback;
pub mod player;
pub mod portal;
pub mod proxy;
pub mod render;
pub mod session;
#[cfg(target_os = "linux")]
pub(crate) mod vulkan;
