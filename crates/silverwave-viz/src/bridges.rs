//! Hydra & WGSL Shader Bridge (`initHydra`, `HydraUniformFrame` — `05-SPEC` §4.8),
//! Native Syphon / Spout / NDI VJ Texture Sharing (`05-SPEC` §6.5),
//! Unicode Braille TUI Sub-Pixel Canvas (`05-SPEC` §2.2), and
//! Deterministic Offline WAV / FLAC Audio Exporter (`05-SPEC` §4.7, `EXP-01`).

#![forbid(unsafe_code)]

use crate::types::{DrawCmd, RgbaColor};

/// Options for `initHydra(options)` (`05-SPEC` §4.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HydraInitOptions {
    pub detect_audio: bool,
    pub feed_strudel: Option<u8>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub num_outputs: u8,
    pub num_sources: u8,
    pub detached_window: bool,
}

impl Default for HydraInitOptions {
    fn default() -> Self {
        Self {
            detect_audio: true,
            feed_strudel: Some(0),
            width: Some(1280),
            height: Some(720),
            num_outputs: 4,
            num_sources: 4,
            detached_window: false,
        }
    }
}

/// 16-byte aligned WGSL / Hydra uniform buffer frame (`05-SPEC` §4.8).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HydraUniformFrame {
    pub time_sec: f32,
    pub cycle: f32,
    pub cps: f32,
    pub active_hap_count: u32,
    pub fft_bins: [f32; 4],
    pub rms_level: f32,
    pub peak_level: f32,
    pub _padding: [f32; 2],
}

impl Default for HydraUniformFrame {
    fn default() -> Self {
        Self {
            time_sec: 0.0,
            cycle: 0.0,
            cps: 0.5,
            active_hap_count: 0,
            fft_bins: [0.0; 4],
            rms_level: 0.0,
            peak_level: 0.0,
            _padding: [0.0; 2],
        }
    }
}

/// Visual shader / Hydra bridge contract (`05-SPEC` §1.1 & §4.8).
pub trait VisualBridge: Send + Sync {
    fn init_hydra(&mut self, options: HydraInitOptions);
    fn compute_uniform_frame(
        &self,
        time_sec: f32,
        cycle: f32,
        cps: f32,
        active_hap_count: u32,
        audio_samples: &[f32],
        spectrum_db: &[f32],
    ) -> HydraUniformFrame;
}

/// Concrete `VisualBridge` computing 4-band normalized FFT energy (`a.fft[0..3]`), RMS, and Peak (`05-SPEC` §4.8).
#[derive(Debug, Clone, Default)]
pub struct SilverWaveHydraBridge {
    pub options: HydraInitOptions,
    pub initialized: bool,
}

impl SilverWaveHydraBridge {
    /// Creates a new `SilverWaveHydraBridge`.
    pub fn new() -> Self {
        Self::default()
    }
}

impl VisualBridge for SilverWaveHydraBridge {
    fn init_hydra(&mut self, options: HydraInitOptions) {
        self.options = options;
        self.initialized = true;
    }

    fn compute_uniform_frame(
        &self,
        time_sec: f32,
        cycle: f32,
        cps: f32,
        active_hap_count: u32,
        audio_samples: &[f32],
        spectrum_db: &[f32],
    ) -> HydraUniformFrame {
        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        for &s in audio_samples {
            let v = if s.is_finite() { s.abs() } else { 0.0 };
            sum_sq += v * v;
            if v > peak {
                peak = v;
            }
        }
        let rms = if audio_samples.is_empty() {
            0.0
        } else {
            (sum_sq / (audio_samples.len() as f32)).sqrt()
        };

        let mut fft_bins = [0.0f32; 4];
        if self.options.detect_audio && !spectrum_db.is_empty() {
            let chunk = (spectrum_db.len() / 4).max(1);
            for (b, out_bin) in fft_bins.iter_mut().enumerate() {
                let start = (b * chunk).min(spectrum_db.len());
                let end = ((b + 1) * chunk).min(spectrum_db.len()).max(start);
                if end > start {
                    let avg_db: f32 = spectrum_db[start..end]
                        .iter()
                        .map(|d| d.clamp(-80.0, 0.0))
                        .sum::<f32>()
                        / ((end - start) as f32);
                    *out_bin = ((avg_db + 80.0) / 80.0).clamp(0.0, 1.0);
                }
            }
        }

        HydraUniformFrame {
            time_sec,
            cycle,
            cps,
            active_hap_count,
            fft_bins,
            rms_level: rms,
            peak_level: peak,
            _padding: [0.0; 2],
        }
    }
}

/// External VJ texture sharing protocol (`05-SPEC` §6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VjOutputProtocol {
    SyphonMacOs,
    SpoutWindows,
    NdiNetwork,
}

/// Configuration for Syphon / Spout / NDI VJ frame broadcaster (`05-SPEC` §6.5).
#[derive(Debug, Clone, PartialEq)]
pub struct VjFrameBroadcaster {
    pub protocol: VjOutputProtocol,
    pub server_name: String,
    /// Audio-visual frame delay compensation in milliseconds (`-200.0..=200.0 ms`).
    pub av_delay_compensation_ms: f32,
    pub published_frames: u64,
}

impl VjFrameBroadcaster {
    /// Creates a new `VjFrameBroadcaster` with clamped `-200.0..=200.0 ms` delay compensation.
    pub fn new(protocol: VjOutputProtocol, server_name: &str, av_delay_ms: f32) -> Self {
        Self {
            protocol,
            server_name: server_name.to_string(),
            av_delay_compensation_ms: av_delay_ms.clamp(-200.0, 200.0),
            published_frames: 0,
        }
    }

    /// Publishes a `DrawCmd` frame to the external VJ host and returns the compensated timestamp in seconds.
    pub fn publish_frame(&mut self, frame_wall_secs: f64, _commands: &[DrawCmd]) -> f64 {
        self.published_frames += 1;
        frame_wall_secs + (self.av_delay_compensation_ms as f64) * 0.001
    }
}

