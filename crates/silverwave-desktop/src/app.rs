//! Hand-rolled winit host (spec §3.1): owns the window, GPU surface,
//! `WidgetArena`, `EventRouter`, and focus wiring directly — mirroring
//! the Martensite `runner` pipeline step for step — instead of calling
//! `runner::run`. The reason for bypassing the runner is the dev
//! channel: `martensite::dev_channel::serve_dev_session_from_env`
//! needs the live `Arc<Mutex<WidgetArena>>`, which the runner keeps
//! private. Owning the arena here lets `MARTENSITE_DEV_CHANNEL=1`
//! (debug builds) serve the session socket so `cargo martensite mcp`
//! can inspect/mutate the running app.
//!
//! Launch failures map to exit code 69 (BSD sysexits, per `06-SPEC`
//! §1.1) via [`launch_exit_code`].
//!
//! [`runner_config`] is retained for compatibility with existing
//! tests/callers even though the host no longer consumes a
//! `RunnerConfig`; the window geometry it describes (1280x800,
//! minimum 640x400) is what the host builds.

use crate::backend::DesktopBackend;
use crate::daemon_client::DaemonBackend;
use crate::editor::EditorShared;
use crate::shell::SilverWaveShell;
use accesskit::{ActionRequest, TreeUpdate};
use glam::Vec2;
use martensite::access::AccessKitAdapter;
use martensite::access::actions::dispatch_a11y_action;
use martensite::core::{
    HotNode, LayoutConstraints, LayoutContext, NodeFlags, PaintList, Rect, WidgetArena,
    WidgetEvent, WidgetId,
};
use martensite::dev_channel::{DevChannelServer, DevSession};
use martensite::focus::FocusManager;
use martensite::reactive::Signal;
use martensite::runner::{self, LaunchError, RunnerConfig};
use martensite::text_paint::shared_painter;
use martensite::theme::tokens::{default_dark, default_light};
use martensite::wgpu::orchestrator::RenderOrchestrator;
use martensite::wgpu::{
    BackdropMode, GpuContext, OrchestratorConfig, PresentModePreference, RecoveryMachine,
    SurfaceWrapper,
};
use martensite::window::DpiScale;
use martensite::window::event::{
    EventRouter, PointerEvent, convert_modifiers_state, convert_window_event, ime_event_for_winit,
    key_name,
};
use std::process::ExitCode;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ButtonSource, ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{
    ImeCapabilities, ImeHint, ImePurpose, ImeRequestData, Window, WindowAttributes, WindowId,
};

/// Maps a launch failure to exit code 69 (EX_UNAVAILABLE).
pub fn launch_exit_code(err: &LaunchError) -> ExitCode {
    eprintln!("silverwave-desktop: {err:?}");
    ExitCode::from(69)
}

/// Maps a launch result to the process exit code: success is
/// [`ExitCode::SUCCESS`], every launch failure is 69 (EX_UNAVAILABLE).
pub fn exit_code_for_launch_result(result: Result<(), LaunchError>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => launch_exit_code(&e),
    }
}

/// Normalizes a reported display scale factor: non-positive (and NaN)
/// values fall back to `1.0`.
pub fn normalize_scale(scale: f32) -> f32 {
    if scale > 0.0 { scale } else { 1.0 }
}

/// The theme for a dark-mode flag value.
pub fn theme_for_dark(dark: bool) -> martensite::theme::Theme {
    if dark {
        default_dark()
    } else {
        default_light()
    }
}

/// Builds the per-frame drain that applies theme toggles to the arena
/// only when the dark flag actually changes.
///
/// Retained for tests and for callers of the old runner-based host;
/// the hand-rolled host inlines the same check per frame (see
/// `SilverWaveHost::redraw`).
pub fn make_theme_drain(theme_dark: Arc<AtomicBool>) -> runner::AppDrain {
    let mut last_dark = true;
    Box::new(move |arena: &mut WidgetArena, _root: WidgetId| {
        let dark = theme_dark.load(Ordering::Relaxed);
        if dark != last_dark {
            last_dark = dark;
            arena.set_theme(theme_for_dark(dark));
        }
    })
}

/// Explicit renderer override from the environment, if any:
/// `SILVERWAVE_GUI_RENDERER=cpu|gpu` (also `software|tinyskia` /
/// `vello|hardware`), else a present `MARTENSITE_CPU` means CPU.
/// `Some(true)` = force CPU (TinySkia), `Some(false)` = force GPU.
pub fn env_renderer_override() -> Option<bool> {
    if let Ok(v) = std::env::var("SILVERWAVE_GUI_RENDERER") {
        match v.trim().to_ascii_lowercase().as_str() {
            "cpu" | "software" | "tinyskia" => return Some(true),
            "gpu" | "vello" | "hardware" => return Some(false),
            _ => {}
        }
    }
    if std::env::var_os("MARTENSITE_CPU").is_some() {
        return Some(true);
    }
    None
}

/// Decides the renderer from a GPU-probe outcome: an all-black readback
/// (the known Vello bump-buffer/surface-format black-frame failure) or
/// any probe error means CPU; a single non-black pixel means GPU is fine.
pub fn prefer_cpu_for_probe(probe: &Result<u64, String>) -> bool {
    matches!(probe, Ok(0) | Err(_))
}

fn probe_nonzero_pixels(list: &PaintList, width: u32, height: u32) -> Result<u64, String> {
    let ctx = GpuContext::new().map_err(|e| format!("{e}"))?;
    let mut orchestrator =
        RenderOrchestrator::new(width, height, OrchestratorConfig::new(true, false))
            .map_err(|e| format!("{e}"))?;
    orchestrator.render(list, &RecoveryMachine::new());
    let pixels = orchestrator
        .render_to_buffer_via_composite(&ctx.device, &ctx.queue, width, height)
        .map_err(|e| format!("{e}"))?;
    Ok(pixels
        .chunks_exact(4)
        .filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
        .count() as u64)
}

