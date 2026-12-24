//! REPL Lifecycle State Machine (`ReplEngine`, `ReplCommand`, `ReplViewState`, `InlineVizAnchor`,
//! `NativeFrontend` — `05-SPEC` §1.1, §2.1–2.2, §4.1, `UI-01`..`UI-04`).

#![forbid(unsafe_code)]

use crate::metadata::{DocMetadata, MetadataParser, ReplError, SilverWaveMetadataParser};
use crate::span_map::{ByteSpan, LspRange, SpanMap, SpanMapper, Utf16Span};
use crate::widgets::{
    ActiveHighlight, HighlightStyle, SliderPatch, WidgetDescriptor, WidgetId, WidgetRegistry,
};
use silverwave_core::{
    ControlMap, ControlPattern, GlideCurve, PatternFunctor, Rational, Time, Value,
};
use silverwave_mini::{SourceOrigin, mini_with_loc, parse_note_spec};
use silverwave_viz::{
    AudioExportFormat, AudioTap, CycleTime, DeterministicAudioExporter, DrawCmd, ExportConfig,
    PianorollOptions, PianorollRenderer, PitchwheelOptions, PitchwheelRenderer, RgbaColor,
    RingBufferAudioTap, ScopeOptions, ScopeRenderer, SilverWavePianoroll, SilverWavePitchwheel,
    SilverWaveScope, SilverWaveSpectrum, SilverWaveSpiral, SpectrumOptions, SpectrumRenderer,
    SpiralOptions, SpiralRenderer, VizFrame, VizHap, VizKind, VizViewport,
};
use std::fmt;
use std::sync::{Arc, Mutex};

/// Calls whose first string argument is a mini-notation pattern (`s`, `sound`,
/// `note`, `n`, `freq`, `midinote` — the pattern-taking heads of the DSL).
/// Only literals passed to these heads are mini-parsed; other strings
/// (CSS, colors, titles) are never fed to the mini parser.
const MINI_PATTERN_HEADS: &[&str] = &["s", "sound", "note", "n", "freq", "midinote"];

/// Maximum number of quoted-token highlights emitted for one evaluation.
///
/// A pathological buffer could contain tens of thousands of string
/// literals; capping the highlight list at 256 keeps the per-frame
/// decoration work bounded while covering every realistic sketch
/// (multiple `s("…")` / `note("…")` chains). Literals beyond the cap are
/// still parsed/validated normally — only their highlight is dropped.
pub const MAX_QUOTED_TOKEN_HIGHLIGHTS: usize = 256;

/// Default outline colour for a highlighted quoted token with no
/// `.color()` in its chain suffix (the Strudel amber TODO).
const DEFAULT_HIGHLIGHT_COLOR: RgbaColor = RgbaColor::new(255, 202, 40, 255);

/// One compiled mini-notation literal from the last successful evaluation,
/// retained so renderers can query real haps without re-parsing (hot-swap
/// state preserved across failed evaluations, mirroring `playing`).
#[derive(Clone)]
struct CompiledMiniLiteral {
    /// Absolute byte span of the literal *content* (excluding quotes).
    literal_span: ByteSpan,
    pattern: silverwave_core::Pattern<String>,
    /// Auxiliary control pattern for this literal, present only when its
    /// chain suffix contained at least one applicable control setter
    /// (`.lpf(900)`, `.gain(0.5)`, `.glide(…)`, …). Built from the same
    /// combinator-transformed string pattern (token → `ControlMap{s}`),
    /// so its haps line up span-for-span with `pattern`'s.
    control_pattern: Option<ControlPattern>,
}

impl fmt::Debug for CompiledMiniLiteral {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompiledMiniLiteral")
            .field("literal_span", &self.literal_span)
            .finish_non_exhaustive()
    }
}

/// A hap snapshot queried from a compiled mini literal (real evaluated data,
/// no re-parse): the atom text plus its whole-span cycle extent.
#[derive(Debug, Clone, PartialEq)]
pub struct MiniHapSnapshot {
    pub value: String,
    pub start_cycle: f64,
    pub end_cycle: f64,
    /// Absolute span of the source literal this hap was compiled from.
    pub literal_span: ByteSpan,
    /// Absolute source span of this hap's atom, when the compiler attached one.
    pub source_span: ByteSpan,
}

/// A [`MiniHapSnapshot`] paired with the control parameters set by the
/// literal's chain suffix (`.lpf(900).gain(0.5)`), exposed via
/// [`ReplEngine::query_compiled_minis_with_controls`]. Kept as a wrapper
/// (rather than a new field on `MiniHapSnapshot`) so existing snapshot
/// construction/consumption sites keep compiling unchanged. `controls`
/// holds only setter values — the `s` sound key stays in
/// `snapshot.value` — and is empty for plain literals.
#[derive(Debug, Clone, PartialEq)]
pub struct MiniHapSnapshotWithControls {
    pub snapshot: MiniHapSnapshot,
    pub controls: ControlMap,
}

impl MiniHapSnapshotWithControls {
    /// Float control value for `key` (`lpf`, `gain`, …), if set on this hap.
    pub fn control_f64(&self, key: &str) -> Option<f64> {
        self.controls.get(key).and_then(Value::as_f64)
    }
}

impl std::ops::Deref for MiniHapSnapshotWithControls {
    type Target = MiniHapSnapshot;

    fn deref(&self) -> &MiniHapSnapshot {
        &self.snapshot
    }
}

/// Clock source contract for `ReplEngine` (`05-SPEC` §2.1).
pub trait ClockSource: Send + Sync {
    fn now_cycles(&self) -> CycleTime;
    fn cps(&self) -> f64;
    fn is_playing(&self) -> bool;
}

/// Inline `_`-prefixed visualizer anchor extracted on evaluation (`05-SPEC` §2.3 & §3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineVizAnchor {
    pub id: u32,
    pub kind: VizKind,
    pub anchor_line: u32,
    pub call_span: ByteSpan,
}

/// Transport & Editor commands dispatched to `ReplEngine` (`05-SPEC` §4.1).
#[derive(Debug, Clone, PartialEq)]
pub enum ReplCommand {
    EvaluateBuffer {
        code: String,
    },
    EvaluateBlock {
        code: String,
        block_span: ByteSpan,
    },
    Halt,
    SetCps(f64),
    DragSlider {
        widget_id: WidgetId,
        new_value: f64,
    },
    ExportAudio {
        format: AudioExportFormat,
        cycles: f64,
    },
}

/// Flash overlay emitted on successful evaluation (`05-SPEC` §2.3 & §4.1, `UI-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalFlashEvent {
    pub span: ByteSpan,
    pub range: LspRange,
    pub duration_ms: u32,
}

/// Result of `ReplEngine::evaluate_buffer` or `evaluate_block` (`UI-02`, `UI-03`).
#[derive(Debug, Clone, PartialEq)]
pub struct EvalOutcome {
    pub eval_generation: u64,
    pub flash: EvalFlashEvent,
    pub metadata: DocMetadata,
    pub widgets: Vec<WidgetDescriptor>,
    pub inline_viz_anchors: Vec<InlineVizAnchor>,
}

/// Snapshot of the REPL state for native (`egui` / TUI) rendering (`05-SPEC` §2.2).
#[derive(Debug, Clone, PartialEq)]
pub struct ReplViewState {
    pub source: String,
    pub playing: bool,
    pub muted: bool,
    pub cps: f64,
    pub cycle: CycleTime,
    pub eval_generation: u64,
    pub metadata: DocMetadata,
    pub active_highlights: Vec<ActiveHighlight>,
    pub widgets: Vec<WidgetDescriptor>,
    pub inline_viz_anchors: Vec<InlineVizAnchor>,
    pub last_flash: Option<EvalFlashEvent>,
    pub all_notes_off_count: u64,
}

/// Capabilities reported by a `NativeFrontend` (`05-SPEC` §2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrontendCapabilities {
    pub supports_inline_widgets: bool,
    pub supports_inline_viz: bool,
    pub supports_gpu_shaders: bool,
    pub supports_css_mark: bool,
    pub pixel_ratio_milli: u32,
}

impl Default for FrontendCapabilities {
    fn default() -> Self {
        Self {
            supports_inline_widgets: true,
            supports_inline_viz: true,
            supports_gpu_shaders: true,
            supports_css_mark: true,
            pixel_ratio_milli: 2000,
        }
    }
}

/// Native Desktop (`egui`/`wgpu`) and Terminal TUI frontend trait (`05-SPEC` §2.2).
pub trait NativeFrontend {
    fn poll_events(&mut self) -> Vec<ReplCommand>;
    fn render_frame(&mut self, state: &ReplViewState, draws: &[VizFrame]) -> Result<(), ReplError>;
    fn capabilities(&self) -> FrontendCapabilities;
}

/// Core REPL state machine driving evaluation, hot-swap preservation on error, inline sliders,
/// active highlights, and `hush()` / All-Notes-Off (`05-SPEC` §4.1, `UI-01`..`UI-04`, `SLIDER-03`).
#[derive(Debug, Clone)]
pub struct ReplEngine {
    pub state: ReplViewState,
    pub span_map: SpanMap,
    pub widget_registry: WidgetRegistry,
    /// Mini literals compiled during the last *successful* evaluation.
    compiled_minis: Vec<CompiledMiniLiteral>,
    /// Optional live-audio tap feeding `Scope`/`Spectrum` frames.
    /// `None` (the default) renders those kinds honestly empty: there
    /// is no waveform/spectrum data to draw without a tap.
    audio_tap: Option<Arc<Mutex<RingBufferAudioTap>>>,
}

impl Default for ReplEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplEngine {
    /// Creates a new `ReplEngine` in `Stopped` state with Strudel v1.0+ `cps == 0.5` (`UI-01`).
    pub fn new() -> Self {
        Self {
            state: ReplViewState {
                source: String::new(),
                playing: false,
                muted: false,
                cps: 0.5,
                cycle: 0.0,
                eval_generation: 0,
                metadata: DocMetadata::default(),
                active_highlights: Vec::new(),
                widgets: Vec::new(),
                inline_viz_anchors: Vec::new(),
                last_flash: None,
                all_notes_off_count: 0,
            },
            span_map: SpanMap::new(""),
            widget_registry: WidgetRegistry::new(),
            compiled_minis: Vec::new(),
            audio_tap: None,
        }
    }

