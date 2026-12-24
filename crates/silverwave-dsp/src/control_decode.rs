//! ControlMap-key → `TriggerEvent` DSP parameter decoding (`03-SPEC` §2.2/§4.3/§5,
//! Strudel `controls.mjs` registrations, Tidal `Params.hs` keys).
//!
//! Strudel registers one control function per canonical key plus alias method
//! names ([`registerControl`](https://strudel.cc) / `registerMultiControl` in
//! `packages/core/controls.mjs`): e.g. `.cutoff(x)`, `.ctf(x)`, `.lpf(x)` and
//! `.lp(x)` all write the single key `"cutoff"`, which superdough reads as the
//! low-pass frequency, with `"resonance"` as its Q. TidalCycles uses the same
//! long key names (`cutoff`, `resonance`, `hcutoff`, `bandf`, `delaytime`, …)
//! as `ValueMap` keys. SilverWave's `TriggerEvent` fields use the short
//! SuperDirt spellings (`lpf`, `lpq`, `hpf`, `bpf`, `delay_time`, …), so this
//! module is the one place that resolves every Strudel/Tidal/spec key spelling
//! onto the DSP parameter it drives. `.cutoff(x).resonance(y).bandf(z)
//! .delaytime(t).room(r).size(s)` therefore decode exactly like their
//! canonical counterparts `.lpf/.lpq/.bpf/.delay_time/.room/.size` where a
//! canonical field exists.
//!
//! Cycle-synced keys follow superdough: `delaysync` (cycles) converts via
//! `cycle / cps`, `tremolosync`/`lpsync` via `cycles * cps`, and each is only
//! used when its direct (seconds/Hz) counterpart is absent from the same map.
//! Multi-controls expand array values positionally, mirroring Strudel's
//! `createParam` array form (e.g. `.cutoff([f, q, env])`, `.room([send, size])`).
//! `velocity`/`vel` folds into `gain` (superdough's `gain *= velocity`) at
//! map level after the `gain` key itself has been applied.
//!
//! Implemented remainders (additive `TriggerEvent` fields, defaults preserve
//! the historical `TriggerEvent::default()` sound bit-for-bit):
//! wavetable/warp position+amount, warp mode, position/warp ADSR amounts and
//! LFO lanes (`wt*`/`warp*` — the exact Strudel registrations in
//! `controls.mjs`; there are no `wtpos`/`warpratio` keys upstream), driven by
//! a minimal single-cycle wavetable oscillator in the synth voice
//! (`synths::WavetableOscillator`); per-operator FM ADSR/env for operators
//! 2..=8 plus the string `fmenv`/`fme` curve (`"lin"`/`"exp"`), evaluated in
//! `FmMatrixSynthesizer`; matrix carrier sends `fm{i}0` for `i > 1`
//! (`fm_carrier`); voice-local chorus (`chorus` mix — the only chorus key
//! registered upstream); HP/BP filter LFO lanes plus LP/HP/BP
//! shape/dc/skew/depth-frequency (`hprate`, `lpshape`, `hpdc`, `bpskew`, …);
//! `tremoloskew`, `duckonset`, `distortvol`/`distorttype`, `fanchor`,
//! `busgain` (per-event orbit send gain), `channels` (decoded/stored, see
//! `TriggerEvent::channels`), `amp` (SuperDirt alias of `gain`), `freeze`
//! (loop-hold on sample voices), `octer` (rectification octave-up mix) and
//! `transient`/`transsustain` (mono transient shaper).
//!
//! Remaining scoped remainders, with reasons: `fshift*` (frequency shifting
//! needs an analytic/Hilbert signal — too large for a voice-local primitive);
//! `squiz` (needs a zero-crossing fragment buffer in the serial voice path,
//! including synth sources — the granular voice is not a substitute);
//! `octersub`/`octersubsub` (sub-octave pitch halving has no primitive here,
//! unlike the rectification octave-up); per-voice `channels` *routing*
//! (voices sum into per-orbit buses before mixdown, so honouring channel
//! pairs needs restructuring the orbit sum — the values are stored);
//! `drive` (filter saturation is only defined for the ladder topology in
//! superdough — no slot on the shared SVF path); `bus` (a send-bus *index*
//! into `s("bus")` playback, which this crate has no bus-source voice for);
//! `shapevol` (the shared shape+distort stage has one postgain slot,
//! `distort_vol`); `i` (tonal degree / IR index upstream, *not* a sample
//! index — aliasing it to `n` would be wrong); pitch-layer keys owned by
//! core (`note`, `chord`, `degree`, …; `freq` is mapped).

use silverwave_core::{ControlMap, Value};

use crate::events::{
    DistortionMode, FilterTopology, FmEnvCurve, LfoShape, LoopMode, MAX_DUCK_TARGETS, MAX_ORBITS,
    TriggerEvent, VowelFormant, WarpMode, Waveform, ZzfxShape,
};

fn num(v: &Value) -> Option<f32> {
    v.as_f64()
        .map(|x| x as f32)
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f32>().ok()))
        .filter(|x| x.is_finite())
}

fn int(v: &Value) -> Option<i64> {
    num(v).map(|x| x as i64)
}