/// Renders the real shell (1280x800, dark) through the offscreen GPU
/// composite and counts non-black pixels. `Ok(0)` reproduces the
/// black-window failure; `Err` covers no-adapter/headless hosts.
pub fn probe_gpu_renders_shell() -> Result<u64, String> {
    const W: f32 = 1280.0;
    const H: f32 = 800.0;
    let mut arena = WidgetArena::new();
    arena.set_theme(default_dark());
    arena.set_scale_factor(1.0);
    arena.set_text_painter(shared_painter());
    let mut hot = HotNode::default();
    hot.flags |= NodeFlags::VISIBLE | NodeFlags::HIT_TEST_ENABLED | NodeFlags::FOCUSABLE;
    let root = arena.insert_with_widget(hot, Box::new(SilverWaveShell::with_inprocess()));
    {
        let widget = &mut arena.get_cold_mut(root).expect("root cold").widget;
        let mut hn = HotNode::default();
        let mut cx = LayoutContext {
            hot: &mut hn,
            scale: 1.0,
        };
        let _size = widget.measure(
            &mut cx,
            LayoutConstraints {
                min_size: glam::Vec2::ZERO,
                max_size: glam::Vec2::new(W, H),
            },
        );
        let mut hn2 = HotNode::default();
        let mut cx2 = LayoutContext {
            hot: &mut hn2,
            scale: 1.0,
        };
        widget.layout(&mut cx2, Rect::new(0.0, 0.0, W, H));
    }
    arena.get_hot_mut(root).expect("root hot").bounds = Rect::new(0.0, 0.0, W, H);
    arena.tick(Duration::from_millis(16));
    let mut list = PaintList::new();
    list.push_fill_rect(
        kurbo::Rect::new(0.0, 0.0, f64::from(W), f64::from(H)),
        [24, 24, 24, 255],
    );
    arena.build_paint_list(root, &mut list);
    // Probe at the window size AND at 2x: Vello bump-buffer exhaustion is
    // tile-count driven, so a GPU path that renders at 1280x800 can still
    // present black at physical fullscreen sizes. Either probe failing
    // (black or error) selects the CPU renderer for the whole session.
    let small = probe_nonzero_pixels(&list, W as u32, H as u32)?;
    if small == 0 {
        return Ok(0);
    }
    probe_nonzero_pixels(&list, (W * 2.0) as u32, (H * 2.0) as u32)
}

static AUTO_PREFER_CPU: OnceLock<bool> = OnceLock::new();

/// Auto-detected renderer choice (cached after the first probe):
/// explicit env override wins; otherwise the GPU probe decides.
/// The probe runs at most once per process.
pub fn auto_prefer_cpu() -> bool {
    if let Some(force_cpu) = env_renderer_override() {
        return force_cpu;
    }
    *AUTO_PREFER_CPU.get_or_init(|| {
        let probe = probe_gpu_renders_shell();
        let prefer = prefer_cpu_for_probe(&probe);
        eprintln!(
            "silverwave-desktop: GPU probe {probe:?} -> renderer {}",
            if prefer {
                "CPU (software fallback)"
            } else {
                "GPU"
            }
        );
        prefer
    })
}

/// Builds the window configuration for the SilverWave shell
/// (1280x800, minimum 640x400) around the given per-frame drain.
/// The renderer is auto-detected via [`auto_prefer_cpu`].
///
/// Retained for compatibility (existing tests); the hand-rolled host
/// builds its window attributes directly and does not consume this.
pub fn runner_config(drain: runner::AppDrain) -> RunnerConfig {
    let mut cfg = RunnerConfig::new("SilverWave")
        .with_size(1280.0, 800.0)
        .with_min_size(640.0, 400.0)
        .with_drain(drain);
    if auto_prefer_cpu() {
        cfg.orchestrator.prefer_cpu = true;
    }
    cfg
}

/// Clones of the shell's normative signals, extracted before the shell
/// is boxed into the arena so the dev session can expose them as
/// `SignalAdapter`s (`silverwave.cps`, `silverwave.cycle`,
/// `silverwave.playing`).
struct ShellSignalHandles {
    cps: Signal<f64>,
    cycle: Signal<f64>,
    playing: Signal<bool>,
    editor: Arc<Mutex<EditorShared>>,
    quit: Arc<AtomicBool>,
}

/// Inserts a themed shell into `arena` and returns its root id plus
/// clones of the signals the dev session registers.
fn insert_shell(
    arena: &mut WidgetArena,
    backend: Box<dyn DesktopBackend>,
    theme_dark: Arc<AtomicBool>,
) -> (WidgetId, ShellSignalHandles) {
    let shell = SilverWaveShell::new_with_theme(backend, theme_dark);
    let handles = ShellSignalHandles {
        cps: shell.signals().cps.clone(),
        cycle: shell.signals().cycle.clone(),
        playing: shell.playing_signal(),
        editor: shell.editor_shared_state(),
        quit: shell.quit_shared_state(),
    };
    let mut hot = HotNode::default();
    hot.flags |= NodeFlags::VISIBLE | NodeFlags::HIT_TEST_ENABLED | NodeFlags::FOCUSABLE;
    let root = arena.insert_with_widget(hot, Box::new(shell));
    (root, handles)
}

/// Builds the root widget inside `arena`.
pub fn build_root(
    arena: &mut WidgetArena,
    scale: f32,
    backend: Box<dyn DesktopBackend>,
    theme_dark: Arc<AtomicBool>,
) -> WidgetId {
    arena.set_scale_factor(normalize_scale(scale));
    arena.set_theme(default_dark());
    insert_shell(arena, backend, theme_dark).0
}

/// Maps a daemon probe result to the startup backend: daemon when
/// reachable, else in-process.
pub fn backend_from_connect_result(d: Option<DaemonBackend>) -> Box<dyn DesktopBackend> {
    match d {
        Some(d) => Box::new(d),
        None => Box::new(crate::backend::InProcessBackend::new()),
    }
}

/// Picks the startup backend: daemon when reachable, else in-process.
pub fn default_backend() -> Box<dyn DesktopBackend> {
    backend_from_connect_result(DaemonBackend::try_connect_default())
}

/// Runs the desktop application; returns the process exit code.
pub fn run_app() -> ExitCode {
    run_app_with(default_backend(), Arc::new(AtomicBool::new(true)))
}

/// Minimal stderr logger for `log`-framework diagnostics (notably wgpu
/// validation errors, which Martensite routes through `log`, not
/// `tracing`). Level from `RUST_LOG` (`trace|debug|info|warn|error`),
/// default `warn`. Installed once per process.
struct StderrLogger;

/// Shared dev-session log ring, installed by the host when the dev
/// channel comes up so `martensite_logs` (MCP) tails our `log` records
/// (wgpu validation, loader warnings) alongside `tracing` events.
static LOG_RING: OnceLock<Arc<martensite::devtools::dev_session::log_ring::LogRing>> =
    OnceLock::new();

/// RFC 3339 UTC timestamp for a [`LogRecord`](martensite::devtools::dev_session::log_ring::LogRecord).
fn iso_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::max_level()
    }
    fn log(&self, record: &log::Record) {
        let message = format!("{}", record.args());
        if self.enabled(record.metadata()) {
            eprintln!("[{}] {}", record.level(), message);
        }
        if let Some(ring) = LOG_RING.get() {
            ring.push(martensite::devtools::dev_session::log_ring::LogRecord {
                seq: 0,
                level: record.level().to_string(),
                target: record.target().to_string(),
                message,
                file: record.file().map(str::to_string),
                line: record.line(),
                timestamp: iso_now(),
            });
        }
    }
    fn flush(&self) {}
}

