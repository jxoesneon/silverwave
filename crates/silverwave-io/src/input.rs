//! Live input hub: thread-safe mouse/keyboard state fed by the desktop
//! host (winit events) and read by continuous patterns.
//!
//! Strudel parity (`packages/pattern/signal.mjs` + `util.mjs`):
//! `mouseX`/`mouseY` are `signal(() => _mouseX)` over a `mousemove`
//! listener storing normalized client coordinates; `keyDown` samples
//! `getCurrentKeyboardState()`, a map updated by `keydown`/`keyup`
//! listeners. Here the hub is the listener-side store: producers call
//! [`InputHub::set_mouse`] / [`InputHub::press_key`] /
//! [`InputHub::release_key`], and [`InputHub::mouse_x`],
//! [`InputHub::mouse_y`], [`InputHub::key_down`] return continuous
//! patterns via [`silverwave_core::global_controller`] (read at the
//! query's global midpoint, like hardware controllers, `PP-04`).
//!
//! Mouse coordinates are stored verbatim as reported by the producer
//! (the desktop host feeds physical pixels); normalizing to `[0, 1]`
//! is the caller's choice, mirroring Strudel's `clientX / clientWidth`.

use silverwave_core::{Pattern, global_controller};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

/// Mutable hub state behind the hub's `Arc`, so patterns built from a
/// hub keep reading the same state after the hub handle is cloned.
#[derive(Debug)]
struct InputState {
    mouse: (f64, f64),
    mouse_down: bool,
    pressed: BTreeSet<String>,
    last_update_cycle: f64,
    last_update_instant: Option<Instant>,
}

impl InputState {
    fn fresh() -> Self {
        Self {
            mouse: (0.0, 0.0),
            mouse_down: false,
            pressed: BTreeSet::new(),
            last_update_cycle: 0.0,
            last_update_instant: None,
        }
    }

    fn touch(&mut self) {
        self.last_update_instant = Some(Instant::now());
    }
}

/// Thread-safe registry of live mouse/keyboard state. Clone it to share
/// one hub between the event producer (desktop host) and pattern
/// consumers; clones observe the same state.
#[derive(Clone, Debug)]
pub struct InputHub {
    inner: Arc<Mutex<InputState>>,
}

impl Default for InputHub {
    fn default() -> Self {
        Self::new()
    }
}