/// Resolves a control key (Strudel / Tidal / spec spelling) to its canonical
/// SilverWave DSP parameter name, e.g. `"cutoff" | "ctf" | "lp" → "lpf"`,
/// `"resonance" → "lpq"`, `"bandf" → "bpf"`, `"delaytime" → "delay_time"`,
/// `"roomsize" | "sz" → "size"`. Indexed FM keys return a descriptive slot
/// name (`"fm2" → "fm_ops[1].level"`, `"fm13" → "fm_matrix[0][2]"`).
/// Returns `None` for keys this crate does not know.
pub fn canonical_control_key(key: &str) -> Option<String> {
    if let Some(fm) = parse_fm_key(key) {
        return Some(fm.canonical());
    }
    let c = match key {
        "lpf" | "cutoff" | "ctf" | "lp" => "lpf",
        "lpq" | "resonance" => "lpq",
        "lpenv" | "lpe" => "lpenv",
        "lpattack" | "lpa" => "lpa",
        "lpdecay" | "lpd" => "lpd",
        "lpsustain" | "lps" => "lps",
        "lprelease" | "lpr" => "lpr",
        "hpf" | "hcutoff" | "hp" => "hpf",
        "hpq" | "hresonance" => "hpq",
        "hpenv" | "hpe" => "hpenv",
        "hpattack" | "hpa" => "hpa",
        "hpdecay" | "hpd" => "hpd",
        "hpsustain" | "hps" => "hps",
        "hprelease" | "hpr" => "hpr",
        "bpf" | "bandf" | "bp" => "bpf",
        "bpq" | "bandq" => "bpq",
        "bpenv" | "bpe" => "bpenv",
        "bpattack" | "bpa" => "bpa",
        "bpdecay" | "bpd" => "bpd",
        "bpsustain" | "bps" => "bps",
        "bprelease" | "bpr" => "bpr",
        "gain" | "amp" => "gain",
        "postgain" | "post" => "postgain",
        "velocity" | "vel" => "velocity",
        "attack" | "att" => "attack",
        "decay" | "dec" => "decay",
        "sustain" | "sus" => "sustain",
        "release" | "rel" => "release",
        "clip" | "legato" => "clip",
        "pan" => "pan",
        "speed" => "speed",
        "begin" => "begin",
        "end" => "end",
        "n" => "n",
        "freq" | "freq_hz" => "freq_hz",
        "penv" => "penv",
        "pattack" | "patt" => "pattack",
        "pdecay" | "pdec" => "pdecay",
        "psustain" | "psus" => "psustain",
        "prelease" | "prel" => "prelease",
        "pcurve" => "pcurve",
        "panchor" => "panchor",
        "vib" | "vibrato" | "v" => "vib",
        "vibmod" | "vmod" => "vibmod",
        "unison" => "unison",
        "detune" | "det" => "detune",
        "spread" => "spread",
        "dry" => "dry",
        "delay" | "delaySend" | "delayAmp" => "delay",
        "delaytime" | "delayt" | "dt" | "delay_time" => "delay_time",
        "delayfeedback" | "delayfb" | "dfb" | "delay_feedback" => "delay_feedback",
        "delaysync" | "delays" | "ds" => "delaysync",
        "lock" => "lock",
        "room" => "room",
        "roomsize" | "size" | "sz" | "rsize" => "size",
        "leslie" => "leslie",
        "lrate" => "lrate",
        "lsize" => "lsize",
        "duckorbit" | "duck" => "duckorbit",
        "duckdepth" | "duck_depth" => "duck_depth",
        "duckattack" | "duckatt" | "datt" | "duck_attack" => "duck_attack",
        "duckonset" | "duckons" => "duck_onset",
        "crush" => "crush",
        "coarse" => "coarse",
        "shape" => "shape",
        "distort" | "dist" => "distort",
        "distortvol" | "distvol" | "distortion" => "distort_vol",
        "distorttype" | "disttype" => "distort_type",
        "stretch" => "stretch",
        "fanchor" => "fanchor",
        "tremolo" | "trem" | "tremolorate" | "tremolo_rate" => "tremolo_rate",
        "tremolosync" | "tremsync" => "tremolosync",
        "tremolodepth" | "tremdepth" | "tremolo_depth" => "tremolo_depth",
        "tremolophase" | "tremphase" | "tremolo_phase" => "tremolo_phase",
        "tremoloskew" | "tremolo_skew" => "tremolo_skew",
        "tremoloshape" | "tremshape" | "tremolo_shape" => "tremolo_shape",
        "chorus" => "chorus",
        "freeze" => "freeze",
        "octer" => "octer",
        "transient" => "transient_attack",
        "transsustain" => "transient_sustain",
        "phaser" | "ph" | "phaserrate" => "phaser",
        "phaserdepth" | "phd" | "phasdp" => "phaser_depth",
        "phasersweep" | "phs" => "phaser_sweep",
        "phasercenter" | "phc" => "phaser_center",
        "vowel" => "vowel",
        "ftype" => "ftype",
        "orbit" | "o" => "orbit",
        "cut" | "scut" | "stackCut" | "cut_group" => "cut_group",
        "loop" => "loop",
        "loopBegin" | "loopb" | "loop_begin" => "loop_begin",
        "loopEnd" | "loope" | "loop_end" => "loop_end",
        "ring" => "ring",
        "ringf" => "ringf",
        "ringdf" => "ringdf",
        "compressor" => "compressor",
        "compressorRatio" => "compressor_ratio",
        "compressorKnee" => "compressor_knee",
        "compressorAttack" => "compressor_attack",
        "compressorRelease" => "compressor_release",
        "cps" => "cps",
        "lprate" | "mod_lpf_rate" => "mod_lpf_rate",
        "lpsync" => "lpsync",
        "lpdepth" | "mod_lpf_depth" => "mod_lpf_depth",
        "lpdepthfrequency" | "lpdepthfreq" | "mod_lpf_depth_freq" => "mod_lpf_depth_freq",
        "lpshape" => "mod_lpf_shape",
        "lpdc" => "mod_lpf_dc",
        "lpskew" => "mod_lpf_skew",
        "hprate" | "mod_hpf_rate" => "mod_hpf_rate",
        "hpsync" => "hpsync",
        "hpdepth" | "mod_hpf_depth" => "mod_hpf_depth",
        "hpdepthfrequency" | "hpdepthfreq" | "mod_hpf_depth_freq" => "mod_hpf_depth_freq",
        "hpshape" => "mod_hpf_shape",
        "hpdc" => "mod_hpf_dc",
        "hpskew" => "mod_hpf_skew",
        "bprate" | "mod_bp_rate" => "mod_bp_rate",
        "bpsync" => "bpsync",
        "bpdepth" | "mod_bp_depth" => "mod_bp_depth",
        "bpdepthfrequency" | "bpdepthfreq" | "mod_bp_depth_freq" => "mod_bp_depth_freq",
        "bpshape" => "mod_bp_shape",
        "bpdc" => "mod_bp_dc",
        "bpskew" => "mod_bp_skew",
        "wt" | "wavetablePosition" => "wavetable_position",
        "wtenv" => "wavetable_pos_env",
        "wtattack" | "wtatt" => "wt_attack",
        "wtdecay" | "wtdec" => "wt_decay",
        "wtsustain" | "wtsus" => "wt_sustain",
        "wtrelease" | "wtrel" => "wt_release",
        "wtrate" => "wt_rate",
        "wtsync" => "wtsync",
        "wtdepth" => "wt_depth",
        "wtshape" => "wt_shape",
        "wtdc" => "wt_dc",
        "wtskew" => "wt_skew",
        "wtphaserand" | "wavetablePhaseRand" => "wavetable_phase_rand",
        "warp" | "wavetableWarp" => "wavetable_warp",
        "warpenv" => "wavetable_warp_env",
        "warpattack" | "warpatt" => "warp_attack",
        "warpdecay" | "warpdec" => "warp_decay",
        "warpsustain" | "warpsus" => "warp_sustain",
        "warprelease" | "warprel" => "warp_release",
        "warprate" => "warp_rate",
        "warpsync" => "warpsync",
        "warpdepth" => "warp_depth",
        "warpshape" => "warp_shape",
        "warpdc" => "warp_dc",
        "warpskew" => "warp_skew",
        "warpmode" | "wavetableWarpMode" => "wavetable_warp_mode",
        "busgain" | "bgain" => "bus_gain",
        "channels" | "ch" => "channels",
        "fit" => "fit",
        "chop" => "chop",
        "striate" => "striate",
        "scrub" => "scrub",
        "zrand" => "zzfx.zrand",
        "curve" => "zzfx.curve",
        "deltaSlide" => "zzfx.delta_slide",
        "pitchJump" => "zzfx.pitch_jump",
        "pitchJumpTime" => "zzfx.pitch_jump_time",
        "znoise" => "zzfx.znoise",
        "zmod" => "zzfx.zmod",
        "zcrush" => "zzfx.zcrush",
        "zdelay" => "zzfx.zdelay",
        "zzfx" => "zzfx",
        _ => return None,
    };
    Some(c.to_string())
}

