//! `silverwave-wasm` — Browser PWA & CodeMirror 6 Frontend Handle (`SilverwaveWasmHandle`,
//! `FrameUpdate`, Service Worker Offline Asset Manifest & `IndexedDB` Sketch Store —
//! `05-SPEC` §2.4 & §5.5, `PWA-01`).

#![forbid(unsafe_code)]

use silverwave_gui::{
    ByteSpan, EvalOutcome, ReplCommand, ReplEngine, ReplError, ShareCodec, SilverWaveShareCodec,
    SliderPatch, WidgetId,
};
use silverwave_viz::{
    AudioExportFormat, DrawCmd, HydraUniformFrame, SilverWaveHydraBridge, VisualBridge, VizKind,
};
use std::collections::BTreeMap;

/// Highlight entry projected into UTF-16 CodeMirror 6 offsets (`05-SPEC` §2.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmHighlightEntry {
    pub from_utf16: usize,
    pub to_utf16: usize,
    pub color: String,
    pub mark_css: Option<String>,
}

/// Inline visualizer frame entry for CodeMirror 6 block widgets (`05-SPEC` §2.4).
#[derive(Debug, Clone, PartialEq)]
pub struct WasmInlineVizEntry {
    pub anchor_line: u32,
    pub viz_id: u32,
    pub commands: Vec<DrawCmd>,
}

/// 60 FPS frame update payload returned by `SilverwaveWasmHandle::tick_frame` (`05-SPEC` §2.4).
#[derive(Debug, Clone, PartialEq)]
pub struct FrameUpdate {
    pub highlights: Vec<WasmHighlightEntry>,
    pub global_viz: Vec<DrawCmd>,
    pub inline_viz: Vec<WasmInlineVizEntry>,
    pub hydra_uniforms: Option<HydraUniformFrame>,
}

/// PWA Service Worker cache strategy (`05-SPEC` §2.4, `PWA-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PwaCacheStrategy {
    CacheFirstImmutable,
    StaleWhileRevalidate,
}

/// Offline PWA asset manifest & simulated `IndexedDB` sketch store (`05-SPEC` §2.4, `PWA-01`).
#[derive(Debug, Clone)]
pub struct PwaOfflineStore {
    pub online: bool,
    pub cached_assets: BTreeMap<String, PwaCacheStrategy>,
    pub indexed_db_sketches: BTreeMap<String, String>,
    pub last_sketch_key: Option<String>,
}

impl Default for PwaOfflineStore {
    fn default() -> Self {
        let mut assets = BTreeMap::new();
        assets.insert(
            "index.html".to_string(),
            PwaCacheStrategy::CacheFirstImmutable,
        );
        assets.insert(
            "silverwave_bg.wasm".to_string(),
            PwaCacheStrategy::CacheFirstImmutable,
        );
        assets.insert(
            "codemirror-bundle.js".to_string(),
            PwaCacheStrategy::CacheFirstImmutable,
        );
        assets.insert(
            "shaders/hydra_bridge.wgsl".to_string(),
            PwaCacheStrategy::CacheFirstImmutable,
        );
        assets.insert(
            "samples/strudel.json".to_string(),
            PwaCacheStrategy::StaleWhileRevalidate,
        );
        Self {
            online: true,
            cached_assets: assets,
            indexed_db_sketches: BTreeMap::new(),
            last_sketch_key: None,
        }
    }
}

impl PwaOfflineStore {
    /// Saves a sketch into `IndexedDB` so offline reloads restore the user's code (`PWA-01`).
    pub fn save_sketch(&mut self, key: &str, code: &str) {
        self.indexed_db_sketches
            .insert(key.to_string(), code.to_string());
        self.last_sketch_key = Some(key.to_string());
    }

    /// Restores the most recently saved sketch from `IndexedDB` (`PWA-01`).
    pub fn restore_last_sketch(&self) -> Option<String> {
        let k = self.last_sketch_key.as_ref()?;
        self.indexed_db_sketches.get(k).cloned()
    }
}

/// Complete `SilverwaveWasmHandle` implementing the `05-SPEC` §2.4 TypeScript / `wasm-bindgen` contract.
#[derive(Debug, Clone, Default)]
pub struct SilverwaveWasmHandle {
    pub engine: ReplEngine,
    pub offline_store: PwaOfflineStore,
}

impl SilverwaveWasmHandle {
    /// Creates a new `SilverwaveWasmHandle`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates `code` (or optional `block_range` `[start_byte, end_byte]`) and persists to `IndexedDB` (`PWA-01`).
    pub fn evaluate(
        &mut self,
        code: &str,
        block_range: Option<(usize, usize)>,
    ) -> Result<EvalOutcome, ReplError> {
        let out = if let Some((s, e)) = block_range {
            self.engine.evaluate_block(code, ByteSpan::new(s, e))?
        } else {
            self.engine.evaluate_buffer(code)?
        };
        let title_key = out
            .metadata
            .title
            .clone()
            .unwrap_or_else(|| "autosave".to_string());
        self.offline_store.save_sketch(&title_key, code);
        Ok(out)
    }

