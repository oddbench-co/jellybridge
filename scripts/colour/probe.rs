//! Test module mounted only in the throwaway copy of the binary crate.
use std::ffi::{c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, atomic::Ordering, mpsc};
use std::time::{Duration, Instant};

use crate::api::JellyfinApi;
use crate::app::{AppContext, AppState};
use crate::features::playback;
use crate::services::player::{PlayerCommand, PlayerEvent, create_player};
use crate::services::render::{self, NativeDisplay, RenderHost, VideoViewport};
use crate::services::session::{SessionStore, SettingsStore, StoredSession};
use crate::ui::{UiHandle, UiState};
use eframe::glow::{self, HasContext};

const SIZE: VideoViewport = VideoViewport {
    left: 0,
    bottom: 0,
    width: 256,
    height: 128,
};

type Handle = *mut c_void;
#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetPlatformDisplay(platform: u32, native: Handle, attrs: *const isize) -> Handle;
    fn eglInitialize(d: Handle, major: *mut i32, minor: *mut i32) -> u32;
    fn eglBindAPI(api: u32) -> u32;
    fn eglChooseConfig(
        d: Handle,
        attrs: *const i32,
        config: *mut Handle,
        size: i32,
        count: *mut i32,
    ) -> u32;
    fn eglCreatePbufferSurface(d: Handle, config: Handle, attrs: *const i32) -> Handle;
    fn eglCreateContext(d: Handle, config: Handle, share: Handle, attrs: *const i32) -> Handle;
    fn eglMakeCurrent(d: Handle, draw: Handle, read: Handle, ctx: Handle) -> u32;
    fn eglGetProcAddress(name: *const c_char) -> *const c_void;
    fn eglSwapBuffers(d: Handle, surface: Handle) -> u32;
    fn eglGetError() -> u32;
    fn eglTerminate(d: Handle) -> u32;
}

fn swap(d: Handle, surface: Handle) {
    // Successful readback does not imply the display is still initialized.
    // SAFETY: this is the current EGL display and its pbuffer on this thread.
    unsafe {
        assert_ne!(
            eglSwapBuffers(d, surface),
            0,
            "eglSwapBuffers failed: {:#x}",
            eglGetError()
        );
    }
}

fn offscreen(resize: Option<&str>) -> (Handle, Handle, glow::Context) {
    // SAFETY: EGL 1.5, sentinel-terminated lists, no shared context. The caller
    // keeps the context current on this thread until after RenderHost teardown.
    unsafe {
        let nvidia = std::env::var_os("FIXTURE_NVIDIA").is_some();
        let d = if nvidia {
            let query = eglGetProcAddress(c"eglQueryDevicesEXT".as_ptr());
            assert!(!query.is_null());
            let get: unsafe extern "C" fn(i32, *mut Handle, *mut i32) -> u32 =
                std::mem::transmute(query);
            let mut device = null_mut();
            let mut count = 0;
            assert_eq!(get(1, &mut device, &mut count), 1);
            assert_eq!(count, 1);
            eglGetPlatformDisplay(0x313F, device, null()) // DEVICE_EXT
        } else {
            eglGetPlatformDisplay(0x31DD, null_mut(), null()) // SURFACELESS_MESA
        };
        assert!(!d.is_null(), "no offscreen EGL display");
        assert_ne!(eglInitialize(d, null_mut(), null_mut()), 0);
        assert_ne!(eglBindAPI(0x30A2), 0); // OPENGL_API
        let config_attrs = [
            0x3033, 1, // SURFACE_TYPE = PBUFFER_BIT
            0x3040, 8, // RENDERABLE_TYPE = OPENGL_BIT
            0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8,      // R, G, B, A
            0x3038, // NONE
        ];
        let mut config = null_mut();
        let mut n = 0;
        assert_ne!(
            eglChooseConfig(d, config_attrs.as_ptr(), &mut config, 1, &mut n),
            0
        );
        assert_eq!(n, 1);
        let dims = [0x3057, SIZE.width, 0x3056, SIZE.height, 0x3038];
        let dims = match resize {
            Some("live") => [0x3057, 2304, 0x3056, 1296, 0x3038],
            Some("settled") => [0x3057, 2050, 0x3056, 1154, 0x3038],
            Some(_) => [0x3057, 1921, 0x3056, 1080, 0x3038],
            None => dims,
        };
        let surface = eglCreatePbufferSurface(d, config, dims.as_ptr());
        let ctx = eglCreateContext(d, config, null_mut(), null());
        assert!(!surface.is_null() && !ctx.is_null());
        assert_ne!(eglMakeCurrent(d, surface, surface, ctx), 0);
        let gl = glow::Context::from_loader_function_cstr(|name| eglGetProcAddress(name.as_ptr()));
        let renderer = gl.get_parameter_string(glow::RENDERER);
        let bits = [
            glow::RED_BITS,
            glow::GREEN_BITS,
            glow::BLUE_BITS,
            glow::ALPHA_BITS,
        ]
        .map(|channel| gl.get_parameter_i32(channel));
        println!("Offscreen GL: {renderer} RGBA {bits:?}");
        assert!(renderer.contains(if nvidia { "NVIDIA" } else { "llvmpipe" }));
        assert_eq!(bits, [8; 4]);
        (d, surface, gl)
    }
}