/// Whether `key` names a DSP parameter this crate decodes (including
/// documented keys whose indexed slot is a scoped remainder).
pub fn is_known_control_key(key: &str) -> bool {
    canonical_control_key(key).is_some()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FmParsed {
    /// `fm`/`fmi` amount for operator `op` (0-based); op 0 is the global index.
    Amount(usize),
    /// `fmh` ratio for operator `op`; op 0 is the 2-op `fmh` field.
    Ratio(usize),
    /// `fmwave` waveform for operator `op`.
    Wave(usize),
    Attack(usize),
    Decay(usize),
    Sustain(usize),
    Release(usize),
    Env(usize),
    /// `fmij`/`fmiij` matrix entry (src, dst), 0-based.
    Matrix(usize, usize),
    /// Carrier-target send `fm{i}0`/`fmi{i}0` for `i >= 2` (0-based src):
    /// operator `i` modulating the carrier (superdough matrix `j == 0`).
    Carrier(usize),
}

impl FmParsed {
    fn canonical(self) -> String {
        match self {
            FmParsed::Amount(0) => "fm_index".to_string(),
            FmParsed::Amount(op) => format!("fm_ops[{op}].level"),
            FmParsed::Ratio(0) => "fmh".to_string(),
            FmParsed::Ratio(op) => format!("fm_ops[{op}].ratio"),
            FmParsed::Wave(op) => format!("fm_ops[{op}].waveform"),
            FmParsed::Attack(0) => "fmattack".to_string(),
            FmParsed::Attack(op) => format!("fmattack_ops[{op}]"),
            FmParsed::Decay(0) => "fmdecay".to_string(),
            FmParsed::Decay(op) => format!("fmdecay_ops[{op}]"),
            FmParsed::Sustain(0) => "fmsustain".to_string(),
            FmParsed::Sustain(op) => format!("fmsustain_ops[{op}]"),
            FmParsed::Release(0) => "fmrelease".to_string(),
            FmParsed::Release(op) => format!("fmrelease_ops[{op}]"),
            FmParsed::Env(0) => "fmenv".to_string(),
            FmParsed::Env(op) => format!("fmenv_ops[{op}]"),
            FmParsed::Matrix(src, dst) => format!("fm_matrix[{src}][{dst}]"),
            FmParsed::Carrier(src) => format!("fm_carrier[{src}]"),
        }
    }
}

/// Parses a bare or single-digit-indexed FM multi-control key.
/// `None` suffix means operator 1 (Strudel's `idxS == ""` convention).
fn fm_op_suffix(rest: &str) -> Option<Option<usize>> {
    if rest.is_empty() {
        return Some(None);
    }
    let b = rest.as_bytes();
    if b.len() == 1 && (b'1'..=b'8').contains(&b[0]) {
        return Some(Some((b[0] - b'1') as usize));
    }
    None
}

fn parse_fm_key(key: &str) -> Option<FmParsed> {
    // Matrix forms first: `fmij` / `fmiij` with i,j in 1..=8, plus the
    // carrier-target fallback `fm10`/`fmi10` (operator 1 → carrier).
    for prefix in ["fmi", "fm"] {
        if let Some(rest) = key.strip_prefix(prefix) {
            let b = rest.as_bytes();
            if b.len() == 2 && b[0].is_ascii_digit() && b[1].is_ascii_digit() {
                let (i, j) = ((b[0] - b'0') as usize, (b[1] - b'0') as usize);
                if i == 1 && j == 0 {
                    return Some(FmParsed::Amount(0));
                }
                if (2..=8).contains(&i) && j == 0 {
                    return Some(FmParsed::Carrier(i - 1));
                }
                if (1..=8).contains(&i) && (1..=8).contains(&j) {
                    return Some(FmParsed::Matrix(i - 1, j - 1));
                }
                return None;
            }
        }
    }
    // Longest prefixes first so `fmh`/`fmwave` win over the `fm` amount form.
    type FmCtor = fn(usize) -> FmParsed;
    let groups: &[(&[&str], FmCtor)] = &[
        (&["fmattack", "fmatt"], FmParsed::Attack),
        (&["fmdecay", "fmdec"], FmParsed::Decay),
        (&["fmsustain", "fmsus"], FmParsed::Sustain),
        (&["fmrelease", "fmrel"], FmParsed::Release),
        (&["fmenv", "fme"], FmParsed::Env),
        (&["fmwave"], FmParsed::Wave),
        (&["fmh"], FmParsed::Ratio),
        (&["fmi", "fm"], FmParsed::Amount),
    ];
    for (prefixes, ctor) in groups {
        for p in *prefixes {
            if let Some(rest) = key.strip_prefix(p) {
                if let Some(op) = fm_op_suffix(rest) {
                    return Some(ctor(op.unwrap_or(0)));
                }
            }
        }
    }
    None
}

fn parse_waveform(s: &str) -> Option<Waveform> {
    Some(match s.trim().to_ascii_lowercase().as_str() {
        "sine" => Waveform::Sine,
        "sawtooth" | "saw" => Waveform::Sawtooth,
        "square" => Waveform::Square,
        "triangle" | "tri" => Waveform::Triangle,
        "supersaw" => Waveform::Supersaw,
        "whitenoise" | "white" | "noise" => Waveform::WhiteNoise,
        "pinknoise" | "pink" => Waveform::PinkNoise,
        "brownnoise" | "brown" => Waveform::BrownNoise,
        "crackle" => Waveform::Crackle,
        _ => return None,
    })
}

fn parse_lfo_shape(s: &str) -> Option<LfoShape> {
    Some(match s.trim().to_ascii_lowercase().as_str() {
        "sine" => LfoShape::Sine,
        "tri" | "triangle" => LfoShape::Tri,
        "saw" | "sawtooth" => LfoShape::Saw,
        "square" => LfoShape::Square,
        _ => return None,
    })
}

/// LFO shape from string or numeric code (crate convention matching the
/// existing `tremoloshape` decode: 0 sine, 1 tri, 2 saw, 3 square).
fn parse_lfo_shape_value(v: &Value) -> Option<LfoShape> {
    v.as_str()
        .and_then(parse_lfo_shape)
        .or_else(|| match int(v) {
            Some(0) => Some(LfoShape::Sine),
            Some(1) => Some(LfoShape::Tri),
            Some(2) => Some(LfoShape::Saw),
            Some(3) => Some(LfoShape::Square),
            _ => None,
        })
}

/// `distorttype`: superdough algorithm names (`fold`, `chebyshev`, `scurve`,
/// `diode`, `asym`, `sinefold`, `soft`, `hard`) and numeric codes mapped onto
/// the four crate `DistortionMode`s (chebyshev/cubic degrade to the soft
/// tanh shaper — documented approximation in `fx::process_shape_and_distort`).
fn parse_distortion_mode(v: &Value) -> Option<DistortionMode> {
    if let Some(s) = v.as_str() {
        return Some(match s.trim().to_ascii_lowercase().as_str() {
            "scurve" | "soft" | "chebyshev" | "cubic" => DistortionMode::SoftClipTanh,
            "hard" => DistortionMode::HardClip,
            "fold" | "sinefold" => DistortionMode::WavefoldSaturate,
            "diode" | "asym" => DistortionMode::AsymmetricTube,
            _ => match int(v) {
                Some(0) => DistortionMode::SoftClipTanh,
                Some(1) => DistortionMode::HardClip,
                Some(2) => DistortionMode::WavefoldSaturate,
                Some(3) => DistortionMode::AsymmetricTube,
                _ => return None,
            },
        });
    }
    match int(v) {
        Some(0) => Some(DistortionMode::SoftClipTanh),
        Some(1) => Some(DistortionMode::HardClip),
        Some(2) => Some(DistortionMode::WavefoldSaturate),
        Some(3) => Some(DistortionMode::AsymmetricTube),
        _ => None,
    }
}

/// `fmenv` string form: `"lin"`/`"linear"` vs `"exp"`/`"exponential"`.
fn parse_fm_env_curve(v: &Value) -> Option<FmEnvCurve> {
    Some(match v.as_str()?.trim().to_ascii_lowercase().as_str() {
        "lin" | "linear" => FmEnvCurve::Linear,
        "exp" | "exponential" => FmEnvCurve::Exp,
        _ => return None,
    })
}

/// `channels`: a two-number list (`[1, 2]`) or Strudel colon string (`"3:4"`),
/// stored verbatim as `u8`s.
fn parse_channels(v: &Value) -> Option<[u8; 2]> {
    let nums: Vec<f32> = match v {
        Value::List(items) => items.iter().filter_map(num).collect(),
        _ => v
            .as_str()
            .map(|s| {
                s.split(':')
                    .filter_map(|p| p.trim().parse::<f32>().ok())
                    .collect()
            })
            .unwrap_or_default(),
    };
    if nums.len() < 2 {
        return None;
    }
    Some([
        nums[0].clamp(0.0, 255.0) as u8,
        nums[1].clamp(0.0, 255.0) as u8,
    ])
}

fn parse_filter_topology(v: &Value) -> Option<FilterTopology> {
    if let Some(s) = v.as_str() {
        return Some(match s.trim().to_ascii_lowercase().as_str() {
            "12db" | "12" => FilterTopology::Svf12dB,
            "24db" | "24" => FilterTopology::Svf24dB,
            "ladder" | "moog" => FilterTopology::MoogLadder,
            _ => return None,
        });
    }
    Some(match num(v)? as i32 {
        1 => FilterTopology::Svf24dB,
        2 => FilterTopology::MoogLadder,
        _ => FilterTopology::Svf12dB,
    })
}

/// Applies one Strudel/Tidal/spec control entry to `ev`, resolving aliases
/// (`cutoff`/`ctf`/`lp` → `lpf`, `resonance` → `lpq`, `bandf` → `bpf`,
/// `delaytime`/`dt` → `delay_time`, `roomsize`/`sz` → `size`, …) and indexed
/// FM multi-controls. Returns `true` when the key mapped onto a field.
/// Cycle-synced keys (`delaysync`, `tremolosync`, `lpsync`) convert against
/// `ev.cps` here; [`apply_control_map`] additionally suppresses them when
/// their direct counterpart is present in the same map. `velocity` is a
/// map-level fold into `gain` and returns `false` here.
#[allow(clippy::wildcard_in_or_patterns)]
pub fn apply_control_value(ev: &mut TriggerEvent, key: &str, value: &Value) -> bool {
    if let Value::List(items) = value {
        return apply_list_value(ev, key, items);
    }
    if let Some(fm) = parse_fm_key(key) {
        return apply_fm_value(ev, fm, value);
    }
    let Some(canon) = canonical_control_key(key) else {
        return false;
    };
    let cps = if ev.cps > 0.0 { ev.cps } else { 0.5 };
    match canon.as_str() {
        "vowel" => {
            let Some(s) = value.as_str() else {
                return false;
            };
            let parsed = VowelFormant::from_str_alias(s);
            if parsed == VowelFormant::None {
                return false;
            }
            ev.vowel = parsed;
            true
        }
        "ftype" => match parse_filter_topology(value) {
            Some(t) => {
                ev.ftype = t;
                true
            }
            None => false,
        },
        "compressor" => apply_compressor_bulk(ev, value),
        "zzfx" => apply_zzfx_bulk(ev, value),
        "lpf" => set_f32(&mut ev.lpf, value),
        "lpq" => set_f32(&mut ev.lpq, value),
        "lpenv" => set_f32(&mut ev.lpenv, value),
        "lpa" => set_f32(&mut ev.lpa, value),
        "lpd" => set_f32(&mut ev.lpd, value),
        "lps" => set_f32(&mut ev.lps, value),
        "lpr" => set_f32(&mut ev.lpr, value),
        "hpf" => set_f32(&mut ev.hpf, value),
        "hpq" => set_f32(&mut ev.hpq, value),
        "hpenv" => set_f32(&mut ev.hpenv, value),
        "hpa" => set_f32(&mut ev.hpa, value),
        "hpd" => set_f32(&mut ev.hpd, value),
        "hps" => set_f32(&mut ev.hps, value),
        "hpr" => set_f32(&mut ev.hpr, value),
        "bpf" => set_f32(&mut ev.bpf, value),
        "bpq" => set_f32(&mut ev.bpq, value),
        "bpenv" => set_f32(&mut ev.bpenv, value),
        "bpa" => set_f32(&mut ev.bpa, value),
        "bpd" => set_f32(&mut ev.bpd, value),
        "bps" => set_f32(&mut ev.bps, value),
        "bpr" => set_f32(&mut ev.bpr, value),
        "gain" => set_f32(&mut ev.gain, value),
        "postgain" => set_f32(&mut ev.postgain, value),
        "attack" => set_f32(&mut ev.attack, value),
        "decay" => set_f32(&mut ev.decay, value),
        "sustain" => set_f32(&mut ev.sustain, value),
        "release" => set_f32(&mut ev.release, value),
        "clip" => set_f32(&mut ev.clip, value),
        "pan" => set_f32(&mut ev.pan, value),
        "speed" => set_f32(&mut ev.speed, value),
        "begin" => set_f32(&mut ev.begin, value),
        "end" => set_f32(&mut ev.end, value),
        "n" => match int(value) {
            Some(i) => {
                ev.n = i.max(0) as u32;
                true
            }
            None => false,
        },
        "freq_hz" => set_f32(&mut ev.freq_hz, value),
        "penv" => set_f32(&mut ev.penv, value),
        "pattack" => set_f32(&mut ev.pattack, value),
        "pdecay" => set_f32(&mut ev.pdecay, value),
        "psustain" => set_f32(&mut ev.psustain, value),
        "prelease" => set_f32(&mut ev.prelease, value),
        "pcurve" => set_f32(&mut ev.pcurve, value),
        "panchor" => set_f32(&mut ev.panchor, value),
        "vib" => set_f32(&mut ev.vib, value),
        "vibmod" => set_f32(&mut ev.vibmod, value),
        "unison" => match int(value) {
            Some(i) => {
                ev.unison = i.clamp(1, 16) as u8;
                true
            }
            None => false,
        },
        "detune" => set_f32(&mut ev.detune, value),
        "spread" => set_f32(&mut ev.spread, value),
        "dry" => set_f32(&mut ev.dry, value),
        "delay" => set_f32(&mut ev.delay, value),
        "delay_time" => set_f32(&mut ev.delay_time, value),
        "delay_feedback" => set_f32(&mut ev.delay_feedback, value),
        "delaysync" => match num(value) {
            Some(cycles) => {
                ev.delay_time = cycles / cps;
                true
            }
            None => false,
        },
        "lock" => match num(value) {
            Some(x) => {
                ev.delay_lock = x != 0.0;
                true
            }
            None => false,
        },
        "room" => set_f32(&mut ev.room, value),
        "size" => set_f32(&mut ev.size, value),
        "leslie" => set_f32(&mut ev.leslie, value),
        "lrate" => set_f32(&mut ev.lrate, value),
        "lsize" => set_f32(&mut ev.lsize, value),
        "duckorbit" => match int(value) {
            Some(i) if (ev.duck_count as usize) < MAX_DUCK_TARGETS => {
                let idx = ev.duck_count as usize;
                ev.duck_targets[idx] = i.clamp(0, MAX_ORBITS as i64 - 1) as u8;
                ev.duck_count += 1;
                true
            }
            _ => false,
        },
        "duck_depth" => set_f32(&mut ev.duck_depth, value),
        "duck_attack" => set_f32(&mut ev.duck_attack, value),
        "duck_onset" => set_f32(&mut ev.duck_onset, value),
        "crush" => set_f32(&mut ev.crush, value),
        "coarse" => match int(value) {
            Some(i) => {
                ev.coarse = i.max(0) as u32;
                true
            }
            None => false,
        },
        "shape" => set_f32(&mut ev.shape, value),
        "distort" => set_f32(&mut ev.distort, value),
        "distort_vol" => set_f32(&mut ev.distort_vol, value),
        "distort_type" => match parse_distortion_mode(value) {
            Some(m) => {
                ev.distort_type = m;
                true
            }
            None => false,
        },
        "fanchor" => set_f32(&mut ev.fanchor, value),
        "stretch" => set_f32(&mut ev.stretch, value),
        "tremolo_rate" => set_f32(&mut ev.tremolo_rate, value),
        "tremolosync" => match num(value) {
            Some(cycles) => {
                ev.tremolo_rate = cycles * cps;
                true
            }
            None => false,
        },
        "tremolo_depth" => set_f32(&mut ev.tremolo_depth, value),
        "tremolo_phase" => set_f32(&mut ev.tremolo_phase, value),
        "tremolo_skew" => set_f32(&mut ev.tremolo_skew, value),
        "chorus" => set_f32(&mut ev.chorus, value),
        "freeze" => match num(value) {
            Some(x) => {
                ev.freeze = x != 0.0;
                true
            }
            None => false,
        },
        "octer" => set_f32(&mut ev.octer, value),
        "transient_attack" => set_f32(&mut ev.transient_attack, value),
        "transient_sustain" => set_f32(&mut ev.transient_sustain, value),
        "tremolo_shape" => match value.as_str().and_then(parse_lfo_shape) {
            Some(s) => {
                ev.tremolo_shape = s;
                true
            }
            None => match int(value) {
                Some(1) => {
                    ev.tremolo_shape = LfoShape::Tri;
                    true
                }
                Some(2) => {
                    ev.tremolo_shape = LfoShape::Saw;
                    true
                }
                Some(3) => {
                    ev.tremolo_shape = LfoShape::Square;
                    true
                }
                Some(0) => {
                    ev.tremolo_shape = LfoShape::Sine;
                    true
                }
                _ => false,
            },
        },
        "phaser" => set_f32(&mut ev.phaser, value),
        "phaser_depth" => set_f32(&mut ev.phaser_depth, value),
        "phaser_sweep" => set_f32(&mut ev.phaser_sweep, value),
        "phaser_center" => set_f32(&mut ev.phaser_center, value),
        "orbit" => match int(value) {
            Some(i) => {
                ev.orbit = i.clamp(0, MAX_ORBITS as i64 - 1) as u8;
                true
            }
            None => false,
        },
        "cut_group" => match int(value) {
            Some(i) => {
                ev.cut_group = i as i32;
                true
            }
            None => false,
        },
        "loop" => match num(value) {
            Some(x) => {
                ev.loop_mode = if x != 0.0 {
                    LoopMode::On
                } else {
                    LoopMode::Off
                };
                true
            }
            None => false,
        },
        "loop_begin" => set_f32(&mut ev.loop_begin, value),
        "loop_end" => set_f32(&mut ev.loop_end, value),
        "ring" => set_f32(&mut ev.ring_mod.ring_wet, value),
        "ringf" => set_f32(&mut ev.ring_mod.ring_freq_hz, value),
        "ringdf" => set_f32(&mut ev.ring_mod.ring_slide_hz, value),
        "compressor_ratio" => set_comp(&mut ev.compressor.ratio, value),
        "compressor_knee" => set_comp(&mut ev.compressor.knee_db, value),
        "compressor_attack" => set_comp(&mut ev.compressor.attack_s, value),
        "compressor_release" => set_comp(&mut ev.compressor.release_s, value),
        "cps" => set_f32(&mut ev.cps, value),
        "mod_lpf_rate" => set_f32(&mut ev.mod_lpf_rate, value),
        "lpsync" => match num(value) {
            Some(cycles) => {
                ev.mod_lpf_rate = cycles * cps;
                true
            }
            None => false,
        },
        "mod_lpf_depth" => set_f32(&mut ev.mod_lpf_depth, value),
        "mod_lpf_depth_freq" => set_f32(&mut ev.mod_lpf_depth_freq, value),
        "mod_lpf_shape" => match parse_lfo_shape_value(value) {
            Some(s) => {
                ev.mod_lpf_shape = s;
                ev.mod_lpf_shape_set = true;
                true
            }
            None => false,
        },
        "mod_lpf_dc" => set_f32(&mut ev.mod_lpf_dc, value),
        "mod_lpf_skew" => set_f32(&mut ev.mod_lpf_skew, value),
        "mod_hpf_rate" => set_f32(&mut ev.mod_hpf_rate, value),
        "hpsync" => match num(value) {
            Some(cycles) => {
                ev.mod_hpf_rate = cycles * cps;
                true
            }
            None => false,
        },
        "mod_hpf_depth" => set_f32(&mut ev.mod_hpf_depth, value),
        "mod_hpf_depth_freq" => set_f32(&mut ev.mod_hpf_depth_freq, value),
        "mod_hpf_shape" => match parse_lfo_shape_value(value) {
            Some(s) => {
                ev.mod_hpf_shape = s;
                ev.mod_hpf_shape_set = true;
                true
            }
            None => false,
        },
        "mod_hpf_dc" => set_f32(&mut ev.mod_hpf_dc, value),
        "mod_hpf_skew" => set_f32(&mut ev.mod_hpf_skew, value),
        "mod_bp_rate" => set_f32(&mut ev.mod_bp_rate, value),
        "bpsync" => match num(value) {
            Some(cycles) => {
                ev.mod_bp_rate = cycles * cps;
                true
            }
            None => false,
        },
        "mod_bp_depth" => set_f32(&mut ev.mod_bp_depth, value),
        "mod_bp_depth_freq" => set_f32(&mut ev.mod_bp_depth_freq, value),
        "mod_bp_shape" => match parse_lfo_shape_value(value) {
            Some(s) => {
                ev.mod_bp_shape = s;
                ev.mod_bp_shape_set = true;
                true
            }
            None => false,
        },
        "mod_bp_dc" => set_f32(&mut ev.mod_bp_dc, value),
        "mod_bp_skew" => set_f32(&mut ev.mod_bp_skew, value),
        "wavetable_position" => set_f32(&mut ev.wavetable_position, value),
        "wavetable_pos_env" => set_f32(&mut ev.wavetable_pos_env, value),
        "wt_attack" => set_f32(&mut ev.wt_attack, value),
        "wt_decay" => set_f32(&mut ev.wt_decay, value),
        "wt_sustain" => set_f32(&mut ev.wt_sustain, value),
        "wt_release" => set_f32(&mut ev.wt_release, value),
        "wt_rate" => set_f32(&mut ev.wt_rate, value),
        "wtsync" => match num(value) {
            Some(cycles) => {
                ev.wt_rate = cycles * cps;
                true
            }
            None => false,
        },
        "wt_depth" => set_f32(&mut ev.wt_depth, value),
        "wt_shape" => match parse_lfo_shape_value(value) {
            Some(s) => {
                ev.wt_shape = s;
                true
            }
            None => false,
        },
        "wt_dc" => set_f32(&mut ev.wt_dc, value),
        "wt_skew" => set_f32(&mut ev.wt_skew, value),
        "wavetable_phase_rand" => set_f32(&mut ev.wavetable_phase_rand, value),
        "wavetable_warp" => set_f32(&mut ev.wavetable_warp, value),
        "wavetable_warp_env" => set_f32(&mut ev.wavetable_warp_env, value),
        "warp_attack" => set_f32(&mut ev.warp_attack, value),
        "warp_decay" => set_f32(&mut ev.warp_decay, value),
        "warp_sustain" => set_f32(&mut ev.warp_sustain, value),
        "warp_release" => set_f32(&mut ev.warp_release, value),
        "warp_rate" => set_f32(&mut ev.warp_rate, value),
        "warpsync" => match num(value) {
            Some(cycles) => {
                ev.warp_rate = cycles * cps;
                true
            }
            None => false,
        },
        "warp_depth" => set_f32(&mut ev.warp_depth, value),
        "warp_shape" => match parse_lfo_shape_value(value) {
            Some(s) => {
                ev.warp_shape = s;
                true
            }
            None => false,
        },
        "warp_dc" => set_f32(&mut ev.warp_dc, value),
        "warp_skew" => set_f32(&mut ev.warp_skew, value),
        "wavetable_warp_mode" => {
            let mode = value
                .as_str()
                .and_then(WarpMode::from_str_alias)
                .or_else(|| int(value).and_then(WarpMode::from_code));
            match mode {
                Some(m) => {
                    ev.wavetable_warp_mode = m;
                    true
                }
                None => false,
            }
        }
        "bus_gain" => set_f32(&mut ev.bus_gain, value),
        "channels" => match parse_channels(value) {
            Some(c) => {
                ev.channels = c;
                true
            }
            None => false,
        },
        "fit" => set_f32(&mut ev.fit, value),
        "chop" => match int(value) {
            Some(i) => {
                ev.chop = i.clamp(0, u16::MAX as i64) as u16;
                true
            }
            None => false,
        },
        "striate" => match int(value) {
            Some(i) => {
                ev.striate = i.clamp(0, u16::MAX as i64) as u16;
                true
            }
            None => false,
        },
        "scrub" => set_f32(&mut ev.scrub, value),
        "zzfx.zrand" => set_zzfx(&mut ev.zzfx, value, |z, x| z.zrand = x),
        "zzfx.curve" => set_zzfx(&mut ev.zzfx, value, |z, x| z.curve = x),
        "zzfx.delta_slide" => set_zzfx(&mut ev.zzfx, value, |z, x| z.delta_slide = x),
        "zzfx.pitch_jump" => set_zzfx(&mut ev.zzfx, value, |z, x| z.pitch_jump = x),
        "zzfx.pitch_jump_time" => set_zzfx(&mut ev.zzfx, value, |z, x| z.pitch_jump_time = x),
        "zzfx.znoise" => set_zzfx(&mut ev.zzfx, value, |z, x| z.znoise = x),
        "zzfx.zmod" => set_zzfx(&mut ev.zzfx, value, |z, x| z.zmod = x),
        "zzfx.zcrush" => set_zzfx(&mut ev.zzfx, value, |z, x| z.zcrush = x),
        "zzfx.zdelay" => set_zzfx(&mut ev.zzfx, value, |z, x| z.zdelay = x),
        // `velocity` also lands here: it is folded into `gain` at map level
        // (see `apply_control_map`), so a scalar application is a no-op.
        "velocity" | _ => false,
    }
}

fn set_f32(slot: &mut f32, value: &Value) -> bool {
    match num(value) {
        Some(x) => {
            *slot = x;
            true
        }
        None => false,
    }
}

fn set_comp(slot: &mut f32, value: &Value) -> bool {
    match num(value) {
        Some(x) => {
            *slot = x;
            true
        }
        None => false,
    }
}

fn set_zzfx(
    zzfx: &mut crate::events::ZzfxParams,
    value: &Value,
    f: impl FnOnce(&mut crate::events::ZzfxParams, f32),
) -> bool {
    match num(value) {
        Some(x) => {
            f(zzfx, x);
            zzfx.enabled = true;
            true
        }
        None => false,
    }
}

fn apply_fm_value(ev: &mut TriggerEvent, fm: FmParsed, value: &Value) -> bool {
    match fm {
        FmParsed::Amount(0) => set_f32(&mut ev.fm_index, value),
        FmParsed::Amount(op) => {
            let Some(x) = num(value) else { return false };
            ev.fm_ops[op].level = x;
            true
        }
        FmParsed::Ratio(0) => set_f32(&mut ev.fmh, value),
        FmParsed::Ratio(op) => {
            let Some(x) = num(value) else { return false };
            ev.fm_ops[op].ratio = x;
            true
        }
        FmParsed::Wave(op) => {
            let wave = value
                .as_str()
                .and_then(parse_waveform)
                .or_else(|| match int(value) {
                    Some(0) => Some(Waveform::Sine),
                    Some(1) => Some(Waveform::Sawtooth),
                    Some(2) => Some(Waveform::Square),
                    Some(3) => Some(Waveform::Triangle),
                    Some(4) => Some(Waveform::Supersaw),
                    Some(5) => Some(Waveform::WhiteNoise),
                    Some(6) => Some(Waveform::PinkNoise),
                    Some(7) => Some(Waveform::BrownNoise),
                    Some(8) => Some(Waveform::Crackle),
                    _ => None,
                });
            match wave {
                Some(w) => {
                    ev.fm_ops[op].waveform = w;
                    true
                }
                None => false,
            }
        }
        // Op-1 ADSR keys write the legacy global field AND mirror onto
        // `fm_ops[0]`, the per-operator slot the engine evaluates. The
        // mirror starts from the neutral `FmOpParams` defaults, so merely
        // having the global defaults (fmdecay 0.05, fmsustain 0.5) does not
        // change the FM sound; only an explicit `fm*1` decode moves `ops[0]`.
        FmParsed::Attack(0) => {
            let ok = set_f32(&mut ev.fmattack, value);
            if ok {
                ev.fm_ops[0].attack = ev.fmattack;
            }
            ok
        }
        FmParsed::Decay(0) => {
            let ok = set_f32(&mut ev.fmdecay, value);
            if ok {
                ev.fm_ops[0].decay = ev.fmdecay;
            }
            ok
        }
        FmParsed::Sustain(0) => {
            let ok = set_f32(&mut ev.fmsustain, value);
            if ok {
                ev.fm_ops[0].sustain = ev.fmsustain;
            }
            ok
        }
        FmParsed::Release(0) => {
            let ok = set_f32(&mut ev.fmrelease, value);
            if ok {
                ev.fm_ops[0].release = ev.fmrelease;
            }
            ok
        }
        FmParsed::Env(0) => {
            if let Some(curve) = parse_fm_env_curve(value) {
                ev.fm_env_curve = curve;
                ev.fm_ops[0].env_curve = curve;
                return true;
            }
            let ok = set_f32(&mut ev.fmenv, value);
            if ok {
                ev.fm_ops[0].env_amount = ev.fmenv;
            }
            ok
        }
        FmParsed::Attack(op) => match num(value) {
            Some(x) => {
                ev.fm_ops[op].attack = x;
                true
            }
            None => false,
        },
        FmParsed::Decay(op) => match num(value) {
            Some(x) => {
                ev.fm_ops[op].decay = x;
                true
            }
            None => false,
        },
        FmParsed::Sustain(op) => match num(value) {
            Some(x) => {
                ev.fm_ops[op].sustain = x;
                true
            }
            None => false,
        },
        FmParsed::Release(op) => match num(value) {
            Some(x) => {
                ev.fm_ops[op].release = x;
                true
            }
            None => false,
        },
        FmParsed::Env(op) => {
            if let Some(curve) = parse_fm_env_curve(value) {
                ev.fm_ops[op].env_curve = curve;
                return true;
            }
            match num(value) {
                Some(x) => {
                    ev.fm_ops[op].env_amount = x;
                    true
                }
                None => false,
            }
        }
        FmParsed::Matrix(src, dst) => {
            let Some(x) = num(value) else { return false };
            ev.fm_matrix[src][dst] = x;
            true
        }
        FmParsed::Carrier(src) => match num(value) {
            Some(x) => {
                ev.fm_carrier[src] = x;
                true
            }
            None => false,
        },
    }
}

/// Strudel `createParam` array form: expands `Value::List` positionally over
/// the multi-control's names (`cutoff` → cutoff/resonance/lpenv, `room` →
/// room/size, `delay` → delay/delaytime/delayfeedback, …).
fn apply_list_value(ev: &mut TriggerEvent, key: &str, items: &[Value]) -> bool {
    let canon = canonical_control_key(key).unwrap_or_default();
    let keys: &[&str] = match canon.as_str() {
        "lpf" => &["cutoff", "resonance", "lpenv"],
        "hpf" => &["hcutoff", "hresonance", "hpenv"],
        "bpf" => &["bandf", "bandq", "bpenv"],
        "room" => &["room", "size"],
        "delay" => &["delay", "delaytime", "delayfeedback"],
        "tremolo_rate" => &["tremolo", "tremolodepth", "tremoloskew", "tremolophase"],
        "tremolosync" => &["tremolosync", "tremolodepth", "tremoloskew", "tremolophase"],
        "vib" => &["vib", "vibmod"],
        "shape" => &["shape", "shapevol"],
        "distort" => &["distort", "distortvol", "distorttype"],
        "duckorbit" => {
            let mut any = false;
            for item in items {
                any |= apply_control_value(ev, key, item);
            }
            return any;
        }
        "channels" => match parse_channels(&Value::List(items.to_vec())) {
            Some(c) => {
                ev.channels = c;
                return true;
            }
            None => return false,
        },
        "compressor" => {
            let mut any = false;
            let names = [
                "compressor",
                "compressorRatio",
                "compressorKnee",
                "compressorAttack",
                "compressorRelease",
            ];
            for (slot, item) in names.iter().zip(items.iter()) {
                any |= apply_control_value(ev, slot, item);
            }
            return any;
        }
        "zzfx" => return apply_zzfx_bulk(ev, &Value::List(items.to_vec())),
        _ => return false,
    };
    let mut any = false;
    for (slot, item) in keys.iter().zip(items.iter()) {
        any |= apply_control_value(ev, slot, item);
    }
    any
}

fn apply_compressor_bulk(ev: &mut TriggerEvent, value: &Value) -> bool {
    if let Some(s) = value.as_str() {
        // Strudel form: "threshold:ratio:knee:attack:release".
        let parts: Vec<&str> = s.split(':').collect();
        let vals: Vec<Option<f32>> = parts
            .iter()
            .map(|p| p.trim().parse::<f32>().ok().filter(|x| x.is_finite()))
            .collect();
        let get = |i: usize| vals.get(i).copied().flatten();
        let mut any = false;
        if let Some(x) = get(0) {
            ev.compressor.threshold_db = x;
            any = true;
        }
        if let Some(x) = get(1) {
            ev.compressor.ratio = x;
            any = true;
        }
        if let Some(x) = get(2) {
            ev.compressor.knee_db = x;
            any = true;
        }
        if let Some(x) = get(3) {
            ev.compressor.attack_s = x;
            any = true;
        }
        if let Some(x) = get(4) {
            ev.compressor.release_s = x;
            any = true;
        }
        if any {
            ev.compressor.enabled = true;
        }
        return any;
    }
    match num(value) {
        Some(x) => {
            ev.compressor.threshold_db = x;
            ev.compressor.enabled = true;
            true
        }
        None => false,
    }
}

fn apply_zzfx_bulk(ev: &mut TriggerEvent, value: &Value) -> bool {
    // Positional 20-parameter ZZFX array (superdough `buildSamples(...params)`):
    // [volume, zrand, freq, attack, sustain_time, release, shape, curve,
    //  slide, delta_slide, pitch_jump, pitch_jump_time, lfo, znoise, zmod,
    //  zcrush, zdelay, sustain_vol, decay, tremolo]
    let Value::List(items) = value else {
        return false;
    };
    let nums: Vec<Option<f32>> = items.iter().map(num).collect();
    let get = |i: usize| nums.get(i).copied().flatten();
    fn set(slot: &mut f32, x: Option<f32>) -> bool {
        match x {
            Some(v) => {
                *slot = v;
                true
            }
            None => false,
        }
    }
    let mut any = false;
    any |= set(&mut ev.zzfx.gain, get(0));
    any |= set(&mut ev.zzfx.zrand, get(1));
    any |= set(&mut ev.zzfx.freq, get(2));
    any |= set(&mut ev.zzfx.attack, get(3));
    any |= set(&mut ev.zzfx.sustain_time, get(4));
    any |= set(&mut ev.zzfx.release, get(5));
    if let Some(s) = get(6) {
        ev.zzfx.shape = match s as i32 {
            1 => ZzfxShape::Triangle,
            2 => ZzfxShape::Sawtooth,
            3 => ZzfxShape::Tan,
            4 => ZzfxShape::Noise,
            _ => ZzfxShape::Sine,
        };
        any = true;
    }
    any |= set(&mut ev.zzfx.curve, get(7));
    any |= set(&mut ev.zzfx.slide, get(8));
    any |= set(&mut ev.zzfx.delta_slide, get(9));
    any |= set(&mut ev.zzfx.pitch_jump, get(10));
    any |= set(&mut ev.zzfx.pitch_jump_time, get(11));
    any |= set(&mut ev.zzfx.lfo, get(12));
    any |= set(&mut ev.zzfx.znoise, get(13));
    any |= set(&mut ev.zzfx.zmod, get(14));
    any |= set(&mut ev.zzfx.zcrush, get(15));
    any |= set(&mut ev.zzfx.zdelay, get(16));
    any |= set(&mut ev.zzfx.sustain_vol, get(17));
    any |= set(&mut ev.zzfx.decay, get(18));
    any |= set(&mut ev.zzfx.tremolo, get(19));
    if any {
        ev.zzfx.enabled = true;
    }
    any
}

/// Applies a full `ControlMap` to `ev`. `cps` in the map is applied first so
/// cycle-synced keys convert against it; synced keys (`delaysync`,
/// `tremolosync`, `lpsync`) are suppressed when their direct counterpart is
/// also present (superdough's `direct ?? cycleToSeconds(sync, cps)` precedence),
/// and `velocity`/`vel` folds into `gain` last. Returns the number of keys
/// that mapped onto a field.
pub fn apply_control_map(ev: &mut TriggerEvent, map: &ControlMap) -> usize {
    let has_canon = |want: &str| {
        map.keys()
            .any(|k| canonical_control_key(k).as_deref() == Some(want))
    };
    let has_delay_time = has_canon("delay_time");
    let has_tremolo_rate = has_canon("tremolo_rate");
    let has_lp_rate = has_canon("mod_lpf_rate");
    let has_hp_rate = has_canon("mod_hpf_rate");
    let has_bp_rate = has_canon("mod_bp_rate");
    let has_wt_rate = has_canon("wt_rate");
    let has_warp_rate = has_canon("warp_rate");

    let mut applied = 0usize;
    // Tempo first: sync conversions below read `ev.cps`.
    for (k, v) in map.iter() {
        if canonical_control_key(k).as_deref() == Some("cps") && apply_control_value(ev, k, v) {
            applied += 1;
        }
    }
    for (k, v) in map.iter() {
        match canonical_control_key(k).as_deref() {
            Some("cps") => continue,
            Some("delaysync") if has_delay_time => continue,
            Some("tremolosync") if has_tremolo_rate => continue,
            Some("lpsync") if has_lp_rate => continue,
            Some("hpsync") if has_hp_rate => continue,
            Some("bpsync") if has_bp_rate => continue,
            Some("wtsync") if has_wt_rate => continue,
            Some("warpsync") if has_warp_rate => continue,
            _ => {}
        }
        if apply_control_value(ev, k, v) {
            applied += 1;
        }
    }
    // superdough folds velocity into gain (`gain *= velocity`).
    for (k, v) in map.iter() {
        if canonical_control_key(k).as_deref() == Some("velocity") {
            if let Some(vel) = num(v) {
                ev.gain *= vel;
                applied += 1;
            }
        }
    }
    applied
}

/// Decodes `map` onto a copy of `base` and returns it.
pub fn trigger_event_from_control_map(base: TriggerEvent, map: &ControlMap) -> TriggerEvent {
    let mut ev = base;
    apply_control_map(&mut ev, map);
    ev
}
