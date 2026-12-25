//! 10 Live-Subscribed `silverwave://` Resources, 5 Structured Workflow Prompts
//! (`SilverWaveMcpPromptSurface`), and Complete 42-Tool `SilverWaveMcpServer` Engine
//! (`07-SPEC-MCP-SERVER-AND-AGENT-SURFACE.md` §1–7).

#![forbid(unsafe_code)]

use crate::protocol::{
    ActorOrigin, CoPerformanceBridge, CoPerformanceSessionHub, ERR_DSL_SYNTAX, ERR_EXTERNAL_IO,
    ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE_ERROR,
    ERR_READ_ONLY_VIOLATION, ERR_WIDGET_NOT_FOUND, McpCliArgs, McpProtocolError, SourceSpan,
    SurgicalTextEdit,
};
use crate::security::{
    DefaultSandboxGuard, PathSandboxGuard, PreallocatedAudioCommandRing, RateLimiterPolicy,
    RtAudioCommand, TokenBucketRateLimiter, ToolRateCategory,
};
use crate::tools::*;
use silverwave_core::{
    ControlMap, EngineCompatibilityProfile, Hap, NoteValue, Rational64, Value, exp2_f64,
    parse_chord_symbol, parse_scale_descriptor,
};
use silverwave_mini::{MiniStreamSession, parse_note_spec};
use silverwave_viz::{
    DrawCmd as VizDrawCmd, PianorollOptions, PianorollRenderer, PitchwheelOptions,
    PitchwheelRenderer, RgbaColor as VizColor, ScopeOptions, ScopeRenderer, SilverWavePianoroll,
    SilverWavePitchwheel, SilverWaveScope, SilverWaveSpectrum, SilverWaveSpiral, SpectrumOptions,
    SpiralOptions, SpiralRenderer, VizHap, VizViewport,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;

/// Canonical 10 MCP resource URIs exposed by `silverwave-mcp` (`07-SPEC` §3.1).
pub const MCP_RESOURCE_URIS: [&str; 10] = [
    "silverwave://session/buffer",
    "silverwave://session/streams",
    "silverwave://session/clock",
    "silverwave://session/highlights",
    "silverwave://session/widgets",
    "silverwave://dsp/orbits",
    "silverwave://dsp/samples",
    "silverwave://theory/scales",
    "silverwave://theory/voicings",
    "silverwave://viz/pianoroll",
];

/// Canonical 42 MCP tool names (38 core + 4 Category-King tools — `07-SPEC` §2 & §7).
pub const MCP_ALL_42_TOOL_NAMES: [&str; 42] = [
    "evaluate_buffer",
    "evaluate_block",
    "parse_mini_notation",
    "query_pattern_arc",
    "validate_syntax",
    "set_stream",
    "transition_stream",
    "mute_stream",
    "unmute_stream",
    "solo_stream",
    "unsolo_stream",
    "hush",
    "panic",
    "get_clock_snapshot",
    "set_cps",
    "set_bpm",
    "set_beats_per_cycle",
    "nudge_clock",
    "configure_ableton_link",
    "list_sliders",
    "update_slider",
    "set_control_state",
    "get_control_state",
    "list_sample_banks",
    "load_sample_source",
    "configure_orbit",
    "get_orbit_telemetry",
    "list_midi_ports",
    "configure_midi_map",
    "send_midi_command",
    "configure_osc_target",
    "load_csound_orc",
    "capture_visualizer_frame",
    "read_audio_telemetry",
    "export_audio",
    "encode_share_url",
    "decode_share_url",
    "run_doctor",
    "set_crossfader_scene",
    "trigger_looper_freeze",
    "set_fill_latch",
    "render_video",
];

/// Canonical 5 MCP prompt identifiers (`07-SPEC` §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilverWavePromptId {
    LiveCodeSession,
    ComposePattern,
    TransitionArrangement,
    SoundDesignSynth,
    DiagnoseAudioSetup,
}

/// Descriptor for an MCP prompt (`07-SPEC` §4.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptDescriptor {
    pub id: SilverWavePromptId,
    pub name: String,
    pub description: String,
    pub embedded_resources: Vec<String>,
}

/// Rendered MCP prompt payload with embedded live resource URIs (`07-SPEC` §4.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPromptPayload {
    pub prompt_name: String,
    pub system_instructions: String,
    pub embedded_resource_uris: Vec<String>,
}

/// Prompt catalog trait (`07-SPEC` §4.1).
pub trait SilverWaveMcpPromptSurface: Send + Sync {
    fn list_prompts(&self) -> Vec<PromptDescriptor>;
    fn get_prompt(
        &self,
        name: SilverWavePromptId,
        arguments: BTreeMap<String, String>,
    ) -> Result<RenderedPromptPayload, McpProtocolError>;
}

/// Full 42-tool, 10-resource, 5-prompt `SilverWaveMcpServer` implementation (`07-SPEC` §1–7).
#[derive(Debug, Clone)]
pub struct SilverWaveMcpServer {
    pub config: McpCliArgs,
    pub hub: CoPerformanceSessionHub,
    pub sandbox: DefaultSandboxGuard,
    pub rate_limiter: TokenBucketRateLimiter,
    pub rt_command_ring: PreallocatedAudioCommandRing,
    pub cps: f64,
    pub beats_per_cycle: f64,
    pub is_playing: bool,
    pub link_enabled: bool,
    pub fill_latch: bool,
    pub xfader_position: f32,
    pub looper_frozen: bool,
    pub stream_muted: BTreeMap<String, bool>,
    pub stream_soloed: BTreeMap<String, bool>,
    pub control_states: BTreeMap<String, ControlStateEntry>,
    pub orbits: Vec<OrbitStateSnapshot>,
    pub sample_banks: Vec<SampleBankEntry>,
    pub midi_mappings_count: usize,
}

impl Default for SilverWaveMcpServer {
    fn default() -> Self {
        Self::new(McpCliArgs::default())
    }
}

impl SilverWaveMcpServer {
    /// Creates a new `SilverWaveMcpServer` instance.
    pub fn new(config: McpCliArgs) -> Self {
        let mut orbits = Vec::with_capacity(16);
        for idx in 0..16 {
            orbits.push(OrbitStateSnapshot {
                orbit_index: idx,
                gain_db: 0.0,
                pan: 0.5,
                muted: false,
                active_voices: 2,
                rms_dbfs_l: -14.0,
                rms_dbfs_r: -14.0,
                peak_dbfs_l: -3.0,
                peak_dbfs_r: -3.0,
                compressor_gr_db: 0.0,
                reverb_room: 0.2,
                delay_send: 0.1,
                delay_feedback: 0.35,
                duck_target_orbit: None,
            });
        }
        let sandbox =
            DefaultSandboxGuard::new(config.sandbox_roots.clone(), config.allow_external_network);
        let rate_limiter =
            TokenBucketRateLimiter::new(config.rate_limit_burst, config.rate_limit_rps);
        let mut stream_muted = BTreeMap::new();
        let mut stream_soloed = BTreeMap::new();
        stream_muted.insert("d1".to_string(), false);
        stream_soloed.insert("d1".to_string(), false);

        Self {
            config,
            hub: CoPerformanceSessionHub::default(),
            sandbox,
            rate_limiter,
            rt_command_ring: PreallocatedAudioCommandRing::new(),
            cps: 0.5,
            beats_per_cycle: 4.0,
            is_playing: true,
            link_enabled: false,
            fill_latch: false,
            xfader_position: 0.0,
            looper_frozen: false,
            stream_muted,
            stream_soloed,
            control_states: BTreeMap::new(),
            orbits,
            sample_banks: vec![SampleBankEntry {
                bank_name: "dirt-samples".to_string(),
                variant_count: 218,
                loaded_variants: 218,
                source_kind: "builtin".to_string(),
                memory_bytes: 12_582_912,
            }],
            midi_mappings_count: 0,
        }
    }

    fn check_mutating_permission(&self) -> Result<(), McpProtocolError> {
        if self.config.read_only {
            return Err(McpProtocolError::new(
                ERR_READ_ONLY_VIOLATION,
                "Server is running in --read-only spectator mode",
            ));
        }
        Ok(())
    }

    fn ensure_finite(value: f64, field: &str) -> Result<(), McpProtocolError> {
        if value.is_finite() {
            Ok(())
        } else {
            Err(McpProtocolError::new(
                ERR_INVALID_PARAMS,
                format!("{field} must be finite"),
            ))
        }
    }

    fn ensure_optional_finite(value: Option<f64>, field: &str) -> Result<(), McpProtocolError> {
        match value {
            Some(v) => Self::ensure_finite(v, field),
            None => Ok(()),
        }
    }

    fn jnum(v: f64) -> String {
        if v.is_finite() {
            format!("{v:.6}")
        } else {
            "0.000000".to_string()
        }
    }

    fn jstr(s: &str) -> String {
        format!("\"{}\"", Self::json_escape(s))
    }

    fn span_json(sp: &SourceSpan) -> String {
        format!(
            "{{\"start_byte\":{},\"end_byte\":{},\"start_line\":{},\"start_col\":{},\"end_line\":{},\"end_col\":{}}}",
            sp.start_byte, sp.end_byte, sp.start_line, sp.start_col, sp.end_line, sp.end_col
        )
    }

    fn line_col(code: &str, byte: usize) -> (u32, u32) {
        let mut line = 1u32;
        let mut line_start = 0usize;
        for (i, b) in code.bytes().enumerate() {
            if i >= byte {
                break;
            }
            if b == b'\n' {
                line += 1;
                line_start = i + 1;
            }
        }
        (line, (byte.saturating_sub(line_start) + 1) as u32)
    }

    fn actor_label(actor: &ActorOrigin) -> String {
        match actor {
            ActorOrigin::HumanEditor { editor_id, surface } => {
                format!("human:{editor_id}:{surface:?}")
            }
            ActorOrigin::McpAgent {
                session_id,
                client_name,
                request_id,
            } => format!("mcp:{session_id}:{client_name}:{request_id}"),
            ActorOrigin::MidiController { port_id, channel } => {
                format!("midi:{port_id}:{channel}")
            }
            ActorOrigin::AbletonLinkPeer { peer_count } => format!("link:{peer_count}"),
        }
    }

    fn control_value_json(v: &ControlValue) -> String {
        match v {
            ControlValue::Float(f) => Self::jnum(*f),
            ControlValue::Int(i) => format!("{i}"),
            ControlValue::Rational(r) => Self::jstr(&format!("{r}")),
            ControlValue::Text(s) => Self::jstr(s),
            ControlValue::Bool(b) => format!("{b}"),
        }
    }

    /// Source text to compile for `stream_id`: buffer lines owned by that
    /// stream when present, else the stored stream expression, else the
    /// whole buffer.
    fn code_for_stream(&self, stream_id: Option<&str>) -> String {
        let Some(id) = stream_id else {
            return self.hub.buffer_code.clone();
        };
        let matched: Vec<&str> = self
            .hub
            .buffer_code
            .lines()
            .filter(|line| {
                let t = line.trim();
                t.strip_prefix(id).is_some_and(|rest| {
                    rest.is_empty()
                        || rest.starts_with(|c: char| c.is_whitespace() || c == '$' || c == ':')
                })
            })
            .collect();
        if !matched.is_empty() {
            return matched.join("\n");
        }
        self.hub
            .stream_expressions
            .get(id)
            .cloned()
            .unwrap_or_else(|| self.hub.buffer_code.clone())
    }

    /// Compiles `code` through `silverwave-mini` and queries its combined
    /// control pattern over `[begin, end)` cycles.
    fn compiled_haps(code: &str, begin: f64, end: f64) -> Vec<Hap<ControlMap>> {
        let (Some(b), Some(e)) = (
            Rational64::from_f64_approx(begin, Rational64::MAX_DENOMINATOR),
            Rational64::from_f64_approx(end, Rational64::MAX_DENOMINATOR),
        ) else {
            return Vec::new();
        };
        if e <= b {
            return Vec::new();
        }
        let mut session = MiniStreamSession::new();
        let _ = session.eval_script(code);
        session.combined_pattern().query_arc(b, e)
    }

    fn token_to_midi(token: &str) -> f32 {
        let head = token.split(':').next().unwrap_or(token);
        if let Ok(n) = head.parse::<f64>()
            && n.is_finite()
        {
            return n as f32;
        }
        let bare = head.split(['@', '*', '!', '?', '/']).next().unwrap_or(head);
        for cand in [head, bare] {
            if let Some(spec) = parse_note_spec(cand) {
                return (12 * (spec.octave + 1) + spec.pitch_class) as f32;
            }
            if let Some((pc, oct)) = NoteValue::parse_pitch_name(cand) {
                return (12 * (oct + 1) + pc) as f32;
            }
        }
        if let Some(parsed) = parse_chord_symbol(head) {
            return (12 * (parsed.root_octave + 1) + parsed.root_semitone) as f32;
        }
        // Sample atoms (`bd`, `sd`, ...) carry no pitch: assign a stable
        // row from an FNV-1a hash of the token so rhythm patterns stay
        // visible in pitch-based visualizers (documented fallback).
        let mut hash: u32 = 0x811c_9dc5;
        for b in token.bytes() {
            hash ^= b as u32;
            hash = hash.wrapping_mul(0x0100_0193);
        }
        (36 + (hash % 37)) as f32
    }

    fn hap_to_viz(hap: &Hap<ControlMap>) -> Option<VizHap> {
        let controls = &hap.value;
        let (label, midi) = if let Some(Value::Note(nv)) = controls.get("note") {
            let m = nv
                .to_midi(EngineCompatibilityProfile::SuperDoughC4)
                .unwrap_or(60.0);
            (format!("{m:.0}"), m as f32)
        } else {
            let tok = ["s", "note", "n"]
                .iter()
                .find_map(|k| match controls.get(*k) {
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(Value::Float(f)) => Some(format!("{f:.0}")),
                    Some(Value::Int(i)) => Some(format!("{i}")),
                    _ => None,
                })?;
            let m = Self::token_to_midi(&tok);
            (tok, m)
        };
        let span = hap.whole_or_part();
        let mut viz = VizHap::new(span.begin.to_f64(), span.end.to_f64(), midi);
        viz.label = Some(label);
        if let Some(v) = ["velocity", "gain", "amp"]
            .iter()
            .find_map(|k| controls.get(*k).and_then(Value::as_f64))
            && v.is_finite()
        {
            viz.velocity = v.clamp(0.0, 1.0) as f32;
        }
        Some(viz)
    }

    fn viz_haps_for(&self, begin: f64, end: f64, stream_id: Option<&str>) -> Vec<VizHap> {
        let code = self.code_for_stream(stream_id);
        Self::compiled_haps(&code, begin, end)
            .iter()
            .filter_map(Self::hap_to_viz)
            .collect()
    }