pub fn init_stderr_logger() {
    static LOGGER: StderrLogger = StderrLogger;
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let level = match std::env::var("RUST_LOG") {
            Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
                "trace" => log::LevelFilter::Trace,
                "debug" => log::LevelFilter::Debug,
                "info" => log::LevelFilter::Info,
                "error" => log::LevelFilter::Error,
                _ => log::LevelFilter::Warn,
            },
            Err(_) => log::LevelFilter::Warn,
        };
        if log::set_logger(&LOGGER).is_ok() {
            log::set_max_level(level);
        }
    });
}

/// Runs the desktop application around an explicit backend and theme
/// flag; returns the process exit code.
pub fn run_app_with(backend: Box<dyn DesktopBackend>, theme_dark: Arc<AtomicBool>) -> ExitCode {
    init_stderr_logger();
    // Shared cell: `can_create_surfaces` records a classified launch
    // failure here before exiting, because `run_app` consumes the
    // handler (the same hand-off the martensite runner uses).
    let launch_error = Arc::new(Mutex::new(None::<LaunchError>));
    let host = SilverWaveHost::new(backend, theme_dark, Arc::clone(&launch_error));
    let event_loop = match EventLoop::new() {
        Ok(event_loop) => event_loop,
        Err(err) => return exit_code_for_launch_result(Err(LaunchError::EventLoop(err))),
    };
    // Poll: redraw continuously, like the runner's default control
    // flow. Playback, meters, and viz animations advance on the tick
    // clock; `about_to_wait` also requests a redraw whenever a window
    // exists so AT actions queued on the platform thread wake a frame.
    event_loop.set_control_flow(ControlFlow::Poll);
    let result = match event_loop.run_app(host) {
        Ok(()) => lock(&launch_error).take().map_or(Ok(()), Err),
        Err(err) => Err(LaunchError::EventLoop(err)),
    };
    exit_code_for_launch_result(result)
}

/// Locks a std mutex, recovering from poisoning instead of panicking:
/// a dev-channel thread that panicked while holding the arena must
/// not take the frame loop down with it.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Clamps a physical surface extent to the device's
/// `max_texture_dimension_2d` (proportionally, preserving aspect),
/// with a floor of 1x1. Oversize extents reaching
/// `Surface::configure` fail wgpu validation silently and leave the
/// surface unconfigured, so the next acquire panics — every extent
/// the host hands the GPU goes through here first.
#[must_use]
pub fn clamped_surface_extent(width: u32, height: u32, limit: u32) -> (u32, u32) {
    martensite::wgpu::surface::clamp_extent(width.max(1), height.max(1), limit)
}

/// Extracts editor text from a dropped data-transfer payload: the
/// first readable dropped file's contents win; otherwise the payload's
/// own plain text (e.g. text dragged out of another editor) is used.
/// Empty text yields `None` so a contentless drop never wipes the buffer.
#[must_use]
pub fn dropped_text(value: &dyn winit::data_transfer::TypedData) -> Option<String> {
    if let Ok(paths) = value.try_as_file_paths() {
        for path in paths {
            if let Ok(text) = std::fs::read_to_string(&path)
                && !text.is_empty()
            {
                return Some(text);
            }
        }
    }
    value.try_as_string().ok().filter(|s| !s.is_empty())
}

/// Converts a winit scroll delta to arena device pixels: line deltas
/// scale by 48 px per line times the display scale factor; pixel
/// deltas pass through. Unrecognized delta kinds return `None`.
#[must_use]
pub fn scroll_delta(delta: MouseScrollDelta, scale: f32) -> Option<Vec2> {
    match delta {
        MouseScrollDelta::LineDelta(x, y) => Some(Vec2::new(x * 48.0 * scale, y * 48.0 * scale)),
        MouseScrollDelta::PixelDelta(p) => Some(Vec2::new(p.x as f32, p.y as f32)),
        _ => None,
    }
}

/// Converts a winit pointer event at unit DPI scale: arena bounds are
/// laid out in physical pixels, so winit's physical positions are
/// used unchanged (the clamp ratio is applied afterwards by
/// [`rescale_pointer`], mirroring the martensite runner).
#[must_use]
pub fn pointer_event(event: &WindowEvent) -> Option<PointerEvent> {
    convert_window_event(event, &DpiScale::new(1.0))
}

/// Per-axis ratio mapping raw surface pixels into the — possibly
/// clamped — layout extent; identity when unclamped or degenerate.
/// (Implemented locally: published martensite-window 0.22 does not
/// export this helper yet.)
#[must_use]
pub fn layout_scale_for(raw: (u32, u32), clamped: (u32, u32)) -> (f32, f32) {
    if raw == clamped || raw.0 == 0 || raw.1 == 0 {
        return (1.0, 1.0);
    }
    (
        clamped.0 as f32 / raw.0 as f32,
        clamped.1 as f32 / raw.1 as f32,
    )
}

/// Scales a converted pointer position by `ratio`, mapping raw
/// surface pixels into the — possibly clamped — layout extent.
pub fn rescale_pointer(event: &mut PointerEvent, (sx, sy): (f32, f32)) {
    event.position.x *= sx;
    event.position.y *= sy;
}

/// JSON codec adapter exposing one typed `Signal<T>` to the dev
/// session — `signals_list` reports its live value and
/// `set_signal`/`trigger_signal` writes land in the same handle the
/// widgets read each frame.
fn signal_adapter<T>(name: &str, sig: Signal<T>) -> martensite::devtools::dev_session::SignalAdapter
where
    T: serde::Serialize + serde::de::DeserializeOwned + Clone + Send + Sync + 'static,
{
    let read = sig.clone();
    let write = sig;
    let wname = name.to_string();
    martensite::devtools::dev_session::SignalAdapter {
        name: wname.clone(),
        signal_id: Some(read.id().raw()),
        read_json: Box::new(move || serde_json::to_value(read.get()).ok()),
        write_json: Box::new(move |v| {
            serde_json::from_value::<T>(v.clone())
                .map(|val| write.set(val))
                .map_err(|e| format!("`{wname}` expects {}: {e}", std::any::type_name::<T>()))
        }),
    }
}

/// Minimum interval between AccessKit tree emits: a full-tree update
/// is expensive, while an AT action or focus change emits at once.
const A11Y_EMIT_INTERVAL: Duration = Duration::from_millis(100);