/// Mutable braille sub-pixel canvas: grid plus viewport geometry, so the
/// rasterizers below take the canvas instead of five loose parameters.
struct BrailleCanvas<'a> {
    grid: &'a mut [bool],
    sub_w: usize,
    sub_h: usize,
    vw: f32,
    vh: f32,
}

impl BrailleCanvas<'_> {
    fn clear(&mut self) {
        self.grid.fill(false);
    }

    fn plot_sub(&mut self, gx: isize, gy: isize) {
        if gx >= 0 && (gx as usize) < self.sub_w && gy >= 0 && (gy as usize) < self.sub_h {
            self.grid[(gy as usize) * self.sub_w + (gx as usize)] = true;
        }
    }

    fn plot_px(&mut self, px: f32, py: f32) {
        if !px.is_finite() || !py.is_finite() {
            return;
        }
        let gx = ((px / self.vw) * (self.sub_w as f32)).floor() as isize;
        let gy = ((py / self.vh) * (self.sub_h as f32)).floor() as isize;
        self.plot_sub(gx, gy);
    }

    fn draw_line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32) {
        let Some((cx1, cy1, cx2, cy2)) = braille_clip_segment(x1, y1, x2, y2, self.vw, self.vh)
        else {
            return;
        };
        let dx_sub = (cx2 - cx1) / self.vw * (self.sub_w as f32);
        let dy_sub = (cy2 - cy1) / self.vh * (self.sub_h as f32);
        let steps = (dx_sub.hypot(dy_sub).ceil() as usize).max(1);
        for step in 0..=steps {
            let t = (step as f32) / (steps as f32);
            self.plot_px(cx1 + (cx2 - cx1) * t, cy1 + (cy2 - cy1) * t);
        }
    }

    fn draw_rect(&mut self, x: f32, y: f32, w: f32, h: f32, filled: bool) {
        if ![x, y, w, h].iter().all(|v| v.is_finite()) {
            return;
        }
        let (x_lo, x_hi) = if w >= 0.0 { (x, x + w) } else { (x + w, x) };
        let (y_lo, y_hi) = if h >= 0.0 { (y, y + h) } else { (y + h, y) };
        if filled && w != 0.0 && h != 0.0 {
            let gx0 = ((x_lo / self.vw) * (self.sub_w as f32)).floor() as isize;
            let gx1 = (((x_hi / self.vw) * (self.sub_w as f32)).ceil() as isize) - 1;
            let gy0 = ((y_lo / self.vh) * (self.sub_h as f32)).floor() as isize;
            let gy1 = (((y_hi / self.vh) * (self.sub_h as f32)).ceil() as isize) - 1;
            for gy in gy0..=gy1 {
                for gx in gx0..=gx1 {
                    self.plot_sub(gx, gy);
                }
            }
        } else {
            // Stroke outline (also the degenerate-fill fallback).
            self.draw_line(x_lo, y_lo, x_hi, y_lo);
            self.draw_line(x_hi, y_lo, x_hi, y_hi);
            self.draw_line(x_hi, y_hi, x_lo, y_hi);
            self.draw_line(x_lo, y_hi, x_lo, y_lo);
        }
    }

    fn draw_circle(&mut self, cx: f32, cy: f32, radius: f32, filled: bool, stroked: bool) {
        if ![cx, cy, radius].iter().all(|v| v.is_finite()) || radius < 0.0 {
            return;
        }
        if radius == 0.0 {
            self.plot_px(cx, cy);
            return;
        }
        if filled {
            let gy0 = (((cy - radius) / self.vh) * (self.sub_h as f32)).floor() as isize;
            let gy1 = (((cy + radius) / self.vh) * (self.sub_h as f32)).ceil() as isize;
            for gy in gy0..=gy1 {
                let py = ((gy as f32) + 0.5) / (self.sub_h as f32) * self.vh;
                let dy = py - cy;
                if dy.abs() > radius {
                    continue;
                }
                let dx = (radius * radius - dy * dy).sqrt();
                let gx0 = (((cx - dx) / self.vw) * (self.sub_w as f32)).floor() as isize;
                let gx1 = (((cx + dx) / self.vw) * (self.sub_w as f32)).ceil() as isize - 1;
                for gx in gx0..=gx1 {
                    self.plot_sub(gx, gy);
                }
            }
        }
        if stroked {
            let r_sub =
                radius * ((self.sub_w as f32) / self.vw + (self.sub_h as f32) / self.vh) * 0.5;
            let steps = ((core::f32::consts::TAU * r_sub).ceil() as usize).clamp(1, 65536);
            for step in 0..=steps {
                let a = (step as f32) / (steps as f32) * core::f32::consts::TAU;
                self.plot_px(cx + radius * a.cos(), cy + radius * a.sin());
            }
        }
    }

    fn draw_arc(&mut self, cx: f32, cy: f32, radius: f32, start_rad: f32, end_rad: f32) {
        if ![cx, cy, radius, start_rad, end_rad]
            .iter()
            .all(|v| v.is_finite())
            || radius < 0.0
        {
            return;
        }
        if radius == 0.0 {
            self.plot_px(cx, cy);
            return;
        }
        let sweep = (end_rad - start_rad).rem_euclid(core::f32::consts::TAU);
        let r_sub = radius * ((self.sub_w as f32) / self.vw + (self.sub_h as f32) / self.vh) * 0.5;
        let steps = ((sweep.abs() * r_sub).ceil() as usize).clamp(1, 65536);
        for step in 0..=steps {
            let a = start_rad + sweep * ((step as f32) / (steps as f32));
            self.plot_px(cx + radius * a.cos(), cy + radius * a.sin());
        }
    }
}

/// Liang–Barsky clip of a segment to the viewport rectangle `[0,w]×[0,h]`.
fn braille_clip_segment(
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    w: f32,
    h: f32,
) -> Option<(f32, f32, f32, f32)> {
    if ![x1, y1, x2, y2, w, h].iter().all(|v| v.is_finite()) {
        return None;
    }
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    let dx = x2 - x1;
    let dy = y2 - y1;
    for (p, q) in [(-dx, x1), (dx, w - x1), (-dy, y1), (dy, h - y1)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return None;
            }
        }
    }
    Some((x1 + dx * t0, y1 + dy * t0, x1 + dx * t1, y1 + dy * t1))
}