    /// Evaluates the full buffer (`Ctrl+Enter`). If a syntax error occurs (e.g. unclosed delimiter)
    /// while `playing == true`, returns `Err(ReplError::ParseError)` while preserving the previous
    /// playing pattern and `is_playing() == true` (`UI-02`, `UI-03`).
    pub fn evaluate_buffer(&mut self, code: &str) -> Result<EvalOutcome, ReplError> {
        let span = ByteSpan::new(0, code.len());
        self.evaluate_span(code, span)
    }

    /// Evaluates a specific block span (`Shift+Enter`).
    pub fn evaluate_block(
        &mut self,
        code: &str,
        block_span: ByteSpan,
    ) -> Result<EvalOutcome, ReplError> {
        self.evaluate_span(code, block_span)
    }

    fn evaluate_span(&mut self, code: &str, span: ByteSpan) -> Result<EvalOutcome, ReplError> {
        // Validate the evaluation span itself first: an out-of-bounds or
        // non-char-boundary span is an explicit error, never a fabricated
        // `0,0` flash range. State is not mutated on any error path below,
        // preserving the previously playing pattern (`UI-03` hot-swap).
        validate_evaluation_span(code, span)?;
        let evaluated = &code[span.start..span.end];
        // Balance/comments/strings are checked on the evaluated slice only,
        // so `Shift+Enter` block evaluation is not poisoned by an unbalanced
        // tail elsewhere in the buffer.
        check_balanced_syntax(evaluated, span.start)?;
        validate_slider_calls(evaluated, span.start)?;
        let compiled_minis = compile_mini_literals(evaluated, span.start)?;

        let new_map = SpanMap::new(code);
        let range = new_map
            .byte_span_to_lsp_range(span)
            .expect("validated evaluation span is mappable to an LSP range"); // validate_evaluation_span(code, span)? above (same fn) rejects exactly the inverted/out-of-bounds/non-boundary spans this returns None for, on this same code.
        let metadata = SilverWaveMetadataParser::parse_metadata(code);
        let widgets = self.widget_registry.extract_from_source(code);
        let inline_viz_anchors = extract_inline_viz_anchors(code);
        // Highlights cover the evaluated slice only (`Shift+Enter` block
        // evaluation must not light tokens outside the block), with
        // absolute spans via `span.start` as the base offset.
        let highlights = extract_quoted_token_highlights(evaluated, span.start, &new_map);
        self.span_map = new_map;
        self.compiled_minis = compiled_minis;
        self.state.source = code.to_string();
        self.state.playing = true;
        self.state.eval_generation += 1;
        self.state.metadata = metadata.clone();
        self.state.widgets = widgets.clone();
        self.state.inline_viz_anchors = inline_viz_anchors.clone();
        self.state.active_highlights = highlights;

        let flash = EvalFlashEvent {
            span,
            range,
            duration_ms: 200,
        };
        self.state.last_flash = Some(flash.clone());

        Ok(EvalOutcome {
            eval_generation: self.state.eval_generation,
            flash,
            metadata,
            widgets,
            inline_viz_anchors,
        })
    }

    /// Queries every mini literal compiled by the last successful evaluation
    /// over `[begin_cycle, end_cycle)` and returns real hap snapshots
    /// (zero re-parse). Non-finite or empty arcs yield an empty vec.
    pub fn query_compiled_minis(&self, begin_cycle: f64, end_cycle: f64) -> Vec<MiniHapSnapshot> {
        self.query_compiled_minis_with_controls(begin_cycle, end_cycle)
            .into_iter()
            .map(|w| w.snapshot)
            .collect()
    }

    /// Like [`Self::query_compiled_minis`], but each snapshot also carries
    /// the control parameters its literal's chain set (`.lpf(900)`,
    /// `.gain(0.5)`, `.pan(-0.5)`, …) in `controls`. Literals without
    /// control setters (and plain literals generally) report an empty
    /// map. Auxiliary control haps are matched to string haps by part
    /// span; both patterns derive from one transformed pattern, so spans
    /// align exactly.
    pub fn query_compiled_minis_with_controls(
        &self,
        begin_cycle: f64,
        end_cycle: f64,
    ) -> Vec<MiniHapSnapshotWithControls> {
        let (Some(begin), Some(end)) = (
            Rational::from_f64_approx(begin_cycle, Rational::MAX_DENOMINATOR),
            Rational::from_f64_approx(end_cycle, Rational::MAX_DENOMINATOR),
        ) else {
            return Vec::new();
        };
        if end <= begin {
            return Vec::new();
        }
        let mut out = Vec::new();
        for compiled in &self.compiled_minis {
            // Part-span → controls lookup for this literal (empty when the
            // chain had no control setters). Duplicate spans from stacked
            // haps share the same setter values, so overwrite is safe.
            let mut aux_controls: std::collections::BTreeMap<(Rational, Rational), ControlMap> =
                std::collections::BTreeMap::new();
            if let Some(ctrl_pat) = &compiled.control_pattern {
                for ch in ctrl_pat.query_arc(begin, end) {
                    let mut controls = ch.value;
                    controls.remove("s");
                    aux_controls.insert((ch.part.begin, ch.part.end), controls);
                }
            }
            for hap in compiled.pattern.query_arc(begin, end) {
                let span = hap.whole_or_part();
                let source_span = hap
                    .context
                    .locations
                    .first()
                    .map(|loc| ByteSpan::new(loc.start, loc.end))
                    .unwrap_or(compiled.literal_span);
                let controls = aux_controls
                    .get(&(hap.part.begin, hap.part.end))
                    .cloned()
                    .unwrap_or_default();
                out.push(MiniHapSnapshotWithControls {
                    snapshot: MiniHapSnapshot {
                        value: hap.value,
                        start_cycle: span.begin.to_f64(),
                        end_cycle: span.end.to_f64(),
                        literal_span: compiled.literal_span,
                        source_span,
                    },
                    controls,
                });
            }
        }
        out
    }

    /// Note-parseable haps (from every compiled mini literal) in
    /// `[begin_cycle, end_cycle)` as pitch-based `VizHap`s. Sample atoms
    /// (`bd`, `sd`, …) carry no pitch and are skipped rather than assigned
    /// a fabricated one.
    pub fn viz_haps_in_arc(&self, begin_cycle: f64, end_cycle: f64) -> Vec<VizHap> {
        self.query_compiled_minis(begin_cycle, end_cycle)
            .into_iter()
            .filter_map(snapshot_to_viz_hap)
            .collect()
    }

    /// Note-parseable haps belonging to the pattern chain that feeds
    /// `anchor`: literals after the previous anchor (or buffer start) and
    /// before this anchor's call.
    pub fn viz_haps_for_anchor(
        &self,
        anchor: &InlineVizAnchor,
        begin_cycle: f64,
        end_cycle: f64,
    ) -> Vec<VizHap> {
        let segment_start = self
            .state
            .inline_viz_anchors
            .iter()
            .filter(|a| a.call_span.start < anchor.call_span.start)
            .map(|a| a.call_span.end)
            .max()
            .unwrap_or(0);
        self.query_compiled_minis(begin_cycle, end_cycle)
            .into_iter()
            .filter(|s| {
                s.literal_span.start >= segment_start
                    && s.literal_span.end <= anchor.call_span.start
            })
            .filter_map(snapshot_to_viz_hap)
            .collect()
    }

    /// Installs (or clears, with `None`) the live-audio tap feeding
    /// `Scope`/`Spectrum` frames. The tap is shared behind
    /// `Arc<Mutex<…>>` so an audio thread can write samples while a
    /// frontend renders; clearing it restores the honest-empty frames.
    pub fn set_audio_tap(&mut self, tap: Option<Arc<Mutex<RingBufferAudioTap>>>) {
        self.audio_tap = tap;
    }

    /// Returns the installed audio tap handle, if any (shared ownership:
    /// callers may write to the same tap the engine reads from).
    pub fn audio_tap(&self) -> Option<Arc<Mutex<RingBufferAudioTap>>> {
        self.audio_tap.clone()
    }

    /// Whether an audio tap is currently installed.
    pub fn has_audio_tap(&self) -> bool {
        self.audio_tap.is_some()
    }

    /// Advances the cycle clock by `dt_seconds * cps`, but only while
    /// playing and only for finite positive deltas. Frontends that own
    /// their clock (desktop frame loop, LSP wall-clock) call this each
    /// tick/handle instead of writing `state.cycle` directly, so a
    /// stopped or bogus delta can never move the playhead. Returns
    /// `true` iff the cycle actually advanced.
    pub fn advance_cycle(&mut self, dt_seconds: f64) -> bool {
        if !self.state.playing || !dt_seconds.is_finite() || dt_seconds <= 0.0 {
            return false;
        }
        self.state.cycle += dt_seconds * self.state.cps;
        true
    }

    /// Renders the real `DrawCmd` frame for one inline anchor from the
    /// compiled patterns of its chain, queried in an 16-cycle window around
    /// `now`, using the default viewport. `Scope`/`Spectrum` draw from
    /// the installed audio tap (see [`Self::set_audio_tap`]); with no
    /// tap they honestly render empty.
    pub fn render_anchor_frame(&self, anchor: &InlineVizAnchor, now: CycleTime) -> Vec<DrawCmd> {
        self.render_anchor_frame_with_viewport(anchor, now, &VizViewport::default())
    }

    /// Like [`Self::render_anchor_frame`] but with a caller-sized
    /// viewport (the frontend owns the widget geometry).
    pub fn render_anchor_frame_with_viewport(
        &self,
        anchor: &InlineVizAnchor,
        now: CycleTime,
        viewport: &VizViewport,
    ) -> Vec<DrawCmd> {
        let haps = self.viz_haps_for_anchor(anchor, now - 8.0, now + 8.0);
        render_viz_kind(anchor.kind, &haps, now, viewport, self.audio_tap.as_ref())
    }