impl InputHub {
    /// Creates an empty hub: mouse at `(0.0, 0.0)`, no keys pressed.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(InputState::fresh())),
        }
    }

    /// Process-wide shared hub (the desktop host feeds this one in
    /// `silverwave-desktop`'s `app.rs`; patterns anywhere can read it).
    pub fn global() -> Self {
        static GLOBAL: OnceLock<InputHub> = OnceLock::new();
        GLOBAL.get_or_init(Self::new).clone()
    }

    fn with<R>(&self, f: impl FnOnce(&InputState) -> R) -> R {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    fn mutate(&self, f: impl FnOnce(&mut InputState)) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard);
        guard.touch();
    }

    /// Records the current mouse position (producer: pointer-move events).
    pub fn set_mouse(&self, x: f64, y: f64) {
        self.mutate(|s| s.mouse = (x, y));
    }

    /// Alias for [`Self::set_mouse`] taking a position tuple.
    pub fn set_mouse_position(&self, position: (f64, f64)) {
        self.set_mouse(position.0, position.1);
    }

    /// Current mouse position `(x, y)` as last reported.
    pub fn mouse_position(&self) -> (f64, f64) {
        self.with(|s| s.mouse)
    }

    /// Whether the primary mouse button is currently held.
    pub fn is_mouse_down(&self) -> bool {
        self.with(|s| s.mouse_down)
    }

    /// Records the primary-button state (producer: pointer-button events).
    pub fn set_mouse_down(&self, down: bool) {
        self.mutate(|s| s.mouse_down = down);
    }

    /// Marks `key` pressed (producer: keyboard press events).
    pub fn press_key(&self, key: &str) {
        self.mutate(|s| {
            s.pressed.insert(key.to_string());
        });
    }

    /// Marks `key` released (producer: keyboard release events).
    pub fn release_key(&self, key: &str) {
        self.mutate(|s| {
            s.pressed.remove(key);
        });
    }

    /// Releases every key (e.g. on window focus loss).
    pub fn clear_keys(&self) {
        self.mutate(|s| s.pressed.clear());
    }

    /// Whether `key` is currently held.
    pub fn is_key_down(&self, key: &str) -> bool {
        self.with(|s| s.pressed.contains(key))
    }

    /// Snapshot of the currently pressed keys, call it
    /// `getCurrentKeyboardState` (Strudel returns a key→bool map; this
    /// crate's pressed-set form returns just the down keys, sorted).
    pub fn get_current_keyboard_state(&self) -> Vec<String> {
        self.with(|s| s.pressed.iter().cloned().collect())
    }

    /// Alias for [`Self::get_current_keyboard_state`].
    pub fn pressed_keys(&self) -> Vec<String> {
        self.get_current_keyboard_state()
    }

    /// Records the cycle time of the latest update, as reported by the
    /// scheduler/producer (the hub itself has no clock).
    pub fn note_update_cycle(&self, cycle: f64) {
        self.mutate(|s| s.last_update_cycle = cycle);
    }

    /// Cycle time of the latest update, as last reported via
    /// [`Self::note_update_cycle`] (defaults to `0.0`).
    pub fn last_update_cycle(&self) -> f64 {
        self.with(|s| s.last_update_cycle)
    }

    /// Wall-clock instant of the latest state change, if any.
    pub fn last_update_instant(&self) -> Option<Instant> {
        self.with(|s| s.last_update_instant)
    }

    /// Continuous pattern of the hub mouse x (Strudel `mouseX` /
    /// `mousex` signals), sampled at each query's global midpoint.
    pub fn mouse_x(&self) -> Pattern<f64> {
        let hub = self.clone();
        global_controller(move |_| hub.mouse_position().0)
    }

    /// Alias for [`Self::mouse_x`] (Strudel's lowercase `mousex` signal).
    pub fn mousex(&self) -> Pattern<f64> {
        self.mouse_x()
    }

    /// Continuous pattern of the hub mouse y (Strudel `mouseY` /
    /// `mousey` signals), sampled at each query's global midpoint.
    pub fn mouse_y(&self) -> Pattern<f64> {
        let hub = self.clone();
        global_controller(move |_| hub.mouse_position().1)
    }

    /// Alias for [`Self::mouse_y`] (Strudel's lowercase `mousey` signal).
    pub fn mousey(&self) -> Pattern<f64> {
        self.mouse_y()
    }

    /// Continuous `bool` pattern that is `true` while `key` is held
    /// (Strudel `keyDown`, in its continuous-signal reading: the
    /// reference registers `keyDown` as a pattern method mapping the
    /// current keyboard state through `_keyDown`).
    pub fn key_down(&self, key: &str) -> Pattern<bool> {
        let hub = self.clone();
        let key = key.to_string();
        global_controller(move |_| hub.is_key_down(&key))
    }

    /// Alias for [`Self::key_down`] — the same continuous reading; kept
    /// because callers porting Strudel sometimes distinguish the
    /// pattern-method form from the signal form.
    pub fn key_down_continuous(&self, key: &str) -> Pattern<bool> {
        self.key_down(key)
    }

    /// Continuous `bool` pattern that is `true` only while *every* key
    /// in `keys` is held (Strudel `_keyDown` accepts a key array and
    /// requires all of them down).
    pub fn key_down_all(&self, keys: &[&str]) -> Pattern<bool> {
        let hub = self.clone();
        let keys: Vec<String> = keys.iter().map(|k| (*k).to_string()).collect();
        global_controller(move |_| keys.iter().all(|k| hub.is_key_down(k)))
    }
}

/// The process-wide shared [`InputHub`] (see [`InputHub::global`]).
pub fn global_input_hub() -> InputHub {
    InputHub::global()
}