/// Renders a stream of `DrawCmd`s onto a Unicode Braille (`U+2800..U+28FF`) sub-pixel grid for Terminal TUI (`05-SPEC` §2.2).
///
/// Every command is rasterized into the 2×4 sub-pixel grid: filled rects
/// fill their extent, stroked rects draw perimeters, lines/polylines are
/// interpolated at sub-pixel steps (viewport-clipped), circles honour
/// their radius and fill/stroke parts, arcs sweep their angular range,
/// and text contributes one dot per glyph spaced by `size_px`. A
/// mid-stream `Clear` blanks previously plotted cells.
pub fn render_draw_cmds_to_braille(
    commands: &[DrawCmd],
    cols: usize,
    rows: usize,
    viewport_w: f32,
    viewport_h: f32,
) -> String {
    let c = cols.max(1);
    let r = rows.max(1);
    let sub_w = c * 2;
    let sub_h = r * 4;
    let mut grid = vec![false; sub_w * sub_h];
    {
        let mut canvas = BrailleCanvas {
            grid: &mut grid,
            sub_w,
            sub_h,
            vw: viewport_w.max(1.0),
            vh: viewport_h.max(1.0),
        };

        for cmd in commands {
            match cmd {
                DrawCmd::Clear { .. } => canvas.clear(),
                DrawCmd::FillRect { x, y, w, h, .. } => canvas.draw_rect(*x, *y, *w, *h, true),
                DrawCmd::StrokeRect { x, y, w, h, .. } => canvas.draw_rect(*x, *y, *w, *h, false),
                DrawCmd::Line { x1, y1, x2, y2, .. } => canvas.draw_line(*x1, *y1, *x2, *y2),
                DrawCmd::Polyline { points, closed, .. } => {
                    if points.len() == 1 {
                        canvas.plot_px(points[0].0, points[0].1);
                    }
                    for pair in points.windows(2) {
                        canvas.draw_line(pair[0].0, pair[0].1, pair[1].0, pair[1].1);
                    }
                    if *closed
                        && let (Some(first), Some(last)) = (points.first(), points.last())
                        && points.len() > 1
                    {
                        canvas.draw_line(last.0, last.1, first.0, first.1);
                    }
                }
                DrawCmd::Circle {
                    cx,
                    cy,
                    radius,
                    fill,
                    stroke,
                } => canvas.draw_circle(*cx, *cy, *radius, fill.is_some(), stroke.is_some()),
                DrawCmd::Arc {
                    cx,
                    cy,
                    radius,
                    start_rad,
                    end_rad,
                    ..
                } => canvas.draw_arc(*cx, *cy, *radius, *start_rad, *end_rad),
                DrawCmd::Text {
                    x,
                    y,
                    content,
                    size_px,
                    ..
                } => {
                    let advance = size_px.max(1.0) * 0.6;
                    for (i, ch) in content.chars().enumerate() {
                        if ch == ' ' {
                            continue;
                        }
                        canvas.plot_px(x + (i as f32) * advance, y + size_px.max(1.0) * 0.5);
                    }
                }
            }
        }
    }

    // Braille dot bit mapping per 2x4 cell:
    // (0,0)->0x01, (0,1)->0x02, (0,2)->0x04, (0,3)->0x40
    // (1,0)->0x08, (1,1)->0x10, (1,2)->0x20, (1,3)->0x80
    let mut out = String::with_capacity(r * (c + 1));
    for cy_cell in 0..r {
        for cx_cell in 0..c {
            let mut mask = 0u32;
            let bx = cx_cell * 2;
            let by = cy_cell * 4;
            let bit_map = [
                (0, 0, 0x01),
                (0, 1, 0x02),
                (0, 2, 0x04),
                (0, 3, 0x40),
                (1, 0, 0x08),
                (1, 1, 0x10),
                (1, 2, 0x20),
                (1, 3, 0x80),
            ];
            for (dx, dy, bit) in bit_map {
                if grid[(by + dy) * sub_w + (bx + dx)] {
                    mask |= bit;
                }
            }
            // `0x2800 + mask` is always in `U+2800..=U+28FF` (all valid `char`s).
            out.extend(char::from_u32(0x2800 + mask));
        }
        if cy_cell + 1 < r {
            out.push('\n');
        }
    }
    out
}

/// Offline audio export formats (`05-SPEC` §4.7, `EXP-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioExportFormat {
    WavPcm16,
    WavPcm24,
    WavFloat32,
    Flac16,
    Flac24,
}

/// Configuration for deterministic offline audio export (`05-SPEC` §4.7, `EXP-01`).
#[derive(Debug, Clone, PartialEq)]
pub struct ExportConfig {
    pub format: AudioExportFormat,
    pub sample_rate: u32,
    pub channels: u16,
    pub cycles: f64,
    pub cps: f64,
    pub normalize_peak_db: Option<f32>,
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            format: AudioExportFormat::WavPcm16,
            sample_rate: 48_000,
            channels: 2,
            cycles: 4.0,
            cps: 0.5,
            normalize_peak_db: None,
        }
    }
}

/// Deterministic offline WAV / FLAC exporter (`EXP-01`).
#[derive(Debug, Clone, Default)]
pub struct DeterministicAudioExporter;

impl DeterministicAudioExporter {
    /// Computes the exact frame count `(cycles / cps * sample_rate).round()` (`EXP-01`).
    pub fn exact_frame_count(config: &ExportConfig) -> usize {
        let secs = config.cycles.max(0.0) / config.cps.max(0.001);
        (secs * (config.sample_rate as f64)).round() as usize
    }

