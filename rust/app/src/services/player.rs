//! Serialized access to libmpv's ordinary client API.
//!
//! The render context deliberately lives elsewhere on the window's thread, inside egui paint callbacks.
//! No normal client call is made by the render notifier or mpv callbacks.
//!
//! mpv does not exist until playback is first asked for: the worker thread
//! starts empty, and the first [`PlayerCommand::Prepare`] or `Load` loads
//! libmpv (see `services::libmpv`) and builds the core. A session that only
//! browses never maps mpv's ~200 libraries.

use std::marker::PhantomData;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SendError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::libmpv::{
    self, END_FILE_REASON_EOF, END_FILE_REASON_ERROR, Event, Mpv, Value, mpv_handle,
};

const PROGRESS_POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug)]
pub enum PlayerCommand {
    /// Load libmpv and build the player now, ahead of a `Load`: sent the
    /// moment playback is asked for, so the ~70 ms library load overlaps the
    /// server round trips instead of following them. A no-op once built.
    Prepare,
    Load {
        uri: String,
        start_seconds: f64,
        subtitles: Vec<PlayerSubtitleFile>,
        audio_source_index: Option<i64>,
        /// `None` starts without subtitles.
        subtitle_source_index: Option<i64>,
        /// Jellyfin's indexes of the item's external streams (subtitle and
        /// audio files beside the video). Jellyfin counts them among the
        /// container's streams, so they are needed to turn mpv's container
        /// index into Jellyfin's; see [`jellyfin_stream_index`].
        external_stream_indexes: Vec<i64>,
    },
    /// Attaches a subtitle that finished downloading after playback began.
    AddSubtitle {
        /// The `uri` of the [`Self::Load`] it belongs to: by the time it
        /// arrives another file may be playing.
        uri: String,
        subtitle: PlayerSubtitleFile,
    },
    /// mpv properties from the user's settings (audio channels, subtitle
    /// look), applied as they are.
    Configure(Vec<(&'static str, String)>),
    /// Report [`PlayerEvent::Stats`] with every position poll (the OSD's
    /// Playback Info panel is open), or stop.
    Stats(bool),
    TogglePaused,
    SeekRelative(f64),
    SeekAbsolute(f64),
    SetVolume(f64),
    ToggleMuted,
    SetSpeed(f64),
    SetAspect(AspectMode),
    SelectAudio(i64),
    SelectSubtitle(Option<i64>),
    Stop,
    /// Destroy mpv until playback is asked for again, once the window has
    /// released the render context. Ignored if a new file is loading.
    Unload,
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerTrack {
    pub id: i64,
    pub label: String,
    /// Jellyfin's stream index, of embedded tracks and added files alike.
    pub source_index: Option<i64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub external_filename: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PlayerSubtitleFile {
    pub path: PathBuf,
    pub source_index: i64,
    pub language: Option<String>,
    pub title: Option<String>,
}

/// How the video fills the window, as in Jellyfin's aspect ratio menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AspectMode {
    /// Letterboxed at the source aspect.
    #[default]
    Auto,
    /// Zoomed to fill, cropping the overflow.
    Cover,
    /// Stretched to the window, ignoring the source aspect.
    Fill,
}

impl AspectMode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Cover, Self::Fill];

    /// mpv's `keepaspect` and `panscan` for this mode. They are global
    /// options, so a choice carries over to the next file.
    fn mpv_properties(self) -> (bool, f64) {
        match self {
            Self::Auto => (true, 0.0),
            Self::Cover => (true, 1.0),
            Self::Fill => (false, 0.0),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayerChapter {
    pub time: f64,
    pub title: Option<String>,
}

#[derive(Clone, Debug)]
pub enum HardwareDecodePath {
    Direct(String),
    CopyBack(String),
    Software,
}

impl std::fmt::Display for HardwareDecodePath {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Direct(name) => write!(formatter, "hardware/direct ({name})"),
            Self::CopyBack(name) => write!(formatter, "hardware/copy-back ({name})"),
            Self::Software => formatter.write_str("software"),
        }
    }
}

#[derive(Clone, Debug)]
pub enum PlayerEvent {
    /// The first picture is out.
    Loaded,
    Paused(bool),
    Volume(f64),
    Muted(bool),
    Speed(f64),
    /// mpv stalled waiting for the network cache.
    Buffering(bool),
    Position {
        seconds: f64,
        duration: f64,
    },
    Tracks {
        audio: Vec<PlayerTrack>,
        subtitles: Vec<PlayerTrack>,
        selected_audio: Option<i64>,
        selected_subtitle: Option<i64>,
    },
    Chapters(Vec<PlayerChapter>),
    HardwarePath(HardwareDecodePath),
    /// Playback Info's live numbers, while it is open.
    Stats {
        width: i64,
        height: i64,
        dropped_frames: i64,
    },
    /// The media played to its end (not stopped or replaced).
    Ended,
    /// mpv was built and its render client is waiting in the
    /// [`RenderClientSlot`]: the window should draw so the render context
    /// gets created.
    RendererAvailable,
    /// mpv stopped with nothing queued; its video output is gone, so the
    /// render context can be released without waiting on it.
    Idle,
    Error(String),
}

pub struct PlayerWorker {
    sender: PlayerSender,
    thread: Option<JoinHandle<()>>,
}

/// Owner of the client handle used only to create the render context.
/// Bound to the window's thread, which created the context from it.
pub struct RenderClient {
    context: NonNull<mpv_handle>,
    _thread_bound: PhantomData<Rc<()>>,
}

impl RenderClient {
    pub(crate) fn as_ptr(&self) -> *mut mpv_handle {
        self.context.as_ptr()
    }
}

impl Drop for RenderClient {
    fn drop(&mut self) {
        if let Some(api) = libmpv::loaded() {
            unsafe { api.destroy(self.context.as_ptr()) };
        }
    }
}

/// Hands the render client from the worker, which builds mpv, to the
/// window, which builds the render context from it.
#[derive(Clone, Default)]
pub struct RenderClientSlot(Arc<SlotInner>);

#[derive(Default)]
struct SlotInner {
    state: Mutex<ClientState>,
    /// Set by the worker when mpv has stopped with nothing queued, cleared
    /// when a load starts.
    idle: AtomicBool,
}

#[derive(Default)]
enum ClientState {
    #[default]
    Pending,
    Ready(SendHandle),
    Failed(String),
    Taken,
}

/// SAFETY: a client handle may be used from any thread; it is moved, never
/// shared, from the worker to the window.
struct SendHandle(NonNull<mpv_handle>);
unsafe impl Send for SendHandle {}

/// What [`RenderClientSlot::take`] found.
pub enum RenderClientState {
    /// mpv is not built yet (or never was asked for).
    Pending,
    Ready(RenderClient),
    Failed(String),
}

impl RenderClientSlot {
    /// Takes the client once it exists. Call on the window's thread.
    pub fn take(&self) -> RenderClientState {
        let Ok(mut state) = self.0.state.lock() else {
            return RenderClientState::Failed("render client slot poisoned".into());
        };
        match std::mem::replace(&mut *state, ClientState::Taken) {
            ClientState::Ready(handle) => RenderClientState::Ready(RenderClient {
                context: handle.0,
                _thread_bound: PhantomData,
            }),
            ClientState::Failed(message) => {
                *state = ClientState::Failed(message.clone());
                RenderClientState::Failed(message)
            }
            other => {
                *state = other;
                RenderClientState::Pending
            }
        }
    }

    fn publish(&self, state: ClientState) {
        if let Ok(mut slot) = self.0.state.lock() {
            *slot = state;
        }
    }

    /// Whether mpv has finished stopping and nothing is queued to play.
    pub fn player_idle(&self) -> bool {
        self.0.idle.load(Ordering::Acquire)
    }

    fn set_idle(&self, idle: bool) {
        self.0.idle.store(idle, Ordering::Release);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlayerCreateError {
    #[error(transparent)]
    Mpv(#[from] libmpv::Error),
    #[error("libmpv refused to create the dedicated render client")]
    RenderClientUnavailable,
    #[error("failed to start the serialized player worker")]
    WorkerThread(#[source] std::io::Error),
}

/// Queues a command for the mpv worker and wakes it. The worker sleeps
/// inside `mpv_wait_event`, so it costs nothing while idle and reacts to a
/// command or an mpv event at once; `mpv_wakeup` is what interrupts that wait
/// for a command.
#[derive(Clone)]
pub struct PlayerSender {
    sender: Sender<PlayerCommand>,
    wake: Arc<WakeTarget>,
}

/// The worker's mpv handle, for `mpv_wakeup` only. The worker clears it
/// before the handle is destroyed, so a sender that outlives the player
/// never touches freed memory.
struct WakeTarget(Mutex<Option<NonNull<mpv_handle>>>);

// SAFETY: the pointer is only passed to `mpv_wakeup`, which libmpv documents
// as callable from any thread, and only while the mutex says it is alive.
unsafe impl Send for WakeTarget {}
unsafe impl Sync for WakeTarget {}

impl WakeTarget {
    fn wake(&self) {
        if let Ok(handle) = self.0.lock()
            && let Some(handle) = *handle
            && let Some(api) = libmpv::loaded()
        {
            unsafe { api.wakeup(handle.as_ptr()) };
        }
    }

    fn set(&self, handle: NonNull<mpv_handle>) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some(handle);
        }
    }

    fn clear(&self) {
        if let Ok(mut handle) = self.0.lock() {
            *handle = None;
        }
    }
}

impl PlayerSender {
    pub fn send(&self, command: PlayerCommand) -> Result<(), SendError<PlayerCommand>> {
        self.sender.send(command)?;
        self.wake.wake();
        Ok(())
    }
}

impl PlayerWorker {
    pub fn command_sender(&self) -> PlayerSender {
        self.sender.clone()
    }

    pub fn shutdown(mut self) {
        let _ = self.sender.send(PlayerCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            if thread.join().is_ok() {
                tracing::info!("serialized mpv worker stopped");
            } else {
                tracing::error!("serialized mpv worker panicked during shutdown");
            }
        }
    }
}

impl Drop for PlayerWorker {
    fn drop(&mut self) {
        let _ = self.sender.send(PlayerCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Starts the player's worker thread. It holds no mpv until playback is
/// first asked for; the render client appears in the returned slot then.
pub fn create_player(
    event_sink: impl Fn(PlayerEvent) + Send + 'static,
) -> Result<(RenderClientSlot, PlayerWorker), PlayerCreateError> {
    let slot = RenderClientSlot::default();
    let (sender, receiver) = mpsc::channel();
    let wake = Arc::new(WakeTarget(Mutex::new(None)));
    let worker_wake = Arc::clone(&wake);
    let worker_slot = slot.clone();
    let thread = thread::Builder::new()
        .name("jellybridge-mpv".to_owned())
        .spawn(move || worker_main(receiver, &worker_wake, &worker_slot, event_sink))
        .map_err(PlayerCreateError::WorkerThread)?;
    Ok((
        slot,
        PlayerWorker {
            sender: PlayerSender { sender, wake },
            thread: Some(thread),
        },
    ))
}

/// Loads libmpv and builds the core, and the render client the window needs.
fn build_mpv() -> Result<(Mpv, NonNull<mpv_handle>), PlayerCreateError> {
    let started = Instant::now();
    // `config = false` below means mpv reads no configuration file, so without
    // this there is no way to exercise the software decode path on demand --
    // which is how a fault specific to it went unnoticed. Matches the
    // `JELLYBRIDGE_GL_DEBUG` / `JELLYBRIDGE_GL_SENTINEL` convention in
    // `services/render.rs`.
    let hwdec = std::env::var("JELLYBRIDGE_HWDEC").unwrap_or_else(|_| "auto-safe".to_owned());
    tracing::info!(%hwdec, "requested libmpv hardware decoding mode");
    let core = Mpv::create()?;
    core.set_option("vo", "libmpv")?;
    core.set_option("hwdec", &hwdec)?;
    core.set_option("config", "no")?;
    core.set_option("terminal", "no")?;
    core.set_option("input-default-bindings", "no")?;
    core.set_option("keep-open", "yes")?;
    // Automated test and measurement runs play real media, and must not
    // make sound on the machine they run on.
    if std::env::var_os("JELLYBRIDGE_MUTE").is_some() {
        core.set_option("ao", "null")?;
    }
    // mpv starts a Lua VM on its own thread for each of its built-in
    // scripts. They exist for mpv's own OSD and command line, none of which
    // this app has: the UI is egui, playback is driven through the command
    // API, and the URL always comes from the loopback proxy, so ytdl can
    // only ever be dead weight. Measured: seven threads and their VMs.
    // `config = no` above does not cover these -- they are built in, not
    // loaded from the config directory.
    // These options only exist in an mpv built with Lua; the bundled Linux
    // libmpv is built without it (so there is nothing to switch off), and
    // setting one there fails with "option not found".
    for option in [
        "osc",
        "ytdl",
        "load-scripts",
        "load-stats-overlay",
        "load-console",
        "load-select",
        "load-positioning",
        "load-commands",
        "load-context-menu",
        "load-auto-profiles",
    ] {
        match core.set_option(option, "no") {
            Err(super::libmpv::Error::Mpv {
                code: OPTION_NOT_FOUND,
                ..
            }) => {}
            other => other?,
        }
    }
    if let Some(interop) = super::render::preferred_hwdec_interop() {
        tracing::info!(interop, "libmpv hardware-decode interop");
        core.set_option("gpu-hwdec-interop", interop)?;
    }
    // `JELLYBRIDGE_MPV_OPTIONS=name=value,name=value`: any further mpv
    // option, for measuring a setting (cache sizes, decoder frames)
    // without a rebuild. Applied last, so it overrides the above.
    if let Ok(options) = std::env::var("JELLYBRIDGE_MPV_OPTIONS") {
        for option in options.split(',').filter(|option| !option.is_empty()) {
            let (name, value) = option.split_once('=').unwrap_or((option, "yes"));
            tracing::info!(name, value, "extra libmpv option");
            core.set_option(name, value)?;
        }
    }
    core.initialize()?;
    configure_observers(&core)?;
    let render_client = core
        .create_client(c"jellybridge_render")
        .ok_or(PlayerCreateError::RenderClientUnavailable)?;
    tracing::info!(
        ms = started.elapsed().as_secs_f64() * 1000.0,
        "libmpv player built"
    );
    Ok((core, render_client))
}

/// Before playback is first asked for there is no mpv to wait on, so the
/// worker sleeps on its channel; a command that would only act on a playing
/// file (a stop at sign-out, say) is dropped rather than loading mpv for it.
fn worker_main(
    receiver: Receiver<PlayerCommand>,
    wake: &WakeTarget,
    slot: &RenderClientSlot,
    event_sink: impl Fn(PlayerEvent),
) {
    loop {
        let command = match receiver.recv() {
            Ok(PlayerCommand::Shutdown) | Err(_) => return,
            Ok(command @ (PlayerCommand::Prepare | PlayerCommand::Load { .. })) => command,
            Ok(_) => continue,
        };
        match build_mpv() {
            Ok((mpv, render_client)) => {
                wake.set(mpv_handle_of(&mpv));
                slot.publish(ClientState::Ready(SendHandle(render_client)));
                event_sink(PlayerEvent::RendererAvailable);
                match worker_loop(mpv, command, &receiver, wake, slot, &event_sink) {
                    WorkerExit::Shutdown => return,
                    // Back to no mpv at all: the decoder's pools, its CUDA
                    // device and mpv's threads went with the core (measured
                    // ~190 MB still resident after a 4K film without this).
                    // libmpv stays loaded, so rebuilding is ~2 ms.
                    WorkerExit::Unloaded => {
                        slot.publish(ClientState::Pending);
                        trim_heap();
                        tracing::info!("libmpv player unloaded");
                    }
                }
            }
            Err(error) => {
                tracing::error!(%error, "could not start libmpv");
                slot.publish(ClientState::Failed(error.to_string()));
                event_sink(PlayerEvent::Error(format!(
                    "The player could not start: {error}"
                )));
            }
        }
    }
}

/// `MPV_ERROR_OPTION_NOT_FOUND` from mpv's client.h.
const OPTION_NOT_FOUND: i32 = -5;

enum WorkerExit {
    Shutdown,
    Unloaded,
}

fn mpv_handle_of(mpv: &Mpv) -> NonNull<mpv_handle> {
    NonNull::new(mpv.handle()).expect("a created mpv handle is never null")
}

struct PendingLoad {
    start_seconds: f64,
    audio_source_index: Option<i64>,
}

fn worker_loop(
    mpv: Mpv,
    first: PlayerCommand,
    receiver: &Receiver<PlayerCommand>,
    wake: &WakeTarget,
    slot: &RenderClientSlot,
    event_sink: &impl Fn(PlayerEvent),
) -> WorkerExit {
    let mut load_state = LoadState::default();
    let mut exit = WorkerExit::Shutdown;
    if matches!(first, PlayerCommand::Load { .. }) {
        slot.set_idle(false);
    }
    if let Err(error) = apply_command(&mpv, first, &mut load_state, event_sink) {
        event_sink(PlayerEvent::Error(format!(
            "player command failed: {error}"
        )));
    }
    // The position only moves while a file is loaded and not paused; only
    // then is it polled. Otherwise the thread sleeps in `mpv_wait_event` until
    // mpv has an event or `PlayerSender` wakes it for a command.
    let mut loaded = false;
    let mut paused = false;
    // mpv's own word for having no file, neither playing nor opening.
    let mut nothing_open = false;
    let mut poll_now = false;
    let mut stats = false;
    let mut next_progress_poll = Instant::now();
    'worker: loop {
        loop {
            match receiver.try_recv() {
                Ok(PlayerCommand::Shutdown) | Err(TryRecvError::Disconnected) => break 'worker,
                Ok(PlayerCommand::Unload) => {
                    if !loaded && load_state.pending_load.is_none() {
                        exit = WorkerExit::Unloaded;
                        break 'worker;
                    }
                }
                Ok(PlayerCommand::Stats(enabled)) => {
                    stats = enabled;
                    poll_now = enabled;
                }
                Ok(command) => {
                    if matches!(command, PlayerCommand::Load { .. }) {
                        slot.set_idle(false);
                        // A new item starts with Playback Info closed.
                        stats = false;
                    }
                    let left = matches!(command, PlayerCommand::Stop);
                    if let Err(error) = apply_command(&mpv, command, &mut load_state, event_sink) {
                        event_sink(PlayerEvent::Error(format!(
                            "player command failed: {error}"
                        )));
                    }
                    // The file did not open, or the server had none: no
                    // END_FILE follows that would say so.
                    if left && nothing_open {
                        slot.set_idle(true);
                    }
                }
                Err(TryRecvError::Empty) => break,
            }
        }

        // Negative waits forever. After the first event the rest of the queue
        // is drained without waiting.
        // A poll asked for now (Playback Info opened while paused) must not
        // wait for mpv's next event.
        let mut timeout = if poll_now {
            0.0
        } else if loaded && !paused {
            next_progress_poll
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
        } else {
            -1.0
        };
        while let Some(event) = mpv.wait_event(timeout) {
            timeout = 0.0;
            match event {
                Ok(Event::FileLoaded) => {
                    if let Some(load) = load_state.pending_load.take() {
                        if let Err(error) = prepare_start(&mpv, &load, &load_state) {
                            event_sink(PlayerEvent::Error(format!(
                                "post-load setup failed: {error}"
                            )));
                        }
                        // The interface and the reports count on a title that
                        // starts running, and were reset to that after a
                        // pause pressed early.
                        if load_state.open_paused {
                            event_sink(PlayerEvent::Paused(true));
                        }
                    }
                }
                Ok(Event::PropertyChange {
                    name: "pause",
                    value: Some(Value::Flag(value)),
                }) => {
                    paused = value;
                    poll_now = true;
                    event_sink(PlayerEvent::Paused(value));
                }
                Ok(Event::PropertyChange {
                    name: "idle-active",
                    value: Some(Value::Flag(value)),
                }) => {
                    nothing_open = value;
                    // Can come after the viewer has left.
                    if nothing_open && load_state.uri.is_empty() {
                        slot.set_idle(true);
                    }
                }
                Ok(Event::PropertyChange {
                    name: "volume",
                    value: Some(Value::Double(value)),
                }) => {
                    event_sink(PlayerEvent::Volume(value));
                }
                Ok(Event::PropertyChange {
                    name: "mute",
                    value: Some(Value::Flag(value)),
                }) => {
                    event_sink(PlayerEvent::Muted(value));
                }
                Ok(Event::PropertyChange {
                    name: "speed",
                    value: Some(Value::Double(value)),
                }) => {
                    event_sink(PlayerEvent::Speed(value));
                }
                Ok(Event::PropertyChange {
                    name: "paused-for-cache",
                    value: Some(Value::Flag(value)),
                }) => {
                    event_sink(PlayerEvent::Buffering(value));
                }
                Ok(Event::PropertyChange {
                    name: "hwdec-current",
                    value: Some(Value::Str(value)),
                }) => {
                    event_sink(PlayerEvent::HardwarePath(classify_hwdec(value)));
                }
                // With keep-open, a file that plays to the end stays open and
                // reports `eof-reached` instead; END_FILE then only means the
                // file was stopped or replaced (leaving, or the next episode),
                // which must not read as "ended" -- that starts autoplay.
                Ok(Event::EndFile(reason)) => {
                    tracing::info!(reason, "libmpv ended media");
                    loaded = false;
                    // Stopped with nothing queued: the demuxer cache and the
                    // decoder's buffers were just freed (~180 MB after a 4K
                    // film), but glibc keeps freed pages unless asked.
                    if load_state.pending_load.is_none() {
                        trim_heap();
                        slot.set_idle(true);
                        event_sink(PlayerEvent::Idle);
                    }
                    if reason == END_FILE_REASON_EOF {
                        event_sink(PlayerEvent::Ended);
                    } else if reason == END_FILE_REASON_ERROR {
                        event_sink(PlayerEvent::Error("The stream could not be played".into()));
                    }
                }
                Ok(Event::PropertyChange {
                    name: "eof-reached",
                    value: Some(Value::Flag(true)),
                }) => {
                    tracing::info!("libmpv reached the end of the media");
                    event_sink(PlayerEvent::Ended);
                }
                // The first picture is out, or the one a seek led to. A seek
                // while paused moves the position without the clock running:
                // report where it landed.
                Ok(Event::PlaybackRestart) => {
                    poll_now = true;
                    let Some(subtitles) = load_state.take_subtitles_to_start() else {
                        continue;
                    };
                    tracing::info!("libmpv loaded media");
                    let hardware = mpv
                        .get_string("hwdec-current")
                        .map(|value| classify_hwdec(&value))
                        .unwrap_or(HardwareDecodePath::Software);
                    tracing::info!(decode_path = %hardware, "classified libmpv decode path");
                    loaded = true;
                    event_sink(PlayerEvent::Loaded);
                    event_sink(PlayerEvent::HardwarePath(hardware));
                    if let Err(error) = start_subtitles(&mpv, &subtitles, &mut load_state) {
                        event_sink(PlayerEvent::Error(format!(
                            "post-load setup failed: {error}"
                        )));
                    }
                    event_sink(read_tracks(&mpv, &load_state));
                    event_sink(read_chapters(&mpv));
                }
                Ok(Event::Shutdown) => break 'worker,
                Ok(_) => {}
                Err(error) => {
                    event_sink(PlayerEvent::Error(format!("player event failed: {error}")))
                }
            }
        }
        if poll_now || (loaded && !paused && Instant::now() >= next_progress_poll) {
            poll_now = false;
            next_progress_poll = Instant::now() + PROGRESS_POLL_INTERVAL;
            if let (Ok(seconds), Ok(duration)) = (mpv.get_f64("time-pos"), mpv.get_f64("duration"))
                && seconds.is_finite()
                && duration.is_finite()
                && duration > 0.0
            {
                event_sink(PlayerEvent::Position {
                    seconds: seconds.clamp(0.0, duration),
                    duration,
                });
            }
            if stats {
                event_sink(PlayerEvent::Stats {
                    width: mpv
                        .get_i64("video-params/w")
                        .or_else(|_| mpv.get_i64("width"))
                        .unwrap_or(0),
                    height: mpv
                        .get_i64("video-params/h")
                        .or_else(|_| mpv.get_i64("height"))
                        .unwrap_or(0),
                    dropped_frames: mpv.get_i64("frame-drop-count").unwrap_or(0)
                        + mpv.get_i64("decoder-frame-drop-count").unwrap_or(0),
                });
            }
        }
    }

    wake.clear();
    if matches!(exit, WorkerExit::Shutdown) {
        log_frame_drops(&mpv);
        let _ = mpv.command(&["stop"]);
    }
    // Dropping `mpv` destroys the last handle (the window destroyed the render
    // client first), which shuts the core down.
    exit
}

fn configure_observers(mpv: &Mpv) -> Result<(), libmpv::Error> {
    mpv.disable_deprecated_events()?;
    mpv.observe_flag("pause", 1)?;
    mpv.observe_double("volume", 2)?;
    mpv.observe_string("hwdec-current", 3)?;
    mpv.observe_flag("mute", 4)?;
    mpv.observe_double("speed", 5)?;
    mpv.observe_flag("paused-for-cache", 6)?;
    mpv.observe_flag("eof-reached", 7)?;
    mpv.observe_flag("idle-active", 8)?;
    Ok(())
}

/// What the worker carries from one command to the next for the current file.
#[derive(Default)]
struct LoadState {
    /// Set by `Load`, taken by FileLoaded.
    pending_load: Option<PendingLoad>,
    /// The subtitle files that are here before the first picture is, which
    /// they wait for; `None` from then on. See [`start_subtitles`].
    waiting_subtitles: Option<Vec<PlayerSubtitleFile>>,
    /// From `Load`: which file this is about. Empty when stopped.
    uri: String,
    /// From `Load`: the Jellyfin index of the subtitle to start with, which
    /// may still be on its way as a file.
    wanted_subtitle: Option<i64>,
    /// The user chose a subtitle track (or none) since this file loaded, so
    /// a subtitle that finishes downloading later must not override that.
    subtitle_chosen: bool,
    /// From `Load`, for the whole file: see [`jellyfin_stream_index`].
    external_stream_indexes: Vec<i64>,
    /// The subtitle files added so far: path and Jellyfin index.
    added_subtitles: Vec<(String, i64)>,
    /// The viewer pressed pause for a title that was still opening. Ends with
    /// that title, unlike mpv's own `pause`.
    open_paused: bool,
}

impl LoadState {
    /// Nothing plays yet: the server is still being asked for the title, or
    /// mpv is opening its file.
    fn is_opening(&self) -> bool {
        self.uri.is_empty() || self.pending_load.is_some()
    }

    /// Adds a subtitle file to the playing video, switched on if it is the
    /// one to start with and the viewer has not picked anything since.
    fn add_subtitle(
        &mut self,
        mpv: &Mpv,
        subtitle: &PlayerSubtitleFile,
    ) -> Result<(), libmpv::Error> {
        let Some(path) = subtitle.path.to_str() else {
            return Ok(());
        };
        self.added_subtitles
            .push((path.to_owned(), subtitle.source_index));
        let flag = self.sub_add_flag(subtitle.source_index);
        let title = subtitle.title.as_deref().unwrap_or("");
        let language = subtitle.language.as_deref().unwrap_or("");
        tracing::debug!(
            flag,
            source_index = subtitle.source_index,
            "adding a subtitle file"
        );
        mpv.command(&["sub-add", path, flag, title, language])
    }

    /// The subtitle files to add now that mpv says playback (re)started: once
    /// for each file, and not for the last sign of the one before it, which
    /// can still arrive while this one is opening.
    fn take_subtitles_to_start(&mut self) -> Option<Vec<PlayerSubtitleFile>> {
        if self.pending_load.is_some() {
            return None;
        }
        self.waiting_subtitles.take()
    }

    /// mpv's `sub-add` selection flag for a subtitle file.
    ///
    /// Every file but the one to start with is added with `auto`, which mpv
    /// defines as "don't select the subtitle" once playback has started (both
    /// add paths run after FileLoaded). The other flag, `cached`, is *not* a
    /// quiet add: mpv's manual defines it as "select the subtitle",
    /// deduplicated by file name, so using it here turned every subtitle on as
    /// it finished downloading, even for someone who had them off.
    fn sub_add_flag(&self, source_index: i64) -> &'static str {
        if !self.subtitle_chosen && self.wanted_subtitle == Some(source_index) {
            "select"
        } else {
            "auto"
        }
    }

    /// Jellyfin's index for one of mpv's tracks: an added file by its path,
    /// an embedded track by its place in the container.
    fn source_index(&self, external_filename: Option<&str>, ff_index: Option<i64>) -> Option<i64> {
        match external_filename {
            Some(path) => self
                .added_subtitles
                .iter()
                .find(|(added, _)| added == path)
                .map(|(_, index)| *index),
            None => ff_index
                .map(|ff_index| jellyfin_stream_index(ff_index, &self.external_stream_indexes)),
        }
    }
}

fn apply_command(
    mpv: &Mpv,
    command: PlayerCommand,
    state: &mut LoadState,
    event_sink: &impl Fn(PlayerEvent),
) -> Result<(), libmpv::Error> {
    match command {
        PlayerCommand::Prepare | PlayerCommand::Stats(_) => Ok(()),
        PlayerCommand::Configure(options) => {
            for (name, value) in options {
                if let Err(error) = mpv.set_property(name, Value::Str(&value)) {
                    tracing::warn!(name, value, %error, "mpv setting not applied");
                }
            }
            Ok(())
        }
        PlayerCommand::Load {
            uri,
            start_seconds,
            subtitles,
            audio_source_index,
            subtitle_source_index,
            external_stream_indexes,
        } => {
            // Speed is a global option; like Jellyfin, each item starts at 1x.
            let loading = mpv
                .set_property("speed", Value::Double(1.0))
                .and_then(|()| mpv.command(&["loadfile", &uri, "replace"]));
            // With no title to replace, a pause was pressed for this one, on
            // the player that waits for the server.
            let open_paused = state.uri.is_empty() && state.open_paused;
            *state = LoadState {
                pending_load: Some(PendingLoad {
                    start_seconds,
                    audio_source_index,
                }),
                waiting_subtitles: Some(subtitles),
                uri,
                wanted_subtitle: subtitle_source_index,
                external_stream_indexes,
                open_paused,
                ..LoadState::default()
            };
            loading
        }
        PlayerCommand::AddSubtitle { uri, subtitle } => {
            if uri != state.uri {
                tracing::debug!("a subtitle of a file no longer playing was dropped");
                return Ok(());
            }
            // Nothing to see yet, so `start_subtitles` has not run: hand the
            // subtitle over rather than racing it. Opening a large remux
            // takes long enough that this is the common case for the first
            // subtitle to arrive.
            if let Some(waiting) = state.waiting_subtitles.as_mut() {
                waiting.push(subtitle);
                return Ok(());
            }
            state.add_subtitle(mpv, &subtitle)?;
            // The track list is the only thing the subtitle menu is built
            // from, so it has to be re-read for the new entry to appear.
            event_sink(read_tracks(mpv, state));
            Ok(())
        }
        PlayerCommand::TogglePaused if state.is_opening() => {
            state.open_paused = !state.open_paused;
            event_sink(PlayerEvent::Paused(state.open_paused));
            Ok(())
        }
        PlayerCommand::TogglePaused => mpv.command(&["cycle", "pause"]),
        PlayerCommand::SeekRelative(seconds) => {
            mpv.command(&["seek", &seconds.to_string(), "relative+exact"])
        }
        PlayerCommand::SeekAbsolute(seconds) => {
            mpv.command(&["seek", &seconds.max(0.0).to_string(), "absolute+exact"])
        }
        PlayerCommand::SetVolume(volume) => {
            mpv.set_property("volume", Value::Double(volume.clamp(0.0, 100.0)))
        }
        PlayerCommand::ToggleMuted => mpv.command(&["cycle", "mute"]),
        PlayerCommand::SetSpeed(speed) => {
            mpv.set_property("speed", Value::Double(speed.clamp(0.25, 4.0)))
        }
        PlayerCommand::SetAspect(mode) => {
            let (keep_aspect, panscan) = mode.mpv_properties();
            mpv.set_property("keepaspect", Value::Flag(keep_aspect))?;
            mpv.set_property("panscan", Value::Double(panscan))
        }
        PlayerCommand::SelectAudio(id) => mpv.set_property("aid", Value::Int(id)),
        PlayerCommand::SelectSubtitle(choice) => {
            state.subtitle_chosen = true;
            match choice {
                Some(id) => mpv.set_property("sid", Value::Int(id)),
                None => mpv.set_property("sid", Value::Str("no")),
            }
        }
        PlayerCommand::Stop => {
            log_frame_drops(mpv);
            state.uri.clear();
            // Left while still opening: nothing is coming any more, and the
            // player may be unloaded.
            state.pending_load = None;
            state.open_paused = false;
            mpv.command(&["stop"])
        }
        PlayerCommand::Shutdown | PlayerCommand::Unload => Ok(()),
    }
}

/// Returns freed heap pages to the system. glibc keeps them for reuse, which
/// after playback means holding the memory of a cache that no longer exists.
pub fn trim_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let started = Instant::now();
        // SAFETY: malloc_trim only releases memory the allocator holds free.
        unsafe { libc::malloc_trim(0) };
        tracing::debug!(
            ms = started.elapsed().as_secs_f64() * 1000.0,
            "heap trimmed"
        );
    }
}

/// Frames the decoder skipped and frames the output dropped for being late,
/// for the file that is about to stop. Zero on both is smooth playback; it is
/// what any change to caching or decoding has to keep.
fn log_frame_drops(mpv: &Mpv) {
    if let (Ok(output), Ok(decoder)) = (
        mpv.get_i64("frame-drop-count"),
        mpv.get_i64("decoder-frame-drop-count"),
    ) {
        tracing::info!(output, decoder, "libmpv dropped frames");
    }
}

/// Reads the loaded file's chapter list through the same indexed
/// sub-property mechanism as [`read_tracks`], which needs no node API.
fn read_chapters(mpv: &Mpv) -> PlayerEvent {
    let count = mpv.get_i64("chapter-list/count").unwrap_or(0);
    let mut chapters = Vec::new();
    for index in 0..count.max(0) {
        let Ok(time) = mpv.get_f64(&format!("chapter-list/{index}/time")) else {
            continue;
        };
        if !time.is_finite() || time < 0.0 {
            continue;
        }
        let title = mpv.get_string(&format!("chapter-list/{index}/title")).ok();
        chapters.push(PlayerChapter { time, title });
    }
    chapters.sort_by(|a, b| a.time.total_cmp(&b.time));
    PlayerEvent::Chapters(chapters)
}

/// Jellyfin's index for the container stream mpv reports as `ff_index`.
///
/// Jellyfin numbers a file's streams in one sequence with its external
/// files: Jellyfin 10.9 and later put the external ones first and shift every
/// container stream up by their count, older servers append them. Walking the
/// external indexes in order and stepping over each one at or below the
/// candidate handles both, and any mix. Without this, a movie with an
/// external subtitle matched each Jellyfin audio stream to the container
/// stream after it: the menu lost a track and the wrong one could play.
fn jellyfin_stream_index(ff_index: i64, external_stream_indexes: &[i64]) -> i64 {
    let mut sorted = external_stream_indexes.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    sorted.into_iter().fold(
        ff_index,
        |index, external| {
            if external <= index { index + 1 } else { index }
        },
    )
}

/// [`track_lists`] and what is selected, for the player's menus.
fn read_tracks(mpv: &Mpv, state: &LoadState) -> PlayerEvent {
    let (audio, subtitles) = track_lists(mpv, state);
    PlayerEvent::Tracks {
        audio,
        subtitles,
        selected_audio: mpv.get_i64("aid").ok(),
        selected_subtitle: mpv.get_i64("sid").ok(),
    }
}

/// mpv's audio and subtitle tracks, each with its Jellyfin stream index in
/// `source_index`.
fn track_lists(mpv: &Mpv, state: &LoadState) -> (Vec<PlayerTrack>, Vec<PlayerTrack>) {
    let count = mpv.get_i64("track-list/count").unwrap_or(0);
    let mut audio = Vec::new();
    let mut subtitles = Vec::new();
    for index in 0..count.max(0) {
        let prefix = format!("track-list/{index}");
        let Ok(id) = mpv.get_i64(&format!("{prefix}/id")) else {
            continue;
        };
        let Ok(kind) = mpv.get_string(&format!("{prefix}/type")) else {
            continue;
        };
        let language = mpv.get_string(&format!("{prefix}/lang")).ok();
        let title = mpv.get_string(&format!("{prefix}/title")).ok();
        let external_filename = mpv.get_string(&format!("{prefix}/external-filename")).ok();
        let source_index = state.source_index(
            external_filename.as_deref(),
            mpv.get_i64(&format!("{prefix}/ff-index")).ok(),
        );
        let label = track_label(id, language.as_deref(), title.as_deref());
        let track = PlayerTrack {
            id,
            label,
            source_index,
            language,
            title,
            external_filename,
        };
        match kind.as_str() {
            "audio" => audio.push(track),
            "sub" => subtitles.push(track),
            _ => {}
        }
    }
    (audio, subtitles)
}

fn track_label(id: i64, language: Option<&str>, title: Option<&str>) -> String {
    let language = language.map(str::trim).filter(|value| !value.is_empty());
    let title = title.map(str::trim).filter(|value| !value.is_empty());
    match (language, title) {
        (Some(language), Some(title)) if !title.eq_ignore_ascii_case(language) => {
            format!("{language} — {title}")
        }
        (Some(language), _) => language.to_owned(),
        (_, Some(title)) => title.to_owned(),
        _ => format!("Track {id}"),
    }
}

/// Before the first picture: running or paused, the position and the audio to
/// start with, and no subtitle, or mpv would show one of its own choosing until
/// [`start_subtitles`].
fn prepare_start(mpv: &Mpv, load: &PendingLoad, state: &LoadState) -> Result<(), libmpv::Error> {
    // mpv keeps `pause` from one file to the next. The title before is gone by
    // now, so lifting its pause cannot let it run on for a moment.
    mpv.set_property("pause", Value::Flag(state.open_paused))?;
    if load.start_seconds > 0.0 {
        mpv.command(&["seek", &load.start_seconds.to_string(), "absolute+exact"])?;
    }
    mpv.set_property("sid", Value::Str("no"))?;
    let (audio, _) = track_lists(mpv, state);
    if let Some(id) = track_for_source(&audio, load.audio_source_index) {
        mpv.set_property("aid", Value::Int(id))?;
    }
    Ok(())
}

/// With the first picture out: the subtitle files, and the subtitle to start
/// with. mpv prepares its fonts when a subtitle is switched on, for longer
/// than a drawn frame takes, and nothing else moves meanwhile: done earlier,
/// it would hold the picture up.
fn start_subtitles(
    mpv: &Mpv,
    files: &[PlayerSubtitleFile],
    state: &mut LoadState,
) -> Result<(), libmpv::Error> {
    for subtitle in files {
        state.add_subtitle(mpv, subtitle)?;
    }
    // None while the file of the wanted one is still on its way.
    let (_, subtitles) = track_lists(mpv, state);
    if let Some(id) = track_for_source(&subtitles, state.wanted_subtitle) {
        mpv.set_property("sid", Value::Int(id))?;
    }
    tracing::debug!(
        subtitle_source_index = ?state.wanted_subtitle,
        selected_audio = ?mpv.get_i64("aid").ok(),
        selected_subtitle = ?mpv.get_i64("sid").ok(),
        "tracks selected after load"
    );
    Ok(())
}

/// The mpv id of the track that is Jellyfin's stream `source_index`.
fn track_for_source(tracks: &[PlayerTrack], source_index: Option<i64>) -> Option<i64> {
    let source_index = source_index?;
    tracks
        .iter()
        .find(|track| track.source_index == Some(source_index))
        .map(|track| track.id)
}

fn classify_hwdec(value: &str) -> HardwareDecodePath {
    let normalized = value.trim().to_ascii_lowercase();
    if normalized.is_empty() || normalized == "no" {
        HardwareDecodePath::Software
    } else if normalized.contains("copy") {
        HardwareDecodePath::CopyBack(normalized)
    } else {
        HardwareDecodePath::Direct(normalized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_indexes_map_to_jellyfin_indexes_around_external_streams() {
        // Wet Hot American Summer on Jellyfin 10.9+: the external English
        // subtitle is stream 0, so the container's video, FLAC, AC3
        // commentary and PGS subtitles (ff-index 0..=4) are Jellyfin 1..=5.
        let externals = [0];
        let mapped = (0..5)
            .map(|ff_index| jellyfin_stream_index(ff_index, &externals))
            .collect::<Vec<_>>();
        assert_eq!(mapped, [1, 2, 3, 4, 5]);
        // No external streams: the indexes are the container's.
        assert_eq!(jellyfin_stream_index(3, &[]), 3);
        // Older servers append external streams after the container's.
        assert_eq!(jellyfin_stream_index(3, &[6, 7]), 3);
        // Two external files first, given out of order.
        assert_eq!(jellyfin_stream_index(0, &[1, 0]), 2);
    }

    #[test]
    fn classifies_hardware_decode_paths_without_hiding_software() {
        assert!(matches!(classify_hwdec("no"), HardwareDecodePath::Software));
        assert!(matches!(
            classify_hwdec("videotoolbox-copy"),
            HardwareDecodePath::CopyBack(_)
        ));
        assert!(matches!(
            classify_hwdec("vaapi"),
            HardwareDecodePath::Direct(_)
        ));
    }

    #[test]
    fn labels_tracks_without_assuming_language_or_title_is_present() {
        assert_eq!(track_label(2, Some("eng"), Some("Stereo")), "eng — Stereo");
        assert_eq!(track_label(3, Some("jpn"), None), "jpn");
        assert_eq!(track_label(4, None, Some("Commentary")), "Commentary");
        assert_eq!(track_label(5, None, None), "Track 5");
    }

    #[test]
    fn resolves_jellyfin_streams_without_treating_source_indexes_as_mpv_ids() {
        let tracks = vec![PlayerTrack {
            id: 42,
            label: "eng".into(),
            source_index: Some(3),
            language: Some("eng".into()),
            title: None,
            external_filename: None,
        }];

        assert_eq!(track_for_source(&tracks, Some(3)), Some(42));
        assert_eq!(track_for_source(&tracks, Some(42)), None);
        assert_eq!(track_for_source(&tracks, None), None);
    }

    #[test]
    fn every_track_is_numbered_as_jellyfin_numbers_it() {
        let state = LoadState {
            external_stream_indexes: vec![0, 1],
            added_subtitles: vec![
                ("/tmp/subs/a.srt".to_owned(), 1),
                ("/tmp/subs/b.srt".to_owned(), 0),
            ],
            ..LoadState::default()
        };
        // Added files by their path, whatever their names say: two of the
        // same name are told apart. mpv counts each one's streams from 0.
        assert_eq!(
            state.source_index(Some("/tmp/subs/a.srt"), Some(0)),
            Some(1)
        );
        assert_eq!(
            state.source_index(Some("/tmp/subs/b.srt"), Some(0)),
            Some(0)
        );
        assert_eq!(state.source_index(Some("/tmp/other.srt"), Some(0)), None);
        // Embedded tracks behind the external ones.
        assert_eq!(state.source_index(None, Some(2)), Some(4));
        assert_eq!(state.source_index(None, None), None);
    }

    #[test]
    fn subtitles_start_once_and_not_on_the_last_sign_of_the_file_before() {
        let mut state = LoadState {
            pending_load: Some(PendingLoad {
                start_seconds: 0.0,
                audio_source_index: None,
            }),
            waiting_subtitles: Some(Vec::new()),
            ..LoadState::default()
        };
        assert!(state.take_subtitles_to_start().is_none(), "still opening");
        state.pending_load = None;
        assert!(state.take_subtitles_to_start().is_some());
        assert!(state.take_subtitles_to_start().is_none(), "a seek");
    }

    #[test]
    fn a_late_subtitle_is_only_switched_on_when_it_is_the_one_to_start_with() {
        let mut state = LoadState {
            wanted_subtitle: Some(2),
            ..LoadState::default()
        };
        assert_eq!(state.sub_add_flag(2), "select");
        // A different one: added so it appears in the menu, not selected.
        // (`cached` would select it: mpv defines the flag that way.)
        assert_eq!(state.sub_add_flag(3), "auto");
        // The viewer picked another track, or "off", while it was on its way.
        state.subtitle_chosen = true;
        assert_eq!(state.sub_add_flag(2), "auto");
        // Subtitles off: nothing arriving late may turn them on.
        assert_eq!(LoadState::default().sub_add_flag(2), "auto");
    }

    #[test]
    fn aspect_modes_map_to_mpv_geometry_options() {
        assert_eq!(AspectMode::Auto.mpv_properties(), (true, 0.0));
        assert_eq!(AspectMode::Cover.mpv_properties(), (true, 1.0));
        assert_eq!(AspectMode::Fill.mpv_properties(), (false, 0.0));
    }

    /// The worker with a real mpv, without window or sound, and ten seconds of
    /// silence to play.
    struct TestPlayer {
        commands: PlayerSender,
        events: Receiver<PlayerEvent>,
        worker: Option<JoinHandle<()>>,
        slot: RenderClientSlot,
        file: PathBuf,
    }

    impl TestPlayer {
        /// `None` where libmpv is not installed.
        fn start(name: &str) -> Option<Self> {
            let mpv = match Mpv::create() {
                Ok(mpv) => mpv,
                Err(error) => {
                    eprintln!("skipped, no libmpv: {error}");
                    return None;
                }
            };
            for (option, value) in [
                ("config", "no"),
                ("vo", "null"),
                ("ao", "null"),
                ("keep-open", "yes"),
            ] {
                mpv.set_option(option, value).unwrap();
            }
            mpv.initialize().unwrap();
            configure_observers(&mpv).unwrap();

            // 8000 samples a second, one byte each.
            let mut wav = b"RIFF\xa4\x38\x01\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
            wav.extend(b"\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data\x80\x38\x01\0");
            wav.resize(wav.len() + 80_000, 0x80);
            let file =
                std::env::temp_dir().join(format!("jellybridge-{name}-{}.wav", std::process::id()));
            std::fs::write(&file, wav).unwrap();

            let wake = Arc::new(WakeTarget(Mutex::new(Some(mpv_handle_of(&mpv)))));
            let (sender, receiver) = mpsc::channel();
            let commands = PlayerSender {
                sender,
                wake: wake.clone(),
            };
            let (seen, events) = mpsc::channel();
            let slot = RenderClientSlot::default();
            let worker_slot = slot.clone();
            let worker = thread::spawn(move || {
                worker_loop(
                    mpv,
                    PlayerCommand::Prepare,
                    &receiver,
                    &wake,
                    &worker_slot,
                    &|event| {
                        let _ = seen.send(event);
                    },
                );
            });
            Some(Self {
                commands,
                events,
                worker: Some(worker),
                slot,
                file,
            })
        }

        fn send(&self, command: PlayerCommand) {
            self.commands.send(command).unwrap();
        }

        fn load(&self) {
            self.load_from(self.file.to_str().unwrap());
        }

        fn load_from(&self, uri: &str) {
            self.send(PlayerCommand::Load {
                uri: uri.to_owned(),
                start_seconds: 0.0,
                subtitles: Vec::new(),
                audio_source_index: None,
                subtitle_source_index: None,
                external_stream_indexes: Vec::new(),
            });
        }

        /// Whether the title just loaded runs, and the last word on "paused"
        /// that the interface and the reports got since it was loaded.
        fn runs(&self) -> (bool, Option<bool>) {
            let mut said_paused = None;
            let mut loaded = false;
            // Without a clock running, nothing is reported after the start.
            while let Ok(event) = self.events.recv_timeout(Duration::from_millis(700)) {
                match event {
                    PlayerEvent::Loaded => loaded = true,
                    PlayerEvent::Paused(paused) => said_paused = Some(paused),
                    PlayerEvent::Position { seconds, .. } if loaded && seconds > 0.3 => {
                        return (true, said_paused);
                    }
                    PlayerEvent::Error(error) => panic!("{error}"),
                    _ => {}
                }
            }
            assert!(loaded, "the title did not open");
            (false, said_paused)
        }

        /// After "play": the word on "paused" once the time moves again.
        fn runs_on(&self) -> Option<bool> {
            let mut said_paused = None;
            loop {
                match self.events.recv_timeout(Duration::from_secs(5)).unwrap() {
                    PlayerEvent::Paused(paused) => said_paused = Some(paused),
                    PlayerEvent::Position { seconds, .. } if seconds > 0.3 => return said_paused,
                    _ => {}
                }
            }
        }

        /// Leaves the player as the window does: once mpv is idle, it lets go
        /// of the picture and has mpv unloaded. Whether that came to pass.
        fn unloads_after_leaving(&self) -> bool {
            let within_seconds = |done: &dyn Fn() -> bool| {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !done() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
                done()
            };
            self.send(PlayerCommand::Stop);
            within_seconds(&|| self.slot.player_idle()) && {
                self.send(PlayerCommand::Unload);
                within_seconds(&|| self.worker.as_ref().unwrap().is_finished())
            }
        }

        /// Presses pause and waits until the player has said so.
        fn pause(&self) {
            self.send(PlayerCommand::TogglePaused);
            loop {
                let event = self.events.recv_timeout(Duration::from_secs(5)).unwrap();
                if matches!(event, PlayerEvent::Paused(true)) {
                    return;
                }
            }
        }
    }

    impl Drop for TestPlayer {
        fn drop(&mut self) {
            let _ = self.commands.send(PlayerCommand::Shutdown);
            let _ = self.worker.take().map(JoinHandle::join);
            let _ = std::fs::remove_file(&self.file);
        }
    }

    #[test]
    fn a_title_starts_playing_after_a_paused_one() {
        let Some(player) = TestPlayer::start("after-paused") else {
            return;
        };
        player.load();
        assert!(player.runs().0);
        player.pause();
        // The next episode, straight from the paused one.
        player.load();
        assert!(player.runs().0, "the next episode stands still");
        player.pause();
        // Left, and another title opened.
        player.send(PlayerCommand::Stop);
        player.load();
        assert!(player.runs().0, "the title after leaving stands still");
    }

    #[test]
    fn a_pause_pressed_while_a_title_opens_counts_for_it() {
        let Some(player) = TestPlayer::start("opens-paused") else {
            return;
        };
        // On the player that still waits for the server.
        player.pause();
        player.load();
        assert_eq!(player.runs(), (false, Some(true)), "before the load");
        player.send(PlayerCommand::Stop);
        player.load();
        assert!(player.runs().0, "the pause outlived its title");
        // The same after a paused title: mpv has no change to announce then.
        player.pause();
        player.send(PlayerCommand::Stop);
        player.pause();
        player.load();
        assert_eq!(player.runs(), (false, Some(true)), "after a paused one");
        // On the next one, while mpv opens it.
        player.load();
        player.send(PlayerCommand::TogglePaused);
        assert_eq!(player.runs(), (false, Some(true)), "during the load");
        // It plays when told to, and nothing is left for the title after it.
        player.send(PlayerCommand::TogglePaused);
        assert_eq!(player.runs_on(), Some(false));
        player.load();
        assert!(player.runs().0);
    }

    #[test]
    fn mpv_is_unloaded_after_leaving_a_playing_title() {
        let Some(player) = TestPlayer::start("left-playing") else {
            return;
        };
        player.load();
        assert!(player.runs().0);
        assert!(player.unloads_after_leaving());
    }

    #[test]
    fn mpv_is_unloaded_after_leaving_a_title_that_is_still_opening() {
        let Some(player) = TestPlayer::start("left-opening") else {
            return;
        };
        // A server that takes the connection and never answers.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        player.load_from(&format!("http://{}/", server.local_addr().unwrap()));
        let _connection = server.accept().unwrap();
        assert!(player.unloads_after_leaving());
    }

    #[test]
    fn mpv_is_unloaded_after_leaving_a_title_that_did_not_open() {
        // At once, before mpv has settled, and after reading the message.
        for (name, wait) in [("left-failed", 0), ("left-failed-later", 200)] {
            let Some(player) = TestPlayer::start(name) else {
                return;
            };
            player.load_from("/does/not/exist.mkv");
            while !matches!(
                player.events.recv_timeout(Duration::from_secs(5)).unwrap(),
                PlayerEvent::Error(_)
            ) {}
            thread::sleep(Duration::from_millis(wait));
            assert!(player.unloads_after_leaving(), "{name}");
        }
    }

    #[test]
    fn mpv_is_unloaded_when_the_server_had_nothing_to_play() {
        let Some(player) = TestPlayer::start("left-empty") else {
            return;
        };
        assert!(player.unloads_after_leaving());
    }
}