/// Hands the staged initial tree to the platform the moment AT attaches.
struct InitialTree(Arc<Mutex<Option<TreeUpdate>>>);

impl accesskit::ActivationHandler for InitialTree {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        lock(&self.0).take()
    }
}

/// AT actions arrive on the platform's callback thread: queue them,
/// then wake the event loop so the frame loop drains them.
struct QueueActions {
    queue: Arc<Mutex<Vec<ActionRequest>>>,
    wake: EventLoopProxy,
}

impl accesskit::ActionHandler for QueueActions {
    fn do_action(&mut self, request: ActionRequest) {
        lock(&self.queue).push(request);
        self.wake.wake_up();
    }
}

struct NoopDeactivate;

impl accesskit::DeactivationHandler for NoopDeactivate {
    fn deactivate_accessibility(&mut self) {}
}

/// AccessKit wiring: the platform adapter must exist before the
/// window is first shown; the initial tree is staged so the
/// activation handler can hand it over the moment AT attaches.
struct A11y {
    adapter: accesskit_winit::Adapter,
    tree: AccessKitAdapter,
}

/// The hand-rolled application host. GPU/window state is created
/// lazily in `can_create_surfaces` per the winit 0.31 lifecycle; the
/// arena is `Arc<Mutex<..>>` (std mutex — dev-channel socket threads
/// lock it) so the dev session can share the exact instance the
/// frame loop ticks.
struct SilverWaveHost {
    backend: Option<Box<dyn DesktopBackend>>,
    theme_dark: Arc<AtomicBool>,
    last_dark: bool,
    launch_error: Arc<Mutex<Option<LaunchError>>>,
    arena: Option<Arc<Mutex<WidgetArena>>>,
    root: Option<WidgetId>,
    focus: Arc<Mutex<FocusManager>>,
    router: EventRouter,
    mods: ModifiersState,
    window: Option<Arc<dyn Window>>,
    gpu: Option<GpuContext>,
    surface: Option<SurfaceWrapper<'static>>,
    orchestrator: Option<RenderOrchestrator>,
    recovery: RecoveryMachine,
    paint_list: PaintList,
    needs_layout: bool,
    last_frame: Instant,
    a11y: Option<A11y>,
    a11y_actions: Arc<Mutex<Vec<ActionRequest>>>,
    a11y_initial: Arc<Mutex<Option<TreeUpdate>>>,
    a11y_force: bool,
    a11y_last_emit: Option<Instant>,
    a11y_last_focus: Option<WidgetId>,
    dev_server: Option<DevChannelServer>,
    dev_session: Option<Arc<DevSession>>,
    signals: Option<ShellSignalHandles>,
    editor_shared: Option<Arc<Mutex<EditorShared>>>,
    quit_shared: Option<Arc<AtomicBool>>,
    ime_enabled: bool,
    /// Live-input hub (`silverwave_io::InputHub`): winit pointer/keyboard
    /// events feed it below; patterns read it via `mouse_x`/`mouse_y`/
    /// `key_down`. Clones of `InputHub::global()` share the same state.
    input_hub: silverwave_io::InputHub,
}

impl SilverWaveHost {
    fn new(
        backend: Box<dyn DesktopBackend>,
        theme_dark: Arc<AtomicBool>,
        launch_error: Arc<Mutex<Option<LaunchError>>>,
    ) -> Self {
        let last_dark = theme_dark.load(Ordering::Relaxed);
        Self {
            backend: Some(backend),
            theme_dark,
            last_dark,
            launch_error,
            arena: None,
            root: None,
            focus: Arc::new(Mutex::new(FocusManager::new())),
            router: EventRouter::new(),
            mods: ModifiersState::empty(),
            window: None,
            gpu: None,
            surface: None,
            orchestrator: None,
            recovery: RecoveryMachine::new(),
            paint_list: PaintList::new(),
            needs_layout: true,
            last_frame: Instant::now(),
            a11y: None,
            a11y_actions: Arc::new(Mutex::new(Vec::new())),
            a11y_initial: Arc::new(Mutex::new(None)),
            a11y_force: false,
            a11y_last_emit: None,
            a11y_last_focus: None,
            dev_server: None,
            dev_session: None,
            signals: None,
            editor_shared: None,
            quit_shared: None,
            ime_enabled: false,
            input_hub: silverwave_io::InputHub::global(),
        }
    }

    fn scale(&self) -> f32 {
        self.window
            .as_ref()
            .map(|w| normalize_scale(w.scale_factor() as f32))
            .unwrap_or(1.0)
    }

