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
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SendError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::color::{ConversionSize, Failure, Frame, Output, Picture, Route, Source};
use super::libmpv::{
    self, END_FILE_REASON_EOF, END_FILE_REASON_ERROR, Event, Mpv, Value, mpv_handle,
};
use super::proxy::StreamHealth;

const PROGRESS_POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug)]
pub enum PlayerCommand {
    /// Load libmpv and build the player now, ahead of a `Load`: sent the
    /// moment playback is asked for, so the ~70 ms library load overlaps the
    /// server round trips instead of following them. A no-op once built.
    Prepare,
    ViewportChanged,
    /// The window blitted this verified entry while its clock was paused.
    FirstFrame(i64),
    /// The renderer swapped the final picture for this EOF request.
    Drained(u64),
    Load {
        generation: u64,
        uri: String,
        source: Source,
        health: StreamHealth,
        checked: tokio::sync::oneshot::Sender<Result<(), Failure>>,
        start_seconds: f64,
        subtitles: Vec<PlayerSubtitleFile>,
        audio_source_index: Option<i64>,
        subtitle_source_index: Option<i64>,
        /// Jellyfin's indexes of the item's external streams (subtitle and
        /// audio files beside the video). Jellyfin counts them among the
        /// container's streams, so they are needed to turn mpv's container
        /// index into Jellyfin's; see [`jellyfin_stream_index`].
        external_stream_indexes: Vec<i64>,
    },
    /// Attaches a subtitle that finished downloading after playback began.
    AddSubtitle {
        subtitle: PlayerSubtitleFile,
        /// The subtitle preference already resolved for this playback, so the
        /// worker picks the same `sub-add` flag [`finish_load`] would have.
        preferred_source_index: Option<i64>,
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
    pub source_index: Option<i64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub external_filename: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PlayerSubtitleFile {
    pub path: PathBuf,
    pub source_index: Option<i64>,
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
    Loaded {
        generation: u64,
        transcoding: bool,
    },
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
    /// Wake the window to create the renderer or drain its final frame.
    RenderRequested,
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
    // Zero until the decoder and filter output for an entry are verified.
    visible_entry: AtomicI64,
    // Nonzero only between a particular EOF and its final swap.
    drain: AtomicU64,
    output: Mutex<Output>,
    viewport: Mutex<(i32, i32)>,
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

    pub fn visible_entry(&self) -> i64 {
        self.0.visible_entry.load(Ordering::Acquire)
    }

    pub fn drain_request(&self) -> u64 {
        self.0.drain.load(Ordering::Acquire)
    }

    pub fn set_output(&self, output: Output) {
        *self.0.output.lock().unwrap_or_else(|e| e.into_inner()) = output;
    }

    pub fn set_viewport(&self, width: i32, height: i32) {
        *self.0.viewport.lock().unwrap_or_else(|e| e.into_inner()) = (width, height);
    }

    fn viewport(&self) -> (i32, i32) {
        *self.0.viewport.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn output(&self) -> Output {
        *self.0.output.lock().unwrap_or_else(|e| e.into_inner())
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
    pub fn send(&self, command: PlayerCommand) -> Result<(), Box<SendError<PlayerCommand>>> {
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
    if super::render::software_gl() {
        core.set_option("gpu-dumb-mode", "yes")?;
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
                event_sink(PlayerEvent::RenderRequested);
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
                if let PlayerCommand::Load { checked, .. } = command {
                    let _ = checked.send(Err(Failure::Startup(error.to_string())));
                }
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

/// keep-open can pause with a timed frame still waiting in libmpv. The
/// ticket distinguishes repeated EOFs even after seeking in the same item.
#[derive(Default)]
struct PlaybackEnd {
    eof: bool,
    sent: bool,
    serial: u64,
    deadline: Option<Instant>,
}

impl PlaybackEnd {
    fn reset(&mut self, slot: &RenderClientSlot) {
        self.eof = false;
        self.sent = false;
        self.deadline = None;
        slot.0.drain.store(0, Ordering::Release);
    }

    fn presented(&self, slot: &RenderClientSlot, ticket: u64) -> bool {
        if self.deadline.is_some() && self.serial == ticket && slot.drain_request() == ticket {
            slot.0.drain.store(0, Ordering::Release);
            return true;
        }
        false
    }

    fn poll(&mut self, slot: &RenderClientSlot, now: Instant) -> Option<PlayerEvent> {
        if !self.eof || self.sent {
            return None;
        }
        if slot.visible_entry() != 0 {
            if let Some(deadline) = self.deadline {
                if slot.drain_request() != 0 {
                    if now < deadline {
                        return None;
                    }
                    // A minimized window may receive no more paint callbacks.
                    tracing::warn!("no final swap from window before render timeout");
                }
            } else {
                self.serial += 1;
                self.deadline = Some(now + Duration::from_secs(2));
                slot.0.drain.store(self.serial, Ordering::Release);
                return Some(PlayerEvent::RenderRequested);
            }
        }
        slot.0.drain.store(0, Ordering::Release);
        self.deadline = None;
        self.sent = true;
        Some(PlayerEvent::Ended)
    }
}

struct ActiveVideo {
    source: Source,
    route: Route,
    software: bool,
    output: Output,
    conversion: Option<ConversionSize>,
    picture: Option<Picture>,
    resize_at: Option<Instant>,
    restore_drop: Option<(Instant, String)>,
}

impl ActiveVideo {
    fn viewport_changed(&mut self, viewport: (i32, i32), aspect: AspectMode) {
        // A graph rebuild also reopens the Vulkan device. Coalesce changes
        // while the window manager is dragging, including during pause.
        self.resize_at = self
            .picture
            .filter(|picture| {
                picture.conversion(viewport, aspect == AspectMode::Auto, self.conversion)
                    != self.conversion
            })
            .map(|_| Instant::now() + Duration::from_millis(350));
    }

    fn resize_if_due(&mut self, mpv: &Mpv, viewport: (i32, i32), aspect: AspectMode) {
        if !self.resize_at.is_some_and(|time| Instant::now() >= time) {
            return;
        }
        self.resize_at = None;
        let Some(picture) = self.picture else {
            return;
        };
        let conversion = picture.conversion(viewport, aspect == AspectMode::Auto, self.conversion);
        if self.conversion != conversion {
            // Draining and reopening Vulkan briefly delays video. Let mpv
            // recover that small skew by adjusting presentation times
            // instead of discarding the first pictures after the resize.
            // File-local scope also restores the policy on stop/replacement.
            let deadline = Instant::now() + Duration::from_secs(2);
            if let Some((at, _)) = &mut self.restore_drop {
                *at = deadline;
            } else if let Ok(policy) = mpv.get_string("framedrop")
                && policy != "no"
            {
                match mpv.set_property("file-local-options/framedrop", Value::Str("no")) {
                    Ok(()) => self.restore_drop = Some((deadline, policy)),
                    Err(error) => {
                        tracing::warn!(%error, "could not protect pictures during resize")
                    }
                }
            }
            let filter = Route::filter(self.output, Some(picture), conversion);
            match mpv.command(&["vf", "set", &filter]) {
                Ok(()) => self.conversion = conversion,
                Err(error) => tracing::warn!(%error, "could not resize the Dolby Vision filter"),
            }
        }
    }

    fn restore_framedrop(&mut self, mpv: &Mpv, now: Instant) {
        if let Some((deadline, policy)) = &self.restore_drop {
            // Do not suppress legitimate drops on an overloaded device.
            if now < *deadline && !mpv.get_f64("avsync").is_ok_and(|s| s.abs() > 0.15) {
                return;
            }
            if let Err(error) = mpv.set_property("file-local-options/framedrop", Value::Str(policy))
            {
                tracing::warn!(%error, "could not restore frame drop policy");
            }
            self.restore_drop = None;
        }
    }
}

struct PendingLoad {
    generation: u64,
    uri: String,
    source: Source,
    health: StreamHealth,
    picture: Option<Picture>,
    conversion: Option<ConversionSize>,
    route: Route,
    software: bool,
    output: Output,
    checked: tokio::sync::oneshot::Sender<Result<(), Failure>>,
    entry: i64,
    deadline: Instant,
    start_seconds: f64,
    subtitles: Vec<PlayerSubtitleFile>,
    audio_source_index: Option<i64>,
    subtitle_source_index: Option<i64>,
}

impl PendingLoad {
    fn open(&mut self, mpv: &Mpv) -> Result<(), libmpv::Error> {
        let options = self
            .route
            .options(self.output, self.picture, self.conversion);
        tracing::info!(source=?self.source, route=?self.route, output=?self.output, "opening video");
        mpv.loadfile(&self.uri, &options)?;
        self.entry = mpv.get_i64("playlist/0/id")?;
        self.deadline = Instant::now() + Duration::from_secs(30);
        Ok(())
    }

    fn ended(&self, error: i32) -> Result<Route, Failure> {
        if let Some(failure) = self.health.failure() {
            return Err(failure);
        }
        // MPV_ERROR_NOTHING_TO_PLAY only on a filtered retry of a decoded
        // source. Generic demux, VO, AO and open failures are inconclusive.
        if self.route.reshape() && error == -16 {
            self.route.unavailable(self.source)
        } else {
            Err(Failure::Stream)
        }
    }

    fn fail(self, mpv: &Mpv, failure: Failure) {
        let failure = self.health.failure().unwrap_or(failure);
        if let Err(error) = mpv.command(&["stop"]) {
            tracing::warn!(%error, "stopping an unverified stream failed");
        }
        let _ = self.checked.send(Err(failure));
    }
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
    if let Err(error) = apply_command(&mpv, first, &mut load_state, slot, event_sink) {
        event_sink(PlayerEvent::Error(format!(
            "player command failed: {error}"
        )));
    }
    // The position only moves while a file is loaded and not paused; only
    // then is it polled. Otherwise the thread sleeps in `mpv_wait_event` until
    // mpv has an event or `PlayerSender` wakes it for a command.
    let mut loaded = false;
    let mut current_entry = None;
    let mut waiting_for_draw = None;
    let mut active_color: Option<ActiveVideo> = None;
    let mut paused = false;
    let mut end = PlaybackEnd::default();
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
                Ok(PlayerCommand::Drained(ticket)) => {
                    // Drain any queued seeks/stops before emitting Ended.
                    if end.presented(slot, ticket) {
                        poll_now = true;
                    }
                }
                Ok(PlayerCommand::FirstFrame(entry)) => {
                    if loaded && waiting_for_draw == Some(entry) {
                        waiting_for_draw = None;
                        if let Err(error) = mpv.set_property("pause", Value::Flag(false)) {
                            event_sink(PlayerEvent::Error(format!(
                                "could not start video: {error}"
                            )));
                        }
                    }
                }
                Ok(PlayerCommand::TogglePaused) if waiting_for_draw.is_some() => {
                    waiting_for_draw = None;
                    event_sink(PlayerEvent::Paused(true));
                }
                Ok(PlayerCommand::ViewportChanged) => {
                    if loaded && let Some(video) = &mut active_color {
                        video.viewport_changed(slot.viewport(), load_state.aspect);
                    }
                }
                Ok(PlayerCommand::Stats(enabled)) => {
                    stats = enabled;
                    poll_now = enabled;
                }
                Ok(command) => {
                    if matches!(command, PlayerCommand::Load { .. } | PlayerCommand::Stop) {
                        loaded = false;
                        active_color = None;
                        waiting_for_draw = None;
                        end.reset(slot);
                        poll_now = false;
                        // A new item starts with Playback Info closed.
                        stats = false;
                    }
                    if matches!(
                        command,
                        PlayerCommand::SeekAbsolute(_) | PlayerCommand::SeekRelative(_)
                    ) {
                        end.reset(slot);
                    }
                    if let PlayerCommand::SetAspect(aspect) = &command
                        && let Some(video) = &mut active_color
                    {
                        video.viewport_changed(slot.viewport(), *aspect);
                    }
                    if let Err(error) =
                        apply_command(&mpv, command, &mut load_state, slot, event_sink)
                    {
                        event_sink(PlayerEvent::Error(format!(
                            "player command failed: {error}"
                        )));
                    }
                }
                Err(TryRecvError::Empty) => break,
            }
        }

        // Negative waits forever. After the first event the rest of the queue
        // is drained without waiting.
        // A poll asked for now (Playback Info opened while paused) must not
        // wait for mpv's next event.
        let mut timeout = if let Some(load) = &load_state.pending_load {
            load.deadline
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
        } else if loaded && poll_now {
            0.0
        } else if loaded && !paused {
            next_progress_poll
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
        } else {
            -1.0
        };
        for at in [
            end.deadline,
            active_color
                .as_ref()
                .and_then(|video| video.restore_drop.as_ref().map(|(at, _)| *at)),
            active_color
                .as_ref()
                .filter(|_| !end.eof)
                .and_then(|video| video.resize_at),
        ]
        .into_iter()
        .flatten()
        .filter(|_| loaded)
        {
            let remaining = at.saturating_duration_since(Instant::now()).as_secs_f64();
            if timeout < 0. || timeout > remaining {
                timeout = remaining;
            }
        }
        while let Some(event) = mpv.wait_event(timeout) {
            timeout = 0.0;
            match event {
                Ok(Event::Idle) => {
                    if let Some(load) = load_state.pending_load.as_mut()
                        && load.entry == -1
                        && let Err(error) = load.open(&mpv)
                    {
                        tracing::warn!(%error, "could not load after resetting the video output");
                        if let Some(load) = load_state.pending_load.take() {
                            load.fail(&mpv, Failure::Stream);
                        }
                    }
                }
                Ok(Event::StartFile(entry)) => current_entry = Some(entry),
                Ok(Event::FileLoaded) => {
                    if let Some(load) = &load_state.pending_load
                        && Some(load.entry) == current_entry
                        && let Err(error) =
                            finish_load(&mpv, load, &load_state.external_stream_indexes)
                    {
                        tracing::warn!(%error, "post-load track or seek setup failed");
                    }
                }
                Ok(Event::PlaybackRestart) if load_state.pending_load.is_some() => {
                    let Some(mut load) = load_state.pending_load.take() else {
                        continue;
                    };
                    if Some(load.entry) != current_entry {
                        load_state.pending_load = Some(load);
                        continue;
                    }
                    let frame = Frame::read(&mpv);
                    load.source = frame.evidence(load.source);
                    tracing::info!(?frame, route=?load.route, "checking decoded video and renderer");
                    match load
                        .route
                        .verify(load.source, &frame, load.output, load.software)
                    {
                        Ok(Some(next)) => {
                            if let Some(failure) = load.health.failure() {
                                load.fail(&mpv, failure);
                                continue;
                            }
                            if next.reshape() && !load.route.reshape() {
                                load.picture = Picture::scalable(&mpv, load.output);
                                load.conversion = load.picture.and_then(|picture| {
                                    picture.conversion(
                                        slot.viewport(),
                                        load_state.aspect == AspectMode::Auto,
                                        None,
                                    )
                                });
                            }
                            load.route = next;
                            if let Err(error) = load.open(&mpv) {
                                tracing::warn!(%error, "local colour conversion unavailable");
                                load.fail(&mpv, Failure::Stream);
                            } else {
                                load_state.pending_load = Some(load);
                            }
                            continue;
                        }
                        Err(failure) => {
                            load.fail(&mpv, failure);
                            continue;
                        }
                        Ok(None) => {}
                    }
                    if load.checked.is_closed() {
                        load.fail(&mpv, Failure::Stream);
                        continue;
                    }
                    loaded = true;
                    let mut video = ActiveVideo {
                        route: load.route,
                        source: load.source,
                        output: load.output,
                        software: load.software,
                        conversion: load.conversion,
                        picture: if load.route.reshape() {
                            load.picture
                        } else {
                            None
                        },
                        resize_at: None,
                        restore_drop: None,
                    };
                    video.viewport_changed(slot.viewport(), load_state.aspect);
                    active_color = Some(video);
                    poll_now = true;
                    // An early unpause queues picture 1 before the verified
                    // redraw of picture 0. Start audio and video only when
                    // the window has copied this entry's first picture.
                    if frame.has_video {
                        waiting_for_draw = Some(load.entry);
                        slot.0.visible_entry.store(load.entry, Ordering::Release);
                    } else if let Err(error) = mpv.set_property("pause", Value::Flag(false)) {
                        tracing::warn!(%error, "could not start audio-only playback");
                        loaded = false;
                        load.fail(&mpv, Failure::Stream);
                        continue;
                    }
                    let _ = load.checked.send(Ok(()));
                    event_sink(PlayerEvent::Loaded {
                        generation: load.generation,
                        transcoding: load.source == Source::ServerSdr,
                    });
                    event_sink(PlayerEvent::HardwarePath(classify_hwdec(&frame.decoder)));
                    event_sink(read_tracks(&mpv, &load_state.external_stream_indexes));
                    event_sink(read_chapters(&mpv));
                }
                Ok(Event::PropertyChange {
                    name: "pause",
                    value: Some(Value::Flag(value)),
                }) => {
                    paused = value;
                    if !paused && end.deadline.is_some() {
                        end.reset(slot);
                    }
                    if loaded {
                        poll_now = true;
                        event_sink(PlayerEvent::Paused(value));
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
                Ok(Event::EndFile {
                    reason,
                    error,
                    entry,
                }) => {
                    if let Some(mut load) = load_state.pending_load.take() {
                        if load.entry != entry {
                            load_state.pending_load = Some(load);
                            continue;
                        }
                        // A missing lavfi filter, failed Vulkan init or a
                        // decoder that lost all RPUs can end before restart.
                        tracing::info!(reason, error, route=?load.route, "unverified stream ended");
                        match load.ended(error) {
                            Ok(next) => {
                                load.route = next;
                                if load.open(&mpv).is_ok() {
                                    load_state.pending_load = Some(load);
                                    continue;
                                }
                                let _ = load.checked.send(Err(Failure::Stream));
                            }
                            Err(error) => {
                                let _ = load.checked.send(Err(error));
                            }
                        }
                        slot.set_idle(true);
                        event_sink(PlayerEvent::Idle);
                        continue;
                    }
                    slot.0.visible_entry.store(0, Ordering::Release);
                    tracing::info!(reason, "libmpv ended media");
                    let was_loaded = std::mem::take(&mut loaded);
                    // Stopped with nothing queued: the demuxer cache and the
                    // decoder's buffers were just freed (~180 MB after a 4K
                    // film), but glibc keeps freed pages unless asked.
                    if load_state.pending_load.is_none() {
                        trim_heap();
                        slot.set_idle(true);
                        event_sink(PlayerEvent::Idle);
                    }
                    let already_sent = end.sent;
                    end.reset(slot);
                    if was_loaded && !already_sent && reason == END_FILE_REASON_EOF {
                        event_sink(PlayerEvent::Ended);
                    } else if was_loaded && reason == END_FILE_REASON_ERROR {
                        event_sink(PlayerEvent::Error("The stream could not be played".into()));
                    }
                }
                Ok(Event::PropertyChange {
                    name: "eof-reached",
                    value: Some(Value::Flag(reached)),
                }) if loaded => {
                    if reached {
                        end.eof = true;
                    } else {
                        end.reset(slot);
                    }
                }
                Ok(Event::Seek) if loaded => end.reset(slot),
                // A seek or decoder reconfiguration must not silently drop
                // the filter or switch an SDR rendition to an HDR stream.
                // Teardown events can have no output parameters at all.
                Ok(Event::VideoReconfig | Event::PlaybackRestart) if loaded => {
                    poll_now = true;
                    if let Some(video) = &active_color {
                        let frame = Frame::read(&mpv);
                        tracing::debug!(width=?mpv.get_i64("video-out-params/w"), height=?mpv.get_i64("video-out-params/h"), "reconfigured video");
                        if frame.has_output()
                            && video.route.verify(
                                video.source,
                                &frame,
                                video.output,
                                video.software,
                            ) != Ok(None)
                        {
                            slot.0.visible_entry.store(0, Ordering::Release);
                            end.reset(slot);
                            loaded = false;
                            if let Err(error) = mpv.command(&["stop"]) {
                                tracing::warn!(%error, "stopping an invalid video output failed");
                            }
                            event_sink(PlayerEvent::Error(
                                "Video colour changed and could no longer be verified.".into(),
                            ));
                        }
                    }
                }
                Ok(Event::Shutdown) => break 'worker,
                Ok(_) => {}
                Err(error) => {
                    event_sink(PlayerEvent::Error(format!("player event failed: {error}")))
                }
            }
        }
        if loaded
            && waiting_for_draw.is_none()
            && paused
            && let Some(event) = end.poll(slot, Instant::now())
        {
            if matches!(event, PlayerEvent::Ended) {
                tracing::info!("libmpv reached the end of the media");
                log_frame_drops(&mpv);
            }
            event_sink(event);
        }
        if load_state
            .pending_load
            .as_ref()
            .is_some_and(|load| Instant::now() >= load.deadline)
            && let Some(load) = load_state.pending_load.take()
        {
            load.fail(&mpv, Failure::Timeout);
        }
        if loaded && let Some(video) = &mut active_color {
            video.restore_framedrop(&mpv, Instant::now());
            if !end.eof && video.resize_at.is_some() {
                video.resize_if_due(&mpv, slot.viewport(), load_state.aspect);
            }
        }
        if loaded && (poll_now || (!paused && Instant::now() >= next_progress_poll)) {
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
    mpv.configure_idle_event()?;
    mpv.observe_flag("pause", 1)?;
    mpv.observe_double("volume", 2)?;
    mpv.observe_string("hwdec-current", 3)?;
    mpv.observe_flag("mute", 4)?;
    mpv.observe_double("speed", 5)?;
    mpv.observe_flag("paused-for-cache", 6)?;
    mpv.observe_flag("eof-reached", 7)?;
    Ok(())
}

/// What the worker carries from one command to the next for the current file.
#[derive(Default)]
struct LoadState {
    aspect: AspectMode,
    /// Retained through FileLoaded until a verified PlaybackRestart.
    pending_load: Option<PendingLoad>,
    /// The user chose a subtitle track (or none) since this file loaded, so
    /// a subtitle that finishes downloading later must not override that.
    subtitle_chosen: bool,
    /// From `Load`, for the whole file: see [`jellyfin_stream_index`].
    external_stream_indexes: Vec<i64>,
}

fn apply_command(
    mpv: &Mpv,
    command: PlayerCommand,
    state: &mut LoadState,
    slot: &RenderClientSlot,
    event_sink: &impl Fn(PlayerEvent),
) -> Result<(), libmpv::Error> {
    let pending_load = &mut state.pending_load;
    match command {
        PlayerCommand::Prepare
        | PlayerCommand::Stats(_)
        | PlayerCommand::Drained(_)
        | PlayerCommand::FirstFrame(_)
        | PlayerCommand::ViewportChanged => Ok(()),
        PlayerCommand::Configure(options) => {
            for (name, value) in options {
                if let Err(error) = mpv.set_property(name, Value::Str(&value)) {
                    tracing::warn!(name, value, %error, "mpv setting not applied");
                }
            }
            Ok(())
        }
        PlayerCommand::Load {
            generation,
            uri,
            source,
            health,
            checked,
            start_seconds,
            subtitles,
            audio_source_index,
            subtitle_source_index,
            external_stream_indexes,
        } => {
            state.external_stream_indexes = external_stream_indexes;
            slot.set_idle(false);
            slot.0.visible_entry.store(0, Ordering::Release);
            *pending_load = None;
            let software = std::env::var("JELLYBRIDGE_HWDEC").is_ok_and(|v| v == "no");
            let mut load = PendingLoad {
                generation,
                uri,
                source,
                health,
                conversion: None,
                picture: None,
                checked,
                software,
                output: slot.output(),
                route: Route::first(source),
                entry: -1,
                deadline: Instant::now(),
                start_seconds,
                subtitles,
                audio_source_index,
                subtitle_source_index,
            };
            state.subtitle_chosen = false;
            // Speed is a global option; like Jellyfin, each item starts at 1x.
            mpv.set_property("speed", Value::Double(1.0))?;
            // API 2.2 reuses stale colour parameters on a same-size
            // replace. Stop and pump normally until IDLE has torn down
            // the VO, keeping the render context and worker alive.
            if mpv.client_minor() == 2 && mpv.get_i64("playlist/0/id").is_ok() {
                mpv.command(&["stop"])?;
                load.deadline = Instant::now() + Duration::from_secs(5);
            } else {
                load.open(mpv)?;
            }
            *pending_load = Some(load);
            Ok(())
        }
        PlayerCommand::AddSubtitle {
            subtitle,
            preferred_source_index,
        } => {
            // The file is still opening, so `finish_load` has not run its own
            // sub-add loop yet: hand the subtitle over rather than racing it.
            // Opening a large remux takes long enough that this is the common
            // case for the first subtitle to arrive.
            if let Some(load) = pending_load.as_mut() {
                load.subtitles.push(subtitle);
                return Ok(());
            }
            let Some(path) = subtitle.path.to_str() else {
                return Ok(());
            };
            // The preference was resolved when playback started; a track the
            // user has picked since then (including "off") wins over it.
            let flag = if state.subtitle_chosen {
                "auto"
            } else {
                sub_add_flag(preferred_source_index, &subtitle)
            };
            mpv.command(&[
                "sub-add",
                path,
                flag,
                subtitle.title.as_deref().unwrap_or(""),
                subtitle.language.as_deref().unwrap_or(""),
            ])?;
            tracing::debug!(
                flag,
                source_index = ?subtitle.source_index,
                selected_subtitle = ?mpv.get_i64("sid").ok(),
                "subtitle attached during playback"
            );
            // The track list is the only thing the subtitle menu is built
            // from, so it has to be re-read for the new entry to appear.
            event_sink(read_tracks(mpv, &state.external_stream_indexes));
            Ok(())
        }
        PlayerCommand::TogglePaused if pending_load.is_some() => Ok(()),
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
            state.aspect = mode;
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
            *pending_load = None;
            slot.0.visible_entry.store(0, Ordering::Release);
            log_frame_drops(mpv);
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

/// mpv's audio and subtitle tracks, each embedded one carrying its Jellyfin
/// stream index in `source_index`; files added with `sub-add` carry none.
fn read_tracks(mpv: &Mpv, external_stream_indexes: &[i64]) -> PlayerEvent {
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
        let source_index = mpv
            .get_i64(&format!("{prefix}/ff-index"))
            .ok()
            .filter(|_| external_filename.is_none())
            .map(|ff_index| jellyfin_stream_index(ff_index, external_stream_indexes));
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
    PlayerEvent::Tracks {
        audio,
        subtitles,
        selected_audio: mpv.get_i64("aid").ok(),
        selected_subtitle: mpv.get_i64("sid").ok(),
    }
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

fn finish_load(
    mpv: &Mpv,
    load: &PendingLoad,
    external_stream_indexes: &[i64],
) -> Result<(), libmpv::Error> {
    if load.start_seconds > 0.0 {
        mpv.command(&["seek", &load.start_seconds.to_string(), "absolute+exact"])?;
    }
    for subtitle in &load.subtitles {
        if let Some(path) = subtitle.path.to_str() {
            let title = subtitle.title.as_deref().unwrap_or("");
            let language = subtitle.language.as_deref().unwrap_or("");
            let flag = sub_add_flag(load.subtitle_source_index, subtitle);
            mpv.command(&["sub-add", path, flag, title, language])?;
        }
    }
    let tracks = match read_tracks(mpv, external_stream_indexes) {
        PlayerEvent::Tracks {
            audio, subtitles, ..
        } => (audio, subtitles),
        _ => unreachable!("read_tracks always returns a track event"),
    };
    if let Some(source_index) = load.audio_source_index
        && let Some(track) = tracks
            .0
            .iter()
            .find(|track| track.source_index == Some(source_index))
    {
        mpv.set_property("aid", Value::Int(track.id))?;
    }
    match load.subtitle_source_index {
        Some(-1) => mpv.set_property("sid", Value::Str("no"))?,
        Some(source_index) => {
            let external_path = load
                .subtitles
                .iter()
                .find(|subtitle| subtitle.source_index == Some(source_index))
                .and_then(|subtitle| subtitle.path.to_str());
            if let Some(track) = track_for_source(&tracks.1, source_index, external_path) {
                mpv.set_property("sid", Value::Int(track.id))?;
            }
        }
        None => {}
    }
    tracing::debug!(
        audio_source_index = ?load.audio_source_index,
        subtitle_source_index = ?load.subtitle_source_index,
        selected_audio = ?mpv.get_i64("aid").ok(),
        selected_subtitle = ?mpv.get_i64("sid").ok(),
        "tracks selected after load"
    );
    Ok(())
}

/// mpv's `sub-add` selection flag for a materialized subtitle.
///
/// Only the subtitle the resolved preference names is selected. Every other
/// one is added with `auto`, which mpv defines as "don't select the subtitle"
/// once playback has started (both add paths run after FileLoaded). The other
/// flag, `cached`, is *not* a quiet add: mpv's manual defines it as "select
/// the subtitle", deduplicated by file name, so using it here turned every
/// subtitle on as it finished downloading, even for someone who had them off.
fn sub_add_flag(
    preferred_source_index: Option<i64>,
    subtitle: &PlayerSubtitleFile,
) -> &'static str {
    match preferred_source_index {
        Some(index) if subtitle.source_index == Some(index) => "select",
        _ => "auto",
    }
}

fn track_for_source<'a>(
    tracks: &'a [PlayerTrack],
    source_index: i64,
    external_path: Option<&str>,
) -> Option<&'a PlayerTrack> {
    tracks.iter().find(|track| {
        external_path.is_some_and(|path| track.external_filename.as_deref() == Some(path))
            || (external_path.is_none() && track.source_index == Some(source_index))
    })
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

        assert_eq!(track_for_source(&tracks, 3, None).unwrap().id, 42);
        assert!(track_for_source(&tracks, 42, None).is_none());
    }

    #[test]
    fn resolves_materialized_subtitles_by_their_local_filename() {
        let tracks = vec![PlayerTrack {
            id: 17,
            label: "Signs".into(),
            source_index: Some(0),
            language: Some("eng".into()),
            title: Some("Signs".into()),
            external_filename: Some("/tmp/jellybridge/signs.srt".into()),
        }];

        assert_eq!(
            track_for_source(&tracks, 8, Some("/tmp/jellybridge/signs.srt"))
                .unwrap()
                .id,
            17
        );
    }

    fn subtitle(source_index: Option<i64>) -> PlayerSubtitleFile {
        PlayerSubtitleFile {
            path: PathBuf::from("/tmp/subtitle-0.srt"),
            source_index,
            language: None,
            title: None,
        }
    }

    #[test]
    fn a_late_subtitle_is_only_selected_when_it_is_the_one_that_was_asked_for() {
        // The subtitle the resolved preference names.
        assert_eq!(sub_add_flag(Some(2), &subtitle(Some(2))), "select");
        // A different track: added so it appears in the menu, not selected.
        // (`cached` would select it: mpv defines the flag that way.)
        assert_eq!(sub_add_flag(Some(2), &subtitle(Some(3))), "auto");
        // Subtitles off: nothing arriving late may turn them on.
        assert_eq!(sub_add_flag(Some(-1), &subtitle(Some(2))), "auto");
        // No preference at all: the same, the pick is never left to mpv.
        assert_eq!(sub_add_flag(None, &subtitle(Some(2))), "auto");
    }

    #[test]
    fn only_a_swap_for_this_eof_can_finish_video() {
        let slot = RenderClientSlot::default();
        let mut end = PlaybackEnd::default();
        let now = Instant::now();
        let mut previous = 0;
        // A seek can reach EOF again in the same entry. A subsequent
        // replacement can also have an old renderer reply in flight.
        for entry in [4, 4, 5] {
            slot.0.visible_entry.store(entry, Ordering::Release);
            assert!(end.poll(&slot, now).is_none());
            end.eof = true;
            assert!(matches!(
                end.poll(&slot, now),
                Some(PlayerEvent::RenderRequested)
            ));
            let ticket = slot.drain_request();
            assert_ne!(ticket, previous);
            assert!(!end.presented(&slot, previous));
            assert!(end.poll(&slot, now).is_none());
            if entry == 5 {
                assert!(end.presented(&slot, ticket));
                assert!(!end.presented(&slot, ticket));
                assert!(matches!(end.poll(&slot, now), Some(PlayerEvent::Ended)));
                assert!(end.poll(&slot, now).is_none());
            }
            end.reset(&slot);
            assert_eq!(slot.drain_request(), 0);
            assert!(!end.presented(&slot, ticket));
            previous = ticket;
        }
    }

    #[test]
    fn unavailable_window_has_a_deadline_and_audio_needs_no_draw() {
        let slot = RenderClientSlot::default();
        let mut end = PlaybackEnd {
            eof: true,
            ..Default::default()
        };
        let now = Instant::now();
        assert!(matches!(end.poll(&slot, now), Some(PlayerEvent::Ended)));
        end.reset(&slot);
        slot.0.visible_entry.store(1, Ordering::Release);
        end.eof = true;
        assert!(matches!(
            end.poll(&slot, now),
            Some(PlayerEvent::RenderRequested)
        ));
        let ticket = slot.drain_request();
        let deadline = end.deadline.unwrap();
        assert!(
            end.poll(&slot, deadline - Duration::from_millis(1))
                .is_none()
        );
        assert!(matches!(
            end.poll(&slot, deadline),
            Some(PlayerEvent::Ended)
        ));
        assert!(!end.presented(&slot, ticket));
        assert!(end.poll(&slot, deadline).is_none());
    }

    #[test]
    fn aspect_modes_map_to_mpv_geometry_options() {
        assert_eq!(AspectMode::Auto.mpv_properties(), (true, 0.0));
        assert_eq!(AspectMode::Cover.mpv_properties(), (true, 1.0));
        assert_eq!(AspectMode::Fill.mpv_properties(), (false, 0.0));
    }
}