    /// Sized-viewport convenience wrapper: renders `anchor` into a
    /// default-themed viewport of `width`×`height` pixels.
    pub fn render_anchor_frame_sized(
        &self,
        anchor: &InlineVizAnchor,
        now: CycleTime,
        width: f32,
        height: f32,
    ) -> Vec<DrawCmd> {
        let viewport = VizViewport {
            width,
            height,
            ..VizViewport::default()
        };
        self.render_anchor_frame_with_viewport(anchor, now, &viewport)
    }

    /// Renders a global (non-inline) frame of `kind` from every compiled
    /// mini literal, queried around `now`, using the default viewport.
    pub fn render_global_frame(&self, kind: VizKind, now: CycleTime) -> Vec<DrawCmd> {
        self.render_global_frame_with_viewport(kind, now, &VizViewport::default())
    }

    /// Like [`Self::render_global_frame`] but with a caller-sized viewport.
    pub fn render_global_frame_with_viewport(
        &self,
        kind: VizKind,
        now: CycleTime,
        viewport: &VizViewport,
    ) -> Vec<DrawCmd> {
        let haps = self.viz_haps_in_arc(now - 8.0, now + 8.0);
        render_viz_kind(kind, &haps, now, viewport, self.audio_tap.as_ref())
    }

    /// Sized-viewport convenience wrapper for the global frame.
    pub fn render_global_frame_sized(
        &self,
        kind: VizKind,
        now: CycleTime,
        width: f32,
        height: f32,
    ) -> Vec<DrawCmd> {
        let viewport = VizViewport {
            width,
            height,
            ..VizViewport::default()
        };
        self.render_global_frame_with_viewport(kind, now, &viewport)
    }

    /// Halts playback (`Ctrl+.`), clears `active_highlights`, and increments `all_notes_off_count` (`UI-04`).
    pub fn halt(&mut self) {
        self.state.playing = false;
        self.state.active_highlights.clear();
        self.state.all_notes_off_count += 1;
    }

    /// Updates CPS (`setCps`).
    pub fn set_cps(&mut self, cps: f64) {
        if cps > 0.0 && cps.is_finite() {
            self.state.cps = cps;
        }
    }

    /// Toggles Mute/Unmute (`Ctrl+Alt+Enter` — `05-SPEC` §4.1) while preserving scheduler phase.
    pub fn toggle_mute(&mut self) -> bool {
        self.state.muted = !self.state.muted;
        self.state.muted
    }

    /// Updates an inline slider (`DragSlider`) without incrementing `eval_generation` (`SLIDER-03`).
    pub fn drag_slider(&mut self, widget_id: WidgetId, new_value: f64) -> Option<SliderPatch> {
        let patch = self.widget_registry.commit_slider_drag(
            widget_id,
            new_value,
            &mut self.state.source,
            &mut self.span_map,
        )?;
        self.state.widgets = self.widget_registry.all_widgets();
        Some(patch)
    }

    /// Deterministic audio bytes for an export request (`EXP-01`).
    ///
    /// Single construction shared by `dispatch_command(ReplCommand::ExportAudio)`
    /// and the LSP export arm: both need the rendered bytes directly, so
    /// neither caller unwraps an `Option` layer that the exporter never
    /// produces for this command.
    pub fn export_audio_bytes(
        &self,
        format: AudioExportFormat,
        cycles: f64,
    ) -> Result<Vec<u8>, ReplError> {
        let exporter = DeterministicAudioExporter;
        let cfg = ExportConfig {
            format,
            sample_rate: 48_000,
            channels: 2,
            cycles,
            cps: self.state.cps,
            normalize_peak_db: None,
        };
        exporter
            .export_bytes(&cfg)
            .map_err(|m| ReplError::ExportError { message: m })
    }

    /// Executes a `ReplCommand`.
    pub fn dispatch_command(&mut self, cmd: ReplCommand) -> Result<Option<Vec<u8>>, ReplError> {
        match cmd {
            ReplCommand::EvaluateBuffer { code } => {
                self.evaluate_buffer(&code)?;
                Ok(None)
            }
            ReplCommand::EvaluateBlock { code, block_span } => {
                self.evaluate_block(&code, block_span)?;
                Ok(None)
            }
            ReplCommand::Halt => {
                self.halt();
                Ok(None)
            }
            ReplCommand::SetCps(cps) => {
                self.set_cps(cps);
                Ok(None)
            }
            ReplCommand::DragSlider {
                widget_id,
                new_value,
            } => {
                let _ = self.drag_slider(widget_id, new_value);
                Ok(None)
            }
            ReplCommand::ExportAudio { format, cycles } => {
                Ok(Some(self.export_audio_bytes(format, cycles)?))
            }
        }
    }
}

impl ClockSource for ReplEngine {
    fn now_cycles(&self) -> CycleTime {
        self.state.cycle
    }

    fn cps(&self) -> f64 {
        self.state.cps
    }

    fn is_playing(&self) -> bool {
        self.state.playing
    }
}

/// Rejects evaluation spans that cannot slice `code`: inverted, past the
/// buffer end, or landing mid-codepoint. Checked before any state mutation.
fn validate_evaluation_span(code: &str, span: ByteSpan) -> Result<(), ReplError> {
    if span.start > span.end || span.end > code.len() {
        return Err(ReplError::ParseError {
            message: format!(
                "evaluation span {}..{} is out of bounds for {}-byte buffer",
                span.start,
                span.end,
                code.len()
            ),
            span: Some(span),
        });
    }
    if !code.is_char_boundary(span.start) || !code.is_char_boundary(span.end) {
        return Err(ReplError::ParseError {
            message: format!(
                "evaluation span {}..{} is not on a UTF-8 char boundary",
                span.start, span.end
            ),
            span: Some(span),
        });
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanState {
    Normal,
    LineComment(usize),
    BlockComment(usize),
    StrLit { quote: u8, start: usize },
}

/// One closed string literal found by [`scan_literals`]. All offsets are
/// relative to the scanned slice (add the evaluation base for absolutes).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScannedLiteral {
    pub quote_pos: usize,
    pub content_start: usize,
    pub content_end: usize,
    pub quote: u8,
}

/// Byte ranges (relative) occupied by string literals and comments, so
/// needle searches (`slider(`, `._pianoroll(`) can skip masked regions
/// instead of matching inside strings/comments. Only *closed* literals
/// and comments are reported; callers run the balance check first.
pub(crate) fn masked_ranges(source: &str) -> Vec<(usize, usize)> {
    let (literals, comments) = scan_literals(source);
    let mut ranges: Vec<(usize, usize)> = comments
        .into_iter()
        .chain(literals.iter().map(|l| (l.quote_pos, l.content_end + 1)))
        .collect();
    ranges.sort_unstable();
    ranges
}

pub(crate) fn is_masked(ranges: &[(usize, usize)], pos: usize) -> bool {
    ranges.iter().any(|&(s, e)| pos >= s && pos < e)
}

/// Conservative JS-ish heuristic: may the `/` at byte `pos` open a
/// regex literal? A regex can only appear where an *expression* is
/// expected, so the previous significant byte must be one of
/// `( , = : [ ! & | ? { ;` (plus the other binary/prefix operators
/// `+ - * % ^ ~ < >`), the start of input, or a keyword that demands a
/// following expression (`return`, `case`, `typeof`, … — `return` is
/// the case the live-coding surface actually uses). After an operand
/// (`x`, `2`, `)`, `]`, `}`, a closing quote, a regex's flags) a `/`
/// is division and this returns `false`.
///
/// Deliberately conservative, documented limitations: a `/` after `}`
/// is always read as division (a block-end followed by a regex-led
/// statement is misread, but `{…} / 2` object division can never be
/// mistaken the other way), and `++`/`--` count as postfix operands.
/// This is a delimiter-balance scanner heuristic, not a JS parser:
/// when in doubt it falls back to "division", the fail-safe direction
/// (a missed regex can only over-count delimiters inside it, never
/// hide a real unbalanced delimiter in surrounding code).
fn regex_allowed_before(bytes: &[u8], pos: usize) -> bool {
    // Previous significant byte, skipping whitespace.
    let mut i = pos;
    while i > 0 && matches!(bytes[i - 1], b' ' | b'\t' | b'\n' | b'\r') {
        i -= 1;
    }
    if i == 0 {
        return true; // start of input: an expression is expected
    }
    let prev = bytes[i - 1];
    match prev {
        b'(' | b',' | b'=' | b':' | b'[' | b'!' | b'&' | b'|' | b'?' | b'{' | b';' => true,
        b'+' | b'-' | b'*' | b'%' | b'^' | b'~' | b'<' | b'>' => {
            // Postfix `++`/`--` end in an operator byte but are operand
            // endings: `x++ / 2` is division.
            !(i >= 2 && bytes[i - 2] == prev && matches!(prev, b'+' | b'-'))
        }
        b'0'..=b'9' => false, // number literal: division
        b'A'..=b'Z' | b'a'..=b'z' | b'_' | b'$' => {
            // Identifier/keyword (or regex flags, which also end in a
            // letter): only expression-demanding keywords allow a regex.
            let mut start = i;
            while start > 0
                && (bytes[start - 1].is_ascii_alphanumeric()
                    || matches!(bytes[start - 1], b'_' | b'$'))
            {
                start -= 1;
            }
            // With no keyword match this is an operand => division.
            // A preceding regex's flags (`/re/gi`) also land here: the
            // extracted word is the flags, never a keyword, so
            // `/re/ / 2` stays division as required. A `.` before the
            // word (`obj.return / 2`) is a property name, not a keyword.
            if start > 0 && bytes[start - 1] == b'.' {
                return false;
            }
            matches!(
                &bytes[start..i],
                b"return"
                    | b"case"
                    | b"typeof"
                    | b"void"
                    | b"delete"
                    | b"new"
                    | b"in"
                    | b"of"
                    | b"yield"
                    | b"await"
                    | b"do"
                    | b"else"
            )
        }
        _ => false, // `)`, `]`, `}`, quotes, `/` itself, …: operand endings
    }
}

/// Scans a regex literal starting at the `/` at `start` and returns the
/// byte index just past its flags, or `None` if no closing `/` exists
/// on the same line (regex literals cannot span lines). Handles `\…`
/// escapes and character classes (`[/]` — a `/` inside `[…]` does not
/// close; in JS the first unescaped `]` closes the class). Callers
/// treat `None` as "it was division after all" (see
/// [`regex_allowed_before`] for the fail-safe rationale).
fn scan_regex_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    debug_assert_eq!(bytes.get(start), Some(&b'/'));
    let mut i = start + 1;
    let mut in_class = false;
    let mut escape = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            return None;
        }
        if escape {
            escape = false;
        } else if b == b'\\' {
            escape = true;
        } else if in_class {
            if b == b']' {
                in_class = false;
            }
        } else if b == b'[' {
            in_class = true;
        } else if b == b'/' {
            // Closing slash: consume alphabetic flags (`gimsuyv…`).
            let mut end = i + 1;
            while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
                end += 1;
            }
            return Some(end);
        }
        i += 1;
    }
    None
}