    /// Clamps a physical extent to the GPU's
    /// `max_texture_dimension_2d`; identity before the GPU exists.
    fn clamped_extent(&self, width: u32, height: u32) -> (u32, u32) {
        match &self.gpu {
            Some(gpu) => {
                clamped_surface_extent(width, height, gpu.device.limits().max_texture_dimension_2d)
            }
            None => (width.max(1), height.max(1)),
        }
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    /// Builds the arena with platform preferences, the shell root,
    /// focus rooting, the dev session (when opted in), and the staged
    /// initial accessibility tree. Runs once, before the window shows.
    fn init_arena(&mut self, scale: f32) -> Result<(), LaunchError> {
        let backend = self
            .backend
            .take()
            .ok_or_else(|| LaunchError::GpuInit("host already consumed its backend".into()))?;
        let mut arena = WidgetArena::new();
        arena.set_theme(theme_for_dark(self.last_dark));
        arena.set_scale_factor(normalize_scale(scale));
        arena.set_text_painter(shared_painter());
        martensite::window::prefs::apply_platform_preferences(&mut arena);
        let (root, handles) = insert_shell(&mut arena, backend, Arc::clone(&self.theme_dark));
        let arena = Arc::new(Mutex::new(arena));

        {
            let mut focus = lock(&self.focus);
            focus.set_root(root);
            focus.set_focus_unchecked(root);
        }

        // Opt-in dev channel: `MARTENSITE_DEV_CHANNEL=1` in a debug
        // build serves this arena over the session socket so
        // `cargo martensite mcp` can inspect/mutate the live tree.
        // A bind failure never sinks the app.
        match martensite::dev_channel::serve_dev_session_from_env(Arc::clone(&arena)) {
            Ok(Some((server, session))) => {
                let ring = Arc::new(martensite::devtools::dev_session::log_ring::LogRing::new(
                    1024,
                ));
                session.set_log_ring(Arc::clone(&ring));
                let _ = LOG_RING.set(ring);
                session.set_error_surface(martensite::devtools::error_surface::ErrorSurface::new());
                session.attach_focus_manager(Arc::clone(&self.focus));
                // The shell's live signals, name-keyed — `signals_list`
                // reports values, `set_signal`/`trigger_signal` writes
                // land in the same handles the shell reconciles each
                // tick. Note the shell re-pushes backend state into
                // these signals per tick, so a dev-channel write is a
                // one-frame nudge, not a persistent override.
                for adapter in [
                    signal_adapter("silverwave.cps", handles.cps.clone()),
                    signal_adapter("silverwave.cycle", handles.cycle.clone()),
                    signal_adapter("silverwave.playing", handles.playing.clone()),
                ] {
                    session.register_signal_adapter(adapter);
                }
                self.dev_server = Some(server);
                self.dev_session = Some(session);
            }
            Ok(None) => {}
            Err(err) => eprintln!("silverwave-desktop: dev channel disabled: {err}"),
        }

        self.editor_shared = Some(Arc::clone(&handles.editor));
        self.quit_shared = Some(Arc::clone(&handles.quit));
        self.signals = Some(handles);
        self.arena = Some(arena);
        self.root = Some(root);
        self.needs_layout = true;
        Ok(())
    }

    /// Drains queued AT actions (decode → dispatch) and syncs focus.
    /// Emits a tree update at once after an action or focus change,
    /// otherwise at most every `A11Y_EMIT_INTERVAL`.
    fn pump_a11y(&mut self) {
        let (Some(a11y), Some(arena)) = (&mut self.a11y, &self.arena) else {
            return;
        };
        let mut arena = lock(arena);
        let requests = std::mem::take(&mut *lock(&self.a11y_actions));
        let mut dispatched = false;
        for request in requests {
            if let Some(action) = a11y.tree.decode_action(&arena, &request) {
                dispatch_a11y_action(&mut arena, &action);
                dispatched = true;
            }
        }
        let focus = lock(&self.focus).current_focus();
        a11y.tree.set_focus(focus);
        if dispatched || focus != self.a11y_last_focus {
            self.a11y_force = true;
        }
        let due = self
            .a11y_last_emit
            .is_none_or(|last| last.elapsed() >= A11Y_EMIT_INTERVAL);
        if self.a11y_force || due {
            let update = a11y.tree.build_update(&mut arena);
            a11y.adapter.update_if_active(|| update);
            self.a11y_force = false;
            self.a11y_last_emit = Some(Instant::now());
            self.a11y_last_focus = focus;
        }
    }

    /// Lays the root out at the clamped surface extent. Manual
    /// layout bypasses `LayoutEngine`, so the ambient intl and
    /// measurer guards are installed for the measure/layout calls.
    fn layout(&mut self) {
        self.needs_layout = false;
        let (Some(arena), Some(root)) = (self.arena.clone(), self.root) else {
            return;
        };
        let Some(window) = &self.window else {
            return;
        };
        let size = window.surface_size();
        let (w, h) = self.clamped_extent(size.width.max(1), size.height.max(1));
        let mut arena = lock(&arena);
        let _intl = arena.install_ambient_intl();
        let _measurer = arena
            .text_painter_shared()
            .map(martensite::core::paint::install_ambient_measurer);
        let scale = arena.scale_factor();
        let r = Rect::new(0.0, 0.0, w as f32, h as f32);
        arena.overlay_mut().set_viewport(r);
        if let Some((hot, cold)) = arena.get_both_mut(root) {
            cold.widget.measure(
                &mut LayoutContext { hot, scale },
                LayoutConstraints {
                    min_size: Vec2::ZERO,
                    max_size: Vec2::new(r.width(), r.height()),
                },
            );
            hot.bounds = r;
            cold.widget.layout(&mut LayoutContext { hot, scale }, r);
        }
    }

    /// Applies any focus request the router recorded while
    /// dispatching, through the `FocusManager` (which dispatches
    /// `FocusLost`/`FocusGained`). Lock order is arena → focus,
    /// matching the dev-session probe.
    fn sync_focus(&mut self) {
        let (Some(arena), Some(id)) = (self.arena.clone(), self.router.take_focus_request()) else {
            return;
        };
        let mut arena = lock(&arena);
        lock(&self.focus).apply_focus_request(&mut arena, id);
    }

    /// One frame: pump AT actions, tick widgets, drain the theme
    /// flag, rebuild the paint list, present through the recovery
    /// machine, and feed the dev session. The renderer config's
    /// `allow_software_fallback` makes `render` honor
    /// `RecoveryMachine::is_fallback_cpu`, so no explicit CPU force
    /// is needed on repeated surface loss.
    fn redraw(&mut self) {
        let now = Instant::now();
        let dt = now.saturating_duration_since(self.last_frame);
        self.last_frame = now;
        self.pump_a11y();

        let (Some(arena), Some(root)) = (self.arena.clone(), self.root) else {
            return;
        };
        {
            let mut arena = lock(&arena);
            arena.tick(dt);
            // Theme drain (inlined `make_theme_drain`): apply only on
            // an actual flip of the shared dark flag.
            let dark = self.theme_dark.load(Ordering::Relaxed);
            if dark != self.last_dark {
                self.last_dark = dark;
                arena.set_theme(theme_for_dark(dark));
            }
            if let Some(id) = self.router.take_focus_request() {
                lock(&self.focus).apply_focus_request(&mut arena, id);
            }
            self.paint_list.clear();
            arena.build_paint_list(root, &mut self.paint_list);
        }

        // Feed the dev session: the paint list drives the lint
        // surface, routed input merges into the event ledger.
        if let Some(session) = &self.dev_session {
            if let Some(arena) = &self.arena {
                session
                    .lint
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .sample_loading(&lock(arena));
            }
            session.on_frame(&self.paint_list);
            session.absorb_events(self.router.event_ledger());
        }

        // Clamped size for the transient-reconfigure path, computed
        // before the mutable surface/orchestrator borrows below.
        let reconfigure_size = self.window.as_ref().map(|window| {
            let size = window.surface_size();
            self.clamped_extent(size.width.max(1), size.height.max(1))
        });
        let (Some(gpu), Some(surface), Some(orchestrator)) =
            (&self.gpu, &mut self.surface, &mut self.orchestrator)
        else {
            return;
        };
        orchestrator.render(&self.paint_list, &self.recovery);
        match orchestrator.render_to_surface(&gpu.device, &gpu.queue, surface) {
            Ok(()) => self.recovery.repaint_completed(),
            Err(err) => {
                if self.recovery.handle_surface_error(err) {
                    // Transient (outdated/timeout/occluded): reconfigure
                    // at the current clamped size and retry next frame.
                    if let Some((w, h)) = reconfigure_size {
                        if let Err(err) = surface.resize(&gpu.device, w, h) {
                            eprintln!(
                                "silverwave-desktop: surface resize after acquire failure: {err}"
                            );
                        }
                    }
                }
            }
        }
        // Poll pacing: always ask for the next frame (the runner's
        // continuous-redraw behavior under `ControlFlow::Poll`).
        self.request_redraw();
    }

    fn create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) -> Result<(), LaunchError> {
        // The window and arena are one-shot (they survive a
        // suspend/resume cycle on mobile; on desktop this simply
        // runs once). Only the GPU stack rebuilds after destroy.
        if self.window.is_none() {
            let window: Arc<dyn Window> = event_loop
                .create_window(
                    WindowAttributes::default()
                        .with_title("SilverWave")
                        .with_surface_size(LogicalSize::new(1280.0, 800.0))
                        .with_min_surface_size(LogicalSize::new(640.0, 400.0))
                        .with_visible(false),
                )
                .map_err(LaunchError::Window)?
                .into();
            self.init_arena(window.scale_factor() as f32)?;
            // Build the accessibility tree + platform adapter before
            // the window is shown (platform contract): the initial
            // tree update is staged for the activation handler.
            let (tree, initial) = {
                let root = self.root.expect("arena built");
                let mut tree = AccessKitAdapter::new(root);
                tree.set_toolkit_name("Martensite");
                tree.set_toolkit_version(env!("CARGO_PKG_VERSION"));
                let focus = lock(&self.focus).current_focus();
                tree.set_focus(focus);
                let update = {
                    let arena = self.arena.clone().expect("arena built");
                    let mut arena = lock(&arena);
                    tree.build_update(&mut arena)
                };
                (tree, update)
            };
            *lock(&self.a11y_initial) = Some(initial);
            let adapter = accesskit_winit::Adapter::with_direct_handlers(
                event_loop,
                window.as_ref(),
                InitialTree(Arc::clone(&self.a11y_initial)),
                QueueActions {
                    queue: Arc::clone(&self.a11y_actions),
                    wake: event_loop.create_proxy(),
                },
                NoopDeactivate,
            );
            self.a11y = Some(A11y { adapter, tree });
            self.window = Some(window);
        }

        if self.gpu.is_some() && self.surface.is_some() && self.orchestrator.is_some() {
            return Ok(());
        }
        let window = Arc::clone(self.window.as_ref().expect("window created above"));
        let instance = GpuContext::create_instance();
        let raw_surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|e| LaunchError::SurfaceConfig(e.to_string()))?;
        let gpu = pollster::block_on(GpuContext::for_surface(&instance, &raw_surface))
            .map_err(|e| LaunchError::GpuInit(e.to_string()))?;
        gpu.device.on_uncaptured_error(Arc::new(|err| {
            eprintln!("silverwave-desktop: wgpu uncaptured error: {err}");
        }));

