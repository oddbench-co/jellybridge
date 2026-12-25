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
    fn eglTerminate(d: Handle) -> u32;
}

fn offscreen() -> (Handle, glow::Context) {
    // SAFETY: EGL 1.5, sentinel-terminated lists, no shared context. The caller
    // keeps the context current on this thread until after RenderHost teardown.
    unsafe {
        let d = eglGetPlatformDisplay(0x31DD, null_mut(), null()); // SURFACELESS_MESA
        assert!(!d.is_null(), "no surfaceless EGL display");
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
        assert!(renderer.contains("llvmpipe"));
        assert_eq!(bits, [8; 4]);
        (d, gl)
    }
}

fn read_bars(gl: &glow::Context) -> [[u8; 3]; 8] {
    // SAFETY: read back the final blit, one 256-pixel RGBA scanline.
    let mut row = [0u8; 256 * 4];
    unsafe {
        gl.read_pixels(
            0,
            64,
            SIZE.width,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut row)),
        );
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    std::array::from_fn(|i| {
        let offset = (32 * i + 16) * 4;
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
    let (d, gl) = offscreen();
    render::note_gl_vendor(&gl);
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
        slot,
        worker.command_sender(),
        NativeDisplay::None,
        Arc::new(|| {}),
        ready,
    );
    let mut results = Vec::new();
    for id in std::env::var("FIXTURE_ITEMS").unwrap().split(',') {
        state.message.clear();
        playback::play_item_by_id(&context, id.to_owned());
        let start = Instant::now();
        let mut loads = 0;
        let mut frames = Vec::new();
        let mut error = None;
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
            let before = render::VIDEO_FRAMES.load(Ordering::Relaxed);
            host.draw(&gl, SIZE).unwrap();
            if loads > 0 && render::VIDEO_FRAMES.load(Ordering::Relaxed) != before {
                frames.push(read_bars(&gl));
            }
            if frames.len() >= 5 || ended || error.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        results
            .push(serde_json::json!({"id": id, "loads": loads, "frames": frames, "error": error}));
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
    std::fs::write("results.json", serde_json::to_vec(&results).unwrap()).unwrap();
}