/// If the `/` at `pos` opens a regex literal (see
/// [`regex_allowed_before`]) whose closing slash exists on this line,
/// returns the index just past the literal (flags included).
/// Comments (`//`, `/*`) are never regexes and return `None` here;
/// callers check comments first.
fn regex_literal_end_at(bytes: &[u8], pos: usize) -> Option<usize> {
    if bytes.get(pos) != Some(&b'/')
        || matches!(bytes.get(pos + 1), Some(b'/') | Some(b'*'))
        || !regex_allowed_before(bytes, pos)
    {
        return None;
    }
    scan_regex_literal_end(bytes, pos)
}

/// Single-pass scanner collecting closed string literals (`"`, `'`, `` ` ``
/// with `\` escapes) and comment ranges. Regex literals (see
/// [`regex_allowed_before`]) are skipped wholesale so quotes/slashes
/// inside them never spawn phantom string literals. Delimiter balance
/// is *not* checked here — see [`check_balanced_syntax`].
fn scan_literals(code: &str) -> (Vec<ScannedLiteral>, Vec<(usize, usize)>) {
    let bytes = code.as_bytes();
    let mut literals = Vec::new();
    let mut comments = Vec::new();
    let mut state = ScanState::Normal;
    let mut escape = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match state {
            ScanState::Normal => {
                if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                    state = ScanState::LineComment(i);
                    i += 2;
                } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    state = ScanState::BlockComment(i);
                    i += 2;
                } else if let Some(end) = regex_literal_end_at(bytes, i) {
                    // Regex literal: skip wholesale (quotes, brackets
                    // and comment-like sequences inside are inert).
                    i = end;
                } else if matches!(b, b'"' | b'\'' | b'`') {
                    state = ScanState::StrLit { quote: b, start: i };
                    escape = false;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            ScanState::LineComment(start) => {
                if b == b'\n' {
                    comments.push((start, i));
                    state = ScanState::Normal;
                }
                i += 1;
            }
            ScanState::BlockComment(start) => {
                if b == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    comments.push((start, i + 2));
                    state = ScanState::Normal;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            ScanState::StrLit { quote, start } => {
                if escape {
                    escape = false;
                } else if b == b'\\' {
                    escape = true;
                } else if b == quote {
                    literals.push(ScannedLiteral {
                        quote_pos: start,
                        content_start: start + 1,
                        content_end: i,
                        quote,
                    });
                    state = ScanState::Normal;
                }
                i += 1;
            }
        }
    }
    if let ScanState::LineComment(start) = state {
        // Unterminated line comment runs to EOF; mask the tail.
        comments.push((start, code.len()));
    }
    (literals, comments)
}

/// Balance check over the evaluated slice: `()[]{}` delimiters plus
/// `"`, `'`, `` ` `` strings, `//` / `/* */` comments, and regex
/// literals in expression position (see [`regex_allowed_before`] for
/// the conservative division-vs-regex heuristic — e.g. `.pattern(/a(b/)`
/// must not unbalance the surrounding call, while `x / 2` must not be
/// swallowed as a regex). Previously only `"` was tracked, so an
/// unclosed backtick/single-quoted string or a delimiter inside a
/// comment passed silently. Error spans are absolute (`base` + slice
/// offset). Angle brackets are deliberately *not* tracked here — `<`
/// is a comparison operator in the host language; mini `<…>` groups
/// are validated by the real mini parser instead.
fn check_balanced_syntax(code: &str, base: usize) -> Result<(), ReplError> {
    if code.trim().is_empty() {
        return Err(ReplError::ParseError {
            message: "cannot evaluate empty buffer".to_string(),
            span: Some(ByteSpan::new(base, base)),
        });
    }
    let bytes = code.as_bytes();
    // Each entry is `(open, expected_close, relative_open_idx)`.
    let mut stack: Vec<(u8, u8, usize)> = Vec::new();
    let mut state = ScanState::Normal;
    let mut escape = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match state {
            ScanState::LineComment(_) => {
                if b == b'\n' {
                    state = ScanState::Normal;
                }
                i += 1;
            }
            ScanState::BlockComment(_) => {
                if b == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    state = ScanState::Normal;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            ScanState::StrLit { quote, .. } => {
                if escape {
                    escape = false;
                } else if b == b'\\' {
                    escape = true;
                } else if b == quote {
                    state = ScanState::Normal;
                }
                i += 1;
            }
            ScanState::Normal => {
                if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
                    state = ScanState::LineComment(i);
                    i += 2;
                    continue;
                }
                if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
                    state = ScanState::BlockComment(i);
                    i += 2;
                    continue;
                }
                if let Some(end) = regex_literal_end_at(bytes, i) {
                    // Regex literal in expression position: delimiters
                    // inside it (incl. `/…/` character classes) are
                    // inert for balance purposes.
                    i = end;
                    continue;
                }
                match b {
                    b'"' | b'\'' | b'`' => {
                        state = ScanState::StrLit { quote: b, start: i };
                        escape = false;
                    }
                    b'(' => stack.push((b'(', b')', i)),
                    b'[' => stack.push((b'[', b']', i)),
                    b'{' => stack.push((b'{', b'}', i)),
                    b')' | b']' | b'}' => {
                        let Some((open, expected, open_idx)) = stack.pop() else {
                            return Err(ReplError::ParseError {
                                message: format!("unmatched closing delimiter `{}`", b as char),
                                span: Some(ByteSpan::new(base + i, base + i + 1)),
                            });
                        };
                        if b != expected {
                            return Err(ReplError::ParseError {
                                message: format!(
                                    "mismatched delimiter `{}` for `{}`",
                                    b as char, open as char
                                ),
                                span: Some(ByteSpan::new(base + open_idx, base + i + 1)),
                            });
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
        }
    }
    match state {
        ScanState::StrLit { start, .. } => {
            return Err(ReplError::ParseError {
                message: "unclosed string literal".to_string(),
                span: Some(ByteSpan::new(base + start, base + start + 1)),
            });
        }
        ScanState::BlockComment(start) => {
            return Err(ReplError::ParseError {
                message: "unclosed block comment".to_string(),
                span: Some(ByteSpan::new(base + start, base + start + 2)),
            });
        }
        _ => {}
    }
    if let Some((open, _expected, open_idx)) = stack.pop() {
        return Err(ReplError::ParseError {
            message: format!("unclosed delimiter `{}`", open as char),
            span: Some(ByteSpan::new(base + open_idx, base + open_idx + 1)),
        });
    }
    Ok(())
}

/// Identifies the callee head immediately before a string literal at
/// relative `quote_pos` in `slice` (`s("…")`, `.note("…")` → `Some("s")`).
/// Returns `None` for non-call literals (grouping, assignments, …).
fn preceding_callee(slice: &str, quote_pos: usize) -> Option<String> {
    let bytes = slice.as_bytes();
    let mut i = quote_pos;
    // Skip whitespace backwards, expect '('.
    while i > 0 && matches!(bytes[i - 1], b' ' | b'\t' | b'\n' | b'\r') {
        i -= 1;
    }
    if i == 0 || bytes[i - 1] != b'(' {
        return None;
    }
    i -= 1;
    while i > 0 && matches!(bytes[i - 1], b' ' | b'\t' | b'\n' | b'\r') {
        i -= 1;
    }
    let end = i;
    while i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'_' | b'$')) {
        i -= 1;
    }
    if i == end {
        return None;
    }
    Some(slice[i..end].to_string())
}

/// Real mini-notation validation: every string literal passed to a
/// pattern-taking head (`s`, `sound`, `note`, `n`, `freq`, `midinote`) is
/// parsed by `silverwave-mini` and compiled; failures surface as
/// `ParseError` with the mini diagnostic code and an absolute span mapped
/// through escape shifts. Non-pattern strings are left alone.
fn compile_mini_literals(
    evaluated: &str,
    base: usize,
) -> Result<Vec<CompiledMiniLiteral>, ReplError> {
    let (literals, _comments) = scan_literals(evaluated);
    let mut compiled = Vec::new();
    for lit in &literals {
        let Some(callee) = preceding_callee(evaluated, lit.quote_pos) else {
            continue;
        };
        if !MINI_PATTERN_HEADS.contains(&callee.as_str()) {
            continue;
        }
        let raw_inner = &evaluated[lit.content_start..lit.content_end];
        // Template interpolations `${…}` are host expressions, not mini.
        if lit.quote == b'`' && raw_inner.contains("${") {
            continue;
        }
        let (unescaped, origin) =
            SourceOrigin::unescape_with_origin(raw_inner, base + lit.quote_pos, 1);
        let map_diag = |diag: &silverwave_mini::ParseError| {
            let mapped = origin.map_span(&(diag.primary_span.start..diag.primary_span.end));
            let mut message = format!("{}: {}", diag.error_code, diag.message);
            if let Some(suggestion) = &diag.did_you_mean {
                message.push_str(&format!(" (did you mean {suggestion}?))"));
            }
            ReplError::ParseError {
                message,
                span: Some(ByteSpan::new(mapped.start, mapped.end)),
            }
        };
        // Single parse: `mini_with_loc` parses and compiles in one pass,
        // so its error is the only diagnostic this literal can produce.
        match mini_with_loc::<String>(&unescaped, origin.clone()) {
            Ok(pattern) => {
                // Strudel-style method chains after the literal
                // (`s("bd sd").fast(2).euclid(3,8)`) apply to the compiled
                // string pattern here. Control setters (`.lpf(900)`) cannot
                // apply to `Pattern<String>`, so they are carried on an
                // auxiliary `ControlPattern` built from the transformed
                // pattern and surfaced via
                // `query_compiled_minis_with_controls`.
                let calls = chain_calls_for_literal(evaluated, lit);
                let pattern = apply_string_chain(pattern, &calls);
                let control_pattern = apply_control_chain(&pattern, &calls);
                compiled.push(CompiledMiniLiteral {
                    literal_span: ByteSpan::new(base + lit.content_start, base + lit.content_end),
                    pattern,
                    control_pattern,
                });
            }
            Err(diag) => return Err(map_diag(&diag)),
        }
    }
    Ok(compiled)
}