        let size = window.surface_size();
        let (w, h) = clamped_surface_extent(
            size.width.max(1),
            size.height.max(1),
            gpu.device.limits().max_texture_dimension_2d,
        );
        let mut surface = SurfaceWrapper::new(raw_surface);
        surface.set_pacing(PresentModePreference::LowLatency);
        surface
            .configure(&gpu.device, &gpu.adapter, w, h, BackdropMode::Opaque)
            .map_err(|e| LaunchError::SurfaceConfig(e.to_string()))?;
        let mut orchestrator =
            RenderOrchestrator::new(w, h, OrchestratorConfig::new(true, auto_prefer_cpu()))
                .map_err(|e| LaunchError::GpuInit(e.to_string()))?;
        let notify_window = Arc::clone(&window);
        orchestrator.set_pre_present_notify(Some(Box::new(move || {
            notify_window.pre_present_notify();
        })));

        self.gpu = Some(gpu);
        self.surface = Some(surface);
        self.orchestrator = Some(orchestrator);
        self.needs_layout = true;
        window.set_visible(true);
        window.request_redraw();
        Ok(())
    }
}

impl ApplicationHandler for SilverWaveHost {
    fn proxy_wake_up(&mut self, _event_loop: &dyn ActiveEventLoop) {
        // An AT action was queued on the platform thread.
        self.request_redraw();
    }

    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if let Err(err) = self.create_surfaces(event_loop) {
            eprintln!("silverwave-desktop: {err}");
            *lock(&self.launch_error) = Some(err);
            event_loop.exit();
        }
    }

    fn destroy_surfaces(&mut self, _event_loop: &dyn ActiveEventLoop) {
        self.surface = None;
        self.gpu = None;
        self.orchestrator = None;
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // AT sees every event first (focus tracking, event filtering).
        if let (Some(a11y), Some(window)) = (&mut self.a11y, &self.window) {
            a11y.adapter.process_event(window.as_ref(), &event);
        }

        match &event {
            WindowEvent::RedrawRequested => {
                if self.needs_layout {
                    self.layout();
                }
                self.redraw();
                if self
                    .quit_shared
                    .as_ref()
                    .is_some_and(|q| q.load(Ordering::Relaxed))
                {
                    event_loop.exit();
                }
            }
            WindowEvent::DragEntered { id, .. } => {
                // Offer Copy so the OS shows a drop cursor for sketch
                // files; `fetch_data_transfer` pulls the payload on drop.
                // `set_valid_dnd_actions` consumes the id by value.
                if self.window.is_some() {
                    let _ = event_loop
                        .set_valid_dnd_actions(*id, &[winit::event_loop::DndAction::Copy]);
                }
                self.request_redraw();
            }
            WindowEvent::DragDropped { id, .. } => {
                // Fetch both representations: dropped sketch files arrive
                // as a UriList (`DataTransferReceived` with
                // `try_as_file_paths` populated by winit-win32 from
                // CF_HDROP), while dropped editor text arrives as
                // Plaintext. winit-win32 reads both eagerly at drop time,
                // so either fetch resolves to the same data object.
                if self.window.is_some() {
                    let mut any = false;
                    for hint in [
                        winit::data_transfer::TypeHint::UriList,
                        winit::data_transfer::TypeHint::Plaintext,
                    ] {
                        match event_loop.fetch_data_transfer(*id, &hint) {
                            Ok(_serial) => any = true,
                            Err(err) => {
                                eprintln!(
                                    "silverwave-desktop: drop fetch {hint:?} rejected: {err}"
                                );
                            }
                        }
                    }
                    if any {
                        eprintln!("silverwave-desktop: drop fetch accepted; awaiting payload");
                    }
                }
            }
            WindowEvent::DataTransferReceived { value, .. } => {
                let text = dropped_text(value.as_ref());
                if let Some(text) = text {
                    eprintln!(
                        "silverwave-desktop: dropped text loaded into editor ({} bytes)",
                        text.len()
                    );
                    if let Some(shared) = &self.editor_shared {
                        if let Ok(mut s) = shared.lock() {
                            s.set_text = Some(text);
                        }
                    }
                    self.request_redraw();
                } else {
                    eprintln!("silverwave-desktop: drop carried no readable file paths or text");
                }
            }
            WindowEvent::DragLeft { .. } => {}
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::SurfaceResized(size) => {
                if size.width > 0 && size.height > 0 {
                    let (w, h) = self.clamped_extent(size.width, size.height);
                    if let (Some(surface), Some(gpu)) = (&mut self.surface, &self.gpu) {
                        if let Err(err) = surface.resize(&gpu.device, w, h) {
                            eprintln!("silverwave-desktop: surface resize failed: {err}");
                        }
                    }
                    if let Some(orchestrator) = &mut self.orchestrator {
                        orchestrator.set_frame_size(w, h);
                    }
                    self.needs_layout = true;
                    self.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                let scale = self.scale();
                if let Some(arena) = &self.arena {
                    lock(arena).set_scale_factor(scale);
                }
                self.needs_layout = true;
                self.request_redraw();
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
            }
            WindowEvent::Focused(gained) => {
                // IME lifecycle: enable on window focus gain, disable
                // on loss. The shell's editor is an internal (non-arena)
                // child, so widget-level identification is not
                // available at the host; enabling for the window as a
                // whole is the documented fallback. Guarded by
                // `ime_enabled` so repeated gains don't re-request.
                if *gained {
                    if !self.ime_enabled {
                        if let Some(window) = &self.window {
                            let caps = ImeCapabilities::new().with_hint_and_purpose();
                            let data = ImeRequestData::default()
                                .with_hint_and_purpose(ImeHint::NONE, ImePurpose::Normal);
                            if martensite::window::ime::enable_ime(window.as_ref(), caps, data)
                                .is_ok()
                            {
                                self.ime_enabled = true;
                            }
                        }
                    }
                } else {
                    // Focus loss: no key/button-up events will follow,
                    // so release the hub's pressed set explicitly.
                    self.input_hub.clear_keys();
                    self.input_hub.set_mouse_down(false);
                    if self.ime_enabled {
                        if let Some(window) = &self.window {
                            martensite::window::ime::disable_ime(window.as_ref());
                        }
                        self.ime_enabled = false;
                    }
                }
                self.request_redraw();
            }
            WindowEvent::PointerMoved { .. } | WindowEvent::PointerButton { .. } => {
                // Feed the live-input hub (mouse position always; the
                // primary-button bit on button events) — additive only,
                // the router dispatch below is unchanged.
                match &event {
                    WindowEvent::PointerMoved { position, .. } => {
                        self.input_hub.set_mouse(position.x, position.y);
                    }
                    WindowEvent::PointerButton {
                        state,
                        position,
                        button: ButtonSource::Mouse(MouseButton::Left),
                        ..
                    } => {
                        self.input_hub.set_mouse(position.x, position.y);
                        self.input_hub
                            .set_mouse_down(*state == ElementState::Pressed);
                    }
                    _ => {}
                }
                if let Some(mut pe) = pointer_event(&event) {
                    pe.modifiers = convert_modifiers_state(&self.mods);
                    let layout_scale = match &self.window {
                        Some(window) => {
                            let size = window.surface_size();
                            let (cw, ch) =
                                self.clamped_extent(size.width.max(1), size.height.max(1));
                            layout_scale_for((size.width, size.height), (cw, ch))
                        }
                        None => (1.0, 1.0),
                    };
                    rescale_pointer(&mut pe, layout_scale);
                    if let (Some(arena), Some(root)) = (self.arena.clone(), self.root) {
                        let mut arena = lock(&arena);
                        self.router
                            .dispatch_pointer_event(&mut arena, root, id, &pe);
                    }
                    self.sync_focus();
                    self.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let scale = self.scale();
                if let Some(d) = scroll_delta(*delta, scale) {
                    if let Some(arena) = self.arena.clone() {
                        let mut arena = lock(&arena);
                        self.router.dispatch_scroll_event(&mut arena, id, d);
                    }
                    self.sync_focus();
                    self.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event: key, .. } => {
                self.request_redraw();
                let pressed = key.state == ElementState::Pressed;
                let Some(key_name) = key_name(&key.logical_key) else {
                    return;
                };
                // Feed the live-input hub with the same key name the
                // router gets; releases remove, presses insert.
                if pressed {
                    self.input_hub.press_key(&key_name);
                } else {
                    self.input_hub.release_key(&key_name);
                }
                let (Some(arena), Some(root)) = (self.arena.clone(), self.root) else {
                    return;
                };
                let focused = lock(&self.focus).current_focus().or(Some(root));
                {
                    let mut arena = lock(&arena);
                    self.router.dispatch_keyboard_event(
                        &mut arena, focused, &key_name, pressed, key.repeat,
                    );
                    // Committed text rides its own event (same split
                    // as `WindowEvent::Ime` delivery).
                    if pressed && !key.repeat {
                        if let Some(text) = &key.text {
                            let t = text.to_string();
                            if !t.is_empty() {
                                arena.dispatch_event(
                                    focused.unwrap_or(root),
                                    &WidgetEvent::ImeCommitted { text: t },
                                );
                            }
                        }
                    }
                }
                self.sync_focus();
            }
            WindowEvent::Ime(ime) => {
                self.request_redraw();
                if let Some(ev) = ime_event_for_winit(ime) {
                    let (Some(arena), Some(root)) = (self.arena.clone(), self.root) else {
                        return;
                    };
                    let focused = lock(&self.focus).current_focus().or(Some(root));
                    let mut arena = lock(&arena);
                    self.router.dispatch_ime_event(&mut arena, focused, &ev);
                }
                self.sync_focus();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &dyn ActiveEventLoop) {
        // Poll pacing: keep the frame loop turning while a window
        // exists (playback/meters/animations advance on tick).
        if self.window.is_some() {
            self.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::dpi::PhysicalPosition;
    use winit::event::PointerSource;

    #[test]
    fn clamped_extent_under_limit_is_identity() {
        assert_eq!(clamped_surface_extent(1280, 800, 8192), (1280, 800));
        assert_eq!(clamped_surface_extent(8192, 8192, 8192), (8192, 8192));
    }

    #[test]
    fn clamped_extent_over_limit_scales_proportionally() {
        assert_eq!(clamped_surface_extent(2520, 1320, 2048), (2048, 1072));
        assert_eq!(clamped_surface_extent(4000, 1000, 2000), (2000, 500));
    }

    #[test]
    fn clamped_extent_floors_at_one() {
        assert_eq!(clamped_surface_extent(0, 0, 8192), (1, 1));
        assert_eq!(clamped_surface_extent(0, 0, 0), (1, 1));
        let (w, h) = clamped_surface_extent(100_000, 1, 16);
        assert_eq!(w, 16);
        assert_eq!(h, 1);
    }

    #[test]
    fn scroll_delta_lines_scale_by_48_and_scale_factor() {
        let d =
            scroll_delta(MouseScrollDelta::LineDelta(1.0, -2.0), 2.0).expect("line delta converts");
        assert_eq!(d, Vec2::new(96.0, -192.0));
        let d =
            scroll_delta(MouseScrollDelta::LineDelta(0.5, 0.25), 1.0).expect("line delta converts");
        assert_eq!(d, Vec2::new(24.0, 12.0));
    }

    #[test]
    fn scroll_delta_pixels_pass_through() {
        let d = scroll_delta(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(12.5, -3.0)),
            2.0,
        )
        .expect("pixel delta converts");
        assert_eq!(d, Vec2::new(12.5, -3.0));
    }

    #[test]
    fn pointer_event_keeps_physical_position() {
        let event = WindowEvent::PointerMoved {
            device_id: None,
            position: PhysicalPosition::new(350.0, 200.0),
            primary: true,
            source: PointerSource::Mouse,
        };
        let pe = pointer_event(&event).expect("pointer moved converts");
        assert_eq!(pe.position, Vec2::new(350.0, 200.0));
    }

    #[test]
    fn rescale_pointer_applies_layout_ratio() {
        let event = WindowEvent::PointerMoved {
            device_id: None,
            position: PhysicalPosition::new(400.0, 300.0),
            primary: true,
            source: PointerSource::Mouse,
        };
        let mut pe = pointer_event(&event).expect("pointer moved converts");
        rescale_pointer(&mut pe, (0.5, 0.25));
        assert_eq!(pe.position, Vec2::new(200.0, 75.0));
        // Unit ratio is a no-op.
        rescale_pointer(&mut pe, (1.0, 1.0));
        assert_eq!(pe.position, Vec2::new(200.0, 75.0));
    }

    #[test]
    fn layout_scale_for_identity_clamped_and_degenerate() {
        assert_eq!(layout_scale_for((1280, 860), (1280, 860)), (1.0, 1.0));
        assert_eq!(layout_scale_for((2000, 1000), (1000, 500)), (0.5, 0.5));
        assert_eq!(layout_scale_for((0, 600), (1, 600)), (1.0, 1.0));
        assert_eq!(layout_scale_for((800, 0), (800, 1)), (1.0, 1.0));
        let (sx, sy) = layout_scale_for((2520, 1320), (2048, 1072));
        assert!((sx - 0.8127).abs() < 1e-3, "sx = {sx}");
        assert!((sy - 0.8121).abs() < 1e-3, "sy = {sy}");
    }

    #[test]
    fn signal_adapter_round_trips_f64() {
        let sig = Signal::new(0.5_f64);
        let adapter = signal_adapter("silverwave.cps", sig.clone());
        assert_eq!(adapter.name, "silverwave.cps");
        assert_eq!(adapter.signal_id, Some(sig.id().raw()));
        assert_eq!((adapter.read_json)(), Some(serde_json::json!(0.5)));
        (adapter.write_json)(&serde_json::json!(1.25)).expect("f64 write");
        assert_eq!(sig.get(), 1.25);
        assert!(
            (adapter.write_json)(&serde_json::json!("not a number")).is_err(),
            "wrong-typed write must error"
        );
        assert_eq!(sig.get(), 1.25, "failed write must not mutate");
    }

    /// In-memory `TypedData` fake for drop-payload extraction tests (mocks
    /// are confined to tests, per workspace policy).
    #[derive(Debug)]
    struct FakeTypedData {
        uris: Option<Vec<String>>,
        text: Option<String>,
    }

    impl winit::data_transfer::TypedData for FakeTypedData {
        fn type_(&self) -> &dyn winit::data_transfer::TransferType {
            static URI_LIST: winit::data_transfer::TypeHint =
                winit::data_transfer::TypeHint::UriList;
            &URI_LIST
        }
        fn try_read(&self) -> Option<Box<dyn std::io::BufRead>> {
            None
        }
        fn try_as_uris(&self) -> std::io::Result<Vec<String>> {
            self.uris
                .clone()
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no uris"))
        }
        fn try_as_string(&self) -> std::io::Result<String> {
            self.text
                .clone()
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no text"))
        }
    }

    fn temp_sketch(name: &str, contents: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "silverwave-dnd-{}-{name}.swave",
            std::process::id()
        ));
        std::fs::write(&path, contents).expect("write temp sketch");
        path
    }

    fn file_uri(path: &std::path::Path) -> String {
        format!("file:///{}", path.display().to_string().replace('\\', "/"))
    }

    #[test]
    fn dropped_text_reads_first_existing_file() {
        let path = temp_sketch("first", "c4 e4 g4");
        let fake = FakeTypedData {
            uris: Some(vec![file_uri(&path)]),
            text: None,
        };
        assert_eq!(dropped_text(&fake).as_deref(), Some("c4 e4 g4"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn dropped_text_falls_back_to_plain_string() {
        let missing = temp_sketch("gone", "x");
        let _ = std::fs::remove_file(&missing);
        let fake = FakeTypedData {
            uris: Some(vec![file_uri(&missing)]),
            text: Some("bd sd".to_string()),
        };
        assert_eq!(dropped_text(&fake).as_deref(), Some("bd sd"));

        let text_only = FakeTypedData {
            uris: None,
            text: Some("hh cp".to_string()),
        };
        assert_eq!(dropped_text(&text_only).as_deref(), Some("hh cp"));
    }

    #[test]
    fn dropped_text_rejects_empty_payloads() {
        let fake = FakeTypedData {
            uris: None,
            text: Some(String::new()),
        };
        assert_eq!(dropped_text(&fake), None);
        let empty = FakeTypedData {
            uris: Some(vec![]),
            text: None,
        };
        assert_eq!(dropped_text(&empty), None);
    }

    #[test]
    fn signal_adapter_round_trips_bool() {
        let sig = Signal::new(false);
        let adapter = signal_adapter("silverwave.playing", sig.clone());
        assert_eq!((adapter.read_json)(), Some(serde_json::json!(false)));
        (adapter.write_json)(&serde_json::json!(true)).expect("bool write");
        assert!(sig.get());
    }
}