fn read_bars(gl: &glow::Context, view: VideoViewport, y: i32) -> [[u8; 3]; 8] {
    // Read the final window blit. In the 1921-wide case the 16:9 image
    // stays 1920 pixels wide with a one-pixel side margin.
    let mut row = vec![0u8; view.width as usize * 4];
    // SAFETY: the pbuffer covers the full viewport and the row is RGBA8.
    unsafe {
        gl.read_pixels(
            0,
            y,
            view.width,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut row)),
        );
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    std::array::from_fn(|i| {
        let offset = view.width as usize * (2 * i + 1) / 16 * 4;
        row[offset..offset + 3].try_into().unwrap()
    })
}

#[test]
fn playback_colours() {
    tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .init();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let resize = std::env::var("FIXTURE_RESIZE").ok();
    let numbered = std::env::var_os("FIXTURE_NUMBERED").is_some();
    let to_end = numbered || std::env::var_os("FIXTURE_EOF").is_some();
    let (d, surface, gl) = offscreen(resize.as_deref());
    swap(d, surface);
    render::note_gl_vendor(&gl);
    if std::env::var_os("FIXTURE_NVIDIA").is_some() {
        // Exercise the same cross-thread lifecycle as the player, with a
        // successful control swap before creating the Vulkan instance.
        assert!(
            std::thread::spawn(crate::services::vulkan::prefer_native_size)
                .join()
                .unwrap()
        );
        swap(d, surface);
    }
    let (events, rx) = mpsc::channel();
    let (slot, worker) = create_player(move |event| events.send(event).unwrap()).unwrap();
    let (ready, render_ready) = tokio::sync::watch::channel(false);
    let (ui, queue) = UiHandle::new();
    let mut state = UiState::new(egui::Context::default());
    let session = StoredSession {
        server_url: format!(
            "http://127.0.0.1:{}/",
            std::env::var("FIXTURE_PORT").unwrap()
        ),
        user_id: "test".into(),
        token: "fixture".into(),
    };
    let context = AppContext {
        ui,
        state: Arc::new(Mutex::new(AppState {
            api: Some(JellyfinApi::from_session(session).unwrap()),
            ..Default::default()
        })),
        runtime: rt.handle().clone(),
        store: SessionStore::for_current_user().unwrap(),
        settings_store: SettingsStore::for_current_user().unwrap(),
        image_cache: std::env::temp_dir(),
        image_limit: Arc::new(tokio::sync::Semaphore::new(1)),
        render_ready,
        player_sender: worker.command_sender(),
        generation: Default::default(),
        playback: Default::default(),
        reporter: Default::default(),
        player_tracks: Default::default(),
        catalog_request: Default::default(),
        refresh: Default::default(),
    };
    let mut host = RenderHost::new(
        slot.clone(),
        worker.command_sender(),
        NativeDisplay::None,
        Arc::new(|| {}),
        ready,
    );
    let next = std::env::var("FIXTURE_NEXT").ok();
    let mut results = Vec::new();
    for id in std::env::var("FIXTURE_ITEMS").unwrap().split(',') {
        let previous = slot.visible_entry();
        state.message.clear();
        if next.is_none() || id == "dv" {
            playback::play_item_by_id(&context, id.to_owned());
        }
        let mut queued = false;
        let start = Instant::now();
        let mut loads = 0;
        let mut frames = Vec::new();
        let mut error = None;
        let mut stamps = Vec::new();
        let mut start_draw: Option<Instant> = None;
        let mut swaps = 0;
        let mut view = SIZE;
        let finished;
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{id} timed out: {} {}",
                state.message,
                state.player.status
            );
            queue.drain(&mut state);
            // Preparation can surface a failure before mpv receives a Load.
            if !state.message.is_empty() && state.message == state.player.status {
                error = Some(state.message.clone());
                finished = false;
                break;
            }
            let mut ended = false;
            for event in rx.try_iter() {
                match &event {
                    PlayerEvent::Loaded { .. } => loads += 1,
                    PlayerEvent::Ended => ended = true,
                    PlayerEvent::Error(message) => error = Some(message.clone()),
                    _ => {}
                }
                crate::ui::player::apply_player_event(&mut state, event, &context.player_tracks);
            }
            // Production may replace the item immediately on Ended. An
            // extra draw here could conceal a queued final picture.
            if let Some(mode) = &next
                && id == "dv"
            {
                if !queued && slot.drain_request() != 0 {
                    queued = true;
                    let mut shared = context.state.lock().unwrap();
                    let now = shared.now_playing.as_mut().unwrap();
                    let mut item = now.item.clone();
                    item.id = "sdr".into();
                    now.next = Some(item);
                    now.behaviour.autoplay = mode != "manual";
                    now.up_next_dismissed = false;
                    drop(shared);
                    if mode != "natural" {
                        assert!(state.player.can_advance(context.current_generation()));
                        playback::play_adjacent(&context, true);
                        assert!(!state.player.can_advance(context.current_generation()));
                    }
                }
                if ended {
                    assert!(queued, "did not observe the pending end");
                    let action = crate::ui::player::take_completion(
                        &mut state.player,
                        context.current_generation(),
                        &[],
                        || {
                            context
                                .state
                                .lock()
                                .unwrap()
                                .now_playing
                                .as_ref()
                                .unwrap()
                                .autoplays()
                        },
                    );
                    if mode == "natural" {
                        assert_eq!(action, Some(crate::ui::app::UiAction::PlayNext));
                        playback::play_adjacent(&context, true);
                    } else {
                        assert_eq!(action, None, "stale EOF while requesting Next");
                    }
                    assert_eq!(context.current_generation(), 2);
                }
            }
            if ended || error.is_some() {
                finished = ended;
                break;
            }
            let before = render::VIDEO_FRAMES.load(Ordering::Relaxed);
            if let Some(plan) = &resize {
                let ms = start_draw.map_or(0, |t| t.elapsed().as_millis());
                let step: &[u128] = if plan != "rapid" {
                    &[900, 2500]
                } else {
                    &[650, 900, 1150, 1400, 1650, 1900]
                };
                if swaps < step.len() && ms >= step[swaps] {
                    swaps += 1;
                }
                let change = (swaps % 2) as i32;
                if plan == "live" {
                    view.width = 2050 + 254 * change;
                    view.height = 1154 + 142 * change;
                } else if plan == "settled" {
                    view.width = 2048 + 2 * change;
                    view.height = 1152 + 2 * change;
                } else {
                    view.width = 1920 + change;
                    view.height = 1080;
                }
            }
            host.draw(&gl, view).unwrap();
            // The first verified draw can win the race with delivery of
            // Loaded. Count it, but never a redraw of the preceding item.
            let entry = slot.visible_entry();
            if entry != 0
                && entry != previous
                && render::VIDEO_FRAMES.load(Ordering::Relaxed) != before
            {
                frames.push(read_bars(&gl, view, view.height / 2));
                if numbered {
                    let elapsed = start_draw.get_or_insert_with(Instant::now).elapsed();
                    let strip = read_bars(&gl, view, view.height / 16);
                    let stamp = strip
                        .iter()
                        .enumerate()
                        .fold(0u8, |id, (bit, rgb)| id | (u8::from(rgb[0] > 110) << bit));
                    stamps.push((elapsed.as_millis(), stamp, swaps));
                }
            }
            swap(d, surface);
            if !to_end && frames.len() >= 5 {
                finished = false;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        results
            .push(serde_json::json!({"id": id, "loads": loads, "frames": frames, "error": error, "stamps": stamps, "ended": finished}));
    }
    if let Ok(path) = std::env::var("FIXTURE_LIBMPV") {
        // The loader may fall back to a system library with the same API.
        // Confirm that the requested file really backed this player.
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        assert!(
            maps.lines().any(|line| line.ends_with(&path)),
            "did not load {path}"
        );
        println!("Mapped libmpv: {path}");
    }
    context.player_sender.send(PlayerCommand::Stop).unwrap();
    playback::stop_remote_playback(&context);
    host.teardown(Some(&gl));
    drop(host);
    worker.shutdown();
    drop(gl);
    unsafe {
        eglMakeCurrent(d, null_mut(), null_mut(), null_mut());
        eglTerminate(d);
    }
    crate::services::vulkan::after_window_closed();
    std::fs::write("results.json", serde_json::to_vec(&results).unwrap()).unwrap();
}