/// Validates every `slider(val, min, max, step)` call outside strings and
/// comments: the value (and any supplied min/max/step) must be a finite
/// numeric literal, `min <= max`, and `step >= 0`. Previously a
/// non-numeric slider was silently dropped by widget extraction while
/// evaluation reported success.
fn validate_slider_calls(evaluated: &str, base: usize) -> Result<(), ReplError> {
    let ranges = masked_ranges(evaluated);
    let mut search_from = 0usize;
    while let Some(rel) = evaluated[search_from..].find("slider(") {
        let call_start = search_from + rel;
        if is_masked(&ranges, call_start) {
            search_from = call_start + "slider(".len();
            continue;
        }
        // Identifier-boundary guard: `myslider(` must not match.
        if call_start > 0
            && matches!(
                evaluated.as_bytes()[call_start - 1],
                b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'_' | b'$'
            )
        {
            search_from = call_start + "slider(".len();
            continue;
        }
        let args_start = call_start + "slider(".len();
        let Some(rel_close) = evaluated[args_start..].find(')') else {
            // Balance check already ran, so a closed call must exist; treat
            // absence as the slider error rather than searching forever.
            return Err(ReplError::ParseError {
                message: "unclosed `slider(` call".to_string(),
                span: Some(ByteSpan::new(base + call_start, base + call_start + 1)),
            });
        };
        let inside = &evaluated[args_start..args_start + rel_close];
        let call_end = args_start + rel_close + 1;
        let mut numbers: Vec<f64> = Vec::new();
        let mut offset = args_start;
        for (idx, part) in inside.split(',').enumerate() {
            let lead = part.len() - part.trim_start().len();
            let trimmed = part.trim();
            let part_span =
                ByteSpan::new(base + offset + lead, base + offset + lead + trimmed.len());
            if idx >= 4 {
                break;
            }
            match trimmed.parse::<f64>() {
                Ok(v) if v.is_finite() => numbers.push(v),
                _ => {
                    return Err(ReplError::ParseError {
                        message: format!(
                            "invalid slider argument `{trimmed}`: expected a finite numeric literal"
                        ),
                        span: Some(part_span),
                    });
                }
            }
            offset += part.len() + 1;
        }
        if numbers.len() >= 3 && numbers[1] > numbers[2] {
            return Err(ReplError::ParseError {
                message: format!(
                    "invalid slider range {}..{}: min must not exceed max",
                    numbers[1], numbers[2]
                ),
                span: Some(ByteSpan::new(base + call_start, base + call_end)),
            });
        }
        if numbers.len() >= 4 && numbers[3] < 0.0 {
            return Err(ReplError::ParseError {
                message: format!(
                    "invalid slider step {}: step must not be negative",
                    numbers[3]
                ),
                span: Some(ByteSpan::new(base + call_start, base + call_end)),
            });
        }
        search_from = call_end;
    }
    Ok(())
}

fn token_to_midi(token: &str) -> Option<f32> {
    let head = token.split(':').next().unwrap_or(token);
    if let Ok(n) = head.parse::<f64>()
        && n.is_finite()
    {
        return Some(n as f32);
    }
    // Hap values are plain atoms, but strip a trailing modifier run
    // (`@2`, `*3`, `!2`, …) if one survived into the atom text.
    let bare = head.split(['@', '*', '!', '?', '/']).next().unwrap_or(head);
    for cand in [head, bare] {
        if let Some(spec) = parse_note_spec(cand) {
            return Some((12 * (spec.octave + 1) + spec.pitch_class) as f32);
        }
    }
    None
}

fn snapshot_to_viz_hap(snap: MiniHapSnapshot) -> Option<VizHap> {
    let midi = token_to_midi(&snap.value)?;
    let mut hap = VizHap::new(snap.start_cycle, snap.end_cycle, midi);
    hap.label = Some(snap.value);
    Some(hap)
}

fn render_viz_kind(
    kind: VizKind,
    haps: &[VizHap],
    now: CycleTime,
    viewport: &VizViewport,
    audio_tap: Option<&Arc<Mutex<RingBufferAudioTap>>>,
) -> Vec<DrawCmd> {
    match kind {
        VizKind::Pianoroll => {
            SilverWavePianoroll::render_pianoroll(haps, now, &PianorollOptions::default(), viewport)
        }
        VizKind::Punchcard => {
            SilverWavePianoroll::render_punchcard(haps, now, &PianorollOptions::default(), viewport)
        }
        VizKind::Spiral => {
            SilverWaveSpiral::render_spiral(haps, now, &SpiralOptions::default(), viewport)
        }
        VizKind::Pitchwheel => SilverWavePitchwheel::render_pitchwheel(
            haps,
            now,
            &PitchwheelOptions::default(),
            viewport,
        ),
        // Scope/Spectrum draw from the installed audio tap through the
        // sized viewport path. No tap (or a poisoned/short tap buffer)
        // honestly renders nothing: no waveform is fabricated.
        VizKind::Scope => {
            let Some(tap) = audio_tap else {
                return Vec::new();
            };
            let Ok(guard) = tap.lock() else {
                return Vec::new();
            };
            if guard.time_samples.is_empty() {
                return Vec::new();
            }
            let mut samples = vec![0.0f32; guard.time_samples.len()];
            let n = guard.read_time_domain(&mut samples);
            samples.truncate(n);
            SilverWaveScope::render_scope(&samples, &ScopeOptions::default(), viewport)
        }
        VizKind::Spectrum => {
            let Some(tap) = audio_tap else {
                return Vec::new();
            };
            let Ok(guard) = tap.lock() else {
                return Vec::new();
            };
            if guard.spectrum_bins_db.is_empty() {
                return Vec::new();
            }
            let mut bins = vec![0.0f32; guard.spectrum_bins_db.len()];
            let sample_rate = guard.read_spectrum_db(&mut bins);
            SilverWaveSpectrum::render_spectrum(
                &bins,
                sample_rate,
                &SpectrumOptions::default(),
                viewport,
            )
        }
    }
}

fn extract_inline_viz_anchors(code: &str) -> Vec<InlineVizAnchor> {
    let patterns = [
        ("._pianoroll(", VizKind::Pianoroll),
        ("._punchcard(", VizKind::Punchcard),
        ("._spiral(", VizKind::Spiral),
        ("._scope(", VizKind::Scope),
        ("._tscope(", VizKind::Scope),
        ("._pitchwheel(", VizKind::Pitchwheel),
        ("._spectrum(", VizKind::Spectrum),
    ];
    let mut anchors = Vec::new();
    let mut next_id = 1u32;
    for (pat, kind) in patterns {
        let mut from = 0usize;
        while let Some(rel) = code[from..].find(pat) {
            let start = from + rel + 1; // skip leading dot
            let end = (start + pat.len() - 1).min(code.len());
            let line = code[..start].bytes().filter(|&b| b == b'\n').count() as u32;
            anchors.push(InlineVizAnchor {
                id: next_id,
                kind,
                anchor_line: line,
                call_span: ByteSpan::new(start, end),
            });
            next_id += 1;
            from = end;
        }
    }
    // Anchors mentioned inside strings/comments are documentation, not calls.
    let ranges = masked_ranges(code);
    anchors.retain(|a| !is_masked(&ranges, a.call_span.start));
    anchors
}

/// Skips whitespace and `//` / `/* … */` comments starting at `pos`.
/// Stops at an unterminated block comment (the balance check has
/// already rejected those in evaluated code; this only matters for
/// direct unit calls).
fn skip_ws_and_comments(bytes: &[u8], mut pos: usize) -> usize {
    loop {
        while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
            pos += 1;
        }
        if bytes.get(pos) == Some(&b'/') && bytes.get(pos + 1) == Some(&b'/') {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        if bytes.get(pos) == Some(&b'/') && bytes.get(pos + 1) == Some(&b'*') {
            let mut end = pos + 2;
            let mut closed = false;
            while end + 1 < bytes.len() {
                if bytes[end] == b'*' && bytes[end + 1] == b'/' {
                    end += 2;
                    closed = true;
                    break;
                }
                end += 1;
            }
            if closed {
                pos = end;
                continue;
            }
        }
        return pos;
    }
}