    /// Halts all active patterns (`Ctrl+.`).
    pub fn halt(&mut self) {
        self.engine.halt();
    }

    /// Updates CPS (`setCps`).
    pub fn set_cps(&mut self, cps: f64) {
        self.engine.set_cps(cps);
    }

    /// Updates an inline slider (`updateSlider`) without re-evaluation (`SLIDER-03`).
    pub fn update_slider(&mut self, widget_id: WidgetId, value: f64) -> Option<SliderPatch> {
        self.engine.drag_slider(widget_id, value)
    }

    /// Steps the 60 FPS animation frame (`tickFrame(nowMs)`).
    ///
    /// The cycle clock advances only while playing (halted engines freeze
    /// their cycle). Inline anchors render their real compiled-pattern
    /// frames via the GUI engine; the global layer renders a pianoroll of
    /// every compiled note pattern when any exist. Hydra uniforms are
    /// computed by the viz bridge with the true active-hap count at the
    /// current cycle (FFT/RMS stay zero: this handle owns no audio tap).
    pub fn tick_frame(&mut self, now_ms: f64) -> FrameUpdate {
        let now_sec = if now_ms.is_finite() {
            (now_ms * 0.001).max(0.0)
        } else {
            0.0
        };
        if self.engine.state.playing {
            self.engine.state.cycle = now_sec * self.engine.state.cps;
        }
        let cycle = self.engine.state.cycle;
        let highlights = self
            .engine
            .state
            .active_highlights
            .iter()
            .map(|h| WasmHighlightEntry {
                from_utf16: h.utf16_span.start,
                to_utf16: h.utf16_span.end,
                color: h.style.color.to_css_hex(),
                mark_css: h.style.mark_css_raw.clone(),
            })
            .collect();
        let inline_viz = self
            .engine
            .state
            .inline_viz_anchors
            .iter()
            .map(|a| WasmInlineVizEntry {
                anchor_line: a.anchor_line,
                viz_id: a.id,
                commands: self.engine.render_anchor_frame(a, cycle),
            })
            .collect();
        let global_viz = if self
            .engine
            .viz_haps_in_arc(cycle - 8.0, cycle + 8.0)
            .is_empty()
        {
            Vec::new()
        } else {
            self.engine.render_global_frame(VizKind::Pianoroll, cycle)
        };
        let active_hap_count = self
            .engine
            .query_compiled_minis(cycle, cycle + 1.0)
            .iter()
            .filter(|h| h.start_cycle <= cycle && cycle < h.end_cycle)
            .count() as u32;
        let hydra_uniforms = Some(SilverWaveHydraBridge::new().compute_uniform_frame(
            now_sec as f32,
            cycle as f32,
            self.engine.state.cps as f32,
            active_hap_count,
            &[],
            &[],
        ));
        FrameUpdate {
            highlights,
            global_viz,
            inline_viz,
            hydra_uniforms,
        }
    }

    /// Encodes `code` into a `#code=<base64url>` share URL fragment (`UI-06`).
    pub fn encode_share_url(&self, code: &str) -> String {
        SilverWaveShareCodec::encode_url_fragment(code)
    }

    /// Decodes a `#code=<base64url>` fragment back into UTF-8 source (`UI-06`).
    pub fn decode_share_url(&self, hash: &str) -> Result<String, ReplError> {
        SilverWaveShareCodec::decode_url_fragment(hash)
    }

    /// Exports deterministic WAV or FLAC bytes (`EXP-01`).
    ///
    /// Unknown format strings are an explicit `ExportError`, not a silent
    /// WAV fallback masquerading under the requested name.
    pub fn export_audio(&mut self, format: &str, cycles: f64) -> Result<Vec<u8>, ReplError> {
        let normalized = format.trim().to_ascii_lowercase();
        let fmt = match normalized.as_str() {
            "flac" => AudioExportFormat::Flac24,
            "wav" | "wave" => AudioExportFormat::WavPcm16,
            other => {
                return Err(ReplError::ExportError {
                    message: format!(
                        "unsupported export format `{other}`: expected \"wav\" or \"flac\""
                    ),
                });
            }
        };
        let bytes = self
            .engine
            .dispatch_command(ReplCommand::ExportAudio {
                format: fmt,
                cycles,
            })?
            .unwrap_or_default();
        Ok(bytes)
    }
}

/// Returns the crate version of `silverwave-wasm`.
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