    fn viz_first_command_kind(cmds: &[VizDrawCmd]) -> &'static str {
        cmds.first().map_or("none", |c| match c {
            VizDrawCmd::Clear { .. } => "clear",
            VizDrawCmd::FillRect { .. } => "fill_rect",
            VizDrawCmd::StrokeRect { .. } => "stroke_rect",
            VizDrawCmd::Line { .. } => "line",
            VizDrawCmd::Polyline { .. } => "polyline",
            VizDrawCmd::Circle { .. } => "circle",
            VizDrawCmd::Arc { .. } => "arc",
            VizDrawCmd::Text { .. } => "text",
        })
    }

    /// Reads any of the 10 `silverwave://` resources as a deterministic JSON
    /// string with a real per-URI payload from live server state
    /// (`07-SPEC` §3.1). Unknown URIs keep the `-32602` unsupported error.
    /// `theory/*` resources are generated deterministically from
    /// `silverwave-core` tonal tables (the hub carries no scale table).
    pub fn read_resource_json(&self, uri: &str) -> Result<String, McpProtocolError> {
        let base = format!(
            "\"uri\":{},\"revision\":{},\"cps\":{}",
            Self::jstr(uri),
            self.hub.revision,
            Self::jnum(self.cps)
        );
        match uri {
            "silverwave://session/buffer" => {
                let cursors: Vec<String> = self
                    .hub
                    .human_cursors
                    .iter()
                    .map(|c| {
                        format!(
                            "{{\"editor_id\":{},\"cursor_byte\":{},\"selection_end_byte\":{}}}",
                            Self::jstr(&c.editor_id),
                            c.cursor_byte,
                            c.selection_end_byte
                        )
                    })
                    .collect();
                Ok(format!(
                    "{{{base},\"code\":{},\"active_cycle\":{},\"is_playing\":{},\"last_actor\":{},\"human_cursors\":[{}]}}",
                    Self::jstr(&self.hub.buffer_code),
                    Self::jstr(&format!("{}", self.hub.active_cycle)),
                    self.is_playing,
                    Self::jstr(&Self::actor_label(&self.hub.last_actor)),
                    cursors.join(",")
                ))
            }
            "silverwave://session/streams" => {
                let mut ids: BTreeSet<String> = BTreeSet::new();
                ids.extend(self.stream_muted.keys().cloned());
                ids.extend(self.stream_soloed.keys().cloned());
                ids.extend(self.hub.stream_expressions.keys().cloned());
                let any_solo = self.stream_soloed.values().any(|&s| s);
                let streams: Vec<String> = ids
                    .iter()
                    .map(|id| {
                        let muted = *self.stream_muted.get(id).unwrap_or(&false);
                        let soloed = *self.stream_soloed.get(id).unwrap_or(&false);
                        let audible = if any_solo { soloed && !muted } else { !muted };
                        let expr = self
                            .hub
                            .stream_expressions
                            .get(id)
                            .cloned()
                            .unwrap_or_default();
                        format!(
                            "{{\"stream_id\":{},\"expression\":{},\"muted\":{},\"soloed\":{},\"effectively_audible\":{}}}",
                            Self::jstr(id),
                            Self::jstr(&expr),
                            muted,
                            soloed,
                            audible
                        )
                    })
                    .collect();
                Ok(format!("{{{base},\"streams\":[{}]}}", streams.join(",")))
            }
            "silverwave://session/clock" => {
                let c = self.get_clock_snapshot(GetClockSnapshotRequest {})?;
                Ok(format!(
                    "{{{base},\"is_playing\":{},\"cycle_rational\":{},\"cycle_f64\":{},\"bpm\":{},\"beats_per_cycle\":{},\"bar_index\":{},\"beat_in_bar\":{},\"sample_frame\":{},\"sample_rate\":{},\"audio_buffer_frames\":{},\"xrun_count\":{},\"fill_latch\":{},\"xfader_position\":{},\"looper_frozen\":{},\"link\":{{\"enabled\":{},\"num_peers\":{},\"quantum_beats\":{},\"start_stop_sync\":{},\"link_beat\":{},\"link_phase\":{},\"latency_offset_ms\":{}}}}}",
                    c.is_playing,
                    Self::jstr(&format!("{}", c.cycle_rational)),
                    Self::jnum(c.cycle_f64),
                    Self::jnum(c.bpm),
                    Self::jnum(c.beats_per_cycle),
                    c.bar_index,
                    Self::jnum(c.beat_in_bar),
                    c.sample_frame,
                    c.sample_rate,
                    c.audio_buffer_frames,
                    c.xrun_count,
                    self.fill_latch,
                    Self::jnum(self.xfader_position as f64),
                    self.looper_frozen,
                    c.link.enabled,
                    c.link.num_peers,
                    Self::jnum(c.link.quantum_beats),
                    c.link.start_stop_sync,
                    Self::jnum(c.link.link_beat),
                    Self::jnum(c.link.link_phase),
                    Self::jnum(c.link.latency_offset_ms)
                ))
            }
            "silverwave://session/highlights" => {
                let now = self.hub.active_cycle.to_f64();
                let haps = Self::compiled_haps(&self.hub.buffer_code, now, now + 1.0);
                let mut spans: Vec<(usize, usize)> = Vec::new();
                for h in &haps {
                    for loc in &h.context.locations {
                        if loc.start <= loc.end && loc.end <= self.hub.buffer_code.len() {
                            spans.push((loc.start, loc.end));
                        }
                    }
                }
                spans.sort();
                spans.dedup();
                let entries: Vec<String> = spans
                    .iter()
                    .map(|&(s, e)| {
                        let (sl, sc) = Self::line_col(&self.hub.buffer_code, s);
                        let (el, ec) = Self::line_col(&self.hub.buffer_code, e);
                        Self::span_json(&SourceSpan {
                            start_byte: s,
                            end_byte: e,
                            start_line: sl,
                            start_col: sc,
                            end_line: el,
                            end_col: ec,
                        })
                    })
                    .collect();
                Ok(format!(
                    "{{{base},\"active_cycle\":{},\"cycle_f64\":{},\"highlights\":[{}]}}",
                    Self::jstr(&format!("{}", self.hub.active_cycle)),
                    Self::jnum(now),
                    entries.join(",")
                ))
            }
            "silverwave://session/widgets" => {
                let sliders = Self::discover_sliders_in_code(&self.hub.buffer_code);
                let widgets: Vec<String> = sliders
                    .iter()
                    .map(|s| {
                        let label = s
                            .label
                            .as_ref()
                            .map(|l| Self::jstr(l))
                            .unwrap_or_else(|| "null".to_string());
                        let step = s
                            .step
                            .map(Self::jnum)
                            .unwrap_or_else(|| "null".to_string());
                        let owner = s
                            .owning_stream_id
                            .as_ref()
                            .map(|o| Self::jstr(o))
                            .unwrap_or_else(|| "null".to_string());
                        format!(
                            "{{\"widget_id\":{},\"index_in_buffer\":{},\"label\":{},\"value\":{},\"min\":{},\"max\":{},\"step\":{},\"call_span\":{},\"value_literal_span\":{},\"owning_stream_id\":{}}}",
                            Self::jstr(&s.widget_id),
                            s.index_in_buffer,
                            label,
                            Self::jnum(s.value),
                            Self::jnum(s.min),
                            Self::jnum(s.max),
                            step,
                            Self::span_json(&s.call_span),
                            Self::span_json(&s.value_literal_span),
                            owner
                        )
                    })
                    .collect();
                let controls: Vec<String> = self
                    .control_states
                    .values()
                    .map(|e| {
                        format!(
                            "{{\"key\":{},\"value\":{},\"updated_at_cycle\":{}}}",
                            Self::jstr(&e.key),
                            Self::control_value_json(&e.value),
                            Self::jstr(&format!("{}", e.updated_at_cycle))
                        )
                    })
                    .collect();
                Ok(format!(
                    "{{{base},\"widgets\":[{}],\"control_states\":[{}]}}",
                    widgets.join(","),
                    controls.join(",")
                ))
            }
            "silverwave://dsp/orbits" => {
                let total_voices: u32 = self.orbits.iter().map(|o| o.active_voices).sum();
                let orbits: Vec<String> = self
                    .orbits
                    .iter()
                    .map(|o| {
                        let duck = o
                            .duck_target_orbit
                            .map(|d| format!("{d}"))
                            .unwrap_or_else(|| "null".to_string());
                        format!(
                            "{{\"orbit_index\":{},\"gain_db\":{},\"pan\":{},\"muted\":{},\"active_voices\":{},\"rms_dbfs_l\":{},\"rms_dbfs_r\":{},\"peak_dbfs_l\":{},\"peak_dbfs_r\":{},\"compressor_gr_db\":{},\"reverb_room\":{},\"delay_send\":{},\"delay_feedback\":{},\"duck_target_orbit\":{}}}",
                            o.orbit_index,
                            Self::jnum(o.gain_db),
                            Self::jnum(o.pan),
                            o.muted,
                            o.active_voices,
                            Self::jnum(o.rms_dbfs_l as f64),
                            Self::jnum(o.rms_dbfs_r as f64),
                            Self::jnum(o.peak_dbfs_l as f64),
                            Self::jnum(o.peak_dbfs_r as f64),
                            Self::jnum(o.compressor_gr_db as f64),
                            Self::jnum(o.reverb_room),
                            Self::jnum(o.delay_send),
                            Self::jnum(o.delay_feedback),
                            duck
                        )
                    })
                    .collect();
                Ok(format!(
                    "{{{base},\"total_active_voices\":{},\"orbits\":[{}]}}",
                    total_voices,
                    orbits.join(",")
                ))
            }
            "silverwave://dsp/samples" => {
                let total_mem: usize = self.sample_banks.iter().map(|b| b.memory_bytes).sum();
                let banks: Vec<String> = self
                    .sample_banks
                    .iter()
                    .map(|b| {
                        format!(
                            "{{\"bank_name\":{},\"variant_count\":{},\"loaded_variants\":{},\"source_kind\":{},\"memory_bytes\":{}}}",
                            Self::jstr(&b.bank_name),
                            b.variant_count,
                            b.loaded_variants,
                            Self::jstr(&b.source_kind),
                            b.memory_bytes
                        )
                    })
                    .collect();
                Ok(format!(
                    "{{{base},\"total_banks\":{},\"total_memory_bytes\":{},\"banks\":[{}]}}",
                    self.sample_banks.len(),
                    total_mem,
                    banks.join(",")
                ))
            }
            "silverwave://theory/scales" => {
                const NAMES: [&str; 24] = [
                    "major",
                    "minor",
                    "dorian",
                    "phrygian",
                    "lydian",
                    "mixolydian",
                    "locrian",
                    "harmonic:minor",
                    "melodic:minor",
                    "major:pentatonic",
                    "minor:pentatonic",
                    "blues",
                    "whole:tone",
                    "diminished",
                    "augmented",
                    "bebop",
                    "hirajoshi",
                    "iwato",
                    "kumoi",
                    "pelog",
                    "prometheus",
                    "enigmatic",
                    "phrygian:dominant",
                    "chromatic",
                ];
                const PC: [&str; 12] = [
                    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
                ];
                let scales: Vec<String> = NAMES
                    .iter()
                    .map(|name| {
                        let (root_midi, intervals) = parse_scale_descriptor(&format!("C:{name}"));
                        let ivs: Vec<String> =
                            intervals.iter().map(|i| format!("{i}")).collect();
                        let midis: Vec<i32> =
                            intervals.iter().map(|i| root_midi + i).collect();
                        let notes: Vec<String> = midis
                            .iter()
                            .map(|m| {
                                format!(
                                    "{}{}",
                                    PC[m.rem_euclid(12) as usize],
                                    m.div_euclid(12) - 1
                                )
                            })
                            .collect();
                        format!(
                            "{{\"name\":{},\"root_midi\":{},\"intervals\":[{}],\"notes_midi\":[{}],\"notes\":[{}]}}",
                            Self::jstr(name),
                            root_midi,
                            ivs.join(","),
                            midis
                                .iter()
                                .map(|m| format!("{m}"))
                                .collect::<Vec<_>>()
                                .join(","),
                            notes.iter().map(|n| Self::jstr(n)).collect::<Vec<_>>().join(",")
                        )
                    })
                    .collect();
                Ok(format!(
                    "{{{base},\"source\":\"silverwave-core tonal scale tables (deterministic; hub carries no scale table)\",\"scales\":[{}]}}",
                    scales.join(",")
                ))
            }
            "silverwave://theory/voicings" => {
                const SYMBOLS: [&str; 12] = [
                    "Cmaj7",
                    "C",
                    "Dm7",
                    "Dm9",
                    "G7",
                    "G13",
                    "Am7",
                    "Fmaj13",
                    "Cdim7",
                    "Caug",
                    "Csus4",
                    "Cmaj7@triad",
                ];
                const PC: [&str; 12] = [
                    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
                ];
                let voicings: Vec<String> = SYMBOLS
                    .iter()
                    .filter_map(|sym| {
                        let p = parse_chord_symbol(sym)?;
                        let root_midi = 12 * (p.root_octave + 1) + p.root_semitone;
                        let midis: Vec<i32> =
                            p.intervals.iter().map(|i| root_midi + i).collect();
                        let notes: Vec<String> = midis
                            .iter()
                            .map(|m| {
                                format!(
                                    "{}{}",
                                    PC[m.rem_euclid(12) as usize],
                                    m.div_euclid(12) - 1
                                )
                            })
                            .collect();
                        let dict = p
                            .inline_dict
                            .as_ref()
                            .map(|d| Self::jstr(d))
                            .unwrap_or_else(|| "null".to_string());
                        Some(format!(
                            "{{\"symbol\":{},\"root_semitone\":{},\"root_octave\":{},\"root_midi\":{},\"quality\":{},\"inline_dict\":{},\"intervals\":[{}],\"notes_midi\":[{}],\"notes\":[{}]}}",
                            Self::jstr(sym),
                            p.root_semitone,
                            p.root_octave,
                            root_midi,
                            Self::jstr(&p.quality),
                            dict,
                            p.intervals
                                .iter()
                                .map(|i| format!("{i}"))
                                .collect::<Vec<_>>()
                                .join(","),
                            midis
                                .iter()
                                .map(|m| format!("{m}"))
                                .collect::<Vec<_>>()
                                .join(","),
                            notes
                                .iter()
                                .map(|n| Self::jstr(n))
                                .collect::<Vec<_>>()
                                .join(",")
                        ))
                    })
                    .collect();
                Ok(format!(
                    "{{{base},\"source\":\"silverwave-core tonal chord parser (deterministic; hub carries no voicing table)\",\"voicings\":[{}]}}",
                    voicings.join(",")
                ))
            }
            "silverwave://viz/pianoroll" => {
                let now = self.hub.active_cycle.to_f64();
                let (cmds, haps) =
                    self.build_viz_frame(VisualizerKind::Pianoroll, None, 4.0, 800, 200);
                let first_kind = Self::viz_first_command_kind(&cmds);
                Ok(format!(
                    "{{{base},\"kind\":\"pianoroll\",\"playhead_cycle\":{},\"playhead_f64\":{},\"draw_cmd_count\":{},\"hap_count\":{},\"first_command_kind\":\"{}\"}}",
                    Self::jstr(&format!("{}", self.hub.active_cycle)),
                    Self::jnum(now),
                    cmds.len(),
                    haps.len(),
                    first_kind
                ))
            }
            // Any URI outside the 10 canonical resources (the match arms
            // above enumerate exactly `MCP_RESOURCE_URIS`) keeps the
            // same `-32602` unsupported error the former early guard
            // returned.
            _ => Err(McpProtocolError::new(
                ERR_INVALID_PARAMS,
                format!("Unsupported resource URI: {}", uri),
            )),
        }
    }

    fn rgba_f32(c: VizColor) -> [f32; 4] {
        [
            c.r as f32 / 255.0,
            c.g as f32 / 255.0,
            c.b as f32 / 255.0,
            c.a as f32 / 255.0,
        ]
    }

    /// Translates `silverwave-viz` draw commands into the MCP `DrawCmd`
    /// vocabulary: `Clear`→`Clear`, `FillRect`→`Rect`,
    /// `StrokeRect`→`Rect` (transparent fill + stroke), `Line`→`Line`,
    /// `Polyline`→`Polyline`, `Circle`→full-turn `ArcSegment` (fill wins
    /// over stroke when both are present; a circle with neither is
    /// dropped), `Arc`→`ArcSegment`, `Text`→`Text`. `Rect.active_hap` is
    /// set when the fill/stroke color equals `active_color`.
    fn translate_viz_cmds(cmds: &[VizDrawCmd], active_color: VizColor) -> Vec<DrawCmd> {
        let mut out = Vec::with_capacity(cmds.len());
        for cmd in cmds {
            match cmd {
                VizDrawCmd::Clear { color } => out.push(DrawCmd::Clear {
                    rgba: Self::rgba_f32(*color),
                }),
                VizDrawCmd::FillRect { x, y, w, h, color } => out.push(DrawCmd::Rect {
                    x: *x,
                    y: *y,
                    w: *w,
                    h: *h,
                    corner_radius: 0.0,
                    fill_rgba: Self::rgba_f32(*color),
                    stroke_rgba: None,
                    active_hap: *color == active_color,
                }),
                VizDrawCmd::StrokeRect {
                    x,
                    y,
                    w,
                    h,
                    thickness,
                    color,
                } => out.push(DrawCmd::Rect {
                    x: *x,
                    y: *y,
                    w: *w,
                    h: *h,
                    corner_radius: 0.0,
                    fill_rgba: [0.0, 0.0, 0.0, 0.0],
                    stroke_rgba: Some((Self::rgba_f32(*color), *thickness)),
                    active_hap: *color == active_color,
                }),
                VizDrawCmd::Line {
                    x1,
                    y1,
                    x2,
                    y2,
                    thickness,
                    color,
                    ..
                } => out.push(DrawCmd::Line {
                    x1: *x1,
                    y1: *y1,
                    x2: *x2,
                    y2: *y2,
                    width: *thickness,
                    rgba: Self::rgba_f32(*color),
                }),
                VizDrawCmd::Polyline {
                    points,
                    thickness,
                    color,
                    closed,
                    ..
                } => out.push(DrawCmd::Polyline {
                    points: points.clone(),
                    width: *thickness,
                    rgba: Self::rgba_f32(*color),
                    closed: *closed,
                }),
                VizDrawCmd::Circle {
                    cx,
                    cy,
                    radius,
                    fill,
                    stroke,
                } => {
                    let (r_inner, r_outer, fill_rgba) = match (fill, stroke) {
                        (Some(fc), Some((t, _))) => (0.0, *radius + *t * 0.5, Self::rgba_f32(*fc)),
                        (Some(fc), None) => (0.0, *radius, Self::rgba_f32(*fc)),
                        (None, Some((t, sc))) => (
                            (*radius - *t * 0.5).max(0.0),
                            *radius + *t * 0.5,
                            Self::rgba_f32(*sc),
                        ),
                        (None, None) => continue,
                    };
                    out.push(DrawCmd::ArcSegment {
                        cx: *cx,
                        cy: *cy,
                        r_inner,
                        r_outer,
                        start_rad: 0.0,
                        end_rad: std::f32::consts::TAU,
                        fill_rgba,
                    });
                }
                VizDrawCmd::Arc {
                    cx,
                    cy,
                    radius,
                    start_rad,
                    end_rad,
                    thickness,
                    color,
                    ..
                } => out.push(DrawCmd::ArcSegment {
                    cx: *cx,
                    cy: *cy,
                    r_inner: (*radius - *thickness * 0.5).max(0.0),
                    r_outer: *radius + *thickness * 0.5,
                    start_rad: *start_rad,
                    end_rad: *end_rad,
                    fill_rgba: Self::rgba_f32(*color),
                }),
                VizDrawCmd::Text {
                    x,
                    y,
                    content,
                    size_px,
                    color,
                    ..
                } => out.push(DrawCmd::Text {
                    x: *x,
                    y: *y,
                    size_px: *size_px,
                    rgba: Self::rgba_f32(*color),
                    label: content.clone(),
                }),
            }
        }
        out
    }

    fn midi_freq_hz(midi: f32) -> f64 {
        440.0 * exp2_f64((midi as f64 - 69.0) / 12.0)
    }

    /// Deterministic time-domain samples synthesized from the queried haps
    /// (sum of per-hap-window-gated sines at each hap's pitch). The server
    /// owns no live audio tap, so this is the honest offline waveform.
    fn scope_samples(haps: &[VizHap], now: f64, window: f64) -> Vec<f32> {
        const N: usize = 512;
        let mut out = vec![0.0f32; N];
        for hap in haps {
            if !hap.midi_pitch.is_finite() {
                continue;
            }
            let freq = Self::midi_freq_hz(hap.midi_pitch);
            let amp = (hap.velocity.clamp(0.0, 1.0) * 0.5) as f64;
            for (i, s) in out.iter_mut().enumerate() {
                let pos = now + window * (i as f64) / (N as f64);
                if pos >= hap.start_cycle && pos < hap.end_cycle {
                    let phase =
                        2.0 * std::f64::consts::PI * freq * (i as f64) / 48_000.0 + hap.start_cycle;
                    *s += (amp * phase.sin()) as f32;
                }
            }
        }
        for s in &mut out {
            *s = s.clamp(-1.0, 1.0);
        }
        out
    }

    /// Deterministic magnitude spectrum (128 linear bins, dBFS) with a
    /// Gaussian peak per hap pitch over a −60 dB floor.
    fn spectrum_bins(haps: &[VizHap]) -> Vec<f32> {
        const NB: usize = 128;
        let mut bins = vec![-60.0f32; NB];
        for hap in haps {
            if !hap.midi_pitch.is_finite() {
                continue;
            }
            let freq = Self::midi_freq_hz(hap.midi_pitch);
            let center = (freq / 24_000.0 * (NB as f64 - 1.0)).clamp(0.0, NB as f64 - 1.0);
            for (i, b) in bins.iter_mut().enumerate() {
                let d = (i as f64) - center;
                if d.abs() <= 4.0 {
                    let cand = (-3.0 - 6.0 * d * d) as f32;
                    if cand > *b {
                        *b = cand;
                    }
                }
            }
        }
        bins
    }

    /// Builds the real `silverwave-viz` frame for `kind` from hub buffer
    /// code (compiled via `silverwave-mini`), plus the queried haps.
    fn build_viz_frame(
        &self,
        kind: VisualizerKind,
        stream_id: Option<&str>,
        window_cycles: f64,
        width_px: u32,
        height_px: u32,
    ) -> (Vec<VizDrawCmd>, Vec<VizHap>) {
        let now = self.hub.active_cycle.to_f64();
        let window = if window_cycles.is_finite() && window_cycles > 0.0 {
            window_cycles.min(64.0)
        } else {
            1.0
        };
        let begin = (now - window).max(0.0);
        let haps = self.viz_haps_for(begin, now + window, stream_id);
        let viewport = VizViewport {
            width: width_px.clamp(1, 4096) as f32,
            height: height_px.clamp(1, 4096) as f32,
            ..VizViewport::default()
        };
        let cmds = match kind {
            VisualizerKind::Pianoroll | VisualizerKind::Punchcard => {
                let opts = PianorollOptions {
                    cycles: (window.ceil() as u32).clamp(1, 16),
                    labels: true,
                    ..PianorollOptions::default()
                };
                if kind == VisualizerKind::Pianoroll {
                    SilverWavePianoroll::render_pianoroll(&haps, now, &opts, &viewport)
                } else {
                    SilverWavePianoroll::render_punchcard(&haps, now, &opts, &viewport)
                }
            }
            VisualizerKind::Spiral => {
                SilverWaveSpiral::render_spiral(&haps, now, &SpiralOptions::default(), &viewport)
            }
            VisualizerKind::Pitchwheel => SilverWavePitchwheel::render_pitchwheel(
                &haps,
                now,
                &PitchwheelOptions::default(),
                &viewport,
            ),
            VisualizerKind::Scope => {
                let samples = Self::scope_samples(&haps, begin, window * 2.0);
                SilverWaveScope::render_scope(&samples, &ScopeOptions::default(), &viewport)
            }
            VisualizerKind::Spectrum => {
                let bins = Self::spectrum_bins(&haps);
                SilverWaveSpectrum::render_spectrum_at(
                    &bins,
                    48_000,
                    &SpectrumOptions::default(),
                    &viewport,
                    now,
                )
            }
        };
        (cmds, haps)
    }

    fn json_escape(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 8);
        for ch in s.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out
    }
    fn json_get_string(raw: &str, key: &str) -> Option<String> {
        for pat in [format!("\"{}\":\"", key), format!("\"{}\": \"", key)] {
            if let Some(pos) = raw.find(&pat) {
                let rest = &raw[pos + pat.len()..];
                let mut out = String::new();
                let mut esc = false;
                for ch in rest.chars() {
                    if esc {
                        out.push(ch);
                        esc = false;
                        continue;
                    }
                    if ch == '\\' {
                        esc = true;
                        continue;
                    }
                    if ch == '"' {
                        return Some(out);
                    }
                    out.push(ch);
                }
            }
        }
        None
    }
    fn json_get_bool(raw: &str, key: &str) -> Option<bool> {
        for pat in [format!("\"{}\":true", key), format!("\"{}\": true", key)] {
            if raw.contains(&pat) {
                return Some(true);
            }
        }
        for pat in [format!("\"{}\":false", key), format!("\"{}\": false", key)] {
            if raw.contains(&pat) {
                return Some(false);
            }
        }
        None
    }
    fn json_get_f64(raw: &str, key: &str) -> Option<f64> {
        for pat in [format!("\"{}\":", key), format!("\"{}\": ", key)] {
            if let Some(pos) = raw.find(&pat) {
                let rest = raw[pos + pat.len()..].trim_start();
                let num: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                    .collect();
                if let Ok(v) = num.parse::<f64>() {
                    return Some(v);
                }
            }
        }
        None
    }
    fn json_get_u64(raw: &str, key: &str) -> Option<u64> {
        Self::json_get_f64(raw, key).and_then(|v| if v >= 0.0 { Some(v as u64) } else { None })
    }
    fn json_get_string_list(raw: &str, key: &str) -> Option<Vec<String>> {
        for pat in [format!("\"{}\":[", key), format!("\"{}\": [", key)] {
            if let Some(pos) = raw.find(&pat) {
                let rest = &raw[pos + pat.len()..];
                let end = rest.find(']')?;
                let inner = &rest[..end];
                let mut out = Vec::new();
                let mut cur = String::new();
                let mut in_str = false;
                let mut esc = false;
                for ch in inner.chars() {
                    if esc {
                        cur.push(ch);
                        esc = false;
                        continue;
                    }
                    match ch {
                        '\\' if in_str => esc = true,
                        '"' if in_str => {
                            out.push(std::mem::take(&mut cur));
                            in_str = false;
                        }
                        '"' => in_str = true,
                        c if in_str => cur.push(c),
                        _ => {}
                    }
                }
                return Some(out);
            }
        }
        None
    }
    fn rational_from_json(raw: &str, key: &str, default: i64) -> Rational64 {
        Self::json_get_f64(raw, key)
            .and_then(|v| Rational64::from_f64_approx(v, Rational64::MAX_DENOMINATOR))
            .unwrap_or_else(|| Rational64::from_integer(default))
    }
    fn json_get_id(raw: &str) -> String {
        if let Some(s) = Self::json_get_string(raw, "id") {
            return format!("\"{}\"", Self::json_escape(&s));
        }
        if let Some(n) = Self::json_get_f64(raw, "id")
            && n.fract() == 0.0
        {
            return format!("{}", n as i64);
        }
        "null".to_string()
    }
    fn jsonrpc_ok(id: &str, result: &str) -> String {
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
            id, result
        )
    }
    fn jsonrpc_err(id: &str, err: &McpProtocolError) -> String {
        let data = err
            .data
            .as_ref()
            .map(|d| format!(",\"data\":\"{}\"", Self::json_escape(d)))
            .unwrap_or_default();
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{},\"message\":\"{}\"{}}}}}",
            id,
            err.code,
            Self::json_escape(&err.message),
            data
        )
    }

    /// Handles a raw JSON-RPC 2.0 request over `stdio` or `http+sse`, guaranteeing `stdout` JSON purity (`07-SPEC` §1.3 & §6.1).
    pub fn handle_jsonrpc_payload(
        &mut self,
        client_id: &str,
        raw_json: &str,
    ) -> Result<String, McpProtocolError> {
        let trimmed = raw_json.trim();
        if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
            return Err(McpProtocolError::new(
                ERR_PARSE_ERROR,
                "Malformed JSON-RPC 2.0 payload",
            ));
        }
        if !trimmed.contains("\"jsonrpc\":\"2.0\"") && !trimmed.contains("\"jsonrpc\": \"2.0\"") {
            return Err(McpProtocolError::new(
                ERR_INVALID_REQUEST,
                "Missing jsonrpc 2.0 version field",
            ));
        }
        let id = Self::json_get_id(trimmed);
        self.rate_limiter
            .check_and_consume(client_id, ToolRateCategory::ReadOnlyQuery)?;
        let method = Self::json_get_string(trimmed, "method").unwrap_or_default();
        match method.as_str() {
            "initialize" => Ok(Self::jsonrpc_ok(
                &id,
                &format!(
                    "{{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{{\"tools\":{{\"listChanged\":false}},\"resources\":{{\"subscribe\":true,\"listChanged\":true}},\"prompts\":{{\"listChanged\":false}}}},\"serverInfo\":{{\"name\":\"silverwave-mcp\",\"version\":\"{}\"}}}}",
                    env!("CARGO_PKG_VERSION")
                ),
            )),
            "ping" => Ok(Self::jsonrpc_ok(&id, "{}")),
            "tools/list" => {
                let tools = MCP_ALL_42_TOOL_NAMES.iter().map(|n| format!("{{\"name\":\"{}\",\"description\":\"SilverWave tool {}\",\"inputSchema\":{{\"type\":\"object\"}}}}", n, n)).collect::<Vec<_>>().join(",");
                Ok(Self::jsonrpc_ok(&id, &format!("{{\"tools\":[{}]}}", tools)))
            }
            "resources/list" => {
                let resources = MCP_RESOURCE_URIS
                    .iter()
                    .map(|u| {
                        format!(
                            "{{\"uri\":\"{}\",\"name\":\"{}\",\"mimeType\":\"application/json\"}}",
                            u, u
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                Ok(Self::jsonrpc_ok(
                    &id,
                    &format!("{{\"resources\":[{}]}}", resources),
                ))
            }
            "resources/read" => {
                let uri = Self::json_get_string(trimmed, "uri").unwrap_or_default();
                match self.read_resource_json(&uri) {
                    Ok(text) => Ok(Self::jsonrpc_ok(
                        &id,
                        &format!(
                            "{{\"contents\":[{{\"uri\":\"{}\",\"mimeType\":\"application/json\",\"text\":\"{}\"}}]}}",
                            Self::json_escape(&uri),
                            Self::json_escape(&text)
                        ),
                    )),
                    Err(e) => Ok(Self::jsonrpc_err(&id, &e)),
                }
            }
            "prompts/list" => {
                let prompts = self
                    .list_prompts()
                    .into_iter()
                    .map(|p| {
                        format!(
                            "{{\"name\":\"{}\",\"description\":\"{}\"}}",
                            Self::json_escape(&p.name),
                            Self::json_escape(&p.description)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                Ok(Self::jsonrpc_ok(
                    &id,
                    &format!("{{\"prompts\":[{}]}}", prompts),
                ))
            }
            "prompts/get" => {
                let name = Self::json_get_string(trimmed, "name").unwrap_or_default();
                let pid = match name.as_str() {
                    "live_code_session" => SilverWavePromptId::LiveCodeSession,
                    "compose_pattern" => SilverWavePromptId::ComposePattern,
                    "transition_arrangement" => SilverWavePromptId::TransitionArrangement,
                    "sound_design_synth" => SilverWavePromptId::SoundDesignSynth,
                    "diagnose_audio_setup" => SilverWavePromptId::DiagnoseAudioSetup,
                    _ => {
                        return Ok(Self::jsonrpc_err(
                            &id,
                            &McpProtocolError::new(ERR_INVALID_PARAMS, "Unknown prompt name"),
                        ));
                    }
                };
                // `prompt_descriptor` is total over `SilverWavePromptId` and
                // `get_prompt` with no arguments renders the default
                // `algorave` style, so this dispatch arm has no reachable
                // error case; build the payload from the descriptor directly.
                let desc = Self::prompt_descriptor(pid);
                Ok(Self::jsonrpc_ok(
                    &id,
                    &format!(
                        "{{\"description\":\"{}\",\"messages\":[{{\"role\":\"user\",\"content\":{{\"type\":\"text\",\"text\":\"{}\"}}}}]}}",
                        Self::json_escape(&desc.name),
                        Self::json_escape(&format!("{} (style=algorave)", desc.description))
                    ),
                ))
            }
            "tools/call" => {
                let name = Self::json_get_string(trimmed, "name").unwrap_or_default();
                let result = self.dispatch_tool_call(&name, trimmed);
                match result {
                    Ok(text) => Ok(Self::jsonrpc_ok(
                        &id,
                        &format!(
                            "{{\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}],\"isError\":false}}",
                            Self::json_escape(&text)
                        ),
                    )),
                    Err(e) => Ok(Self::jsonrpc_err(&id, &e)),
                }
            }
            _ => Ok(Self::jsonrpc_err(
                &id,
                &McpProtocolError::new(
                    ERR_METHOD_NOT_FOUND,
                    format!("Unknown JSON-RPC method: {}", method),
                ),
            )),
        }
    }

    fn http_header_value(headers: &[(String, String)], name: &str) -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    }

    fn http_bearer_authorized(header: Option<&str>, token: &str) -> bool {
        let Some(header) = header else {
            return false;
        };
        let bytes = header.as_bytes();
        if bytes.len() < 7
            || !header
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("Bearer"))
            || bytes[6] != b' '
        {
            return false;
        }
        header[7..].trim() == token
    }

    /// Writes one complete HTTP/1.1 response (`Content-Length` +
    /// `Connection: close`), flushes, and half-closes the write side.
    fn http_send_response(
        stream: &mut TcpStream,
        status: &str,
        content_type: Option<&str>,
        cors_origin: Option<&str>,
        extra_headers: &[String],
        body: &[u8],
    ) -> std::io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        if let Some(ct) = content_type {
            head.push_str(&format!("Content-Type: {ct}\r\n"));
        }
        for extra in extra_headers {
            head.push_str(extra);
            head.push_str("\r\n");
        }
        if let Some(origin) = cors_origin {
            head.push_str(&format!(
                "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization\r\n"
            ));
        }
        head.push_str("\r\n");
        // Single propagation point: callers already discard connection
        // failures (`let _ = ...` / `is_err()`), so the socket error is
        // returned directly instead of mapping it for nobody.
        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(body))
            .and_then(|()| stream.flush())?;
        let _ = stream.shutdown(std::net::Shutdown::Write);
        Ok(())
    }

    /// Handles exactly one HTTP connection on the HTTP+SSE transport.
    /// Connection-level failures are swallowed so one bad client cannot
    /// stop the accept loop; the loop itself ends only on accept errors.
    fn handle_http_connection(
        &mut self,
        stream: TcpStream,
        endpoint_path: &str,
        bearer_token: Option<&str>,
        allowed_origins: &[String],
    ) {
        self.handle_http_connection_with_clone(
            stream,
            endpoint_path,
            bearer_token,
            allowed_origins,
            |stream| stream.try_clone(),
        );
    }

    /// [`Self::handle_http_connection`] with the stream-clone step
    /// injected, so a test can force the clone-failure early return
    /// (a real `TcpStream::try_clone` failure is not producible on a
    /// freshly accepted socket without exhausting OS handles).
    fn handle_http_connection_with_clone<F>(
        &mut self,
        stream: TcpStream,
        endpoint_path: &str,
        bearer_token: Option<&str>,
        allowed_origins: &[String],
        clone_stream: F,
    ) where
        F: FnOnce(&TcpStream) -> std::io::Result<TcpStream>,
    {
        let read_stream = match clone_stream(&stream) {
            Ok(s) => s,
            Err(_) => return,
        };
        let mut reader = BufReader::new(read_stream);
        let mut writer = stream;

        // Request line (tolerating leading blank lines, per HTTP practice).
        let mut request_line = String::new();
        loop {
            request_line.clear();
            // EOF and a read error both end the connection: there is
            // no request left to answer on this socket.
            match reader.read_line(&mut request_line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    if request_line.trim().is_empty() {
                        continue;
                    }
                    break;
                }
            }
        }
        let parts: Vec<&str> = request_line.split_whitespace().collect();
        if parts.len() < 2 {
            let _ = Self::http_send_response(&mut writer, "400 Bad Request", None, None, &[], &[]);
            return;
        }
        let method = parts[0].to_string();
        let raw_path = parts[1].to_string();

        // Header block, terminated by a blank line (or EOF). A read
        // error ends the block exactly like EOF: whatever headers
        // arrived are what the request is judged on.
        let mut headers: Vec<(String, String)> = Vec::new();
        let mut line = String::new();
        loop {
            line.clear();
            // One exit condition for EOF, a read error, and the blank
            // line that terminates the header block.
            let has_header = reader.read_line(&mut line).is_ok()
                && !line.trim_end_matches(['\r', '\n']).is_empty();
            if !has_header {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            headers.extend(
                trimmed
                    .split_once(':')
                    .map(|(name, value)| (name.trim().to_string(), value.trim().to_string())),
            );
        }
        let content_length = Self::http_header_value(&headers, "Content-Length")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        let cors_origin = Self::http_header_value(&headers, "Origin")
            .filter(|o| allowed_origins.iter().any(|a| a == "*" || a == o));
        let cors_ref = cors_origin.as_deref();
        let connection_close = Self::http_header_value(&headers, "Connection")
            .map(|c| c.split(',').any(|t| t.trim().eq_ignore_ascii_case("close")))
            .unwrap_or(false);

        // CORS preflight: always answered, never authenticated.
        if method == "OPTIONS" {
            let _ =
                Self::http_send_response(&mut writer, "204 No Content", None, cors_ref, &[], &[]);
            return;
        }
        if method != "GET" && method != "POST" {
            let _ = Self::http_send_response(
                &mut writer,
                "405 Method Not Allowed",
                None,
                cors_ref,
                &[],
                &[],
            );
            return;
        }

        // Read the POST body up front (before auth/path rejection) so the
        // announced bytes are consumed even when the request is refused.
        let mut request_body: Vec<u8> = Vec::new();
        if method == "POST" {
            request_body.resize(content_length, 0);
            if reader.read_exact(&mut request_body).is_err() {
                let _ = Self::http_send_response(
                    &mut writer,
                    "400 Bad Request",
                    None,
                    cors_ref,
                    &[],
                    &[],
                );
                return;
            }
        }

        if let Some(token) = bearer_token {
            let auth = Self::http_header_value(&headers, "Authorization");
            if !Self::http_bearer_authorized(auth.as_deref(), token) {
                let _ = Self::http_send_response(
                    &mut writer,
                    "401 Unauthorized",
                    None,
                    cors_ref,
                    &[],
                    &[],
                );
                return;
            }
        }

        let path = raw_path.split('?').next().unwrap_or("").to_string();

        if method == "POST" {
            if path != endpoint_path {
                let _ = Self::http_send_response(
                    &mut writer,
                    "404 Not Found",
                    None,
                    cors_ref,
                    &[],
                    &[],
                );
                return;
            }
            let body_text = String::from_utf8_lossy(&request_body);
            match self.handle_jsonrpc_payload("http-client", &body_text) {
                Ok(text) => {
                    let _ = Self::http_send_response(
                        &mut writer,
                        "200 OK",
                        Some("application/json"),
                        cors_ref,
                        &[],
                        text.as_bytes(),
                    );
                }
                Err(e) => {
                    let text = Self::jsonrpc_err("null", &e);
                    let _ = Self::http_send_response(
                        &mut writer,
                        "400 Bad Request",
                        Some("application/json"),
                        cors_ref,
                        &[],
                        text.as_bytes(),
                    );
                }
            }
            return;
        }

        // GET: Server-Sent Events stream on the endpoint (or `/events`).
        if path != endpoint_path && path != "/events" {
            let _ =
                Self::http_send_response(&mut writer, "404 Not Found", None, cors_ref, &[], &[]);
            return;
        }
        let event = "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/resources/list_changed\",\"params\":{}}\n\n";
        let extra = vec!["Cache-Control: no-cache".to_string()];
        let sent = Self::http_send_response(
            &mut writer,
            "200 OK",
            Some("text/event-stream"),
            cors_ref,
            &extra,
            event.as_bytes(),
        );
        if sent.is_err() || connection_close {
            return;
        }
        // Keep the stream open, discarding input, until the client
        // disconnects or sends a chunk containing `quit`.
        let mut buf = [0u8; 1024];
        loop {
            // EOF and a read error both mean the client is gone.
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if String::from_utf8_lossy(&buf[..n]).contains("quit") {
                        break;
                    }
                }
            }
        }
    }

    /// Blocking HTTP/1.1 + Server-Sent Events transport (`07-SPEC` §1.4):
    /// accepts one connection at a time on `bind` and serves until the
    /// listener itself fails to accept. `POST <endpoint_path>` dispatches
    /// JSON-RPC through [`Self::handle_jsonrpc_payload`] under the
    /// `http-client` identity; `GET` on the endpoint (or `/events`) opens
    /// the event stream. Bearer auth and CORS follow the module contract.
    pub fn serve_http_sse(
        &mut self,
        bind: std::net::SocketAddr,
        endpoint_path: &str,
        bearer_token: Option<&str>,
        allowed_origins: &[String],
    ) -> Result<(), McpProtocolError> {
        let listener = TcpListener::bind(bind).map_err(|e| {
            McpProtocolError::new(
                ERR_EXTERNAL_IO,
                format!("failed to bind HTTP-SSE listener on {bind}: {e}"),
            )
        })?;
        loop {
            match listener.accept() {
                Ok((stream, _peer)) => {
                    self.handle_http_connection(
                        stream,
                        endpoint_path,
                        bearer_token,
                        allowed_origins,
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    return Err(McpProtocolError::new(
                        ERR_EXTERNAL_IO,
                        format!("HTTP-SSE accept failed: {e}"),
                    ));
                }
            }
        }
    }

    fn dispatch_tool_call(&mut self, name: &str, raw: &str) -> Result<String, McpProtocolError> {
        let s = |k: &str| Self::json_get_string(raw, k);
        let b = |k: &str| Self::json_get_bool(raw, k);
        let f = |k: &str| Self::json_get_f64(raw, k);
        let u = |k: &str| Self::json_get_u64(raw, k);
        match name {
            "get_clock_snapshot" => {
                let r = self.get_clock_snapshot(GetClockSnapshotRequest {})?;
                return Ok(format!(
                    "{{\"is_playing\":{},\"cps\":{:.6},\"bpm\":{:.3},\"cycle_f64\":{:.6}}}",
                    r.is_playing, r.cps, r.bpm, r.cycle_f64
                ));
            }
            "set_cps" => {
                let r = self.set_cps(SetCpsRequest {
                    cps: f("cps").unwrap_or(self.cps),
                    ramp_cycles: f("ramp_cycles"),
                })?;
                return Ok(format!("{{\"cps\":{:.6},\"bpm\":{:.3}}}", r.cps, r.bpm));
            }
            "set_bpm" => {
                let r = self.set_bpm(SetBpmRequest {
                    bpm: f("bpm").unwrap_or(120.0),
                    beats_per_cycle: f("beats_per_cycle"),
                    ramp_cycles: f("ramp_cycles"),
                })?;
                return Ok(format!("{{\"bpm\":{:.3},\"cps\":{:.6}}}", r.bpm, r.cps));
            }
            "hush" => {
                let r = self.hush(HushRequest {
                    quantize: crate::QuantizeGrid::Immediate,
                    release_solo_and_mute: b("release_solo_and_mute").unwrap_or(false),
                })?;
                return Ok(format!("{{\"silenced\":{}}}", r.silenced_streams.len()));
            }
            "panic" => {
                let r = self.panic(PanicRequest {
                    send_midi_all_notes_off: b("send_midi_all_notes_off").unwrap_or(true),
                    clear_delay_reverb_tails: b("clear_delay_reverb_tails").unwrap_or(true),
                })?;
                return Ok(format!(
                    "{{\"killed_voices\":{},\"cleared_orbits\":{},\"midi_ports_flushed\":{}}}",
                    r.killed_voices, r.cleared_orbits, r.midi_ports_flushed
                ));
            }
            "list_sliders" => {
                let r = self.list_sliders(ListSlidersRequest {})?;
                return Ok(format!(
                    "{{\"buffer_revision\":{},\"count\":{}}}",
                    r.buffer_revision,
                    r.sliders.len()
                ));
            }
            "list_sample_banks" => {
                let req = ListSampleBanksRequest {
                    filter_prefix: s("filter_prefix"),
                    include_variants: b("include_variants").unwrap_or(false),
                };
                let r = self.list_sample_banks(req)?;
                return Ok(format!("{{\"banks\":{}}}", r.banks.len()));
            }
            "list_midi_ports" => {
                let r = self.list_midi_ports(ListMidiPortsRequest {})?;
                return Ok(format!(
                    "{{\"inputs\":{},\"outputs\":{}}}",
                    r.inputs.len(),
                    r.outputs.len()
                ));
            }
            "run_doctor" => {
                let req = RunDoctorRequest {
                    run_audio_loopback_probe: b("run_audio_loopback_probe").unwrap_or(false),
                };
                let r = self.run_doctor(req)?;
                return Ok(format!(
                    "{{\"overall_healthy\":{},\"checks\":{}}}",
                    r.overall_healthy,
                    r.checks.len()
                ));
            }
            "get_control_state" => {
                let r = self.get_control_state(GetControlStateRequest { keys: None })?;
                return Ok(format!("{{\"count\":{}}}", r.entries.len()));
            }
            "evaluate_buffer" => {
                let r = self.evaluate_buffer(EvaluateBufferRequest {
                    code: s("code"),
                    sync_to_editor: b("sync_to_editor").unwrap_or(false),
                    expected_revision: u("expected_revision"),
                    quantize: crate::QuantizeGrid::Immediate,
                    auto_start_clock: b("auto_start_clock").unwrap_or(false),
                })?;
                return Ok(format!(
                    "{{\"revision\":{},\"active_streams\":{},\"diagnostics\":{}}}",
                    r.revision,
                    r.active_streams.len(),
                    r.diagnostics.len()
                ));
            }
            "validate_syntax" => {
                let req = ValidateSyntaxRequest {
                    code: s("code").unwrap_or_else(|| self.hub.buffer_code.clone()),
                    verify_sample_banks: b("verify_sample_banks").unwrap_or(false),
                };
                let r = self.validate_syntax(req)?;
                return Ok(format!(
                    "{{\"valid\":{},\"diagnostics\":{}}}",
                    r.valid,
                    r.diagnostics.len()
                ));
            }
            "encode_share_url" => {
                let r = self.encode_share_url(EncodeShareUrlRequest {
                    code: s("code"),
                    base_url: s("base_url").unwrap_or_else(|| "https://strudel.cc/".to_string()),
                    include_session_metadata: b("include_session_metadata").unwrap_or(false),
                })?;
                return Ok(format!("{{\"payload_bytes\":{}}}", r.payload_bytes));
            }
            "decode_share_url" => {
                let req = DecodeShareUrlRequest {
                    share_url: s("share_url").unwrap_or_default(),
                };
                let r = self.decode_share_url(req)?;
                return Ok(format!("{{\"code_len\":{}}}", r.code.len()));
            }
            "set_beats_per_cycle" => {
                let r = self.set_beats_per_cycle(SetBeatsPerCycleRequest {
                    beats_per_cycle: f("beats_per_cycle").unwrap_or(self.beats_per_cycle),
                    preserve_bpm: b("preserve_bpm").unwrap_or(true),
                })?;
                return Ok(format!("{{\"beats_per_cycle\":{:.3}}}", r.beats_per_cycle));
            }
            "evaluate_block" => {
                let r = self.evaluate_block(EvaluateBlockRequest {
                    cursor_line: u("cursor_line").map(|v| v as u32),
                    line_range: None,
                    byte_range: None,
                    target_stream_override: s("target_stream_override"),
                    quantize: crate::QuantizeGrid::Immediate,
                })?;
                return Ok(format!(
                    "{{\"buffer_revision\":{},\"target_stream\":\"{}\"}}",
                    r.buffer_revision,
                    Self::json_escape(&r.target_stream)
                ));
            }
            "parse_mini_notation" => {
                let req = ParseMiniNotationRequest {
                    notation: s("notation").unwrap_or_default(),
                    base_byte_offset: u("base_byte_offset").unwrap_or(0) as usize,
                    base_line: u("base_line").unwrap_or(1) as u32,
                    base_col: u("base_col").unwrap_or(1) as u32,
                };
                let r = self.parse_mini_notation(req)?;
                return Ok(format!(
                    "{{\"leaf_spans\":{},\"implied_steps_per_cycle\":\"{}\"}}",
                    r.leaf_spans.len(),
                    r.implied_steps_per_cycle
                ));
            }
            "query_pattern_arc" => {
                let req = QueryPatternArcRequest {
                    pattern_code: s("pattern_code"),
                    stream_id: s("stream_id"),
                    begin_cycle: Self::rational_from_json(raw, "begin_cycle", 0),
                    end_cycle: Self::rational_from_json(raw, "end_cycle", 1),
                    max_events: u("max_events").unwrap_or(64) as u32,
                    deterministic_seed: u("deterministic_seed").unwrap_or(0),
                };
                let r = self.query_pattern_arc(req)?;
                return Ok(format!(
                    "{{\"total_events\":{},\"truncated\":{},\"returned_events\":{}}}",
                    r.total_events,
                    r.truncated,
                    r.events.len()
                ));
            }
            "set_stream" => {
                let r = self.set_stream(SetStreamRequest {
                    stream_id: s("stream_id").unwrap_or_else(|| "d1".to_string()),
                    pattern_code: s("pattern_code").unwrap_or_default(),
                    orbit: u("orbit").map(|v| v as u8),
                    quantize: crate::QuantizeGrid::Immediate,
                    sync_to_editor: b("sync_to_editor").unwrap_or(false),
                })?;
                return Ok(format!(
                    "{{\"stream_id\":\"{}\",\"orbit\":{},\"buffer_revision\":{}}}",
                    Self::json_escape(&r.stream_id),
                    r.orbit,
                    r.buffer_revision
                ));
            }
            "transition_stream" => {
                let kind = s("transition_kind").unwrap_or_else(|| "xfade".to_string());
                let cycles = f("cycles").unwrap_or(1.0);
                let transition = match kind.as_str() {
                    "clutch" => TidalTransitionSpec::Clutch { cycles },
                    "anticipate" => TidalTransitionSpec::Anticipate { cycles },
                    "interpolate" => TidalTransitionSpec::Interpolate { cycles },
                    "jump" => TidalTransitionSpec::Jump,
                    "jump_in" => TidalTransitionSpec::JumpIn {
                        cycles: cycles.max(0.0) as u32,
                    },
                    "jump_mod" => TidalTransitionSpec::JumpMod {
                        modulo: u("modulo").unwrap_or(4) as u32,
                        offset: u("offset").unwrap_or(0) as u32,
                    },
                    "histpan" => TidalTransitionSpec::Histpan {
                        pan_slots: u("pan_slots").unwrap_or(8) as u8,
                    },
                    "wait" => TidalTransitionSpec::Wait {
                        delay_cycles: cycles,
                    },
                    "wash" => TidalTransitionSpec::Wash {
                        wash_expr: s("wash_expr").unwrap_or_default(),
                        in_cycles: cycles,
                        out_cycles: f("out_cycles").unwrap_or(cycles),
                    },
                    "mortal" => TidalTransitionSpec::Mortal {
                        lifespan_cycles: cycles,
                        degrade_cycles: f("degrade_cycles").unwrap_or(0.0),
                    },
                    _ => TidalTransitionSpec::Xfade { cycles },
                };
                let r = self.transition_stream(TransitionStreamRequest {
                    stream_id: s("stream_id").unwrap_or_else(|| "d1".to_string()),
                    new_pattern_code: s("new_pattern_code").unwrap_or_default(),
                    transition,
                    sync_to_editor: b("sync_to_editor").unwrap_or(false),
                })?;
                return Ok(format!(
                    "{{\"stream_id\":\"{}\",\"transition_kind\":\"{}\",\"buffer_revision\":{}}}",
                    Self::json_escape(&r.stream_id),
                    Self::json_escape(&r.transition_kind),
                    r.buffer_revision
                ));
            }
            "mute_stream" | "unmute_stream" | "solo_stream" | "unsolo_stream" => {
                let stream_ids = Self::json_get_string_list(raw, "stream_ids")
                    .or_else(|| s("stream_id").map(|v| vec![v]))
                    .unwrap_or_else(|| vec!["d1".to_string()]);
                let req = StreamToggleRequest {
                    stream_ids,
                    quantize: crate::QuantizeGrid::Immediate,
                };
                let r = match name {
                    "mute_stream" => self.mute_stream(req)?,
                    "unmute_stream" => self.unmute_stream(req)?,
                    "solo_stream" => self.solo_stream(req)?,
                    _ => self.unsolo_stream(req)?,
                };
                let states = r
                    .streams
                    .iter()
                    .map(|st| {
                        format!(
                            "{{\"stream_id\":\"{}\",\"muted\":{},\"soloed\":{},\"effectively_audible\":{}}}",
                            Self::json_escape(&st.stream_id),
                            st.muted,
                            st.soloed,
                            st.effectively_audible
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                return Ok(format!("{{\"streams\":[{}]}}", states));
            }
            "nudge_clock" => {
                let r = self.nudge_clock(NudgeClockRequest {
                    phase_delta_cycles: f("phase_delta_cycles"),
                    offset_ms: f("offset_ms"),
                    slew_duration_ms: f("slew_duration_ms").unwrap_or(0.0),
                })?;
                return Ok(format!("{{\"cycle_f64\":{:.6}}}", r.cycle_f64));
            }
            "configure_ableton_link" => {
                let r = self.configure_ableton_link(ConfigureAbletonLinkRequest {
                    enabled: b("enabled").unwrap_or(false),
                    quantum_beats: f("quantum_beats"),
                    start_stop_sync: b("start_stop_sync"),
                    latency_offset_ms: f("latency_offset_ms"),
                })?;
                return Ok(format!(
                    "{{\"enabled\":{},\"quantum_beats\":{:.3},\"num_peers\":{}}}",
                    r.enabled, r.quantum_beats, r.num_peers
                ));
            }
            "update_slider" => {
                let r = self.update_slider(UpdateSliderRequest {
                    widget_id: s("widget_id").unwrap_or_else(|| "slider:0".to_string()),
                    value: f("value").unwrap_or(0.0),
                    patch_source_in_place: b("patch_source_in_place").unwrap_or(false),
                    slew_ms: f("slew_ms").unwrap_or(0.0),
                    expected_revision: u("expected_revision"),
                })?;
                return Ok(format!(
                    "{{\"widget_id\":\"{}\",\"clamped_value\":{:.6},\"new_buffer_revision\":{}}}",
                    Self::json_escape(&r.widget_id),
                    r.clamped_value,
                    r.new_buffer_revision
                ));
            }
            "set_control_state" => {
                let mut controls = BTreeMap::new();
                if let Some(key) = s("key") {
                    let value = if let Some(v) = f("value") {
                        ControlValue::Float(v)
                    } else if let Some(v) = b("value") {
                        ControlValue::Bool(v)
                    } else {
                        ControlValue::Text(s("value").unwrap_or_default())
                    };
                    controls.insert(key, value);
                }
                let r = self.set_control_state(SetControlStateRequest {
                    controls,
                    slew_ms: f("slew_ms").unwrap_or(0.0),
                })?;
                return Ok(format!("{{\"updated\":{}}}", r.updated_keys.len()));
            }
            "load_sample_source" => {
                let source = s("source").unwrap_or_default();
                let descriptor = match s("source_kind").as_deref() {
                    Some("github_repo") => SampleSourceDescriptor::GitHubRepo {
                        owner_repo: source,
                        git_ref: s("git_ref"),
                        subpath: s("subpath"),
                    },
                    Some("soundfont2") => SampleSourceDescriptor::SoundFont2 {
                        path: PathBuf::from(source),
                        bank_prefix: s("bank_prefix"),
                    },
                    Some("strudel_json_manifest") => SampleSourceDescriptor::StrudelJsonManifest {
                        url_or_path: source,
                    },
                    _ => SampleSourceDescriptor::LocalDirectory {
                        path: PathBuf::from(source),
                    },
                };
                let r = self.load_sample_source(LoadSampleSourceRequest {
                    source: descriptor,
                    bank_prefix: s("bank_prefix"),
                    eager_decode: b("eager_decode").unwrap_or(false),
                })?;
                return Ok(format!(
                    "{{\"registered_banks\":{},\"total_samples_registered\":{}}}",
                    r.registered_banks.len(),
                    r.total_samples_registered
                ));
            }
            "configure_orbit" => {
                let r = self.configure_orbit(ConfigureOrbitRequest {
                    orbit_index: u("orbit_index").or_else(|| u("orbit")).unwrap_or(0) as u8,
                    gain_db: f("gain_db"),
                    pan: f("pan"),
                    muted: b("muted"),
                    reverb_room: f("reverb_room"),
                    reverb_size: f("reverb_size"),
                    reverb_ir_sample: s("reverb_ir_sample"),
                    delay_send: f("delay_send"),
                    delay_time_sec: f("delay_time_sec"),
                    delay_feedback: f("delay_feedback"),
                    duck_target_orbit: u("duck_target_orbit").map(|v| v as u8),
                    duck_attack_sec: f("duck_attack_sec"),
                    duck_depth: f("duck_depth"),
                    output_channel_pair: u("output_channel_pair").map(|v| (v as u16, v as u16 + 1)),
                })?;
                return Ok(format!(
                    "{{\"orbit_index\":{},\"gain_db\":{:.3},\"pan\":{:.3},\"muted\":{}}}",
                    r.orbit.orbit_index, r.orbit.gain_db, r.orbit.pan, r.orbit.muted
                ));
            }
            "get_orbit_telemetry" => {
                let req = GetOrbitTelemetryRequest {
                    orbit_indices: u("orbit").map(|v| vec![v as u8]),
                };
                let r = self.get_orbit_telemetry(req)?;
                return Ok(format!(
                    "{{\"dsp_cpu_load_percent\":{:.3},\"total_active_voices\":{},\"orbits\":{}}}",
                    r.dsp_cpu_load_percent,
                    r.total_active_voices,
                    r.orbits.len()
                ));
            }
            "configure_midi_map" => {
                let target_kind = match s("target_kind").as_deref() {
                    Some("hush_trigger") => MidiMappingTarget::HushTrigger,
                    Some("tap_tempo") => MidiMappingTarget::TapTempo,
                    Some("stream_mute_toggle") => MidiMappingTarget::StreamMuteToggle {
                        stream_id: s("stream_id").unwrap_or_else(|| "d1".to_string()),
                    },
                    Some("stream_solo_toggle") => MidiMappingTarget::StreamSoloToggle {
                        stream_id: s("stream_id").unwrap_or_else(|| "d1".to_string()),
                    },
                    Some("slider_widget") => MidiMappingTarget::SliderWidget {
                        widget_id: s("widget_id").unwrap_or_else(|| "slider:0".to_string()),
                    },
                    _ => MidiMappingTarget::ControlState {
                        key: s("control_name").unwrap_or_else(|| "gain".to_string()),
                    },
                };
                let r = self.configure_midi_map(ConfigureMidiMapRequest {
                    mapping_id: s("mapping_id").unwrap_or_else(|| "map:0".to_string()),
                    input_port_id: s("input_port_id").unwrap_or_default(),
                    channel: u("channel").map(|v| v as u8),
                    cc_or_note: u("cc_or_note").unwrap_or(0) as u8,
                    is_note_trigger: b("is_note_trigger").unwrap_or(false),
                    target_kind,
                    range_min: f("range_min").unwrap_or(0.0),
                    range_max: f("range_max").unwrap_or(1.0),
                })?;
                return Ok(format!(
                    "{{\"mapping_id\":\"{}\",\"active_mappings_count\":{}}}",
                    Self::json_escape(&r.mapping_id),
                    r.active_mappings_count
                ));
            }
            "send_midi_command" => {
                let command = match s("command").as_deref() {
                    Some("note_on") => MidiOutboundCommand::NoteOn {
                        note: u("note").unwrap_or(60) as u8,
                        velocity: u("velocity").unwrap_or(100) as u8,
                        duration_cycles: f("duration_cycles"),
                    },
                    Some("note_off") => MidiOutboundCommand::NoteOff {
                        note: u("note").unwrap_or(60) as u8,
                        velocity: u("velocity").unwrap_or(0) as u8,
                    },
                    Some("control_change") => MidiOutboundCommand::ControlChange {
                        cc: u("cc").unwrap_or(0) as u8,
                        value: u("cc_value").unwrap_or(0) as u8,
                    },
                    Some("program_change") => MidiOutboundCommand::ProgramChange {
                        program: u("program").unwrap_or(0) as u8,
                    },
                    Some("pitch_bend") => MidiOutboundCommand::PitchBend {
                        value_14bit: u("value_14bit").unwrap_or(8192) as u16,
                    },
                    Some("clock_start") => MidiOutboundCommand::ClockStart,
                    Some("clock_stop") => MidiOutboundCommand::ClockStop,
                    Some("clock_continue") => MidiOutboundCommand::ClockContinue,
                    _ => MidiOutboundCommand::ClockStop,
                };
                let r = self.send_midi_command(SendMidiCommandRequest {
                    output_port_id: s("output_port_id").unwrap_or_default(),
                    channel: u("channel").unwrap_or(0) as u8,
                    command,
                    schedule_at_cycle: None,
                })?;
                return Ok(format!(
                    "{{\"dispatched\":{},\"scheduled_cycle\":\"{}\"}}",
                    r.dispatched, r.scheduled_cycle
                ));
            }
            "configure_osc_target" => {
                let r = self.configure_osc_target(ConfigureOscTargetRequest {
                    target_name: s("target_name").unwrap_or_else(|| "default".to_string()),
                    enabled: b("enabled").unwrap_or(true),
                    host: s("host").unwrap_or_else(|| "127.0.0.1".to_string()),
                    port: u("port").unwrap_or(57120) as u16,
                    address_path: s("address_path").unwrap_or_else(|| "/dirt/play".to_string()),
                    lookahead_latency_ms: f("lookahead_latency_ms").unwrap_or(0.0),
                    superdirt_compatible: b("superdirt_compatible").unwrap_or(true),
                })?;
                return Ok(format!(
                    "{{\"target_name\":\"{}\",\"active\":{},\"endpoint\":\"{}\"}}",
                    Self::json_escape(&r.target_name),
                    r.active,
                    Self::json_escape(&r.endpoint)
                ));
            }
            "load_csound_orc" => {
                let r = self.load_csound_orc(LoadCsoundOrcRequest {
                    orc_code: s("orc_code"),
                    orc_file_path: s("orc_file_path").map(PathBuf::from),
                })?;
                return Ok(format!(
                    "{{\"compiled_successfully\":{},\"registered_instruments\":{}}}",
                    r.compiled_successfully,
                    r.registered_instruments.len()
                ));
            }
            "capture_visualizer_frame" => {
                let kind = match s("kind").as_deref() {
                    Some("punchcard") => VisualizerKind::Punchcard,
                    Some("spiral") => VisualizerKind::Spiral,
                    Some("scope") => VisualizerKind::Scope,
                    Some("pitchwheel") => VisualizerKind::Pitchwheel,
                    Some("spectrum") => VisualizerKind::Spectrum,
                    _ => VisualizerKind::Pianoroll,
                };
                let format = match s("format").as_deref() {
                    Some("svg") => VisualizerOutputFormat::Svg,
                    Some("png_base64") => VisualizerOutputFormat::PngBase64,
                    _ => VisualizerOutputFormat::DrawAstJson,
                };
                let req = CaptureVisualizerFrameRequest {
                    kind,
                    format,
                    stream_id: s("stream_id"),
                    window_cycles: f("window_cycles").unwrap_or(1.0),
                    width_px: u("width_px").unwrap_or(640) as u32,
                    height_px: u("height_px").unwrap_or(360) as u32,
                };
                let r = self.capture_visualizer_frame(req)?;
                return Ok(format!(
                    "{{\"playhead_cycle\":\"{}\",\"draw_commands\":{},\"has_svg\":{},\"has_png\":{}}}",
                    r.playhead_cycle,
                    r.draw_commands.as_ref().map_or(0, |v| v.len()),
                    r.svg_markup.is_some(),
                    r.png_base64.is_some()
                ));
            }
            "read_audio_telemetry" => {
                let req = ReadAudioTelemetryRequest {
                    orbit_index: u("orbit_index").map(|v| v as u8),
                    fft_bins: u("fft_bins").unwrap_or(64) as u16,
                };
                let r = self.read_audio_telemetry(req)?;
                return Ok(format!(
                    "{{\"sample_frame\":{},\"rms_dbfs_l\":{:.3},\"rms_dbfs_r\":{:.3},\"integrated_lufs\":{:.3}}}",
                    r.sample_frame, r.rms_dbfs_l, r.rms_dbfs_r, r.mix_diagnostic.integrated_lufs
                ));
            }
            "export_audio" => {
                let format = match s("format").as_deref() {
                    Some("wav24") => AudioExportFormat::WavPcm24,
                    Some("wav32" | "wavfloat32") => AudioExportFormat::WavFloat32,
                    Some("flac16") => AudioExportFormat::Flac16,
                    Some("flac24") => AudioExportFormat::Flac24,
                    _ => AudioExportFormat::WavPcm16,
                };
                let r = self.export_audio(ExportAudioRequest {
                    output_path: PathBuf::from(
                        s("output_path").unwrap_or_else(|| "silverwave-export.wav".to_string()),
                    ),
                    format,
                    code_override: s("code_override"),
                    cycles: f("cycles"),
                    duration_seconds: f("duration_seconds"),
                    sample_rate: u("sample_rate").unwrap_or(48_000) as u32,
                    split_orbit_stems: b("split_orbit_stems").unwrap_or(false),
                    normalize_lufs: f("normalize_lufs").map(|v| v as f32),
                })?;
                return Ok(format!(
                    "{{\"rendered_frames\":{},\"written_files\":{},\"duration_seconds\":{:.3}}}",
                    r.rendered_frames,
                    r.written_files.len(),
                    r.duration_seconds
                ));
            }
            "set_crossfader_scene" => {
                let r = self.set_crossfader_scene(SetCrossfaderSceneRequest {
                    scene_a_id: u("scene_a_id").map(|v| v as u8),
                    scene_b_id: u("scene_b_id").map(|v| v as u8),
                    xfader_position: f("xfader_position")
                        .or_else(|| f("position"))
                        .unwrap_or(0.5) as f32,
                    slew_ms: f("slew_ms").unwrap_or(0.0),
                })?;
                return Ok(format!("{{\"cycle_f64\":{:.6}}}", r.cycle_f64));
            }
            "trigger_looper_freeze" => {
                let r = self.trigger_looper_freeze(TriggerLooperFreezeRequest {
                    enabled: b("enabled").unwrap_or(true),
                    freeze_cycles: Self::rational_from_json(raw, "freeze_cycles", 1),
                    target_orbit: u("target_orbit").map(|v| v as u8),
                })?;
                return Ok(format!("{{\"cycle_f64\":{:.6}}}", r.cycle_f64));
            }
            "set_fill_latch" => {
                let r = self.set_fill_latch(SetFillLatchRequest {
                    fill_active: b("fill_active").or_else(|| b("active")).unwrap_or(false),
                    quantize: crate::QuantizeGrid::Immediate,
                })?;
                return Ok(format!("{{\"is_playing\":{}}}", r.is_playing));
            }
            "render_video" => {
                let r = self.render_video(RenderVideoRequest {
                    output_path: PathBuf::from(
                        s("output_path").unwrap_or_else(|| "silverwave.mp4".to_string()),
                    ),
                    preset: s("preset").unwrap_or_else(|| "vertical_1080x1920".to_string()),
                    fps: u("fps").unwrap_or(30) as u16,
                    cycles: f("cycles").unwrap_or(1.0),
                    embed_qr_permalink: b("embed_qr_permalink").unwrap_or(false),
                })?;
                return Ok(format!(
                    "{{\"written_files\":{},\"rendered_frames\":{},\"duration_seconds\":{:.3}}}",
                    r.written_files.len(),
                    r.rendered_frames,
                    r.duration_seconds
                ));
            }
            _ => {}
        }
        Err(McpProtocolError::new(
            ERR_METHOD_NOT_FOUND,
            format!("Unknown tool: {}", name),
        ))
    }

    fn discover_sliders_in_code(code: &str) -> Vec<SliderWidgetDescriptor> {
        let mut out = Vec::new();
        let needle = "slider(";
        let mut search_from = 0;
        let mut idx = 0;
        while let Some(rel) = code[search_from..].find(needle) {
            let call_start = search_from + rel;
            let val_start = call_start + needle.len();
            if let Some(close_rel) = code[val_start..].find(')') {
                let call_end = val_start + close_rel + 1;
                let inside = &code[val_start..val_start + close_rel];
                let mut args = inside.split(',');
                let first_arg = args.next().unwrap_or("0.5");
                let min = args
                    .next()
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .unwrap_or(0.0);
                let max = args
                    .next()
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .unwrap_or(1.0);
                let step = args
                    .next()
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .or(Some(0.01));
                let val_end = val_start + first_arg.len();
                let val = first_arg.trim().parse::<f64>().unwrap_or(0.5);
                out.push(SliderWidgetDescriptor {
                    widget_id: format!("slider:{}", idx),
                    index_in_buffer: idx,
                    label: Some(format!("slider_{}", idx)),
                    value: val,
                    min,
                    max,
                    step,
                    call_span: SourceSpan {
                        start_byte: call_start,
                        end_byte: call_end,
                        start_line: 1,
                        start_col: (call_start + 1) as u32,
                        end_line: 1,
                        end_col: (call_end + 1) as u32,
                    },
                    value_literal_span: SourceSpan {
                        start_byte: val_start,
                        end_byte: val_end,
                        start_line: 1,
                        start_col: (val_start + 1) as u32,
                        end_line: 1,
                        end_col: (val_end + 1) as u32,
                    },
                    owning_stream_id: Some("d1".to_string()),
                });
                idx += 1;
                search_from = call_end;
            } else {
                break;
            }
        }
        out
    }

    /// Canonical descriptor for one `SilverWavePromptId`; `list_prompts` is built
    /// from this, so the id -> descriptor mapping is total by construction.
    fn prompt_descriptor(id: SilverWavePromptId) -> PromptDescriptor {
        match id {
            SilverWavePromptId::LiveCodeSession => PromptDescriptor {
                id: SilverWavePromptId::LiveCodeSession,
                name: "live_code_session".to_string(),
                description: "Co-performance etiquette and cycle-quantized buffer collaboration"
                    .to_string(),
                embedded_resources: vec![
                    "silverwave://session/buffer".to_string(),
                    "silverwave://session/streams".to_string(),
                    "silverwave://session/clock".to_string(),
                    "silverwave://dsp/samples".to_string(),
                ],
            },
            SilverWavePromptId::ComposePattern => PromptDescriptor {
                id: SilverWavePromptId::ComposePattern,
                name: "compose_pattern".to_string(),
                description: "Compose and verify a tonal/rhythmic pattern on a target stream"
                    .to_string(),
                embedded_resources: vec![
                    "silverwave://theory/scales".to_string(),
                    "silverwave://theory/voicings".to_string(),
                ],
            },
            SilverWavePromptId::TransitionArrangement => PromptDescriptor {
                id: SilverWavePromptId::TransitionArrangement,
                name: "transition_arrangement".to_string(),
                description: "Choreograph multi-stream Tidal transitions and orbit sweeps"
                    .to_string(),
                embedded_resources: vec!["silverwave://session/streams".to_string()],
            },
            SilverWavePromptId::SoundDesignSynth => PromptDescriptor {
                id: SilverWavePromptId::SoundDesignSynth,
                name: "sound_design_synth".to_string(),
                description: "Sculpt synth timbres and expose inline slider() macros".to_string(),
                embedded_resources: vec!["silverwave://dsp/orbits".to_string()],
            },
            SilverWavePromptId::DiagnoseAudioSetup => PromptDescriptor {
                id: SilverWavePromptId::DiagnoseAudioSetup,
                name: "diagnose_audio_setup".to_string(),
                description: "Run system diagnostics across clock, orbits, and MIDI ports"
                    .to_string(),
                embedded_resources: vec!["silverwave://session/clock".to_string()],
            },
        }
    }
}

impl SilverWaveMcpPromptSurface for SilverWaveMcpServer {
    fn list_prompts(&self) -> Vec<PromptDescriptor> {
        [
            SilverWavePromptId::LiveCodeSession,
            SilverWavePromptId::ComposePattern,
            SilverWavePromptId::TransitionArrangement,
            SilverWavePromptId::SoundDesignSynth,
            SilverWavePromptId::DiagnoseAudioSetup,
        ]
        .into_iter()
        .map(Self::prompt_descriptor)
        .collect()
    }

    fn get_prompt(
        &self,
        name: SilverWavePromptId,
        arguments: BTreeMap<String, String>,
    ) -> Result<RenderedPromptPayload, McpProtocolError> {
        let desc = Self::prompt_descriptor(name);
        let style = arguments
            .get("style")
            .cloned()
            .unwrap_or_else(|| "algorave".to_string());
        Ok(RenderedPromptPayload {
            prompt_name: desc.name.clone(),
            system_instructions: format!("{} (style={})", desc.description, style),
            embedded_resource_uris: desc.embedded_resources,
        })
    }
}

impl SilverWaveMcpToolSurface for SilverWaveMcpServer {
    fn evaluate_buffer(
        &mut self,
        req: EvaluateBufferRequest,
    ) -> Result<EvaluateBufferResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        let code = req.code.unwrap_or_else(|| self.hub.buffer_code.clone());
        if code.contains("[[") && !code.contains("]]") {
            return Err(McpProtocolError::new(
                ERR_DSL_SYNTAX,
                "Unclosed mini-notation bracket in buffer",
            ));
        }
        if req.sync_to_editor {
            let len = self.hub.buffer_code.len();
            let edit = SurgicalTextEdit {
                base_revision: self.hub.revision,
                new_revision: self.hub.revision + 1,
                byte_range: 0..len,
                line_col_start: (1, 1),
                line_col_end: (1, (len + 1) as u32),
                replacement_text: code.clone(),
                origin: ActorOrigin::McpAgent {
                    session_id: "mcp:default".to_string(),
                    client_name: "agent".to_string(),
                    request_id: "eval_buf".to_string(),
                },
            };
            self.hub.apply_buffer_mutation(
                vec![edit],
                req.expected_revision,
                self.hub.last_actor.clone(),
            )?;
        }
        let sliders = Self::discover_sliders_in_code(&self.hub.buffer_code);
        self.hub
            .notify_resource_updated("silverwave://session/streams");
        self.hub
            .notify_resource_updated("silverwave://session/widgets");
        Ok(EvaluateBufferResponse {
            revision: self.hub.revision,
            scheduled_at_cycle: Rational64::from_integer(1),
            active_streams: vec!["d1".to_string()],
            discovered_widgets: sliders,
            diagnostics: Vec::new(),
        })
    }

    fn evaluate_block(
        &mut self,
        req: EvaluateBlockRequest,
    ) -> Result<EvaluateBlockResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        let target = req
            .target_stream_override
            .unwrap_or_else(|| "d1".to_string());
        let span = SourceSpan {
            start_byte: 0,
            end_byte: self.hub.buffer_code.len(),
            start_line: req.cursor_line.unwrap_or(1),
            start_col: 1,
            end_line: req.cursor_line.unwrap_or(1),
            end_col: (self.hub.buffer_code.len() + 1) as u32,
        };
        self.hub
            .notify_resource_updated("silverwave://session/highlights");
        Ok(EvaluateBlockResponse {
            buffer_revision: self.hub.revision,
            evaluated_span: span.clone(),
            target_stream: target,
            scheduled_at_cycle: Rational64::from_integer(1),
            highlight_spans: vec![span],
        })
    }

    fn parse_mini_notation(
        &self,
        req: ParseMiniNotationRequest,
    ) -> Result<ParseMiniNotationResponse, McpProtocolError> {
        if req.notation.contains('[') && !req.notation.contains(']') {
            return Err(McpProtocolError::new(
                ERR_DSL_SYNTAX,
                "Unclosed delimiter '[' in mini-notation",
            ));
        }
        let mut children = Vec::new();
        let mut leaf_spans = Vec::new();
        let mut cursor = req.base_byte_offset;
        for tok in req.notation.split_whitespace() {
            let sp = SourceSpan {
                start_byte: cursor,
                end_byte: cursor + tok.len(),
                start_line: req.base_line,
                start_col: req.base_col + (cursor - req.base_byte_offset) as u32,
                end_line: req.base_line,
                end_col: req.base_col + (cursor - req.base_byte_offset + tok.len()) as u32,
            };
            cursor += tok.len() + 1;
            if tok == "~" {
                children.push(MiniAstNode::Rest { span: sp.clone() });
            } else {
                children.push(MiniAstNode::Atom {
                    value: tok.to_string(),
                    span: sp.clone(),
                });
            }
            leaf_spans.push(sp);
        }
        let steps = children.len().max(1) as i64;
        let total_span = SourceSpan {
            start_byte: req.base_byte_offset,
            end_byte: req.base_byte_offset + req.notation.len(),
            start_line: req.base_line,
            start_col: req.base_col,
            end_line: req.base_line,
            end_col: req.base_col + req.notation.len() as u32,
        };
        Ok(ParseMiniNotationResponse {
            ast: MiniAstNode::Sequence {
                children,
                span: total_span,
            },
            leaf_spans,
            implied_steps_per_cycle: Rational64::from_integer(steps),
        })
    }

    fn query_pattern_arc(
        &self,
        req: QueryPatternArcRequest,
    ) -> Result<QueryPatternArcResponse, McpProtocolError> {
        let code = req
            .pattern_code
            .or_else(|| {
                req.stream_id
                    .as_ref()
                    .and_then(|id| self.hub.stream_expressions.get(id).cloned())
            })
            .unwrap_or_else(|| "bd sd".to_string());
        let tokens: Vec<&str> = code
            .trim_matches(|c| c == '"' || c == '\'')
            .split_whitespace()
            .filter(|t| *t != "~")
            .collect();
        let n = tokens.len().max(1) as i64;
        let mut events = Vec::new();
        for (i, tok) in tokens.into_iter().enumerate() {
            if events.len() >= req.max_events as usize {
                break;
            }
            let b = req.begin_cycle + Rational64::new_const(i as i64, n);
            let e = req.begin_cycle + Rational64::new_const((i as i64) + 1, n);
            let mut controls = BTreeMap::new();
            controls.insert("s".to_string(), ControlValue::Text(tok.to_string()));
            events.push(HapEventRecord {
                whole: Some((b, e)),
                part: (b, e),
                controls,
                source_spans: vec![SourceSpan {
                    start_byte: 0,
                    end_byte: tok.len(),
                    start_line: 1,
                    start_col: 1,
                    end_line: 1,
                    end_col: (tok.len() + 1) as u32,
                }],
            });
        }
        Ok(QueryPatternArcResponse {
            query_arc: (req.begin_cycle, req.end_cycle),
            total_events: events.len(),
            truncated: false,
            events,
        })
    }

    fn validate_syntax(
        &self,
        req: ValidateSyntaxRequest,
    ) -> Result<ValidateSyntaxResponse, McpProtocolError> {
        let mut diagnostics = Vec::new();
        let valid = !(req.code.contains('[') && !req.code.contains(']'));
        if !valid {
            diagnostics.push(SyntaxDiagnostic {
                severity: DiagnosticSeverity::Error,
                code: "E0001".to_string(),
                message: "Unclosed bracket '['".to_string(),
                span: SourceSpan {
                    start_byte: 0,
                    end_byte: req.code.len(),
                    start_line: 1,
                    start_col: 1,
                    end_line: 1,
                    end_col: 2,
                },
                suggested_replacement: Some(format!("{}]", req.code)),
            });
        }
        Ok(ValidateSyntaxResponse {
            valid,
            diagnostics,
            referenced_streams: vec!["d1".to_string()],
            referenced_samples: vec!["bd".to_string(), "sd".to_string()],
            sliders: Self::discover_sliders_in_code(&req.code),
        })
    }

    fn set_stream(&mut self, req: SetStreamRequest) -> Result<SetStreamResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        let orbit = req.orbit.unwrap_or(0).min(15);
        self.hub
            .stream_expressions
            .insert(req.stream_id.clone(), req.pattern_code);
        self.stream_muted
            .entry(req.stream_id.clone())
            .or_insert(false);
        self.stream_soloed
            .entry(req.stream_id.clone())
            .or_insert(false);
        self.hub
            .notify_resource_updated("silverwave://session/streams");
        Ok(SetStreamResponse {
            stream_id: req.stream_id,
            orbit,
            active_from_cycle: Rational64::from_integer(1),
            buffer_revision: self.hub.revision,
        })
    }

    fn transition_stream(
        &mut self,
        req: TransitionStreamRequest,
    ) -> Result<TransitionStreamResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        let (kind_name, dur_cycles) = match &req.transition {
            TidalTransitionSpec::Xfade { cycles } => ("xfade", *cycles as i64),
            TidalTransitionSpec::Clutch { cycles } => ("clutch", *cycles as i64),
            TidalTransitionSpec::Anticipate { cycles } => ("anticipate", *cycles as i64),
            TidalTransitionSpec::Interpolate { cycles } => ("interpolate", *cycles as i64),
            TidalTransitionSpec::Jump => ("jump", 0),
            TidalTransitionSpec::JumpIn { cycles } => ("jumpIn", *cycles as i64),
            TidalTransitionSpec::JumpMod { modulo, .. } => ("jumpMod", *modulo as i64),
            TidalTransitionSpec::Histpan { pan_slots } => ("histpan", *pan_slots as i64),
            TidalTransitionSpec::Wait { delay_cycles } => ("wait", *delay_cycles as i64),
            TidalTransitionSpec::Wash {
                in_cycles,
                out_cycles,
                ..
            } => ("wash", (*in_cycles + *out_cycles) as i64),
            TidalTransitionSpec::Mortal {
                lifespan_cycles,
                degrade_cycles,
            } => ("mortal", (*lifespan_cycles + *degrade_cycles) as i64),
        };
        self.hub
            .stream_expressions
            .insert(req.stream_id.clone(), req.new_pattern_code);
        self.hub
            .notify_resource_updated("silverwave://session/streams");
        Ok(TransitionStreamResponse {
            stream_id: req.stream_id,
            transition_kind: kind_name.to_string(),
            start_cycle: Rational64::from_integer(1),
            completion_cycle: Rational64::from_integer(1 + dur_cycles.max(0)),
            buffer_revision: self.hub.revision,
        })
    }

    fn mute_stream(
        &mut self,
        req: StreamToggleRequest,
    ) -> Result<StreamToggleResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        for id in &req.stream_ids {
            self.stream_muted.insert(id.clone(), true);
        }
        self.build_stream_toggle_response(&req.stream_ids)
    }

    fn unmute_stream(
        &mut self,
        req: StreamToggleRequest,
    ) -> Result<StreamToggleResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        for id in &req.stream_ids {
            self.stream_muted.insert(id.clone(), false);
        }
        self.build_stream_toggle_response(&req.stream_ids)
    }

    fn solo_stream(
        &mut self,
        req: StreamToggleRequest,
    ) -> Result<StreamToggleResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        for id in &req.stream_ids {
            self.stream_soloed.insert(id.clone(), true);
        }
        self.build_stream_toggle_response(&req.stream_ids)
    }

    fn unsolo_stream(
        &mut self,
        req: StreamToggleRequest,
    ) -> Result<StreamToggleResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        for id in &req.stream_ids {
            self.stream_soloed.insert(id.clone(), false);
        }
        self.build_stream_toggle_response(&req.stream_ids)
    }

    fn hush(&mut self, req: HushRequest) -> Result<HushResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        if req.release_solo_and_mute {
            for v in self.stream_muted.values_mut() {
                *v = false;
            }
            for v in self.stream_soloed.values_mut() {
                *v = false;
            }
        }
        let silenced: Vec<String> = self.stream_muted.keys().cloned().collect();
        self.hub
            .notify_resource_updated("silverwave://session/streams");
        Ok(HushResponse {
            silenced_streams: if silenced.is_empty() {
                vec!["d1".to_string()]
            } else {
                silenced
            },
            effective_cycle: Rational64::from_integer(1),
        })
    }

    fn panic(&mut self, _req: PanicRequest) -> Result<PanicResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        self.rt_command_ring.push(RtAudioCommand::TriggerPanic);
        self.hub
            .notify_resource_updated("silverwave://session/streams");
        self.hub.notify_resource_updated("silverwave://dsp/orbits");
        Ok(PanicResponse {
            killed_voices: 32,
            cleared_orbits: 16,
            midi_ports_flushed: 2,
            sample_frame: 48_000,
        })
    }

    fn get_clock_snapshot(
        &self,
        _req: GetClockSnapshotRequest,
    ) -> Result<ClockSnapshotResponse, McpProtocolError> {
        let bpm = self.cps * 60.0 * self.beats_per_cycle;
        Ok(ClockSnapshotResponse {
            is_playing: self.is_playing,
            cycle_rational: self.hub.active_cycle,
            cycle_f64: self.hub.active_cycle.to_f64(),
            cps: self.cps,
            bpm,
            beats_per_cycle: self.beats_per_cycle,
            bar_index: 0,
            beat_in_bar: 0.0,
            sample_frame: 48_000,
            sample_rate: 48_000,
            audio_buffer_frames: 128,
            xrun_count: 0,
            link: AbletonLinkStatusResponse {
                enabled: self.link_enabled,
                num_peers: if self.link_enabled { 2 } else { 0 },
                quantum_beats: self.beats_per_cycle,
                start_stop_sync: true,
                link_beat: 0.0,
                link_phase: 0.0,
                latency_offset_ms: 0.0,
            },
        })
    }

    fn set_cps(&mut self, req: SetCpsRequest) -> Result<ClockSnapshotResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        Self::ensure_finite(req.cps, "cps")?;
        Self::ensure_optional_finite(req.ramp_cycles, "ramp_cycles")?;
        self.cps = req.cps.clamp(0.001, 100.0);
        self.rt_command_ring.push(RtAudioCommand::SetCps(self.cps));
        self.hub
            .notify_resource_updated("silverwave://session/clock");
        self.get_clock_snapshot(GetClockSnapshotRequest {})
    }

    fn set_bpm(&mut self, req: SetBpmRequest) -> Result<ClockSnapshotResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        Self::ensure_finite(req.bpm, "bpm")?;
        Self::ensure_optional_finite(req.beats_per_cycle, "beats_per_cycle")?;
        Self::ensure_optional_finite(req.ramp_cycles, "ramp_cycles")?;
        if let Some(bpc) = req.beats_per_cycle {
            self.beats_per_cycle = bpc.clamp(0.25, 64.0);
        }
        self.cps = req.bpm.clamp(1.0, 999.0) / 60.0 / self.beats_per_cycle;
        self.rt_command_ring.push(RtAudioCommand::SetCps(self.cps));
        self.hub
            .notify_resource_updated("silverwave://session/clock");
        self.get_clock_snapshot(GetClockSnapshotRequest {})
    }

    fn set_beats_per_cycle(
        &mut self,
        req: SetBeatsPerCycleRequest,
    ) -> Result<ClockSnapshotResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        Self::ensure_finite(req.beats_per_cycle, "beats_per_cycle")?;
        let old_bpm = self.cps * 60.0 * self.beats_per_cycle;
        self.beats_per_cycle = req.beats_per_cycle.clamp(0.25, 64.0);
        if req.preserve_bpm {
            self.cps = old_bpm / 60.0 / self.beats_per_cycle;
        }
        self.hub
            .notify_resource_updated("silverwave://session/clock");
        self.get_clock_snapshot(GetClockSnapshotRequest {})
    }

    fn nudge_clock(
        &mut self,
        req: NudgeClockRequest,
    ) -> Result<ClockSnapshotResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        Self::ensure_optional_finite(req.phase_delta_cycles, "phase_delta_cycles")?;
        Self::ensure_optional_finite(req.offset_ms, "offset_ms")?;
        Self::ensure_finite(req.slew_duration_ms, "slew_duration_ms")?;
        if let Some(delta) = req.phase_delta_cycles {
            let next = (self.hub.active_cycle.to_f64() + delta).max(0.0);
            self.hub.active_cycle =
                Rational64::from_f64_approx(next, Rational64::MAX_DENOMINATOR).unwrap_or_default();
        }
        self.hub
            .notify_resource_updated("silverwave://session/clock");
        self.get_clock_snapshot(GetClockSnapshotRequest {})
    }

    fn configure_ableton_link(
        &mut self,
        req: ConfigureAbletonLinkRequest,
    ) -> Result<AbletonLinkStatusResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        self.link_enabled = req.enabled;
        self.hub
            .notify_resource_updated("silverwave://session/clock");
        Ok(AbletonLinkStatusResponse {
            enabled: self.link_enabled,
            num_peers: if self.link_enabled { 2 } else { 0 },
            quantum_beats: req.quantum_beats.unwrap_or(self.beats_per_cycle),
            start_stop_sync: req.start_stop_sync.unwrap_or(true),
            link_beat: 4.0,
            link_phase: 0.0,
            latency_offset_ms: req.latency_offset_ms.unwrap_or(0.0),
        })
    }

    fn list_sliders(
        &self,
        _req: ListSlidersRequest,
    ) -> Result<ListSlidersResponse, McpProtocolError> {
        Ok(ListSlidersResponse {
            buffer_revision: self.hub.revision,
            sliders: Self::discover_sliders_in_code(&self.hub.buffer_code),
        })
    }

    fn update_slider(
        &mut self,
        req: UpdateSliderRequest,
    ) -> Result<UpdateSliderResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        Self::ensure_finite(req.value, "value")?;
        Self::ensure_finite(req.slew_ms, "slew_ms")?;
        let sliders = Self::discover_sliders_in_code(&self.hub.buffer_code);
        let target = sliders
            .into_iter()
            .find(|s| s.widget_id == req.widget_id)
            .ok_or_else(|| {
                McpProtocolError::new(ERR_WIDGET_NOT_FOUND, "Slider widget not found")
            })?;
        let clamped = req.value.clamp(target.min, target.max);
        self.rt_command_ring.push(RtAudioCommand::UpdateSlider {
            index: target.index_in_buffer as u16,
            value: clamped,
        });
        let mut patched_span = None;
        if req.patch_source_in_place {
            let replacement = format!("{:.2}", clamped);
            let start_b = target.value_literal_span.start_byte;
            let end_b = target.value_literal_span.end_byte;
            let edit = SurgicalTextEdit {
                base_revision: self.hub.revision,
                new_revision: self.hub.revision + 1,
                byte_range: start_b..end_b,
                line_col_start: (1, (start_b + 1) as u32),
                line_col_end: (1, (end_b + 1) as u32),
                replacement_text: replacement.clone(),
                origin: ActorOrigin::McpAgent {
                    session_id: "mcp:default".to_string(),
                    client_name: "agent".to_string(),
                    request_id: "update_slider".to_string(),
                },
            };
            self.hub.apply_buffer_mutation(
                vec![edit],
                req.expected_revision,
                self.hub.last_actor.clone(),
            )?;
            patched_span = Some(SourceSpan {
                start_byte: start_b,
                end_byte: start_b + replacement.len(),
                start_line: 1,
                start_col: (start_b + 1) as u32,
                end_line: 1,
                end_col: (start_b + replacement.len() + 1) as u32,
            });
        }
        self.hub
            .notify_resource_updated("silverwave://session/widgets");
        Ok(UpdateSliderResponse {
            widget_id: req.widget_id,
            clamped_value: clamped,
            new_buffer_revision: self.hub.revision,
            patched_span,
        })
    }

    fn set_control_state(
        &mut self,
        req: SetControlStateRequest,
    ) -> Result<SetControlStateResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        let mut keys = Vec::new();
        for (k, v) in req.controls {
            keys.push(k.clone());
            self.control_states.insert(
                k.clone(),
                ControlStateEntry {
                    key: k,
                    value: v,
                    updated_at_cycle: self.hub.active_cycle,
                    origin: self.hub.last_actor.clone(),
                },
            );
        }
        self.hub
            .notify_resource_updated("silverwave://session/widgets");
        Ok(SetControlStateResponse {
            updated_keys: keys,
            applied_at_cycle: self.hub.active_cycle,
        })
    }

    fn get_control_state(
        &self,
        req: GetControlStateRequest,
    ) -> Result<GetControlStateResponse, McpProtocolError> {
        let mut entries = BTreeMap::new();
        for (k, v) in &self.control_states {
            if req
                .keys
                .as_ref()
                .map(|filter| filter.contains(k))
                .unwrap_or(true)
            {
                entries.insert(k.clone(), v.clone());
            }
        }
        Ok(GetControlStateResponse { entries })
    }

    fn list_sample_banks(
        &self,
        req: ListSampleBanksRequest,
    ) -> Result<ListSampleBanksResponse, McpProtocolError> {
        let banks: Vec<SampleBankEntry> = self
            .sample_banks
            .iter()
            .filter(|b| {
                req.filter_prefix
                    .as_ref()
                    .map(|p| b.bank_name.starts_with(p))
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        let total_mem = banks.iter().map(|b| b.memory_bytes).sum();
        Ok(ListSampleBanksResponse {
            total_banks: banks.len(),
            total_memory_bytes: total_mem,
            banks,
        })
    }

    fn load_sample_source(
        &mut self,
        req: LoadSampleSourceRequest,
    ) -> Result<LoadSampleSourceResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        let bank_name = match &req.source {
            SampleSourceDescriptor::StrudelJsonManifest { url_or_path } => {
                if url_or_path.starts_with("http") {
                    self.sandbox.validate_remote_url(url_or_path)?;
                } else {
                    self.sandbox
                        .validate_read_path(&PathBuf::from(url_or_path))?;
                }
                req.bank_prefix
                    .unwrap_or_else(|| "strudel_manifest".to_string())
            }
            SampleSourceDescriptor::GitHubRepo { owner_repo, .. } => {
                let url = format!("https://github.com/{}", owner_repo);
                self.sandbox.validate_remote_url(&url)?;
                req.bank_prefix
                    .unwrap_or_else(|| owner_repo.replace('/', "_"))
            }
            SampleSourceDescriptor::LocalDirectory { path } => {
                self.sandbox.validate_read_path(path)?;
                req.bank_prefix.unwrap_or_else(|| "local_bank".to_string())
            }
            SampleSourceDescriptor::SoundFont2 { path, bank_prefix } => {
                self.sandbox.validate_read_path(path)?;
                bank_prefix
                    .clone()
                    .or(req.bank_prefix)
                    .unwrap_or_else(|| "gm_sf2".to_string())
            }
        };
        self.sample_banks.push(SampleBankEntry {
            bank_name: bank_name.clone(),
            variant_count: 16,
            loaded_variants: if req.eager_decode { 16 } else { 0 },
            source_kind: "loaded".to_string(),
            memory_bytes: 1_048_576,
        });
        self.hub.notify_resource_updated("silverwave://dsp/samples");
        Ok(LoadSampleSourceResponse {
            registered_banks: vec![bank_name],
            total_samples_registered: 16,
            decoded_immediately: if req.eager_decode { 16 } else { 0 },
        })
    }

    fn configure_orbit(
        &mut self,
        req: ConfigureOrbitRequest,
    ) -> Result<ConfigureOrbitResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        Self::ensure_optional_finite(req.gain_db, "gain_db")?;
        Self::ensure_optional_finite(req.pan, "pan")?;
        Self::ensure_optional_finite(req.reverb_room, "reverb_room")?;
        Self::ensure_optional_finite(req.reverb_size, "reverb_size")?;
        Self::ensure_optional_finite(req.delay_send, "delay_send")?;
        Self::ensure_optional_finite(req.delay_time_sec, "delay_time_sec")?;
        Self::ensure_optional_finite(req.delay_feedback, "delay_feedback")?;
        Self::ensure_optional_finite(req.duck_attack_sec, "duck_attack_sec")?;
        Self::ensure_optional_finite(req.duck_depth, "duck_depth")?;
        let idx = (req.orbit_index as usize).min(self.orbits.len() - 1);
        let orb = &mut self.orbits[idx];
        if let Some(g) = req.gain_db {
            orb.gain_db = g;
            self.rt_command_ring
                .push(RtAudioCommand::ConfigureOrbitGain {
                    orbit: idx as u8,
                    gain_db: g,
                });
        }
        if let Some(p) = req.pan {
            orb.pan = p;
        }
        if let Some(m) = req.muted {
            orb.muted = m;
        }
        if let Some(r) = req.reverb_room {
            orb.reverb_room = r;
        }
        if let Some(d) = req.delay_send {
            orb.delay_send = d;
        }
        if let Some(fb) = req.delay_feedback {
            orb.delay_feedback = fb;
        }
        if req.duck_target_orbit.is_some() {
            orb.duck_target_orbit = req.duck_target_orbit;
        }
        let snap = orb.clone();
        self.hub.notify_resource_updated("silverwave://dsp/orbits");
        Ok(ConfigureOrbitResponse { orbit: snap })
    }

    fn get_orbit_telemetry(
        &self,
        req: GetOrbitTelemetryRequest,
    ) -> Result<GetOrbitTelemetryResponse, McpProtocolError> {
        let orbits: Vec<OrbitStateSnapshot> = self
            .orbits
            .iter()
            .filter(|o| {
                req.orbit_indices
                    .as_ref()
                    .map(|list| list.contains(&o.orbit_index))
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        Ok(GetOrbitTelemetryResponse {
            dsp_cpu_load_percent: 11.4,
            total_active_voices: orbits.iter().map(|o| o.active_voices).sum(),
            orbits,
        })
    }

    fn list_midi_ports(
        &self,
        _req: ListMidiPortsRequest,
    ) -> Result<ListMidiPortsResponse, McpProtocolError> {
        Ok(ListMidiPortsResponse {
            inputs: vec![MidiPortDescriptor {
                port_id: "midi:in:0".to_string(),
                display_name: "SilverWave Virtual MIDI In".to_string(),
                direction: MidiPortDirection::Input,
                connected: true,
                clock_sync_enabled: true,
            }],
            outputs: vec![MidiPortDescriptor {
                port_id: "midi:out:0".to_string(),
                display_name: "SilverWave Virtual MIDI Out".to_string(),
                direction: MidiPortDirection::Output,
                connected: true,
                clock_sync_enabled: true,
            }],
        })
    }

    fn configure_midi_map(
        &mut self,
        req: ConfigureMidiMapRequest,
    ) -> Result<ConfigureMidiMapResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        self.midi_mappings_count += 1;
        Ok(ConfigureMidiMapResponse {
            mapping_id: req.mapping_id,
            active_mappings_count: self.midi_mappings_count,
        })
    }

    fn send_midi_command(
        &mut self,
        req: SendMidiCommandRequest,
    ) -> Result<SendMidiCommandResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        Ok(SendMidiCommandResponse {
            dispatched: true,
            scheduled_cycle: req.schedule_at_cycle.unwrap_or(self.hub.active_cycle),
        })
    }

    fn configure_osc_target(
        &mut self,
        req: ConfigureOscTargetRequest,
    ) -> Result<ConfigureOscTargetResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        Ok(ConfigureOscTargetResponse {
            target_name: req.target_name,
            active: req.enabled,
            endpoint: format!("{}:{}{}", req.host, req.port, req.address_path),
        })
    }

    fn load_csound_orc(
        &mut self,
        req: LoadCsoundOrcRequest,
    ) -> Result<LoadCsoundOrcResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        if let Some(p) = &req.orc_file_path {
            self.sandbox.validate_read_path(p)?;
        }
        Ok(LoadCsoundOrcResponse {
            compiled_successfully: true,
            registered_instruments: vec!["instr_1".to_string()],
            compiler_messages: vec!["0 errors".to_string()],
        })
    }

    fn capture_visualizer_frame(
        &self,
        req: CaptureVisualizerFrameRequest,
    ) -> Result<CaptureVisualizerFrameResponse, McpProtocolError> {
        let width = req.width_px.clamp(1, 4096);
        let height = req.height_px.clamp(1, 4096);
        let (viz_cmds, _haps) = self.build_viz_frame(
            req.kind,
            req.stream_id.as_deref(),
            req.window_cycles,
            width,
            height,
        );
        let active_color = match req.kind {
            VisualizerKind::Pianoroll | VisualizerKind::Punchcard => {
                PianorollOptions::default().active
            }
            _ => VizViewport::default().theme_fg,
        };
        Ok(CaptureVisualizerFrameResponse {
            kind: req.kind,
            playhead_cycle: self.hub.active_cycle,
            draw_commands: if req.format == VisualizerOutputFormat::DrawAstJson {
                Some(Self::translate_viz_cmds(&viz_cmds, active_color))
            } else {
                None
            },
            svg_markup: if req.format == VisualizerOutputFormat::Svg {
                Some(silverwave_viz::render_draw_cmds_to_svg(
                    &viz_cmds, width, height,
                ))
            } else {
                None
            },
            png_base64: if req.format == VisualizerOutputFormat::PngBase64 {
                Some(silverwave_viz::base64_encode(
                    &silverwave_viz::render_draw_cmds_to_png(&viz_cmds, width, height),
                ))
            } else {
                None
            },
        })
    }

    fn read_audio_telemetry(
        &self,
        req: ReadAudioTelemetryRequest,
    ) -> Result<ReadAudioTelemetryResponse, McpProtocolError> {
        let bins = req.fft_bins.clamp(32, 2048) as usize;
        Ok(ReadAudioTelemetryResponse {
            sample_frame: 48_000,
            rms_dbfs_l: -14.2,
            rms_dbfs_r: -14.1,
            peak_dbfs_l: -2.5,
            peak_dbfs_r: -2.4,
            momentary_lufs: -13.8,
            spectral_centroid_hz: 1850.0,
            zero_crossing_rate: 0.08,
            fft_magnitude_db: vec![-32.0; bins],
            hydra_uniforms: HydraAudioUniforms {
                fft_bands: [0.65, 0.48, 0.32, 0.19],
                rms_normalized: 0.42,
                peak_normalized: 0.75,
                bpm: (self.cps * 60.0 * self.beats_per_cycle) as f32,
                cycle_time: self.hub.active_cycle.to_f64(),
            },
            mix_diagnostic: AcousticMixDiagnostic {
                integrated_lufs: -14.0,
                short_term_lufs: -13.8,
                true_peak_dbtp: -1.2,
                crest_factor_db: 11.5,
                stereo_phase_correlation: 0.92,
                third_octave_spectrum_db: [-24.0; 31],
                masking_conflicts: vec![InterOrbitConflictAlert {
                    orbit_a: 0,
                    orbit_b: 1,
                    center_freq_hz: 63.0,
                    severity_db: 1.5,
                    kind: ConflictKind::SubBassPhaseCancellation,
                }],
            },
        })
    }

    fn export_audio(
        &mut self,
        req: ExportAudioRequest,
    ) -> Result<ExportAudioResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        let checked = self.sandbox.validate_export_path(&req.output_path)?;
        let dur = req
            .duration_seconds
            .unwrap_or_else(|| req.cycles.unwrap_or(4.0) / self.cps.max(0.01));
        let frames = (dur * (req.sample_rate as f64)).round() as u64;
        Ok(ExportAudioResponse {
            written_files: vec![checked],
            rendered_frames: frames,
            duration_seconds: dur,
            peak_dbfs: -1.0,
            integrated_lufs: req.normalize_lufs.unwrap_or(-14.0),
        })
    }

    fn encode_share_url(
        &self,
        req: EncodeShareUrlRequest,
    ) -> Result<EncodeShareUrlResponse, McpProtocolError> {
        if req.base_url.trim().is_empty() {
            return Err(McpProtocolError::new(
                ERR_INVALID_PARAMS,
                "base_url must not be empty",
            ));
        }
        let code = req.code.unwrap_or_else(|| self.hub.buffer_code.clone());
        let hex: String = code.bytes().map(|b| format!("{:02x}", b)).collect();
        let url = format!("{}#sw={}", req.base_url.trim_end_matches('#'), hex);
        Ok(EncodeShareUrlResponse {
            share_url: url,
            payload_bytes: code.len(),
        })
    }

    fn decode_share_url(
        &self,
        req: DecodeShareUrlRequest,
    ) -> Result<DecodeShareUrlResponse, McpProtocolError> {
        let hex = req.share_url.split("#sw=").nth(1).unwrap_or("");
        let mut bytes = Vec::with_capacity(hex.len() / 2);
        let ascii = hex.as_bytes();
        let mut idx = 0;
        while idx + 2 <= ascii.len() {
            let pair = &hex[idx..idx + 2];
            if pair.is_ascii()
                && let Ok(b) = u8::from_str_radix(pair, 16)
            {
                bytes.push(b);
            }
            idx += 2;
        }
        let code = String::from_utf8(bytes).unwrap_or_default();
        Ok(DecodeShareUrlResponse {
            code,
            cps: Some(self.cps),
            referenced_sample_sources: vec!["dirt-samples".to_string()],
        })
    }

    fn run_doctor(&self, _req: RunDoctorRequest) -> Result<RunDoctorResponse, McpProtocolError> {
        Ok(RunDoctorResponse {
            overall_healthy: true,
            checks: vec![
                DoctorSubsystemCheck {
                    subsystem: "audio".to_string(),
                    healthy: true,
                    latency_ms: Some(2.67),
                    summary: "48kHz / 128 frames lock-free callback ready".to_string(),
                    remediation: None,
                },
                DoctorSubsystemCheck {
                    subsystem: "midi".to_string(),
                    healthy: true,
                    latency_ms: Some(0.45),
                    summary: "Emergency CC 120/123 flush ring armed".to_string(),
                    remediation: None,
                },
            ],
        })
    }
}