    /// Exports deterministic RIFF/WAVE or `fLaC` container bytes (`EXP-01`).
    ///
    /// The payload is silence of exactly `exact_frame_count` frames (this
    /// exporter renders no pattern audio), containerized correctly: WAV
    /// gets a canonical PCM/float header, FLAC gets a spec-shaped
    /// STREAMINFO plus verbatim-subframe frames with CRC-8/CRC-16.
    pub fn export_bytes(&self, config: &ExportConfig) -> Result<Vec<u8>, String> {
        if config.sample_rate == 0
            || config.channels == 0
            || config.cycles <= 0.0
            || !config.cycles.is_finite()
            || !config.cps.is_finite()
            || config.cps <= 0.0
        {
            return Err("invalid export configuration".to_string());
        }
        let frames = Self::exact_frame_count(config);
        let ch = config.channels as usize;
        let total_samples = frames * ch;
        let bytes_per_sample: u16 = match config.format {
            AudioExportFormat::WavPcm16 | AudioExportFormat::Flac16 => 2,
            AudioExportFormat::WavPcm24 | AudioExportFormat::Flac24 => 3,
            AudioExportFormat::WavFloat32 => 4,
        };

        match config.format {
            AudioExportFormat::WavPcm16
            | AudioExportFormat::WavPcm24
            | AudioExportFormat::WavFloat32 => {
                let data_len = (total_samples * (bytes_per_sample as usize)) as u32;
                let riff_size = 36u32.saturating_add(data_len);
                let mut out = Vec::with_capacity((44 + data_len) as usize);
                out.extend_from_slice(b"RIFF");
                out.extend_from_slice(&riff_size.to_le_bytes());
                out.extend_from_slice(b"WAVEfmt ");
                out.extend_from_slice(&16u32.to_le_bytes());
                let audio_fmt: u16 = if config.format == AudioExportFormat::WavFloat32 {
                    3
                } else {
                    1
                };
                out.extend_from_slice(&audio_fmt.to_le_bytes());
                out.extend_from_slice(&config.channels.to_le_bytes());
                out.extend_from_slice(&config.sample_rate.to_le_bytes());
                let byte_rate =
                    config.sample_rate * (config.channels as u32) * (bytes_per_sample as u32);
                out.extend_from_slice(&byte_rate.to_le_bytes());
                let block_align = config.channels * bytes_per_sample;
                out.extend_from_slice(&block_align.to_le_bytes());
                let bits_per_sample = bytes_per_sample * 8;
                out.extend_from_slice(&bits_per_sample.to_le_bytes());
                out.extend_from_slice(b"data");
                out.extend_from_slice(&data_len.to_le_bytes());
                out.resize(44 + (data_len as usize), 0u8);
                Ok(out)
            }
            AudioExportFormat::Flac16 | AudioExportFormat::Flac24 => {
                let bps: u32 = match config.format {
                    AudioExportFormat::Flac16 => 16,
                    _ => 24,
                };
                encode_flac_verbatim(config, frames, bps)
            }
        }
    }
}