/// Finds the `)` matching the `(` at `open`, skipping string literals,
/// comments, and regex literals (so `)` inside any of them is inert).
/// Returns `None` when the slice ends first (the balance check has
/// already rejected unbalanced evaluated code).
fn find_matching_paren(bytes: &[u8], open: usize) -> Option<usize> {
    debug_assert_eq!(bytes.get(open), Some(&b'('));
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' | b'`' => {
                let quote = bytes[i];
                i += 1;
                let mut escape = false;
                while i < bytes.len() {
                    let c = bytes[i];
                    i += 1;
                    if escape {
                        escape = false;
                    } else if c == b'\\' {
                        escape = true;
                    } else if c == quote {
                        break;
                    }
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'/' => match regex_literal_end_at(bytes, i) {
                Some(end) => i = end,
                None => i += 1,
            },
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some(i - 1);
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Collects the `.method(args)` calls in the chain suffix following a
/// string literal, in order, using the same structural walk as the
/// highlight-style parser: consume `)` closers and `.method(…)` calls
/// (balanced, string/comment-aware) and stop at the first token that
/// cannot continue the chain.
fn chain_calls_for_literal(evaluated: &str, lit: &ScannedLiteral) -> Vec<(String, String)> {
    let bytes = evaluated.as_bytes();
    let mut calls = Vec::new();
    let mut pos = lit.content_end + 1;
    for _ in 0..64 {
        pos = skip_ws_and_comments(bytes, pos);
        match bytes.get(pos) {
            Some(b')') => {
                pos += 1;
            }
            Some(b'.') => {
                pos += 1;
                pos = skip_ws_and_comments(bytes, pos);
                let ident_start = pos;
                while pos < bytes.len()
                    && (bytes[pos].is_ascii_alphanumeric() || matches!(bytes[pos], b'_' | b'$'))
                {
                    pos += 1;
                }
                if ident_start == pos {
                    break;
                }
                let ident = &evaluated[ident_start..pos];
                let after_ident = skip_ws_and_comments(bytes, pos);
                if bytes.get(after_ident) != Some(&b'(') {
                    pos = after_ident;
                    continue;
                }
                let Some(call_end) = find_matching_paren(bytes, after_ident) else {
                    break;
                };
                let inner = &evaluated[after_ident + 1..call_end];
                calls.push((ident.to_string(), inner.to_string()));
                pos = call_end + 1;
            }
            _ => break,
        }
    }
    calls
}

fn chain_arg_f64(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn chain_arg_time(s: &str) -> Option<Time> {
    chain_arg_f64(s).and_then(|v| Rational::from_f64_approx(v, Rational::MAX_DENOMINATOR))
}

fn apply_named_string_transform(
    pat: &silverwave_core::Pattern<String>,
    name: &str,
) -> silverwave_core::Pattern<String> {
    match name {
        "rev" => pat.rev(),
        "palindrome" => pat.palindrome(),
        "degrade" => pat.degrade(),
        "undegrade" => pat.undegrade(),
        _ => pat.clone(),
    }
}

/// Applies Strudel-style combinator chain calls to a compiled mini-literal
/// pattern. Unrecognised or control-only calls are left unapplied (the
/// style walk and the transpiler's `ControlPattern` path handle those).
fn apply_string_chain(
    mut pat: silverwave_core::Pattern<String>,
    calls: &[(String, String)],
) -> silverwave_core::Pattern<String> {
    for (name, raw) in calls {
        let args: Vec<String> = if raw.trim().is_empty() {
            Vec::new()
        } else {
            raw.split(',')
                .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
                .collect()
        };
        let a0 = args.first().map(String::as_str).unwrap_or("");
        let a1 = args.get(1).map(String::as_str).unwrap_or("");
        pat = match name.as_str() {
            "fast" => chain_arg_time(a0).map_or_else(|| pat.clone(), |f| pat.fast(f)),
            "slow" => chain_arg_time(a0).map_or_else(|| pat.clone(), |f| pat.slow(f)),
            "density" => chain_arg_time(a0).map_or_else(|| pat.clone(), |f| pat.density(f)),
            "rev" => pat.rev(),
            "palindrome" => pat.palindrome(),
            "early" => chain_arg_time(a0).map_or_else(|| pat.clone(), |t| pat.early(t)),
            "late" => chain_arg_time(a0).map_or_else(|| pat.clone(), |t| pat.late(t)),
            "rotL" => chain_arg_time(a0).map_or_else(|| pat.clone(), |t| pat.rot_l(t)),
            "rotR" => chain_arg_time(a0).map_or_else(|| pat.clone(), |t| pat.rot_r(t)),
            "iter" => a0
                .parse::<i64>()
                .map_or_else(|_| pat.clone(), |n| pat.iter(n)),
            "iterBack" => a0
                .parse::<i64>()
                .map_or_else(|_| pat.clone(), |n| pat.iter_back(n)),
            "segment" => chain_arg_time(a0).map_or_else(|| pat.clone(), |n| pat.segment(n)),
            "compress" => match (chain_arg_time(a0), chain_arg_time(a1)) {
                (Some(a), Some(b)) => pat.compress(a, b),
                _ => pat.clone(),
            },
            "zoom" => match (chain_arg_time(a0), chain_arg_time(a1)) {
                (Some(a), Some(b)) => pat.zoom(a, b),
                _ => pat.clone(),
            },
            "linger" => chain_arg_time(a0).map_or_else(|| pat.clone(), |f| pat.linger(f)),
            "swing" => chain_arg_time(a0).map_or_else(|| pat.clone(), |n| pat.swing(n)),
            "swingBy" => match (chain_arg_time(a0), chain_arg_time(a1)) {
                (Some(off), Some(n)) => pat.swing_by(off, n),
                (Some(off), None) => pat.swing_by(off, Time::from_integer(2)),
                _ => pat.clone(),
            },
            "ply" => chain_arg_time(a0).map_or_else(|| pat.clone(), |n| pat.ply(n)),
            // `stut`/`echo` are ControlPattern-only in the core API; the
            // transpiler chain path (ControlPattern) applies them.
            "ribbon" => a0.parse::<i64>().map_or_else(
                |_| pat.clone(),
                |n| pat.ribbon(Time::zero(), Time::from_integer(n)),
            ),
            "degrade" => pat.degrade(),
            "degradeBy" => chain_arg_f64(a0).map_or_else(|| pat.clone(), |p| pat.degrade_by(p)),
            "undegrade" => pat.undegrade(),
            "euclid" => match (a0.parse::<i64>(), a1.parse::<i64>()) {
                (Ok(p), Ok(s)) => pat.euclid(p as isize, s as isize),
                _ => pat.clone(),
            },
            "euclidRot" => {
                let r = args.get(2).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                match (a0.parse::<i64>(), a1.parse::<i64>()) {
                    (Ok(p), Ok(s)) => pat.euclid_rot(p as isize, s as isize, r as isize),
                    _ => pat.clone(),
                }
            }
            "euclidInv" => match (a0.parse::<i64>(), a1.parse::<i64>()) {
                (Ok(p), Ok(s)) => pat.euclid_inv(p as isize, s as isize),
                _ => pat.clone(),
            },
            "step" => chain_arg_time(a0).map_or_else(|| pat.clone(), |n| pat.step(n)),
            "expand" => chain_arg_time(a0).map_or_else(|| pat.clone(), |n| pat.expand(n)),
            "pace" => chain_arg_time(a0).map_or_else(|| pat.clone(), |n| pat.pace(n)),
            "every" => {
                let t = a1.to_string();
                a0.parse::<i64>().map_or_else(
                    |_| pat.clone(),
                    |n| {
                        pat.every(n, move |p: &silverwave_core::Pattern<String>| {
                            apply_named_string_transform(p, &t)
                        })
                    },
                )
            }
            "whenmod" => {
                let t = args.get(2).cloned().unwrap_or_default();
                match (a0.parse::<i64>(), a1.parse::<i64>()) {
                    (Ok(a), Ok(b)) => {
                        pat.whenmod(a, b, move |p: &silverwave_core::Pattern<String>| {
                            apply_named_string_transform(p, &t)
                        })
                    }
                    _ => pat.clone(),
                }
            }
            "sometimes" => {
                let t = a0.to_string();
                pat.sometimes_by(0.5, move |p: &silverwave_core::Pattern<String>| {
                    apply_named_string_transform(p, &t)
                })
            }
            "often" => {
                let t = a0.to_string();
                pat.often(move |p: &silverwave_core::Pattern<String>| {
                    apply_named_string_transform(p, &t)
                })
            }
            "rarely" => {
                let t = a0.to_string();
                pat.rarely(move |p: &silverwave_core::Pattern<String>| {
                    apply_named_string_transform(p, &t)
                })
            }
            "almostAlways" => {
                let t = a0.to_string();
                pat.almost_always(move |p: &silverwave_core::Pattern<String>| {
                    apply_named_string_transform(p, &t)
                })
            }
            "almostNever" => {
                let t = a0.to_string();
                pat.almost_never(move |p: &silverwave_core::Pattern<String>| {
                    apply_named_string_transform(p, &t)
                })
            }
            "chunk" => {
                let t = a1.to_string();
                a0.parse::<i64>().map_or_else(
                    |_| pat.clone(),
                    |n| {
                        pat.chunk(n, move |p: &silverwave_core::Pattern<String>| {
                            apply_named_string_transform(p, &t)
                        })
                    },
                )
            }
            "off" => {
                let t = a1.to_string();
                chain_arg_time(a0).map_or_else(
                    || pat.clone(),
                    |off| {
                        pat.off(off, move |p: &silverwave_core::Pattern<String>| {
                            apply_named_string_transform(p, &t)
                        })
                    },
                )
            }
            "superimpose" => {
                let t = a0.to_string();
                pat.superimpose(move |p: &silverwave_core::Pattern<String>| {
                    apply_named_string_transform(p, &t)
                })
            }
            "layer" => {
                let t = a0.to_string();
                pat.layer(vec![move |p: &silverwave_core::Pattern<String>| {
                    apply_named_string_transform(p, &t)
                }])
            }
            "inside" => {
                let t = a1.to_string();
                chain_arg_time(a0).map_or_else(
                    || pat.clone(),
                    |f| {
                        pat.inside(f, move |p: &silverwave_core::Pattern<String>| {
                            apply_named_string_transform(p, &t)
                        })
                    },
                )
            }
            "outside" => {
                let t = a1.to_string();
                chain_arg_time(a0).map_or_else(
                    || pat.clone(),
                    |f| {
                        pat.outside(f, move |p: &silverwave_core::Pattern<String>| {
                            apply_named_string_transform(p, &t)
                        })
                    },
                )
            }
            "within" => {
                let t = args.get(2).cloned().unwrap_or_default();
                match (chain_arg_time(a0), chain_arg_time(a1)) {
                    (Some(a), Some(b)) => {
                        pat.within(a, b, move |p: &silverwave_core::Pattern<String>| {
                            apply_named_string_transform(p, &t)
                        })
                    }
                    _ => pat.clone(),
                }
            }
            _ => pat.clone(),
        };
    }
    pat
}

/// Mirror of the transpiler's glide-curve text mapping (see
/// `silverwave-mini`): only unambiguous aliases resolve; unknown curve
/// names leave the pattern untouched.
fn parse_glide_curve_text(name: &str) -> Option<GlideCurve> {
    match name.trim().to_ascii_lowercase().as_str() {
        "linear" => Some(GlideCurve::Linear),
        "exp" | "exponential" => Some(GlideCurve::Exponential),
        "scurve" | "s-curve" | "s_curve" | "smooth" | "equalpower" | "equal_power"
        | "equal-power" => Some(GlideCurve::EqualPowerScurve),
        _ => None,
    }
}

/// Sets one float-valued control key on every hap of an auxiliary
/// control pattern (mirrors the transpiler's setter keys/aliases).
fn gui_set_float_ctrl(pat: ControlPattern, key: &str, val: f64) -> ControlPattern {
    let key = key.to_string();
    pat.fmap(move |m| {
        let mut next = m.clone();
        next.insert(key.clone(), Value::Float(val));
        next
    })
}

/// Builds the auxiliary `ControlPattern` for a literal from its
/// combinator-transformed string pattern plus the chain's control
/// setters (token → `ControlMap{s: token}`, then setters). Combinator
/// calls are *not* re-applied: they already shaped `pat`, and setter
/// `fmap`s commute with them span-for-span. Returns `None` when no
/// setter in the chain parsed, so plain literals carry no controls.
/// Non-numeric setter arguments (e.g. `slider(…)` expressions) are
/// skipped, matching the transpiler's flat-arg limitation.
fn apply_control_chain(
    pat: &silverwave_core::Pattern<String>,
    calls: &[(String, String)],
) -> Option<ControlPattern> {
    fn base_control(pat: &silverwave_core::Pattern<String>) -> ControlPattern {
        pat.clone().fmap(|tok| {
            let mut m = ControlMap::new();
            m.insert("s".to_string(), Value::String(tok.clone()));
            m
        })
    }
    let mut ctrl: Option<ControlPattern> = None;
    let mut applied_any = false;
    for (name, raw) in calls {
        let args: Vec<String> = if raw.trim().is_empty() {
            Vec::new()
        } else {
            raw.split(',')
                .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
                .collect()
        };
        let a0 = args.first().map(String::as_str).unwrap_or("");
        let a1 = args.get(1).map(String::as_str).unwrap_or("");
        let cur = ctrl.get_or_insert_with(|| base_control(pat));
        // Tentative: only commit `cur` mutation when the setter parses.
        // We achieve that by computing the new pattern from a clone and
        // assigning back only on success (setters are pure `fmap`s).
        let candidate = cur.clone();
        let (next, applied) = match name.as_str() {
            "gain" | "pan" | "speed" | "begin" | "end" | "room" | "size" | "delay"
            | "delaytime" | "delayfeedback" | "crush" | "coarse" | "shape" | "distort" | "lpq"
            | "hpq" | "bpq" | "orbit" | "cut" => match chain_arg_f64(a0) {
                Some(v) => (gui_set_float_ctrl(candidate, name, v), true),
                None => (cur.clone(), false),
            },
            "lpf" | "cutoff" => match chain_arg_f64(a0) {
                Some(v) => (gui_set_float_ctrl(candidate, "lpf", v), true),
                None => (cur.clone(), false),
            },
            "hpf" | "hcutoff" => match chain_arg_f64(a0) {
                Some(v) => (gui_set_float_ctrl(candidate, "hpf", v), true),
                None => (cur.clone(), false),
            },
            "bpf" | "bandf" => match chain_arg_f64(a0) {
                Some(v) => (gui_set_float_ctrl(candidate, "bpf", v), true),
                None => (cur.clone(), false),
            },
            "resonance" => match chain_arg_f64(a0) {
                Some(v) => (gui_set_float_ctrl(candidate, "lpq", v), true),
                None => (cur.clone(), false),
            },
            "vowel" => {
                if a0.is_empty() {
                    (cur.clone(), false)
                } else {
                    let val = a0.to_string();
                    (
                        candidate.fmap(move |m| {
                            let mut next = m.clone();
                            next.insert("vowel".to_string(), Value::String(val.clone()));
                            next
                        }),
                        true,
                    )
                }
            }
            "n" => match chain_arg_f64(a0) {
                Some(v) => (gui_set_float_ctrl(candidate, "n", v), true),
                None => (cur.clone(), false),
            },
            "note" | "freq" | "midinote" => {
                if a0.is_empty() {
                    (cur.clone(), false)
                } else {
                    let val = a0.to_string();
                    (
                        candidate.fmap(move |m| {
                            let mut next = m.clone();
                            next.insert("note".to_string(), Value::String(val.clone()));
                            next
                        }),
                        true,
                    )
                }
            }
            "glide" => match chain_arg_time(a0) {
                Some(dur) => {
                    if a1.is_empty() {
                        (candidate.glide(dur, GlideCurve::Linear), true)
                    } else {
                        match parse_glide_curve_text(a1) {
                            Some(curve) => (candidate.glide(dur, curve), true),
                            None => (cur.clone(), false),
                        }
                    }
                }
                None => (cur.clone(), false),
            },
            _ => (cur.clone(), false),
        };
        if applied {
            applied_any = true;
            ctrl = Some(next);
        }
    }
    // `get_or_insert_with` may have created a base pattern for chains
    // whose calls were all combinators/non-setters; only keep the aux
    // pattern when a setter actually applied, so plain literals carry
    // no aux pattern by construction.
    if applied_any { ctrl } else { None }
}

/// Parses the method-chain suffix following a string literal and
/// extracts the `.color(…)` / `.markcss(…)` style arguments from it.
///
/// The suffix walk is structural: starting just after the literal's
/// closing quote it consumes `)` closers and `.method(…)` calls
/// (balanced, string/comment/regex-aware) so styles apply through
/// intervening transforms — `s("bd").gain(0.5).color("red")`,
/// `stack(s("bd")).markcss("…")` — and stops at the first token that
/// cannot continue the chain (`,`, `;`, a new statement, …), so a
/// style on a later line/statement never leaks onto an earlier
/// literal. A `.color()` argument is a CSS colour name/hex (first
/// parseable whitespace-separated token wins for patterned colours);
/// `.markcss()` keeps the last string, sanitized downstream by
/// [`HighlightStyle::from_color_and_css`].
fn highlight_style_for_literal(
    evaluated: &str,
    base: usize,
    literals: &[ScannedLiteral],
    lit: &ScannedLiteral,
) -> HighlightStyle {
    let bytes = evaluated.as_bytes();
    let mut color = DEFAULT_HIGHLIGHT_COLOR;
    let mut mark_css: Option<String> = None;
    let mut pos = lit.content_end + 1; // just past the closing quote
    // Bound the walk: a chain suffix is short by construction.
    for _ in 0..64 {
        pos = skip_ws_and_comments(bytes, pos);
        match bytes.get(pos) {
            Some(b')') => {
                pos += 1;
            }
            Some(b'.') => {
                pos += 1;
                pos = skip_ws_and_comments(bytes, pos);
                let ident_start = pos;
                while pos < bytes.len()
                    && (bytes[pos].is_ascii_alphanumeric() || matches!(bytes[pos], b'_' | b'$'))
                {
                    pos += 1;
                }
                if ident_start == pos {
                    break;
                }
                let ident = &evaluated[ident_start..pos];
                let after_ident = skip_ws_and_comments(bytes, pos);
                if bytes.get(after_ident) != Some(&b'(') {
                    // Property access (`.foo.bar`): keep walking the chain.
                    pos = after_ident;
                    continue;
                }
                let Some(call_end) = find_matching_paren(bytes, after_ident) else {
                    break;
                };
                if (ident == "color" || ident == "markcss")
                    && let Some(arg) = literals
                        .iter()
                        .find(|l| l.quote_pos > after_ident && l.quote_pos < call_end)
                {
                    let raw = &evaluated[arg.content_start..arg.content_end];
                    let (text, _origin) =
                        SourceOrigin::unescape_with_origin(raw, base + arg.quote_pos, 1);
                    if ident == "color" {
                        // Patterned colours (`"cyan magenta"`): the
                        // whole-literal highlight takes the first token
                        // that parses as a CSS colour.
                        if let Some(parsed) = text.split_whitespace().find_map(RgbaColor::parse_css)
                        {
                            color = parsed;
                        }
                    } else {
                        mark_css = Some(text);
                    }
                }
                pos = call_end + 1;
            }
            _ => break,
        }
    }
    HighlightStyle::from_color_and_css(color, mark_css.as_deref())
}

/// Extracts an [`ActiveHighlight`] for *every* closed quoted literal in
/// the evaluated slice (capped at [`MAX_QUOTED_TOKEN_HIGHLIGHTS`]),
/// each spanning the literal *content* in absolute (base-offset)
/// bytes. The single-pass [`scan_literals`] scanner provides the
/// correctness properties for free: literals inside comments are
/// never opened, an escaped quote (`"b\"d"`) does not close early
/// (the span covers the raw escape bytes), and quotes inside another
/// string or a regex literal never spawn nested phantom literals.
/// Styles come from the `.color()`/`.markcss()` chain suffix
/// following each literal when present (see
/// [`highlight_style_for_literal`]), defaulting to amber.
fn extract_quoted_token_highlights(
    evaluated: &str,
    base: usize,
    span_map: &SpanMap,
) -> Vec<ActiveHighlight> {
    let (literals, _comments) = scan_literals(evaluated);
    let mut out = Vec::with_capacity(literals.len().min(MAX_QUOTED_TOKEN_HIGHLIGHTS));
    for lit in literals.iter().take(MAX_QUOTED_TOKEN_HIGHLIGHTS) {
        let span = ByteSpan::new(base + lit.content_start, base + lit.content_end);
        let utf16_span = span_map
            .byte_span_to_utf16_span(span)
            .unwrap_or(Utf16Span::new(span.start, span.end));
        out.push(ActiveHighlight {
            span,
            utf16_span,
            style: highlight_style_for_literal(evaluated, base, &literals, lit),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `validate_slider_calls` is normally reached only after the balance
    /// check, which makes its unclosed-call error unreachable through
    /// `evaluate_buffer`; unit-test the validator's own contract here.
    #[test]
    fn unclosed_slider_call_is_an_explicit_parse_error() {
        let err = validate_slider_calls("gain(slider(0.5,0,1", 100).unwrap_err();
        assert_eq!(
            err,
            ReplError::ParseError {
                message: "unclosed `slider(` call".to_string(),
                span: Some(ByteSpan::new(105, 106)),
            }
        );
        // The closed and masked forms validate cleanly at the same base.
        validate_slider_calls("gain(slider(0.5,0,1,0.1))", 100).unwrap();
        validate_slider_calls("gain(myslider(abc))", 100).unwrap();
        validate_slider_calls("\"slider(abc)\"", 100).unwrap();
    }

    #[test]
    fn regex_allowed_before_distinguishes_expression_and_operand_positions() {
        let allowed = [
            "(/a(b/)",
            "x = /a/",
            "f(/a/, 2)",
            "x ? /a/ : /b/",
            "return /a(b/",
            "{ k: /[/]/ }",
            "!/a/.test(x)",
            "[/a/]",
            ";/a/",
            "x && /a/",
        ];
        for src in allowed {
            let pos = src.find('/').unwrap();
            assert!(regex_allowed_before(src.as_bytes(), pos), "{src}");
            assert!(regex_literal_end_at(src.as_bytes(), pos).is_some(), "{src}");
        }
        let division = [
            "x / 2",
            "(x) / 2",
            "a[0] / 2",
            "x++ / 2",
            "return x / 2",
            "s(\"bd\") / 2",
            "/a/ / 2",
        ];
        for src in division {
            // The *second* slash in "/a/ / 2" is the division operator.
            let pos = if src == "/a/ / 2" {
                src.rfind('/').unwrap()
            } else {
                src.find('/').unwrap()
            };
            assert!(!regex_allowed_before(src.as_bytes(), pos), "{src}");
        }
        // Character class: the `/` inside `[/]` must not close.
        let src = "x = /[/]/g";
        let start = src.find('/').unwrap();
        assert_eq!(regex_literal_end_at(src.as_bytes(), start), Some(src.len()));
        // No closing slash on the line => not a regex (division fallback).
        assert_eq!(regex_literal_end_at(b"x = /a(b", 4), None);
        assert_eq!(regex_literal_end_at(b"// comment", 0), None);
        assert_eq!(regex_literal_end_at(b"/* comment */", 0), None);
    }

    #[test]
    fn balance_check_skips_regex_literals_but_not_division_or_comments() {
        for ok in [
            ".pattern(/a(b/)",
            "s(/a(b/)",
            "let r = /[/]/; s(\"bd\")",
            "let r = /a\\/b(c/; s(\"bd\")",
            "let x = 8 / 2; s(\"bd\")",
            "let x = a / b / c; s(\"bd\")",
            "function f() { return /a(b/; } s(\"bd\")",
            "// /a(b/\ns(\"bd\")",
            "s(\"bd\") /* /a(b/ */",
            "s(\"/[/\")",
        ] {
            check_balanced_syntax(ok, 0).unwrap_or_else(|e| panic!("{ok} -> {e:?}"));
        }
        // A real unbalanced delimiter around a regex still errors.
        assert!(check_balanced_syntax("s(/a(b/", 0).is_err());
        assert!(check_balanced_syntax("s(\"bd\") (", 0).is_err());
        assert!(check_balanced_syntax("let x = 8 / 2; (", 0).is_err());
    }

    #[test]
    fn quoted_highlights_cover_all_literals_with_chain_styles() {
        let mut engine = ReplEngine::new();
        engine
            .evaluate_buffer("s(\"bd\") /* \"nope\" */ s(\"sd\").gain(0.5).color(\"cyan\")")
            .unwrap();
        let spans: Vec<ByteSpan> = engine
            .state
            .active_highlights
            .iter()
            .map(|h| h.span)
            .collect();
        // Comment literal excluded; `bd`, `sd`, and the colour argument
        // literal are all present, in source order.
        assert_eq!(spans.len(), 3, "{spans:?}");
        assert_eq!(
            engine.state.active_highlights[0].style.color,
            DEFAULT_HIGHLIGHT_COLOR
        );
        assert_eq!(
            engine.state.active_highlights[1].style.color,
            RgbaColor::new(0, 255, 255, 255)
        );

        let mut engine = ReplEngine::new();
        engine
            .evaluate_buffer("s(\"bd\")\n.markcss(\"background: red; text-decoration: underline\")")
            .unwrap();
        let style = &engine.state.active_highlights[0].style;
        assert_eq!(
            style.native.background,
            Some(RgbaColor::new(255, 0, 0, 255))
        );
        assert!(style.native.underline);
        assert_eq!(
            style.mark_css_raw.as_deref(),
            Some("background:red;text-decoration:underline")
        );
    }

    #[test]
    fn regex_allowed_before_covers_input_start_and_property_words() {
        // Start of input (and after only whitespace): an expression
        // is expected, so a leading `/` may open a regex.
        assert!(regex_allowed_before(b"/a/", 0));
        assert!(regex_allowed_before(b"  /a/", 2));
        // Expression-demanding keywords allow a regex after them.
        for src in ["return /a/", "case /a/:", "typeof /a/", "x = y in /a/"] {
            let pos = src.find('/').unwrap();
            assert!(regex_allowed_before(src.as_bytes(), pos), "{src}");
        }
        // A `.` before the word makes it a property name, not a
        // keyword: `obj.return / 2` stays division.
        let src = "obj.return / 2";
        let pos = src.rfind('/').unwrap();
        assert!(!regex_allowed_before(src.as_bytes(), pos), "{src}");
        let src = "a.b / 2";
        let pos = src.rfind('/').unwrap();
        assert!(!regex_allowed_before(src.as_bytes(), pos), "{src}");
    }

    #[test]
    fn regex_scan_unterminated_on_line_falls_back_to_division() {
        // No closing slash before the newline: not a regex literal.
        assert_eq!(regex_literal_end_at(b"x = /ab\ncd/", 4), None);
        assert_eq!(regex_literal_end_at(b"x = /ab", 4), None);
        // The same text closed on one line is a regex again.
        assert_eq!(regex_literal_end_at(b"x = /ab/", 4), Some(8));
        // Division after a regex is still division.
        let src = "x = /a/ / 2";
        assert!(!regex_allowed_before(
            src.as_bytes(),
            src.rfind('/').unwrap()
        ));
    }

    #[test]
    fn find_matching_paren_skips_strings_comments_and_division() {
        // Escaped quote inside a string keeps the `)` inert.
        let src = r#"f("a\")b", 1)"#;
        assert_eq!(find_matching_paren(src.as_bytes(), 1), Some(src.len() - 1));
        // Line comment `)` is inert.
        let src = "f(1 // )\n)";
        assert_eq!(find_matching_paren(src.as_bytes(), 1), Some(src.len() - 1));
        // Block comment `)` is inert.
        let src = "f(1 /* ) */)";
        assert_eq!(find_matching_paren(src.as_bytes(), 1), Some(src.len() - 1));
        // Unterminated block comment runs to end of slice.
        let src = "f(1 /* )";
        assert_eq!(find_matching_paren(src.as_bytes(), 1), None);
        // Division slash inside the call is not a regex.
        let src = "f(a / b)";
        assert_eq!(find_matching_paren(src.as_bytes(), 1), Some(src.len() - 1));
        // Regex `)` inside the call is inert.
        let src = "f(/a(b/, 1)";
        assert_eq!(find_matching_paren(src.as_bytes(), 1), Some(src.len() - 1));
        // No matching paren at all.
        assert_eq!(find_matching_paren(b"f(1", 1), None);
    }

    #[test]
    fn skip_ws_and_comments_unterminated_block_comment_stops() {
        // Unterminated block comment: position stays at its start
        // (callers treat the rest as opaque, never skipping code).
        assert_eq!(skip_ws_and_comments(b"/* oops", 0), 0);
        assert_eq!(skip_ws_and_comments(b"x /* oops", 2), 2);
        // Terminated comments and line comments skip cleanly.
        assert_eq!(skip_ws_and_comments(b"/* ok */x", 0), 8);
        assert_eq!(skip_ws_and_comments(b"// note\nx", 0), 8);
    }

    #[test]
    fn highlight_style_walk_breaks_on_unclosed_chain_call() {
        // The balance check rejects unclosed calls in evaluated
        // code, so drive the suffix walk directly: an unclosed
        // `.color(` ends the walk with the default color.
        let code = "s(\"bd\").color(\"red\"";
        let (literals, _) = scan_literals(code);
        let lit = literals[0];
        let style = highlight_style_for_literal(code, 0, &literals, &lit);
        assert_eq!(style.color, DEFAULT_HIGHLIGHT_COLOR);
    }

    #[test]
    fn chain_calls_walk_breaks_on_unclosed_chain_call() {
        // Same unreachable-through-`evaluate_buffer` branch as the
        // highlight walk above (the balance check rejects unclosed
        // calls first, so drive the suffix walk directly): a chain
        // call whose `(` has no matching `)` in the slice ends the
        // walk and contributes no call, while the closed form of the
        // same chain collects it.
        let code = "s(\"bd\").fast(2";
        let (literals, _) = scan_literals(code);
        let lit = literals[0];
        assert!(chain_calls_for_literal(code, &lit).is_empty());

        let code = "s(\"bd\").fast(2)";
        let (literals, _) = scan_literals(code);
        let lit = literals[0];
        assert_eq!(
            chain_calls_for_literal(code, &lit),
            vec![("fast".to_string(), "2".to_string())]
        );
    }
}