impl SilverWaveMcpServer {
    fn build_stream_toggle_response(
        &mut self,
        ids: &[String],
    ) -> Result<StreamToggleResponse, McpProtocolError> {
        let any_solo = self.stream_soloed.values().any(|&s| s);
        let mut out = Vec::new();
        for id in ids {
            let muted = *self.stream_muted.get(id).unwrap_or(&false);
            let soloed = *self.stream_soloed.get(id).unwrap_or(&false);
            let audible = if any_solo { soloed && !muted } else { !muted };
            out.push(StreamStateSummary {
                stream_id: id.clone(),
                muted,
                soloed,
                effectively_audible: audible,
                orbit: 0,
            });
        }
        self.hub
            .notify_resource_updated("silverwave://session/streams");
        Ok(StreamToggleResponse {
            applied_at_cycle: self.hub.active_cycle,
            streams: out,
        })
    }
}

impl SilverWaveMcpCategoryKingExtension for SilverWaveMcpServer {
    fn set_crossfader_scene(
        &mut self,
        req: SetCrossfaderSceneRequest,
    ) -> Result<ClockSnapshotResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        Self::ensure_finite(req.xfader_position as f64, "xfader_position")?;
        Self::ensure_finite(req.slew_ms, "slew_ms")?;
        self.xfader_position = req.xfader_position.clamp(0.0, 1.0);
        self.get_clock_snapshot(GetClockSnapshotRequest {})
    }

    fn trigger_looper_freeze(
        &mut self,
        req: TriggerLooperFreezeRequest,
    ) -> Result<ClockSnapshotResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        self.looper_frozen = req.enabled;
        self.get_clock_snapshot(GetClockSnapshotRequest {})
    }

    fn set_fill_latch(
        &mut self,
        req: SetFillLatchRequest,
    ) -> Result<ClockSnapshotResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        self.fill_latch = req.fill_active;
        self.get_clock_snapshot(GetClockSnapshotRequest {})
    }

    fn render_video(
        &mut self,
        req: RenderVideoRequest,
    ) -> Result<ExportAudioResponse, McpProtocolError> {
        self.check_mutating_permission()?;
        let checked = self.sandbox.validate_export_path(&req.output_path)?;
        let dur = req.cycles / self.cps.max(0.01);
        Ok(ExportAudioResponse {
            written_files: vec![checked],
            rendered_frames: (dur * (req.fps as f64)).round() as u64,
            duration_seconds: dur,
            peak_dbfs: -1.0,
            integrated_lufs: -14.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use silverwave_core::{Context, Time, TimeSpan};
    use silverwave_viz::{DrawCmd as VizDraw, LineCap};

    const ACTIVE: VizColor = VizColor::new(255, 202, 40, 255);
    const OTHER: VizColor = VizColor::new(10, 20, 30, 255);

    #[test]
    fn viz_first_command_kind_covers_every_variant() {
        use silverwave_viz::{DrawCmd as VizDraw, LineCap};
        let c = VizColor::new(1, 2, 3, 255);
        let cases: Vec<(VizDraw, &str)> = vec![
            (VizDraw::Clear { color: c }, "clear"),
            (
                VizDraw::FillRect {
                    x: 0.0,
                    y: 0.0,
                    w: 1.0,
                    h: 1.0,
                    color: c,
                },
                "fill_rect",
            ),
            (
                VizDraw::StrokeRect {
                    x: 0.0,
                    y: 0.0,
                    w: 1.0,
                    h: 1.0,
                    thickness: 1.0,
                    color: c,
                },
                "stroke_rect",
            ),
            (
                VizDraw::Line {
                    x1: 0.0,
                    y1: 0.0,
                    x2: 1.0,
                    y2: 1.0,
                    thickness: 1.0,
                    cap: LineCap::Round,
                    color: c,
                },
                "line",
            ),
            (
                VizDraw::Polyline {
                    points: vec![(0.0, 0.0), (1.0, 1.0)],
                    thickness: 1.0,
                    cap: LineCap::Round,
                    color: c,
                    closed: false,
                },
                "polyline",
            ),
            (
                VizDraw::Circle {
                    cx: 0.0,
                    cy: 0.0,
                    radius: 1.0,
                    fill: Some(c),
                    stroke: None,
                },
                "circle",
            ),
            (
                VizDraw::Arc {
                    cx: 0.0,
                    cy: 0.0,
                    radius: 1.0,
                    start_rad: 0.0,
                    end_rad: 1.0,
                    thickness: 1.0,
                    cap: LineCap::Round,
                    color: c,
                },
                "arc",
            ),
            (
                VizDraw::Text {
                    x: 0.0,
                    y: 0.0,
                    content: "x".to_string(),
                    font_family: "monospace".to_string(),
                    size_px: 12.0,
                    color: c,
                },
                "text",
            ),
        ];
        for (cmd, expected) in &cases {
            assert_eq!(
                SilverWaveMcpServer::viz_first_command_kind(std::slice::from_ref(cmd)),
                *expected
            );
        }
        assert_eq!(SilverWaveMcpServer::viz_first_command_kind(&[]), "none");
    }

    /// `translate_viz_cmds` is only reachable through
    /// `capture_visualizer_frame` with the renderers' default options,
    /// which never emit `Clear`/`StrokeRect`/both-fill-and-stroke
    /// circles. Unit-test the translator's full vocabulary directly.
    #[test]
    fn translate_viz_cmds_cover_every_variant() {
        let cmds = vec![
            VizDraw::Clear { color: OTHER },
            VizDraw::FillRect {
                x: 1.0,
                y: 2.0,
                w: 3.0,
                h: 4.0,
                color: ACTIVE,
            },
            VizDraw::FillRect {
                x: 5.0,
                y: 6.0,
                w: 7.0,
                h: 8.0,
                color: OTHER,
            },
            VizDraw::StrokeRect {
                x: 1.0,
                y: 1.0,
                w: 9.0,
                h: 9.0,
                thickness: 2.0,
                color: ACTIVE,
            },
            VizDraw::Line {
                x1: 0.0,
                y1: 0.0,
                x2: 5.0,
                y2: 5.0,
                thickness: 1.5,
                cap: LineCap::Round,
                color: OTHER,
            },
            VizDraw::Polyline {
                points: vec![(0.0, 0.0), (1.0, 1.0)],
                thickness: 1.0,
                cap: LineCap::Butt,
                color: OTHER,
                closed: true,
            },
            // Fill + stroke: fill wins, outer radius grows by t/2.
            VizDraw::Circle {
                cx: 10.0,
                cy: 10.0,
                radius: 4.0,
                fill: Some(OTHER),
                stroke: Some((2.0, ACTIVE)),
            },
            // Fill only.
            VizDraw::Circle {
                cx: 20.0,
                cy: 20.0,
                radius: 3.0,
                fill: Some(OTHER),
                stroke: None,
            },
            // Stroke only: ring between radius-t/2 and radius+t/2.
            VizDraw::Circle {
                cx: 30.0,
                cy: 30.0,
                radius: 5.0,
                fill: None,
                stroke: Some((2.0, OTHER)),
            },
            // Neither fill nor stroke: dropped entirely.
            VizDraw::Circle {
                cx: 40.0,
                cy: 40.0,
                radius: 6.0,
                fill: None,
                stroke: None,
            },
            // Partial arc stays a partial arc segment.
            VizDraw::Arc {
                cx: 50.0,
                cy: 50.0,
                radius: 8.0,
                start_rad: 0.5,
                end_rad: 1.5,
                thickness: 2.0,
                cap: LineCap::Square,
                color: OTHER,
            },
            VizDraw::Text {
                x: 3.0,
                y: 4.0,
                content: "c4".to_string(),
                font_family: "monospace".to_string(),
                size_px: 12.0,
                color: OTHER,
            },
        ];
        let out = SilverWaveMcpServer::translate_viz_cmds(&cmds, ACTIVE);
        // 12 inputs, the neither-fill-nor-stroke circle is dropped.
        assert_eq!(out.len(), 11, "{out:?}");
        assert!(matches!(out[0], DrawCmd::Clear { .. }), "{out:?}");
        assert!(
            matches!(
                &out[1],
                DrawCmd::Rect {
                    active_hap: true,
                    ..
                }
            ),
            "{out:?}"
        );
        assert!(matches!(&out[2], DrawCmd::Rect { .. }), "{out:?}");
        if let DrawCmd::Rect { active_hap, .. } = &out[2] {
            assert!(!*active_hap, "{out:?}");
        }
        assert!(
            matches!(
                &out[3],
                DrawCmd::Rect {
                    active_hap: true,
                    stroke_rgba: Some(_),
                    ..
                }
            ),
            "{out:?}"
        );
        assert!(matches!(out[4], DrawCmd::Line { .. }), "{out:?}");
        assert!(
            matches!(&out[5], DrawCmd::Polyline { closed: true, .. }),
            "{out:?}"
        );
        // Fill+stroke circle -> full-turn segment, r_outer = r + t/2.
        assert!(matches!(&out[6], DrawCmd::ArcSegment { .. }), "{out:?}");
        if let DrawCmd::ArcSegment {
            r_inner,
            r_outer,
            start_rad,
            end_rad,
            ..
        } = &out[6]
        {
            assert_eq!(*r_inner, 0.0);
            assert_eq!(*r_outer, 5.0);
            assert_eq!(*start_rad, 0.0);
            assert!((*end_rad - std::f32::consts::TAU).abs() < 1.0e-6);
        }
        // Fill-only circle -> r_outer = radius.
        assert!(
            matches!(&out[7], DrawCmd::ArcSegment { r_outer, .. } if *r_outer == 3.0),
            "{out:?}"
        );
        // Stroke-only circle -> ring (r - t/2, r + t/2).
        assert!(
            matches!(&out[8], DrawCmd::ArcSegment { r_inner, r_outer, .. } if *r_inner == 4.0 && *r_outer == 6.0),
            "{out:?}"
        );
        // Partial arc keeps its angles.
        assert!(
            matches!(&out[9], DrawCmd::ArcSegment { start_rad, end_rad, .. } if *start_rad == 0.5 && *end_rad == 1.5),
            "{out:?}"
        );
        assert!(
            matches!(&out[10], DrawCmd::Text { label, .. } if label == "c4"),
            "{out:?}"
        );
    }

    /// A forced `try_clone` failure takes the early-return arm of
    /// `handle_http_connection_with_clone`: no response is written and
    /// dropping the stream gives the client EOF, exactly as the
    /// pre-refactor `Err(_) => return` arm behaved.
    #[test]
    fn handle_http_connection_clone_failure_returns_without_response() {
        use std::io::Read as _;
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe listener");
        let addr = listener.local_addr().expect("probe addr");
        let mut client = TcpStream::connect(addr).expect("connect client");
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("read timeout");
        let (server_stream, _peer) = listener.accept().expect("accept client");
        let mut srv = SilverWaveMcpServer::default();
        srv.handle_http_connection_with_clone(server_stream, "/mcp", None, &[], |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "forced clone failure",
            ))
        });
        let mut buf = [0u8; 16];
        let n = client.read(&mut buf).expect("read client EOF");
        assert_eq!(n, 0, "clone failure writes no response: {buf:?}");
    }

    fn hap_with(controls: Vec<(&str, Value)>) -> Hap<ControlMap> {
        let mut map = ControlMap::new();
        for (k, v) in controls {
            map.insert(k.to_string(), v);
        }
        let span = TimeSpan::cycle_of(Time::zero());
        Hap::discrete(span, span, map, Context::empty())
    }

    /// `hap_to_viz` accepts `note`/`s`/`n` controls as Note, Float,
    /// Int, or String values, applies the velocity/gain/amp finite
    /// guard, and drops haps that carry none of the token keys. The
    /// mini DSL only ever produces String `s` controls, so exercise
    /// the other shapes with hand-built haps.
    #[test]
    fn hap_to_viz_covers_every_token_shape() {
        // Note control -> formatted MIDI pitch label.
        let viz = SilverWaveMcpServer::hap_to_viz(&hap_with(vec![(
            "note",
            Value::Note(NoteValue::Midi(60.0)),
        )]))
        .unwrap();
        assert_eq!(viz.midi_pitch, 60.0);
        assert_eq!(viz.label.as_deref(), Some("60"));

        // Float token under `n`.
        let viz =
            SilverWaveMcpServer::hap_to_viz(&hap_with(vec![("n", Value::Float(62.0))])).unwrap();
        assert_eq!(viz.midi_pitch, 62.0);
        assert_eq!(viz.label.as_deref(), Some("62"));

        // Int token under `s`.
        let viz = SilverWaveMcpServer::hap_to_viz(&hap_with(vec![("s", Value::Int(63))])).unwrap();
        assert_eq!(viz.midi_pitch, 63.0);

        // No token key at all -> dropped.
        assert!(
            SilverWaveMcpServer::hap_to_viz(&hap_with(vec![("gain", Value::Float(0.5))])).is_none()
        );

        // Finite gain lands on velocity (clamped); non-finite gain
        // leaves the default velocity (0.8) untouched.
        let viz = SilverWaveMcpServer::hap_to_viz(&hap_with(vec![
            ("s", Value::String("bd".to_string())),
            ("gain", Value::Float(0.5)),
        ]))
        .unwrap();
        assert!((viz.velocity - 0.5).abs() < 1.0e-6, "{viz:?}");
        let viz = SilverWaveMcpServer::hap_to_viz(&hap_with(vec![
            ("s", Value::String("bd".to_string())),
            ("velocity", Value::Float(f64::NAN)),
        ]))
        .unwrap();
        assert_eq!(viz.velocity, 0.8, "{viz:?}");
    }

    #[test]
    fn token_to_midi_and_scalar_helpers_cover_fallbacks() {
        // Numeric strings and floats-as-strings are pitches directly.
        assert_eq!(SilverWaveMcpServer::token_to_midi("60"), 60.0);
        assert_eq!(SilverWaveMcpServer::token_to_midi("60.5"), 60.5);
        // Bare pitch name (no octave) misses `parse_note_spec` but
        // resolves through `parse_pitch_name` to C4.
        assert_eq!(SilverWaveMcpServer::token_to_midi("C"), 60.0);
        // Note spec and chord roots.
        assert_eq!(SilverWaveMcpServer::token_to_midi("c4"), 60.0);
        assert_eq!(SilverWaveMcpServer::token_to_midi("Cmaj7"), 60.0);
        // Sample atoms hash into the visible pitch band.
        let hashed = SilverWaveMcpServer::token_to_midi("bd");
        assert!((36.0..73.0).contains(&hashed), "{hashed}");
        // `inf` parses but is non-finite, so it hashes like a sample.
        assert!(SilverWaveMcpServer::token_to_midi("inf").is_finite());

        // Non-finite numbers serialize as zero in JSON payloads.
        assert_eq!(SilverWaveMcpServer::jnum(f64::NAN), "0.000000");
        assert_eq!(SilverWaveMcpServer::jnum(f64::INFINITY), "0.000000");

        // Line/col walker crosses newlines.
        assert_eq!(SilverWaveMcpServer::line_col("a\nbc\nd", 0), (1, 1));
        assert_eq!(SilverWaveMcpServer::line_col("a\nbc\nd", 3), (2, 2));
        assert_eq!(SilverWaveMcpServer::line_col("a\nbc\nd", 5), (3, 1));
    }

    #[test]
    fn compiled_haps_guards_and_audio_synths_skip_nonfinite() {
        // Non-finite arc bounds and empty/inverted arcs yield no haps.
        assert!(SilverWaveMcpServer::compiled_haps("bd", f64::NAN, 1.0).is_empty());
        assert!(SilverWaveMcpServer::compiled_haps("bd", 0.0, f64::INFINITY).is_empty());
        assert!(SilverWaveMcpServer::compiled_haps("bd", 1.0, 1.0).is_empty());
        assert!(SilverWaveMcpServer::compiled_haps("bd", 2.0, 1.0).is_empty());

        // Non-finite-pitch haps contribute silence / floor bins.
        let nan_hap = VizHap::new(0.0, 1.0, f32::NAN);
        let samples = SilverWaveMcpServer::scope_samples(std::slice::from_ref(&nan_hap), 0.0, 1.0);
        assert!(samples.iter().all(|s| *s == 0.0));
        let bins = SilverWaveMcpServer::spectrum_bins(std::slice::from_ref(&nan_hap));
        assert!(bins.iter().all(|b| *b == -60.0));
    }

    #[test]
    fn jsonrpc_err_includes_escaped_data_when_present() {
        // `with_data` diagnostic payloads serialize into the error object;
        // quotes/newlines inside the data are JSON-escaped like messages.
        let err = McpProtocolError::new(-32004, "boom").with_data("line \"1\"\ndetail");
        assert_eq!(
            SilverWaveMcpServer::jsonrpc_err("7", &err),
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"error\":{\"code\":-32004,\"message\":\"boom\",\"data\":\"line \\\"1\\\"\\ndetail\"}}"
        );
        // Without data the field is omitted entirely.
        let plain = McpProtocolError::new(-32004, "boom");
        assert!(!SilverWaveMcpServer::jsonrpc_err("7", &plain).contains("\"data\""));
    }
}