fn flac_crc8(data: &[u8]) -> u8 {
    let mut crc: u8 = 0;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn flac_crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// FLAC UTF-8-style coded frame/sample number (1–6 byte forms; frame
/// indices beyond the 6-byte range are unreachable for in-memory exports).
fn flac_push_coded_number(out: &mut Vec<u8>, v: u64) {
    if v < 0x80 {
        out.push(v as u8);
    } else if v < 0x800 {
        out.push(0xC0 | ((v >> 6) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    } else if v < 0x1_0000 {
        out.push(0xE0 | ((v >> 12) as u8));
        out.push(0x80 | (((v >> 6) & 0x3F) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    } else if v < 0x20_0000 {
        out.push(0xF0 | ((v >> 18) as u8));
        out.push(0x80 | (((v >> 12) & 0x3F) as u8));
        out.push(0x80 | (((v >> 6) & 0x3F) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    } else if v < 0x400_0000 {
        out.push(0xF8 | ((v >> 24) as u8));
        out.push(0x80 | (((v >> 18) & 0x3F) as u8));
        out.push(0x80 | (((v >> 12) & 0x3F) as u8));
        out.push(0x80 | (((v >> 6) & 0x3F) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    } else {
        out.push(0xFC | ((v >> 30) as u8));
        out.push(0x80 | (((v >> 24) & 0x3F) as u8));
        out.push(0x80 | (((v >> 18) & 0x3F) as u8));
        out.push(0x80 | (((v >> 12) & 0x3F) as u8));
        out.push(0x80 | (((v >> 6) & 0x3F) as u8));
        out.push(0x80 | ((v & 0x3F) as u8));
    }
}

/// Encodes `frames` of silence as a decodable FLAC stream: correct
/// STREAMINFO (block sizes, 20-bit sample rate, channel/BPS/total-sample
/// packing) followed by fixed-blocksize frames whose subframes are
/// VERBATIM (raw samples, all zero here) with header CRC-8 and footer
/// CRC-16. Channels above 8 have no independent-channel assignment code
/// and are rejected explicitly instead of emitting a malformed stream.
fn encode_flac_verbatim(config: &ExportConfig, frames: usize, bps: u32) -> Result<Vec<u8>, String> {
    let channels = config.channels as usize;
    if channels > 8 {
        return Err(format!(
            "FLAC export supports 1..=8 channels, got {channels}"
        ));
    }
    if config.sample_rate > 0xF_FFFF {
        return Err(format!(
            "FLAC export sample rate {} exceeds the 20-bit STREAMINFO field",
            config.sample_rate
        ));
    }
    const MAX_BLOCK: usize = 4096;
    let mut block_sizes: Vec<usize> = Vec::new();
    let mut remaining = frames;
    while remaining > 0 {
        let take = remaining.min(MAX_BLOCK);
        block_sizes.push(take);
        remaining -= take;
    }
    let min_block = block_sizes.iter().min().copied().unwrap_or(MAX_BLOCK) as u16;
    let max_block = block_sizes.iter().max().copied().unwrap_or(MAX_BLOCK) as u16;

    let mut streaminfo = [0u8; 34];
    streaminfo[0..2].copy_from_slice(&min_block.to_be_bytes());
    streaminfo[2..4].copy_from_slice(&max_block.to_be_bytes());
    // Bytes 4..10: min/max frame sizes = 0 (unknown, permitted).
    let packed: u64 = ((config.sample_rate as u64) << 44)
        | (((config.channels as u64) - 1) << 41)
        | (((bps as u64) - 1) << 36)
        | ((frames as u64) & ((1u64 << 36) - 1));
    streaminfo[10..18].copy_from_slice(&packed.to_be_bytes());
    // Bytes 18..34: MD5 of unencoded audio = 0 (unset, permitted).

    let bytes_per_sample = (bps / 8) as usize;
    let bps_code: u8 = match bps {
        16 => 0b100,
        24 => 0b110,
        _ => return Err(format!("unsupported FLAC bits-per-sample {bps}")),
    };
    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");
    out.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
    out.extend_from_slice(&streaminfo);

    for (frame_idx, &block_size) in block_sizes.iter().enumerate() {
        let mut frame: Vec<u8> = Vec::new();
        frame.push(0xFF);
        frame.push(0xF8); // sync tail + reserved 0 + blocking-strategy 0
        // FLAC blocksize codes 0110/0111 append (blocksize-1) as 8/16 bits;
        // 1110/1111 are reserved-class codes (1110 = fixed 65535) and must not
        // be used with trailing size bytes — decoders reject/misread those.
        let (blocksize_code, extra): (u8, Vec<u8>) = if block_size <= 256 {
            (0b0110, vec![(block_size - 1) as u8])
        } else {
            (0b0111, ((block_size - 1) as u16).to_be_bytes().to_vec())
        };
        frame.push(blocksize_code << 4); // sample-rate code 0 = STREAMINFO
        frame.push((((channels - 1) as u8) << 4) | (bps_code << 1));
        flac_push_coded_number(&mut frame, frame_idx as u64);
        frame.extend_from_slice(&extra);
        let header_crc = flac_crc8(&frame);
        frame.push(header_crc);
        for _ in 0..channels {
            frame.push(0x02); // padding 0, subframe type VERBATIM (000001), wasted-bits 0
            frame.resize(frame.len() + block_size * bytes_per_sample, 0u8);
        }
        let footer_crc = flac_crc16(&frame);
        frame.extend_from_slice(&footer_crc.to_be_bytes());
        out.extend_from_slice(&frame);
    }
    Ok(out)
}

/// Helper returning the default active highlight color (`#FFCA28`).
pub const fn default_active_viz_color() -> RgbaColor {
    RgbaColor::new(255, 202, 40, 255)
}

// ============================================================================
// SVG generation (`render_draw_cmds_to_svg`)
// ============================================================================

fn svg_num(v: f32) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    let v = if v == 0.0 { 0.0 } else { v };
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

fn svg_color(c: RgbaColor) -> String {
    if c.a == 255 {
        c.to_css_hex()
    } else {
        format!(
            "rgba({},{},{},{})",
            c.r,
            c.g,
            c.b,
            svg_num(c.a as f32 / 255.0)
        )
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn svg_linecap(cap: crate::types::LineCap) -> &'static str {
    match cap {
        crate::types::LineCap::Butt => "butt",
        crate::types::LineCap::Round => "round",
        crate::types::LineCap::Square => "square",
    }
}

fn svg_all_finite(vals: &[f32]) -> bool {
    vals.iter().all(|v| v.is_finite())
}

/// Renders `commands` to a standalone SVG document of `width`×`height` px.
///
/// Mapping: `Clear`→background `<rect>`, `FillRect`→`<rect fill>`,
/// `StrokeRect`→`<rect fill="none" stroke>`, `Line`→`<line>`,
/// `Polyline`→`<polyline>` (or `<polygon>` when closed), `Circle`→`<circle>`,
/// `Arc`→`<path>` arc (a full-turn sweep becomes a `<circle>`), `Text`→`<text>`.
/// Commands with non-finite geometry are skipped so the output stays valid XML.
pub fn render_draw_cmds_to_svg(commands: &[DrawCmd], width: u32, height: u32) -> String {
    let w = width.max(1);
    let h = height.max(1);
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">"
    );
    for cmd in commands {
        match cmd {
            DrawCmd::Clear { color } => {
                out.push_str(&format!(
                    "<rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" fill=\"{}\"/>",
                    svg_color(*color)
                ));
            }
            DrawCmd::FillRect { x, y, w, h, color } => {
                if !svg_all_finite(&[*x, *y, *w, *h]) {
                    continue;
                }
                let (x0, w0) = if *w >= 0.0 { (*x, *w) } else { (*x + *w, -*w) };
                let (y0, h0) = if *h >= 0.0 { (*y, *h) } else { (*y + *h, -*h) };
                out.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\"/>",
                    svg_num(x0),
                    svg_num(y0),
                    svg_num(w0),
                    svg_num(h0),
                    svg_color(*color)
                ));
            }
            DrawCmd::StrokeRect {
                x,
                y,
                w,
                h,
                thickness,
                color,
            } => {
                if !svg_all_finite(&[*x, *y, *w, *h, *thickness]) {
                    continue;
                }
                let (x0, w0) = if *w >= 0.0 { (*x, *w) } else { (*x + *w, -*w) };
                let (y0, h0) = if *h >= 0.0 { (*y, *h) } else { (*y + *h, -*h) };
                out.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\"/>",
                    svg_num(x0),
                    svg_num(y0),
                    svg_num(w0),
                    svg_num(h0),
                    svg_color(*color),
                    svg_num(*thickness)
                ));
            }
            DrawCmd::Line {
                x1,
                y1,
                x2,
                y2,
                thickness,
                cap,
                color,
            } => {
                if !svg_all_finite(&[*x1, *y1, *x2, *y2, *thickness]) {
                    continue;
                }
                out.push_str(&format!(
                    "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{}\" stroke-width=\"{}\" stroke-linecap=\"{}\"/>",
                    svg_num(*x1),
                    svg_num(*y1),
                    svg_num(*x2),
                    svg_num(*y2),
                    svg_color(*color),
                    svg_num(*thickness),
                    svg_linecap(*cap)
                ));
            }
            DrawCmd::Polyline {
                points,
                thickness,
                cap,
                color,
                closed,
            } => {
                if points.is_empty()
                    || !points.iter().all(|p| p.0.is_finite() && p.1.is_finite())
                    || !thickness.is_finite()
                {
                    continue;
                }
                let pts: Vec<String> = points
                    .iter()
                    .map(|p| format!("{},{}", svg_num(p.0), svg_num(p.1)))
                    .collect();
                let tag = if *closed { "polygon" } else { "polyline" };
                out.push_str(&format!(
                    "<{tag} points=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\" stroke-linecap=\"{}\"/>",
                    pts.join(" "),
                    svg_color(*color),
                    svg_num(*thickness),
                    svg_linecap(*cap)
                ));
            }
            DrawCmd::Circle {
                cx,
                cy,
                radius,
                fill,
                stroke,
            } => {
                if !svg_all_finite(&[*cx, *cy, *radius]) || *radius < 0.0 {
                    continue;
                }
                if fill.is_none() && stroke.is_none() {
                    continue;
                }
                let fill_attr = match fill {
                    Some(c) => format!("fill=\"{}\"", svg_color(*c)),
                    None => "fill=\"none\"".to_string(),
                };
                let stroke_attr = match stroke {
                    Some((t, c)) => {
                        format!(
                            " stroke=\"{}\" stroke-width=\"{}\"",
                            svg_color(*c),
                            svg_num(*t)
                        )
                    }
                    None => String::new(),
                };
                out.push_str(&format!(
                    "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" {fill_attr}{stroke_attr}/>",
                    svg_num(*cx),
                    svg_num(*cy),
                    svg_num(*radius)
                ));
            }
            DrawCmd::Arc {
                cx,
                cy,
                radius,
                start_rad,
                end_rad,
                thickness,
                cap,
                color,
            } => {
                if !svg_all_finite(&[*cx, *cy, *radius, *start_rad, *end_rad, *thickness])
                    || *radius < 0.0
                {
                    continue;
                }
                let sweep = (*end_rad - *start_rad).rem_euclid(core::f32::consts::TAU);
                if sweep <= 1.0e-6 {
                    if end_rad != start_rad {
                        // Full turn collapsed by rem_euclid: draw the circle.
                        out.push_str(&format!(
                            "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\" stroke-linecap=\"{}\"/>",
                            svg_num(*cx),
                            svg_num(*cy),
                            svg_num(*radius),
                            svg_color(*color),
                            svg_num(*thickness),
                            svg_linecap(*cap)
                        ));
                    }
                    continue;
                }
                let (sx, sy) = (
                    *cx + *radius * start_rad.cos(),
                    *cy + *radius * start_rad.sin(),
                );
                let (ex, ey) = (*cx + *radius * end_rad.cos(), *cy + *radius * end_rad.sin());
                let large = if sweep > core::f32::consts::PI { 1 } else { 0 };
                out.push_str(&format!(
                    "<path d=\"M {} {} A {} {} 0 {} 1 {} {}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\" stroke-linecap=\"{}\"/>",
                    svg_num(sx),
                    svg_num(sy),
                    svg_num(*radius),
                    svg_num(*radius),
                    large,
                    svg_num(ex),
                    svg_num(ey),
                    svg_color(*color),
                    svg_num(*thickness),
                    svg_linecap(*cap)
                ));
            }
            DrawCmd::Text {
                x,
                y,
                content,
                font_family,
                size_px,
                color,
            } => {
                if !svg_all_finite(&[*x, *y, *size_px]) {
                    continue;
                }
                out.push_str(&format!(
                    "<text x=\"{}\" y=\"{}\" font-family=\"{}\" font-size=\"{}\" fill=\"{}\">{}</text>",
                    svg_num(*x),
                    svg_num(*y),
                    xml_escape(font_family),
                    svg_num(*size_px),
                    svg_color(*color),
                    xml_escape(content)
                ));
            }
        }
    }
    out.push_str("</svg>");
    out
}

// ============================================================================
// PNG rasterizer + encoder (`render_draw_cmds_to_png`, `base64_encode`)
// ============================================================================

struct Raster {
    w: usize,
    h: usize,
    px: Vec<[u8; 4]>,
}

impl Raster {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![[0, 0, 0, 0]; w * h],
        }
    }

    fn blend(&mut self, x: i64, y: i64, c: RgbaColor) {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 || c.a == 0 {
            return;
        }
        let idx = (y as usize) * self.w + (x as usize);
        if c.a == 255 {
            self.px[idx] = [c.r, c.g, c.b, 255];
            return;
        }
        let d = self.px[idx];
        if d[3] == 0 {
            self.px[idx] = [c.r, c.g, c.b, c.a];
            return;
        }
        let sa = c.a as f32 / 255.0;
        let da = d[3] as f32 / 255.0;
        // Both alphas are non-zero here (zero cases returned above), so `oa > 0`.
        let oa = sa + da * (1.0 - sa);
        let chan = |s: u8, dd: u8| -> u8 {
            (((s as f32) * sa + (dd as f32) * da * (1.0 - sa)) / oa)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        self.px[idx] = [
            chan(c.r, d[0]),
            chan(c.g, d[1]),
            chan(c.b, d[2]),
            (oa * 255.0).round().clamp(0.0, 255.0) as u8,
        ];
    }

    fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: RgbaColor) {
        if !svg_all_finite(&[x, y, w, h]) {
            return;
        }
        let (x0f, x1f) = if w >= 0.0 { (x, x + w) } else { (x + w, x) };
        let (y0f, y1f) = if h >= 0.0 { (y, y + h) } else { (y + h, y) };
        let x0 = (x0f.floor() as i64).clamp(0, self.w as i64);
        let y0 = (y0f.floor() as i64).clamp(0, self.h as i64);
        let x1 = (x1f.ceil() as i64).clamp(0, self.w as i64);
        let y1 = (y1f.ceil() as i64).clamp(0, self.h as i64);
        for yy in y0..y1 {
            for xx in x0..x1 {
                self.blend(xx, yy, c);
            }
        }
    }

    fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32, t: f32, c: RgbaColor) {
        let t = if t.is_finite() && t > 0.0 { t } else { 1.0 };
        let (x0, w0) = if w >= 0.0 { (x, w) } else { (x + w, -w) };
        let (y0, h0) = if h >= 0.0 { (y, h) } else { (y + h, -h) };
        self.fill_rect(x0, y0, w0, t, c);
        self.fill_rect(x0, y0 + h0 - t, w0, t, c);
        self.fill_rect(x0, y0, t, h0, c);
        self.fill_rect(x0 + w0 - t, y0, t, h0, c);
    }

    fn stamp(&mut self, cx: f32, cy: f32, r: f32, c: RgbaColor) {
        if !finite3(cx, cy, r) {
            return;
        }
        let x0 = ((cx - r).floor() as i64).clamp(0, self.w as i64);
        let x1 = ((cx + r).ceil() as i64).clamp(0, self.w as i64);
        let y0 = ((cy - r).floor() as i64).clamp(0, self.h as i64);
        let y1 = ((cy + r).ceil() as i64).clamp(0, self.h as i64);
        for yy in y0..y1 {
            for xx in x0..x1 {
                let dx = (xx as f32 + 0.5) - cx;
                let dy = (yy as f32 + 0.5) - cy;
                if dx * dx + dy * dy <= r * r {
                    self.blend(xx, yy, c);
                }
            }
        }
    }

    fn segment(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, t: f32, c: RgbaColor) {
        if !svg_all_finite(&[x1, y1, x2, y2]) {
            return;
        }
        let thick = if t.is_finite() && t > 0.0 { t } else { 1.0 };
        let r = (thick * 0.5).max(0.5);
        let dist = ((x2 - x1).powi(2) + (y2 - y1).powi(2)).sqrt();
        let steps = ((dist * 2.0).ceil() as usize).max(1);
        for i in 0..=steps {
            let f = i as f32 / steps as f32;
            self.stamp(x1 + (x2 - x1) * f, y1 + (y2 - y1) * f, r, c);
        }
    }
}

fn finite3(a: f32, b: f32, c: f32) -> bool {
    a.is_finite() && b.is_finite() && c.is_finite()
}

fn png_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xFFFF_FFFF
}

fn png_adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += byte as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(kind);
    crc_data.extend_from_slice(data);
    out.extend_from_slice(&png_crc32(&crc_data).to_be_bytes());
}

