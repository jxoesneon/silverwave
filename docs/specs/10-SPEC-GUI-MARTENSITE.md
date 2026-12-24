# `10-SPEC-GUI-MARTENSITE.md` — Native Desktop GUI Specification (Martensite)

**Status:** Implementation Specification (companion to `05-SPEC-REPL-UI-AND-VISUALS.md`)

**Crates:** new `silverwave-desktop` (binary + lib); consumes `silverwave-gui`, `silverwave-viz`, `silverwave-mini`, `silverwave-dsp`, `silverwave-mcp`

**Framework:** [`jxoesneon/martensite`](https://github.com/jxoesneon/martensite) v0.22.0 (crates.io `martensite = "0.22.0"`, MIT OR Apache-2.0 — license-compatible with this workspace)

**Supersedes:** the "`egui`/`wgpu` native desktop" references in `05-SPEC` §1.1 (Native Desktop/TUI row) and §2.2 (native frontend). TUI, LSP, daemon, MCP, and Browser/PWA frontends defined in `05-SPEC` are unchanged; this spec covers only the native desktop window.

**Targets:** Windows (`x86_64-pc-windows-msvc` primary, `…-gnu` supported), macOS (`aarch64`/`x86_64-apple-darwin`), Linux (`x86_64-unknown-linux-gnu`)

---

## 1. Executive Decision

SilverWave's native desktop GUI is built on **Martensite**, a pure-Rust, retained-mode, GPU-accelerated GUI framework (Vello/wgpu compute rasterizer with TinySkia CPU fallback), rather than `egui`, `iced`, Slint, or hand-rolled `wgpu`. Deciding factors, verified against martensite v0.22.0 source:

| Requirement (05-SPEC) | Martensite provision |
|---|---|
| GPU vector canvas for `DrawCmd` (§3.2) | `PaintList` command stream rasterized by Vello (GPU compute) or TinySkia (CPU); custom `Widget::paint` pushes commands directly |
| Code editor with spans/highlights (§2.2, §4.2) | `TextArea` widget over the blessed `CodeEditor` line model; custom widgets can paint overlays in `paint_overlay` |
| Inline sliders without re-eval (§4.3) | `Slider`/`Dial` widgets with `value()`/`set_value()` + `take_changed()` seams |
| Dockable multi-pane live-coding layout (§6) | Blessed `DockTree` (BSP) model + facade `SplitView`/`Tabs` widgets |
| Tracker grid (§6) | Blessed `DataTable<T>` (virtualized) + facade `Table` widget |
| Waveform/chart readouts (§2.2 transport) | Blessed `AudioWaveform`/`Chart` models; facade `Waveform`, `LineChart`, `VuMeter`, `Equalizer` |
| Command palette / menus / dialogs (§4.1) | `CommandPalette`, `MenuBar`, `ContextMenu`, `Dialog` widgets |
| Accessibility (§2, day-one) | Built-in AccessKit adapter (`martensite-access`) incl. internal-child virtual nodes |
| Text shaping/IME (§2.3 encodings) | Cosmic-text/HarfBuzz shaping, BiDi, IME preedit/commit events |
| Pure-Rust toolchain, no C/C++ (§2 shared core) | 100% Rust; `unsafe` confined to 10 named upstream FFI/vendored crates (this workspace keeps `#![forbid(unsafe_code)]` in its own crates) |
| Zero idle CPU for a live-performance tool (§2.2) | Event-driven sleep when quiescent (runner supports `ControlFlow::{Poll, Wait}`) |

Non-goals: replacing the CLI REPL, TUI, LSP server, daemon, MCP server, or the WASM/CodeMirror browser build (§2.4 of `05-SPEC`). Martensite on web (`martensite-web`) is **not** used; the browser frontend remains `silverwave-wasm` + CodeMirror 6.

## 2. Crate Plan

### 2.1 New crate: `silverwave-desktop`

```
crates/silverwave-desktop/
├── Cargo.toml            # [[bin]] silverwave-desktop + [lib] for headless tests
└── src/
    ├── lib.rs            # module tree, version(), re-exports
    ├── app.rs            # runner bootstrap (RunnerConfig, root factory, LaunchError mapping)
    ├── shell.rs          # root widget: menu/transport/editor/viz/status composition + signal bridge
    ├── editor.rs         # EditorPane widget (wraps TextArea + highlight/flash overlays)
    ├── viz_canvas.rs     # VizCanvas widget (SilverWave DrawCmd -> Martensite PaintList)
    ├── draw_translate.rs # pure DrawCmd -> PaintCommand translation (unit-tested, no GPU)
    ├── sliders.rs        # SliderRow widget (martensite Slider + label/value, patch plumbing)
    ├── transport.rs      # transport bar widget (play/halt/cps/title/cycle CPU readouts)
    ├── tracker.rs        # TrackerGrid widget over silverwave-gui TrackerPhraseView
    ├── tour.rs           # InteractiveTour dock panel
    ├── backend.rs        # DesktopBackend trait: InProcessBackend / DaemonBackend
    └── audio.rs          # cpal output bridge to SilverWaveAudioEngine (feature "audio")
```

Dependencies (pinned, no floating ranges):

```toml
martensite = "0.22.0"          # facade: runner, widgets, prelude, blessed re-exports
silverwave-gui = { path = "../silverwave-gui" }
silverwave-viz = { path = "../silverwave-viz" }
silverwave-mini = { path = "../silverwave-mini" }
silverwave-dsp = { path = "../silverwave-dsp" }
silverwave-mcp = { path = "../silverwave-mcp" }   # InProcessBackend only
cpal = "0.15"                  # feature "audio" only; see §6.4
```

`silverwave-gui` itself gains **no** Martensite dependency: it stays the headless, deterministic core (05-SPEC §2), and `silverwave-desktop` implements its `NativeFrontend` trait (`crates/silverwave-gui/src/repl.rs`: `poll_events() -> Vec<ReplCommand>`, `render_frame(state, &[VizFrame])`, `capabilities()`).

**Name-collision rules (normative):**
- Martensite `WidgetId` (generational `NonZeroU64`) vs SilverWave `WidgetId = u32` (`slider:0`): always fully qualify; SilverWave ids are `silverwave_gui::WidgetId`, stored in widget `debug_name`s, never converted.
- Draw commands: consume **`silverwave_viz::DrawCmd`** (`crates/silverwave-viz/src/types.rs`) only. The incompatible `silverwave_mcp::DrawCmd` (`crates/silverwave-mcp/src/tools.rs`) must not leak into the desktop crate; MCP `capture_visualizer_frame` is rewired to `silverwave-viz` in M5 (§7).
- Rects: Martensite paint/layout uses `martensite_core::Rect` (origin+size, device px); `kurbo::Rect` appears only inside `PaintCommand`s; blessed `Rect` (f64) appears only inside blessed models. Convert at widget boundaries, never mid-paint.

### 2.2 Version & toolchain constraints

- Martensite `rust-version = 1.89.0`, edition 2021; SilverWave edition 2024 on current stable — compatible. Pin `martensite = "0.22.0"` exactly in the workspace `[workspace.dependencies]`; pre-1.0 minor bumps are breaking, so upgrades are deliberate PRs (check `CHANGELOG.md` of martensite, run this workspace's full test + coverage gates).
- Cold build of the facade on this machine measured ~4.5 min (dev profile); CI must keep `Swatinem/rust-cache` and the desktop crate builds only on the desktop job legs, not the `no_std` legs.
- Windows: martensite checks green under both MSVC (CI) and GNU (local) toolchains; the desktop binary follows the existing CLI packaging (`06-SPEC`) — MSVC for release artifacts.

## 3. Martensite API Contract (as used)

### 3.1 Bootstrap (`runner::run`, canonical — not the hand-rolled winit pattern of the shipped examples)

```rust
use martensite::core::{HotNode, NodeFlags, WidgetArena, WidgetId};
use martensite::runner::{self, RunnerConfig};

fn build_root(arena: &mut WidgetArena, _scale: f32) -> WidgetId {
    let mut hot = HotNode::default();
    hot.flags |= NodeFlags::VISIBLE | NodeFlags::HIT_TEST_ENABLED;
    arena.insert_with_widget(hot, Box::new(SilverWaveShell::new(backend)))
}

fn main() -> ExitCode {
    let cfg = RunnerConfig::new("SilverWave")
        .with_size(1280.0, 800.0)
        .with_min_size(640.0, 400.0);
    match runner::run(cfg, build_root) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("silverwave-desktop: {e:?}"); ExitCode::from(69) }
    }
}
```

Facts the implementation relies on (verified in `crates/martensite/src/runner.rs`): the runner creates the window invisible, initializes GPU (`GpuContext`/`SurfaceWrapper`/`RenderOrchestrator`, default **dark** theme, shared text painter installed), calls the root factory, creates the AccessKit adapter, then shows the window; per frame it runs `arena.tick(dt)` → drains → focus → layout → `build_paint_list` → present. `LaunchError::{EventLoop, Window, GpuInit, SurfaceConfig}` maps to exit code 69 (ServiceUnavailable, BSD sysexits per `06-SPEC` §1.1), except `EventLoop` user-exit which is success.

Drains (`RunnerConfig::with_drain`, `AppDrain = Box<dyn FnMut(&mut WidgetArena, WidgetId)>`) run after tick, before paint: the desktop pumps backend messages (daemon replies, audio-thread meters, slider patches) and sets `Signal`s there — never from paint.

### 3.2 Reactive state bridge (signals are NOT auto-bound)

Martensite signals (`Signal<T>`, `Memo<T>`, `Effect` from `martensite::prelude::*` / `martensite-reactive`) are push-pull with synchronous flush outside `batch()`. Widgets do not subscribe automatically; the host shell reconciles manually each tick (the `widget_catalog` example pattern):

```rust
// shell.tick(): pull widget -> signal
if let Some(()) = self.editor.take_edited() { self.sig_buffer_version.set(v+1); }
// signal -> widget
let cps = self.sig_cps.get();
if (cps - self.applied_cps).abs() > f64::EPSILON { self.engine.set_cps(cps); ... }
batch(|| { /* several signal writes from one interaction */ });
```

Normative signals owned by `SilverWaveShell`:
`sig_source: Signal<String>` (editor text shadow — see §4.1 ownership), `sig_playing: Memo<bool>` (from engine state), `sig_cps: Signal<f64>`, `sig_cycle: Signal<f64>` (updated per tick from the authoritative clock, §5), `sig_generation: Signal<u64>`, `sig_widgets: Signal<Vec<WidgetDescriptor>>`, `sig_diagnostics: Signal<Vec<ReplError>>`, `sig_meters: Signal<(f32,f32)>` (RMS/peak from audio thread).

### 3.3 Layout (two-level)

Arena-level sizing via Taffy (`Flex`/`Grid`/`Container`/`Stack` are leaves to Taffy and lay out internal `Box<dyn Widget>` children in `Widget::layout`). Shell composition (§4.2) uses `Flex::column` [MenuBar, TransportBar, main SplitView, StatusBar]; the main area is a `SplitView` (M3) upgraded to a blessed-`DockTree`-backed `DockHost` custom widget (M4). Internal children are reached by the framework through `child_count/child/child_mut/child_bounds` — the shell widget must implement all four by delegating to its inner `Flex` (canonical pattern: `examples/runner_smoke/src/main.rs`).

All geometry is **device pixels**; every pt constant in paint code goes through `cx.pt()` / `cx.scale`. Audit at the same scale factor you paint at (Martensite paint-audit rule).

### 3.4 Painting & custom drawing

Widgets paint only their own chrome; the arena recurses into internal/arena children in document order, overlays last. There is no retained `Canvas` widget and **no transform/save-restore op** in `PaintList` — rotation/scaling is baked into `BezPath` coordinates at emission time. Available ops used by this spec: `push_fill_rect`, `push_stroke_rect`, `push_path`/`push_stroke_path` (`PathBuilder`: move/line/quad/curve/close), `push_fill_shape` (rounded/squircle/pill/ellipse), gradients, `ClipRect`/`ClipPath`, `DrawText`/shaped glyph runs via `cx.text_painter`, `DrawImage`. External GPU content (not needed in v1; reserved for Hydra) goes through `PaintCommand::External` + `WgpuHost::register_texture` — out of scope until M6.

### 3.5 Events (retained state + drained seams)

Stock widgets expose no callbacks. Interaction results are parked for the host to poll in `tick`/drains: `EditorPane::take_edited()`, `Slider` value compare (no `take_changed` on `Slider`; `Dial::take_changed()` exists), `Button::take_activated()`, `Tabs::take_close_requested()`, `MenuBar::take_activated()`, `Dialog::take_response()`. Low-level `Widget::event(&mut self, cx: &mut EventContext) -> EventResponse` (`Ignored` bubbles to arena ancestors; `Handled`/`CaptureFocus`/`RequestRepaint`/`CapturePointer`) is used only by custom widgets (`VizCanvas` pointer scrub, `EditorPane` keybindings). Keyboard text arrives as `WidgetEvent::ImeCommitted`, **not** `KeyPressed` — keybinding handling must check both.

## 4. Window Composition

### 4.1 Text ownership (normative)

The **editor widget owns the text buffer** (Martensite `TextArea`/blessed `CodeEditor`). `ReplEngine::state.source` is a second copy that SilverWave already mutates in `commit_slider_drag`. Rules:
1. On `take_edited()`, the shell copies editor text → `ReplEngine::evaluate_buffer` (whole-buffer) or computes the minimal `ByteSpan` diff → `evaluate_block`.
2. On slider drag: `ReplEngine::drag_slider` returns `SliderPatch{replace_span, replacement_text, ..}`; the shell applies it to the **editor model** (`CodeEditor::delete_selection`+`insert` at the span, or `TextArea::set_value` for v1) and to its `SpanMap` — patch application must be byte-exact and must not trigger a re-eval (§4.3 of `05-SPEC`, SLIDER-04).
3. External changes (daemon/MCP buffer edits, share-URL decode, tour stage load) go through `TextArea::set_value` + a fresh `SpanMap::new`.

### 4.2 Layout tree

```
SilverWaveShell (custom Widget, Focusable root Flex delegate)
├── MenuBar            File(Evaluate ⏎, Export WAV/FLAC…, Share URL, Quit)  Edit(Halt, Mute)  View(Dock reset…)
├── TransportBar       [▶ Evaluate] [■ Halt]  CPS numeric  cycle/readout  CPU%  @title/@by/@genre (readonly, from DocMetadata)
├── MainSplit (SplitView -> DockHost in M4)
│   ├── EditorPane     TextArea(clone) + highlight/flash overlays + inline slider rows + inline viz anchors
│   ├── VizDock        Tabs[ Pianoroll | Punchcard | Spiral | Pitchwheel ] -> VizCanvas(global)
│   └── SideDock       Tabs[ Tracker | Tour | Streams | Samples ]
└── StatusBar          eval state / diagnostics / daemon-or-inprocess indicator / meters
```

Inline viz anchors (`InlineVizAnchor{id, kind, anchor_line, call_span}`) render as `VizCanvas` widgets **inserted between editor lines** — implemented as rows in a custom `EditorPane` column layout (editor lines are not individually addressable inside `TextArea`, so M1 renders anchors in a slim right-hand gutter strip aligned by line height; M3 promotes the editor to a fully custom `CodeEditor`-model widget with per-line row layout if line-aligned canvases are required — decision gate at M1 exit, see §7).

### 4.3 EditorPane

- Wraps `martensite::widgets::TextArea` (multiline, soft-wrap, scrollbars) inside a custom container widget that also paints, in `paint_overlay` (above editor children, below popups):
  - `ActiveHighlight` rects: `ByteSpan → line/col` via `SpanMap::byte_span_to_lsp_range` + wrap-aware line mapping; colors from `HighlightStyle::native` (`NativeHighlightStyle` outline/background/foreground/underline) — CSS `markcss` is sanitized by `silverwave-gui` and projected to native style, never executed.
  - Eval flash: `EvalFlashEvent` (200 ms) as a translucent fill over the evaluated span, alpha decayed by elapsed time in `tick` (returns `true` → repaint while flashing).
  - Diagnostics squiggles from the last `ReplError` span.
- Keybindings (05-SPEC §4.1, normative): `Ctrl+Enter` evaluate buffer; `Shift+Enter` stanza → next slot `d1..d16` (slot tracked in shell state); `Ctrl+.` hush (+MIDI CC123 via backend); `Ctrl+Alt+Enter` mute preserving phase. Implemented in `EditorPane::event` on `KeyPressed` **and** `ImeCommitted` paths; `CommandPalette` (Ctrl+K) mirrors the same commands.
- IME: desktop hosts must call Martensite's IME enable helpers on focus (`martensite-window` `enable_ime`); the runner bridges plain key text to `ImeCommitted`, but candidate-window placement (`ImePositioner`, fixed 2px width limitation) is accepted as-is for v1.

### 4.4 VizCanvas + DrawCmd translation

`VizCanvas` is a custom `Widget`: `measure` returns the viewport aspect-clamped size (default 800×200 logical from `VizViewport`, scaled by `cx.pt`), `paint` calls `draw_translate::translate(&frame.commands, bounds, &mut cx)`:

| `silverwave_viz::DrawCmd` | Martensite emission |
|---|---|
| `Clear{color}` | `push_fill_rect(bounds, color)` |
| `FillRect{x,y,w,h,color}` | `push_fill_rect(Rect from xywh * scale, color)` |
| `StrokeRect{…,thickness,color}` | `push_stroke_rect(rect, thickness.pt(), color)` |
| `Line{x1,y1,x2,y2,thickness,cap,color}` | `PathBuilder` M→L + `push_stroke_path` (round caps only; Butt/Square fall back to round in v1 — documented) |
| `Polyline{points,closed,…}` | path through scaled points, `close_path` if `closed` |
| `Circle{cx,cy,r,fill,stroke}` | ellipse `Shape` fill/stroke |
| `Arc{cx,cy,r,start,end,thickness,cap,color}` | bezier-approximated arc path (kurbo `Arc` → `to_cubic` segments), stroked |
| `Text{x,y,content,font_family,size_px,color}` | `cx.text_painter` shaped run at `(x,y)*scale`, size `size_px.pt()`; `font_family` best-effort (falls back to theme font) |

Coordinates: `silverwave-viz` emits plain f32 pixels against `VizViewport{width,height,dpi_scale}`. The desktop widget sets the viewport to its **device-pixel bounds** (`bounds * cx.scale`) at frame time — the hard-coded `VizViewport::default()` (800×200) used by `ReplEngine::render_*_frame` is bypassed (§5). Color: `RgbaColor{u8}` → `[u8;4]` verbatim (straight alpha).

Pointer interaction: scrubbing the playhead emits `PointerPressed/Moved` → shell sets a `scrub_cycle: Signal<f64>`; the pianoroll punchcard/spiral renderers already take `now`, so scrubbing is free. No pointer capture unless scrubbing (then `CapturePointer`).

### 4.5 SliderRow

One row per `WidgetDescriptor` (from `EvalOutcome.widgets`): label (`slider_{index}` or slider label), Martensite `Slider::new(min,max).with_value(v).step(step)`, numeric readout. Poll per tick: if `slider.value() != last_applied`, call `ReplEngine::drag_slider(id, v)` → apply `SliderPatch` per §4.1 rule 2 → update `ModulationRingOverlay` if a modulation lane is active (arc drawn around the slider thumb in the row's `paint_overlay`; `ModulationRingOverlay::from_values` supplies angles/colors). Drag **must not** bump `eval_generation` (SLIDER-04) and must not re-extract widgets.

### 4.6 Transport, menus, dialogs, status

- Transport: Evaluate/Halt `Button`s (primary styling on Evaluate), CPS `TextInput` (parse f64, invalid → status error, engine `set_cps` ignores non-positive/non-finite), cycle readout (`Text` bound to `sig_cycle`), CPU% from `sig_meters`/backend telemetry.
- Menus: `MenuBar` with File/Edit/View per §4.2; activations drained via `take_activated()` in shell tick → `ReplCommand` dispatch.
- Dialogs: Export (format radio WAV16/24/F32/FLAC + cycles) → `ReplEngine::export_audio_bytes` → native file dialog (`martensite-dialog`) — write failure is an explicit `ExportError`, never silent; Share (URL text field ← `ShareCodec::encode_url_fragment`, decode on paste). `Dialog::response_sink` (shared `Arc<Mutex<…>>`) is the sanctioned seam for buried widgets.
- StatusBar: playing/stopped, generation, last diagnostic message, backend kind (In-process/Daemon), audio device state.

### 4.7 Tracker & Tour panels

- Tracker: `TrackerPhraseView::from_mini_pattern(&source, "d1")` rows → facade `Table` (columns NOTE|INST|VOL|FX1|FX2|FX3 from `TrackerFxCommand`); cell edit → `set_step_plock` / volume edit → regenerate mini via `to_mini_pattern` → `evaluate_buffer` (lossy: instrument/volume/FX are display-only until the AST-synced editor lands — documented limitation, same as current `tracker.rs`).
- Tour: `InteractiveTour` stages in a `ListView`; completing a stage (`verify_and_advance` on each successful eval) auto-advances; dockable as a side tab; resettable from View menu.

## 5. Frame & Clock Model

Per runner frame, `SilverWaveShell::tick(dt)` (returns dirty-repaint):
1. Drain backend channel (`backend.poll()`): daemon replies, audio meters (`sig_meters`), MCP resource notifications.
2. Poll seams: editor `take_edited`, slider value changes, menu/button/dialog `take_*`, palette activations.
3. Apply pending `ReplCommand`s to `ReplEngine` (or backend, §6) in order; on eval success update `sig_widgets`, `sig_diagnostics`, highlights state.
4. Advance clock: **the desktop owns the cycle clock** — `state.cycle += dt * cps` while playing (fixes the LSP-path `cycle stays 0.0` defect noted in `05-SPEC` integration audits). When audio is on, the audio thread's sample frame / sample_rate is authoritative and the UI clock is derived from it.
5. Rebuild viz frames: `engine.viz_haps_in_arc(now - 8, now + 8)` (existing window) or `viz_haps_for_anchor` per anchor; render with a **sized** `VizViewport` (widget bounds) via the `silverwave-viz` renderer traits directly — not `render_global/anchor_frame`'s hard-coded default viewport. Scope/Spectrum require an `AudioTap`: desktop supplies a `RingBufferAudioTap` fed by the audio thread (§6.4); without audio, scope/spectrum honestly render empty.
6. Set signals (`sig_cycle`, diagnostics, meters) inside one `batch()`; return `true` if playing/flashing/scrubbing (runner repaints), else `false` (event-driven sleep — zero idle CPU).

## 6. Backend Abstraction

```rust
pub trait DesktopBackend: Send {
    fn evaluate(&mut self, code: &str, span: Option<ByteSpan>) -> Result<EvalOutcome, ReplError>;
    fn halt(&mut self) -> Result<(), ReplError>;
    fn set_cps(&mut self, cps: f64);
    fn drag_slider(&mut self, id: WidgetId, v: f64) -> Option<SliderPatch>;
    fn poll(&mut self) -> BackendEvent; // Meter(f32,f32) | ResourcesChanged | AudioStarted | Closed
}
```

### 6.1 InProcessBackend (default)
Owns `ReplEngine` + `SilverWaveMcpServer` (shared hub buffer is a known duplication today — `silverwave-mcp` does not use `ReplEngine`; the desktop drives viz/highlights off `ReplEngine` and audio/MCP tools off `SilverWaveMcpServer`, syncing buffer text on each eval). M5 rewires MCP `read_resource_json`/`capture_visualizer_frame` to real `silverwave-viz` output (today: stub payloads) so the desktop's MCP inspector view is real.

### 6.2 DaemonBackend
Connects to `silverwave daemon` (loopback TCP, line protocol `STATUS|PING|HUSH|PANIC|SET_CPS <n>|STOP` → JSON, existing `silverwave-cli` daemon). `evaluate` sends the code as a JSON-RPC `tools/call evaluate_buffer` **once the daemon grows a JSON line mode** — until then DaemonBackend maps the existing commands (hush/panic/set_cps) and evaluates locally via `ReplEngine`, honestly reporting `backend = daemon (control only)`. Reconnect with backoff 250 ms ×2 ≤ 5 s; loss → status-bar warning + automatic fallback to InProcess for eval (audio keeps playing from the last good buffer — hot-swap invariant UI-03).

### 6.3 Audio (feature `audio`, default on for desktop builds)
`audio.rs`: a `cpal` output stream whose callback pulls blocks from `SilverWaveAudioEngine` (`EngineChannels` SPSC rings already exist in `silverwave-dsp`). Eval → mini compile (`silverwave-mini`) → hap query → `TriggerEvent`s pushed to `event_tx`. Prior art: `render_mini_audio` in `silverwave-cli` (hash-derived frequencies) is **not** reused; desktop uses control-map values (`freq`/`gate`/`gain` etc.) from `ControlPattern` haps. Callback must be allocation-free: preallocated rings only, meters written to an `Atomic` pair read by the UI thread. No device → `AudioStarted` never fires, scope/spectrum/meters stay silent-by-design (status bar shows "no audio device"), everything else still works headless.

### 6.4 Persistence
Sketch autosave/title keyed store mirrors `silverwave-wasm`'s `PwaOfflineStore` semantics (IndexedDB there, `martensite-persist`/plain JSON file `~/.local/share/silverwave/sketches.json` here). Crash recovery follows the CLI supervisor manifest format (`06-SPEC` §2.3) on panic — desktop installs the same recovery hook unless `--no-recovery-hook`.

## 7. Milestones & Exit Criteria

| Milestone | Scope | Exit criteria |
|---|---|---|
| **M1 Skeleton** | `silverwave-desktop` crate; runner bootstrap; shell with MenuBar/TransportBar/StatusBar; EditorPane (TextArea + Ctrl+Enter eval + highlights + flash); InProcessBackend (ReplEngine only, no audio) | Window opens at 1280×800; evaluating `d1 $ s("bd sd")` flashes, highlights tokens, status shows generation++; syntax error preserves previous state (UI-03); headless TinySkia render test produces non-empty pixmap |
| **M2 Transport + sliders** | Slider rows from `EvalOutcome.widgets`; drag → `SliderPatch` applied to editor (§4.1); CPS editing; Halt; diagnostics squiggle | Dragging a slider rewrites the literal in place, shifts downstream spans, `eval_generation` unchanged (SLIDER-01..05); CPS invalid input rejected without state change |
| **M3 Viz canvas** | `VizCanvas` + `draw_translate` (all 8 `DrawCmd` variants); global pianoroll/punchcard/spiral/pitchwheel tabs; inline anchor gutter canvases; scrub | Golden-frame tests for each `VizKind` vs `silverwave-viz` Braille/SVG reference geometry; pre/post-transform color rules (§3.3) hold in pixels |
| **M4 Docking + panels** | `DockHost` over blessed `DockTree` (split/merge/tab drag), Tracker table, Tour panel, Streams/Samples lists | Layout persists across restarts (persist crate); tracker edit round-trips to mini (documented lossy fields); tour advances on matching code |
| **M5 Audio + daemon + MCP rewiring** | cpal output thread; `RingBufferAudioTap` → scope/spectrum; DaemonBackend; MCP resources/capture rewired to `silverwave-viz` | Audible playback of evaluated buffer on a real device (manual gate) + meters/scope move in automated test via null tap; daemon SET_CPS/HUSH from GUI affects audible tempo; `capture_visualizer_frame` returns real SVG/PNG for all 6 kinds |
| **M6 Polish** | Theming (light/dark/system via `window.theme()`), IME candidate positioning, AccessKit audit (zero paint-audit findings at 0.8×/1.0×/1.5× scales), Hydra external-surface bridge (optional), packaging via `06-SPEC` flows, `martensite-mcp` devtools integration for the desktop app itself | `cargo test -p silverwave-desktop` green incl. headless goldens; paint audit zero findings; binary size reported; release notes entry |

Decision gate at M1 exit: if gutter-strip anchors prove unusable, promote `EditorPane` to a fully custom widget over the blessed `CodeEditor` model with per-line rows (measure/paint/event hand-written per §3.4–3.5) before M3 inline canvases.

## 8. Testing Strategy

- **Unit (no window/GPU):** `draw_translate` — every `DrawCmd` variant incl. degenerate geometry (zero-size rect, NaN coords → dropped, empty polyline); backend trait contracts against `ReplEngine`.
- **Headless integration:** build `WidgetArena`, `set_theme(default_dark())`, `set_scale_factor(1.0)`, `set_text_painter(shared_painter())`, measure/layout at explicit bounds, `build_paint_list`, rasterize via `TinySkiaBackend`, assert on pixels (highlight rect present, slider thumb moved, viz rects present). Golden images via `martensite-test` (`HeadlessHarness` + DSSIM thresholds) committed under `crates/silverwave-desktop/tests/goldens/`.
- **Event tests:** drive `WidgetArena::dispatch_event` / `EventRouter::dispatch_keyboard_event` (Ctrl+Enter, Ctrl+., IME-committed text) without a window.
- **Invariants:** all `05-SPEC` §5 driverless invariants (UI/SPAN/SLIDER/VIZ/EXP) must pass through the desktop shell unchanged; coverage gate (`--fail-under-lines 99.5`) includes `silverwave-desktop` — GPU-present paths are covered via TinySkia headless rendering, not ignored tests.
- Martensite upstream rules adopted here: paint and audit at the same scale factor; `DividerColor`/`BorderColor` are stroke tokens (3:1), `RaisedColor` is a fill token for text hosts (4.5:1) — never fill a text band with a stroke token; line advances ≥1.3× font size.

## 9. Risks & Mitigations

| Risk | Mitigation |
|---|---|
| Pre-1.0 API churn (0.22 → 0.23 breaks) | Pin `"0.22.0"`; upgrade only via dedicated PR with full gate re-run |
| Cold build ~4.5 min; binary size | CI cache; restrict deps to facade + blessed (no bevy/godot adapters); report size at M6 |
| `<Clear>` mid-stream / alpha semantics differ between Braille reference and PaintList | `draw_translate` unit tests pin semantics per variant; no blending assumptions beyond source-over |
| No transform op in `PaintList` | Bake transforms into paths at translation time (already required for `Arc`) |
| Signals not auto-bound; missed repaint → stale UI | Single `reconcile()` in shell tick (§3.2); tick returns dirty while playing/flashing; headless event tests assert signal→widget propagation |
| GPU device loss / headless CI | `App::build().allow_software_fallback(true)`; `MARTENSITE_CPU=1` TinySkia path is the CI path; extent clamp via `device.limits()` before any surface configure |
| Editor buffer double-ownership drift (§4.1) | Normative ownership rules; slider patch tests assert editor text == engine source after every drag |
| Audio callback regressions | Feature-gated cpal thread; engine already allocation-free per block; null-tap tests in CI, device test manual-gated at M5 |
| Windows MSVC link tools absent on some dev machines | GNU toolchain verified working locally for martensite 0.22; release packaging remains MSVC per `06-SPEC` |

## 10. Acceptance

This spec is implemented when M1–M5 exit criteria pass, `cargo test --workspace` and the 99.5% coverage gate are green **including** `silverwave-desktop`, and the `05-SPEC` §5 invariants pass through the Martensite shell headlessly. M6 (theming/IME polish, Hydra external surface, packaging) is required for the 1.0.0 desktop release but not for feature completeness of M1–M5.

### Appendix A — Martensite surface used (v0.22.0)

`martensite::runner::{run, RunnerConfig, LaunchError}` · `martensite::core::{Widget, WidgetArena, WidgetId, HotNode, NodeFlags, EventContext, EventResponse, WidgetEvent, PaintContext, LayoutContext}` · `martensite::widgets::{Flex, Grid, Container, Stack, ScrollView, TextArea, TextInput, Text, Button, Slider, Dial, MenuBar, MenuItem, Dialog, AlertDialog, CommandPalette, CommandAction, Tabs, SplitView, ListView, Table, TableColumn, StatusBar, HeaderBar, Tooltip, Popover, Drawer, LogView, Waveform, LineChart, BarChart, Sparkline, VuMeter, Equalizer, StepSequencer, TreeView, TreeNode}` · `martensite::blessed::{CodeEditor, Cursor, DataTable, DockTree, DockPanel, Chart, AudioWaveform}` · reactive `Signal/Memo/Effect/batch` · theming `Theme, ThemeToken, TokenKey, default_dark/default_light, ThemeDictionary, ThemeMode` · text `martensite::text_paint::shared_painter()` · headless `martensite_render::TinySkiaBackend` + `martensite_test::HeadlessHarness`.