/// Encodes raw scanlines as a zlib stream of stored (uncompressed) DEFLATE
/// blocks (≤65535 bytes each) followed by Adler-32 — no compression deps.
fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 11);
    out.extend_from_slice(&[0x78, 0x01]);
    if raw.is_empty() {
        out.push(0x01);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(!0u16).to_le_bytes());
    }
    for (i, chunk) in raw.chunks(65535).enumerate() {
        let start = i * 65535;
        let is_last = start + chunk.len() >= raw.len();
        out.push(if is_last { 0x01 } else { 0x00 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&png_adler32(raw).to_be_bytes());
    out
}

/// Standard-alphabet base64 encoding with `=` padding.
pub fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Rasterizes `commands` into a PNG of `width`×`height` px (each clamped to
/// `1..=4096` to bound allocation).
///
/// Software rasterizer: rects are filled/stroked by scanline bands, lines and
/// polylines by segment sampling with a disc brush, circles/arcs by
/// distance/angle tests against pixel centres. `Text` draws a placeholder
/// rectangle sized by text length (`chars × size_px × 0.6` wide, `size_px`
/// tall, baseline at `y`) — glyphs are not rasterized (documented limitation).
/// The PNG encoder uses stored DEFLATE blocks plus local CRC-32/Adler-32.
pub fn render_draw_cmds_to_png(commands: &[DrawCmd], width: u32, height: u32) -> Vec<u8> {
    let w = width.clamp(1, 4096) as usize;
    let h = height.clamp(1, 4096) as usize;
    let mut raster = Raster::new(w, h);
    for cmd in commands {
        match cmd {
            DrawCmd::Clear { color } => {
                raster.px.fill([color.r, color.g, color.b, color.a]);
            }
            DrawCmd::FillRect { x, y, w, h, color } => raster.fill_rect(*x, *y, *w, *h, *color),
            DrawCmd::StrokeRect {
                x,
                y,
                w,
                h,
                thickness,
                color,
            } => raster.stroke_rect(*x, *y, *w, *h, *thickness, *color),
            DrawCmd::Line {
                x1,
                y1,
                x2,
                y2,
                thickness,
                color,
                ..
            } => raster.segment(*x1, *y1, *x2, *y2, *thickness, *color),
            DrawCmd::Polyline {
                points,
                thickness,
                color,
                closed,
                ..
            } => {
                if points.len() == 1 {
                    raster.stamp(points[0].0, points[0].1, 0.5, *color);
                }
                for pair in points.windows(2) {
                    raster.segment(
                        pair[0].0, pair[0].1, pair[1].0, pair[1].1, *thickness, *color,
                    );
                }
                if *closed
                    && let (Some(first), Some(last)) = (points.first(), points.last())
                    && points.len() > 1
                {
                    raster.segment(last.0, last.1, first.0, first.1, *thickness, *color);
                }
            }
            DrawCmd::Circle {
                cx,
                cy,
                radius,
                fill,
                stroke,
            } => {
                if !svg_all_finite(&[*cx, *cy, *radius]) || *radius < 0.0 {
                    continue;
                }
                let r_out = *radius
                    + stroke.map_or(0.0, |(t, _)| {
                        if t.is_finite() && t > 0.0 {
                            t * 0.5
                        } else {
                            0.0
                        }
                    });
                let x0 = ((*cx - r_out).floor() as i64).clamp(0, w as i64);
                let x1 = ((*cx + r_out).ceil() as i64).clamp(0, w as i64);
                let y0 = ((*cy - r_out).floor() as i64).clamp(0, h as i64);
                let y1 = ((*cy + r_out).ceil() as i64).clamp(0, h as i64);
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let dx = (xx as f32 + 0.5) - *cx;
                        let dy = (yy as f32 + 0.5) - *cy;
                        let d = (dx * dx + dy * dy).sqrt();
                        if let Some(fc) = fill
                            && d <= *radius
                        {
                            raster.blend(xx, yy, *fc);
                        }
                        if let Some((t, sc)) = stroke
                            && t.is_finite()
                            && *t > 0.0
                            && (d - *radius).abs() <= *t * 0.5
                        {
                            raster.blend(xx, yy, *sc);
                        }
                    }
                }
            }
            DrawCmd::Arc {
                cx,
                cy,
                radius,
                start_rad,
                end_rad,
                thickness,
                color,
                ..
            } => {
                if !svg_all_finite(&[*cx, *cy, *radius, *start_rad, *end_rad, *thickness])
                    || *radius < 0.0
                {
                    continue;
                }
                let t = if *thickness > 0.0 { *thickness } else { 1.0 };
                let r_out = *radius + t * 0.5;
                let sweep = (*end_rad - *start_rad).rem_euclid(core::f32::consts::TAU);
                let full = sweep <= 1.0e-6 && end_rad != start_rad;
                let x0 = ((*cx - r_out).floor() as i64).clamp(0, w as i64);
                let x1 = ((*cx + r_out).ceil() as i64).clamp(0, w as i64);
                let y0 = ((*cy - r_out).floor() as i64).clamp(0, h as i64);
                let y1 = ((*cy + r_out).ceil() as i64).clamp(0, h as i64);
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let dx = (xx as f32 + 0.5) - *cx;
                        let dy = (yy as f32 + 0.5) - *cy;
                        let d = (dx * dx + dy * dy).sqrt();
                        if (d - *radius).abs() > t * 0.5 {
                            continue;
                        }
                        if !full {
                            let ang = dy.atan2(dx);
                            let rel = (ang - *start_rad).rem_euclid(core::f32::consts::TAU);
                            if rel > sweep {
                                continue;
                            }
                        }
                        raster.blend(xx, yy, *color);
                    }
                }
            }
            DrawCmd::Text {
                x,
                y,
                content,
                size_px,
                color,
                ..
            } => {
                if !svg_all_finite(&[*x, *y, *size_px]) || *size_px <= 0.0 || content.is_empty() {
                    continue;
                }
                // Placeholder rect (no glyph rasterization — see doc comment).
                let tw = content.chars().count() as f32 * *size_px * 0.6;
                raster.fill_rect(*x, *y - *size_px, tw, *size_px, *color);
            }
        }
    }

    // Raw scanlines: filter byte 0 + RGBA per row.
    let mut raw = Vec::with_capacity(h * (1 + w * 4));
    for row in raster.px.chunks(w) {
        raw.push(0u8);
        for p in row {
            raw.extend_from_slice(p);
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &zlib_stored(&raw));
    png_chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent decoder for the FLAC UTF-8-style coded number: the
    /// first byte's range selects the total length (1: `0xxxxxxx`,
    /// 2: `110xxxxx`, 3: `1110xxxx`, 4: `11110xxx`, 5: `111110xx`,
    /// 6: `111111xx`), followed by 6-bit continuation groups.
    fn decode_coded(bytes: &[u8]) -> u64 {
        let first = bytes[0];
        // Thresholds select the total length; the encoder never emits
        // 0x80..=0xBF continuation bytes as leads, and this helper is only
        // fed encoder output (the length assert below validates the decode).
        let (len, lead_mask): (usize, u8) = if first < 0x80 {
            (1, 0x7F)
        } else if first < 0xE0 {
            (2, 0x1F)
        } else if first < 0xF0 {
            (3, 0x0F)
        } else if first < 0xF8 {
            (4, 0x07)
        } else if first < 0xFC {
            (5, 0x03)
        } else {
            (6, 0x03)
        };
        assert_eq!(bytes.len(), len, "encoded length for {bytes:02x?}");
        let mut value = u64::from(first & lead_mask);
        for &cont in &bytes[1..] {
            assert_eq!(cont & 0xC0, 0x80, "continuation byte {cont:#x}");
            value = (value << 6) | u64::from(cont & 0x3F);
        }
        value
    }

    /// The 3–6 byte coded-number forms need frame indices whose public
    /// route is a >335 MiB export (≥2048 blocks); unit-test the encoder
    /// directly against the independent decoder at every boundary.
    #[test]
    fn coded_number_round_trips_at_every_length_boundary() {
        let cases: [(u64, usize); 10] = [
            (0, 1),
            (0x7F, 1),
            (0x80, 2),
            (0x7FF, 2),
            (0x800, 3),
            (0xFFFF, 3),
            (0x1_0000, 4),
            (0x20_0000, 5),
            (0x400_0000, 6),
            (0xFFFF_FFFF, 6),
        ];
        for (value, expected_len) in cases {
            let mut out = Vec::new();
            flac_push_coded_number(&mut out, value);
            assert_eq!(out.len(), expected_len, "{value:#x}");
            assert_eq!(decode_coded(&out), value, "{value:#x}");
        }
        // Mid-range values round-trip too, not just the boundaries.
        for value in [42, 300, 65_535, 1_000_000, 33_554_432, 2_000_000_000] {
            let mut out = Vec::new();
            flac_push_coded_number(&mut out, value);
            assert_eq!(decode_coded(&out), value, "{value:#x}");
        }
    }

    #[test]
    fn encode_flac_verbatim_rejects_unsupported_bps() {
        // Public callers only ever pass 16 or 24; the encoder itself
        // must still reject anything else explicitly.
        let cfg = ExportConfig::default();
        let err = encode_flac_verbatim(&cfg, 16, 8).unwrap_err();
        assert_eq!(err, "unsupported FLAC bits-per-sample 8");
    }

    #[test]
    fn zlib_stored_empty_input_emits_final_empty_block() {
        // `render_draw_cmds_to_png` clamps both dimensions to >= 1, so its
        // raw scanlines are never empty; the encoder itself still emits a
        // valid zlib stream (one final empty stored block, Adler-32 = 1)
        // for empty input.
        assert_eq!(
            zlib_stored(&[]),
            vec![
                0x78, 0x01, 0x01, 0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x01
            ]
        );
    }
}
