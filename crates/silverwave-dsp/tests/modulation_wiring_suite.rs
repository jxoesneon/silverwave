//! Proof that the continuous modulation subsystem (`modulation.rs`) is wired
//! into the render path (`SilverWaveAudioEngine::process_block`): voice-local
//! LFO lanes from `TriggerEvent::mod_*`, engine-registered
//! `PatternModulationEvaluator` lanes on shared/voice-local buses, and the
//! crossfader scene bank all audibly alter the rendered output, evaluated at
//! 64-sample sub-block (k-rate) boundaries via `ModulationBusTable` ramps.
//! Also covers residual reachable edge branches in `orbit.rs`, `synths.rs`,
//! and `modulation.rs`.

#![forbid(unsafe_code)]

use silverwave_core::{Context, Hap, Pattern, Rational64, sine};
use silverwave_dsp::{
    AdditiveOscillator, AssetMessage, AudioBlockBuffer, AudioEngine, ContinuousModulationEngine,
    ControlBusId, ControlSubBlockFrame, CrossfaderSceneBank, DeferredCollector, DuckSidechainState,
    EngineChannels, EngineConfig, FmMatrixSynthesizer, FmOpParams, InlineDspPipeVoice,
    KarplusStrongParams, KarplusStrongPluck, LfoShape, LimiterType, ModulatableParam,
    ModulationBusTable, ModulationRate, NoiseGenerator, OrbitBus, OrbitDelay, OrbitLeslie,
    OrbitMonitor, OrbitReverb, OrbitRmsReport, PatternModulationEvaluator, PolyBlepOscillator,
    SampleBuffer, SampleId, SilverWaveAudioEngine, SpscConsumer, SpscProducer, SupersawGenerator,
    TriggerEvent, VoiceKind, VowelFormant, Waveform, ZzfxParams, ZzfxShape, ZzfxSynthesizer,
    lfo_shape_value, poly_blep, spsc_ring_buffer,
};

const SR: f32 = 48_000.0;

fn make_engine() -> (
    SilverWaveAudioEngine,
    SpscProducer<TriggerEvent>,
    SpscConsumer<OrbitRmsReport>,
) {
    let (event_tx, event_rx) = spsc_ring_buffer::<TriggerEvent>(1024);
    let (_asset_tx, asset_rx) = spsc_ring_buffer::<AssetMessage>(64);
    let (rms_tx, rms_rx) = spsc_ring_buffer::<OrbitRmsReport>(256);
    let engine = SilverWaveAudioEngine::new(
        EngineConfig {
            max_voices: 8,
            num_orbits: 4,
            ..EngineConfig::default()
        },
        EngineChannels {
            event_rx,
            asset_rx,
            rms_tx,
        },
    );
    (engine, event_tx, rms_rx)
}

/// Steady-state test tone: fast attack, sustain locked at 1.0 after a short
/// decay so any output difference is attributable to modulation alone.
fn base_event() -> TriggerEvent {
    let mut ev = TriggerEvent::default_synth(Waveform::Sine, 220.0);
    ev.attack = 0.001;
    ev.decay = 0.01;
    ev.sustain = 1.0;
    ev.release = 0.05;
    ev.duration_samples = 96_000;
    ev
}

fn render_blocks(
    engine: &mut SilverWaveAudioEngine,
    tx: &mut SpscProducer<TriggerEvent>,
    ev: TriggerEvent,
    blocks: usize,
) -> Vec<f32> {
    let mut ev = ev;
    ev.trigger_sample = engine.current_sample_frame;
    tx.push(ev).unwrap();
    let mut out = Vec::with_capacity(blocks * 512 * 2);
    for _ in 0..blocks {
        let mut blk = [0.0f32; 512 * 2];
        engine.process_block(&mut blk, 2);
        out.extend_from_slice(&blk);
    }
    out
}

fn energy(buf: &[f32]) -> f32 {
    buf.iter().map(|x| x * x).sum()
}

fn channel_energy(buf: &[f32], channel: usize) -> f32 {
    buf.iter().skip(channel).step_by(2).map(|x| x * x).sum()
}

/// Constant-valued continuous pattern (value `v` at every cycle position).
fn constant_pattern(v: f64) -> Pattern<f64> {
    Pattern::new(move |state| vec![Hap::continuous(state.span, v, Context::empty())])
}

#[test]
fn local_gain_lfo_modulation_audibly_reduces_energy() {
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 24)
    };
    let mut ev = base_event();
    ev.mod_gain_rate = 5.0;
    ev.mod_gain_depth = 0.9;
    ev.mod_shape = LfoShape::Sine;
    let (mut e, mut tx, _r) = make_engine();
    let modulated = render_blocks(&mut e, &mut tx, ev, 24);

    let (ep, em) = (energy(&plain), energy(&modulated));
    assert!(ep > 0.0, "plain render must be audible");
    assert!(em > 0.0, "modulated render must remain audible");
    assert!(
        em < ep * 0.75,
        "gain LFO must measurably reduce energy: plain={ep} mod={em}"
    );
    assert_ne!(plain, modulated);
}

#[test]
fn local_lpf_lfo_modulation_changes_output() {
    let mk = |modulated: bool| {
        // Fundamental (1100 Hz) sits right at the 1000 Hz base cutoff, so the
        // +/-2-octave sweep strongly changes how much of it passes.
        let mut ev = TriggerEvent::default_synth(Waveform::Sawtooth, 1100.0);
        ev.attack = 0.001;
        ev.decay = 0.01;
        ev.sustain = 1.0;
        ev.duration_samples = 192_000;
        ev.lpf = 1000.0;
        if modulated {
            ev.mod_lpf_rate = 3.0;
            ev.mod_lpf_depth = 4.0; // +/-2 octaves around 1000 Hz
            ev.mod_shape = LfoShape::Sine;
        }
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, ev, 32)
    };
    let (plain, modulated) = (mk(false), mk(true));
    let (ep, em) = (energy(&plain), energy(&modulated));
    assert!(ep > 0.0 && em > 0.0);
    let ratio = em / ep;
    assert!(
        ratio < 0.9 || ratio > 1.1,
        "LPF LFO must change output energy by >10%: ratio={ratio}"
    );
    assert_ne!(plain, modulated);
}

#[test]
fn local_pan_lfo_modulation_creates_stereo_imbalance() {
    let max_imbalance = |buf: &[f32]| -> f32 {
        // Per 512-frame block imbalance |EL-ER| / (EL+ER).
        let mut worst = 0.0f32;
        for blk in buf.chunks_exact(512 * 2) {
            let (el, er) = (channel_energy(blk, 0), channel_energy(blk, 1));
            if el + er > 0.0 {
                worst = worst.max((el - er).abs() / (el + er));
            }
        }
        worst
    };

    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 24)
    };
    let mut ev = base_event();
    ev.mod_pan_rate = 2.0;
    ev.mod_pan_depth = 0.9;
    ev.mod_shape = LfoShape::Sine;
    let (mut e, mut tx, _r) = make_engine();
    let modulated = render_blocks(&mut e, &mut tx, ev, 24);

    assert!(
        max_imbalance(&plain) < 0.01,
        "plain pan=0.5 render must stay centred"
    );
    assert!(
        max_imbalance(&modulated) > 0.25,
        "pan LFO must sweep the image off-centre (got {})",
        max_imbalance(&modulated)
    );
}

#[test]
fn shared_evaluator_gain_lane_modulates_orbit() {
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 4)
    };
    let (mut e, mut tx, _r) = make_engine();
    assert!(e.modulation.is_empty());
    e.register_modulation_lane(
        ControlBusId::NamedSharedBus {
            bus_index: 0,
            param: ModulatableParam::Gain,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(0.25),
    );
    assert_eq!(e.modulation.lane_count(), 1);
    let modulated = render_blocks(&mut e, &mut tx, base_event(), 4);

    let (ep, em) = (energy(&plain), energy(&modulated));
    assert!(ep > 0.0 && em > 0.0);
    // Absolute gain multiplier 0.25 -> energy ~1/16 of plain.
    assert!(
        em < ep * 0.15,
        "shared Gain lane 0.25 must scale energy down: plain={ep} mod={em}"
    );
}

#[test]
fn voice_local_evaluator_pan_lane_targets_slot() {
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 2)
    };
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::Pan,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(1.0), // hard right
    );
    let modulated = render_blocks(&mut e, &mut tx, base_event(), 2);

    assert!(channel_energy(&plain, 0) > 0.0);
    assert!(
        channel_energy(&modulated, 0) < channel_energy(&plain, 0) * 0.01,
        "pan=1.0 lane must silence the left channel"
    );
    assert!(channel_energy(&modulated, 1) > 0.0);
}

#[test]
fn shared_evaluator_lpf_lane_and_empty_lane() {
    // LPF lane at 100 Hz heavily damps a 20 kHz-open sawtooth.
    let mk_saw = || {
        let mut ev = TriggerEvent::default_synth(Waveform::Sawtooth, 220.0);
        ev.attack = 0.001;
        ev.decay = 0.01;
        ev.sustain = 1.0;
        ev.duration_samples = 96_000;
        ev
    };
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, mk_saw(), 4)
    };
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::NamedSharedBus {
            bus_index: 0,
            param: ModulatableParam::LpfCutoffHz,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(100.0),
    );
    let filtered = render_blocks(&mut e, &mut tx, mk_saw(), 4);
    assert!(
        energy(&filtered) < energy(&plain) * 0.5,
        "100 Hz shared LPF lane must attenuate energy"
    );

    // An empty-query lane evaluates to 0.0 on both ramp endpoints -> silence.
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::NamedSharedBus {
            bus_index: 0,
            param: ModulatableParam::Gain,
        },
        ModulationRate::AudioRateSampleExact,
        Pattern::new(|_| Vec::new()),
    );
    let silenced = render_blocks(&mut e, &mut tx, base_event(), 2);
    assert!(
        energy(&silenced) < 1.0e-9,
        "empty-pattern Gain lane (0.0) must mute the voice"
    );
}

#[test]
fn crossfader_gain_scene_modulates_render() {
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 4)
    };
    let (mut e, mut tx, _r) = make_engine();
    e.crossfader.set_scene_param(0, ModulatableParam::Gain, 1.0);
    e.crossfader
        .set_scene_param(1, ModulatableParam::Gain, 0.25);
    e.crossfader.scene_a_id = 0;
    e.crossfader.scene_b_id = 1;
    e.crossfader.xfader_position = 1.0; // full Scene B
    assert!(e.crossfader.has_scene_param(ModulatableParam::Gain));
    assert!(!e.crossfader.has_scene_param(ModulatableParam::Pan));
    let modulated = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert!(
        energy(&modulated) < energy(&plain) * 0.15,
        "crossfader Gain 0.25 must scale energy down"
    );
}

#[test]
fn modulated_render_is_deterministic_and_differs_from_plain() {
    let mk = |modulated: bool| {
        let mut ev = base_event();
        if modulated {
            ev.mod_gain_rate = 4.0;
            ev.mod_gain_depth = 0.8;
            ev.mod_lpf_rate = 2.0;
            ev.mod_lpf_depth = 2.0;
            ev.mod_pan_rate = 1.5;
            ev.mod_pan_depth = 0.5;
            ev.mod_shape = LfoShape::Tri;
            ev.lpf = 4000.0;
        }
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, ev, 6)
    };
    let a = mk(true);
    let b = mk(true);
    assert_eq!(a, b, "modulated renders must be bit-deterministic");
    let plain = mk(false);
    assert_ne!(a, plain, "modulated render must differ from plain");
}

#[test]
fn mid_block_onset_modulated_voice_silent_before_onset() {
    let (mut e, mut tx, _r) = make_engine();
    let mut ev = base_event();
    ev.mod_gain_rate = 5.0;
    ev.mod_gain_depth = 0.9;
    ev.trigger_sample = e.current_sample_frame + 100;
    tx.push(ev).unwrap();
    let mut blk = [0.0f32; 512 * 2];
    e.process_block(&mut blk, 2);
    assert!(
        blk[..100 * 2].iter().all(|&x| x == 0.0),
        "frames before the onset must be silent"
    );
    assert!(
        energy(&blk[100 * 2..]) > 0.0,
        "frames after the onset must be audible"
    );
}

#[test]
fn modulation_with_partial_final_block() {
    // 500 frames is not a multiple of the 64-frame sub-block quantum.
    let render500 = |modulated: bool| {
        let mut ev = base_event();
        if modulated {
            ev.mod_gain_rate = 7.0;
            ev.mod_gain_depth = 0.9;
        }
        let (mut e, mut tx, _r) = make_engine();
        ev.trigger_sample = e.current_sample_frame;
        tx.push(ev).unwrap();
        let mut out = vec![0.0f32; 500 * 2];
        e.process_block(&mut out, 2);
        out
    };
    let (plain, modulated) = (render500(false), render500(true));
    assert!(energy(&plain) > 0.0 && energy(&modulated) > 0.0);
    assert_ne!(plain, modulated);
}

#[test]
fn modulation_unit_edges_and_evaluator_tail() {
    // LFO shape mapping, including fract wrapping and the square edge.
    assert!((lfo_shape_value(LfoShape::Sine, 0.0) - 0.5).abs() < 1.0e-6);
    assert!((lfo_shape_value(LfoShape::Sine, 0.25) - 1.0).abs() < 1.0e-6);
    assert!((lfo_shape_value(LfoShape::Tri, 0.0)).abs() < 1.0e-6);
    assert!((lfo_shape_value(LfoShape::Tri, 0.25) - 0.5).abs() < 1.0e-6);
    assert!((lfo_shape_value(LfoShape::Tri, 0.5) - 1.0).abs() < 1.0e-6);
    assert!((lfo_shape_value(LfoShape::Saw, 1.25) - 0.25).abs() < 1.0e-6);
    assert_eq!(lfo_shape_value(LfoShape::Square, 0.25), 1.0);
    assert_eq!(lfo_shape_value(LfoShape::Square, 0.75), 0.0);
    assert_eq!(lfo_shape_value(LfoShape::Square, 2.75), 0.0);

    // Offset beyond the sub-block clamps to the end value.
    let fr = ControlSubBlockFrame {
        sub_block_len: 64,
        start_value: 0.0,
        end_value: 2.0,
        ..ControlSubBlockFrame::default()
    };
    assert_eq!(fr.sample_at(999), 2.0);
    let mut table = ModulationBusTable::default();
    assert!(table.apply_sub_block_ramp(ModulatableParam::Gain, 0.0, 1.0));
    assert_eq!(table.value_at(ModulatableParam::Gain, 999, 64), 1.0);
    table.reset_neutral(1.0, 0.5, 20_000.0, 0.0);
    assert_eq!(table.dirty_mask, 0);
    assert_eq!(table.value_at(ModulatableParam::Gain, 32, 64), 1.0);
    assert_eq!(table.value_at(ModulatableParam::Pan, 32, 64), 0.5);
    assert_eq!(
        table.value_at(ModulatableParam::LpfCutoffHz, 32, 64),
        20_000.0
    );

    // Evaluator tail sub-block: 100 frames = 64 + 36.
    let mut eval = PatternModulationEvaluator::new();
    assert!(eval.is_empty());
    eval.register_lane(
        ControlBusId::VoiceLocal {
            stream_id: 1,
            param: ModulatableParam::Pan,
        },
        ModulationRate::ControlRateSubBlock,
        sine(),
    );
    assert_eq!(eval.lane_count(), 1);
    let mut frames = [ControlSubBlockFrame::default(); 4];
    let written = eval.evaluate_modulation_sub_blocks(
        Rational64::zero(),
        Rational64::new_const(1, 480),
        0,
        100,
        &mut frames,
    );
    assert_eq!(written, 2);
    assert_eq!(frames[0].sub_block_len, 64);
    assert_eq!(frames[1].sub_block_len, 36);

    // Crossfader clamps: scene id > 15 folds onto scene 15; position clamps.
    let mut bank = CrossfaderSceneBank::new();
    bank.set_scene_param(200, ModulatableParam::Gain, 0.3);
    bank.scene_a_id = 15;
    bank.scene_b_id = 200;
    assert_eq!(bank.interpolate_param(ModulatableParam::Gain, 9.0), 0.3);
    bank.set_scene_param(0, ModulatableParam::LpfCutoffHz, 0.0);
    bank.set_scene_param(1, ModulatableParam::LpfCutoffHz, 2.0);
    bank.scene_a_id = 0;
    bank.scene_b_id = 1;
    bank.xfader_position = 2.0;
    assert_eq!(
        bank.interpolate_param(ModulatableParam::LpfCutoffHz, 9.0),
        2.0
    );
    bank.xfader_position = -1.0;
    assert_eq!(
        bank.interpolate_param(ModulatableParam::LpfCutoffHz, 9.0),
        0.0
    );
}

#[test]
fn orbit_residual_edges() {
    // Monitor limiter topologies.
    let mut soft = OrbitMonitor {
        limiter_type: LimiterType::Softclip,
        ..OrbitMonitor::default()
    };
    let (sl, sr_) = soft.process_frame(2.0, -2.0);
    assert!(sl.is_finite() && sr_.is_finite() && sl.abs() < 2.0 && sr_.abs() < 2.0);
    let (rms, pl, pr) = soft.take_rms_and_peak();
    assert!(rms > 0.0 && pl > 0.0 && pr > 0.0);

    let mut look = OrbitMonitor::default();
    assert_eq!(look.process_frame(5.0, -5.0), (1.0, -1.0));
    assert_eq!(look.process_frame(f32::NAN, f32::INFINITY), (0.0, 0.0));

    // Duck recovery runs all the way back to unity and stays there.
    let mut duck = DuckSidechainState::default();
    duck.trigger_duck(0.8, 0.001, SR);
    let mut g = 0.0;
    for _ in 0..500 {
        g = duck.next_gain();
    }
    assert_eq!(g, 1.0);
    assert_eq!(duck.next_gain(), 1.0);
    // A zero-depth duck does not pull the (already unity) gain down.
    duck.trigger_duck(0.0, 0.1, SR);
    assert_eq!(duck.current_gain, 1.0);

    // Delay (unlocked): primes and echoes.
    let mut dly = OrbitDelay::new(4096);
    let mut tail = 0.0f32;
    for _ in 0..2000 {
        let (l, r) = dly.process_sample(0.5, 0.5, 0.8, 0.01, 0.5, false, 0.5, SR);
        tail += l * l + r * r;
    }
    assert!(tail > 0.0);

    // Reverb IR swap to None, then a long run past the crossfade.
    let mut rev = OrbitReverb::new(42);
    rev.swap_impulse_response(None, SR);
    let mut e = 0.0f32;
    for _ in 0..5000 {
        let (l, r) = rev.process_sample(0.4, -0.3, 0.7, 0.8, 0.3);
        assert!(l.is_finite() && r.is_finite());
        e += l * l + r * r;
    }
    assert!(e > 0.0);

    // Leslie: dry early-out and clamped-extreme sizes stay finite.
    let mut les = OrbitLeslie::default();
    assert_eq!(les.process_sample(0.5, 0.5, 0.0, 6.0, 0.3, SR), (0.0, 0.0));
    for lsize in [0.0f32, 100.0] {
        let (l, r) = les.process_sample(0.5, -0.5, 0.8, 6.7, lsize, SR);
        assert!(l.is_finite() && r.is_finite());
    }

    // Block buffer clear past capacity / zero-length clears are no-ops.
    let mut buf = AudioBlockBuffer::with_capacity(4);
    buf.left.iter_mut().for_each(|x| *x = 1.0);
    buf.clear(10_000);
    assert!(buf.left.iter().all(|&x| x == 0.0));
    buf.clear(0);

    // Freeze playback replays the captured block, then releases cleanly.
    // A normal pass first captures the monitored signal into the freeze ring.
    let mut bus = OrbitBus::new(0, 64, 7);
    for i in 0..64 {
        bus.synth_bus.left[i] = (i as f32) * 0.01;
        bus.synth_bus.right[i] = -(i as f32) * 0.01;
    }
    bus.process_orbit_block(64, SR);
    let frozen_l = bus.synth_bus.left.clone();
    let frozen_r = bus.synth_bus.right.clone();
    bus.set_looper_freeze(true, 64);
    for i in 0..64 {
        bus.synth_bus.left[i] = 0.9;
        bus.synth_bus.right[i] = -0.9;
    }
    bus.process_orbit_block(64, SR);
    assert_eq!(bus.synth_bus.left, frozen_l);
    assert_eq!(bus.synth_bus.right, frozen_r);
    bus.set_looper_freeze(false, 0); // loop length clamps to 64
    assert!(!bus.freeze_active);
    for i in 0..64 {
        bus.synth_bus.left[i] = 0.25;
        bus.synth_bus.right[i] = -0.25;
    }
    bus.process_orbit_block(64, SR);
    assert!(bus.synth_bus.left.iter().any(|&x| x != 0.0));

    // Processing more frames than the block capacity clamps, never panics.
    bus.process_orbit_block(128, SR);
}

#[test]
fn synths_residual_edges() {
    // High-frequency PolyBLEP Fourier fallbacks (dt >= 0.06 at 48 kHz).
    for wf in [Waveform::Sawtooth, Waveform::Square] {
        for freq in [3000.0f32, 5000.0] {
            let mut osc = PolyBlepOscillator::new(0.0);
            let mut e = 0.0f32;
            for _ in 0..480 {
                let y = osc.next_sample(wf, freq, SR);
                assert!(
                    y.is_finite() && y.abs() < 2.0,
                    "{wf:?}@{freq} unbounded: {y}"
                );
                e += y * y;
            }
            assert!(e > 0.0, "{wf:?}@{freq} must be audible");
        }
    }

    // Supersaw degenerate unison counts clamp to a single voice.
    let mut saw_gen = SupersawGenerator::new(99);
    let one = saw_gen.next_stereo(440.0, 1, 0.01, 0.5, SR);
    let zero = saw_gen.next_stereo(440.0, 0, 0.01, 0.5, SR);
    assert!(one.0.is_finite() && zero.0.is_finite());
    let (l16, r16) = saw_gen.next_stereo(440.0, 16, 0.02, 0.8, SR);
    assert!(l16.is_finite() && r16.is_finite() && (l16 != 0.0 || r16 != 0.0));

    // Zero seed falls back to a fixed non-zero state; crackle stays bounded.
    let mut ng = NoiseGenerator::new(0);
    for wf in [
        Waveform::WhiteNoise,
        Waveform::PinkNoise,
        Waveform::BrownNoise,
        Waveform::Crackle,
    ] {
        for _ in 0..200 {
            let y = ng.next_sample(wf);
            assert!(y.is_finite() && y.abs() <= 1.0, "{wf:?} unbounded: {y}");
        }
    }

    // ZZFX guard branches: pitch-jump time 0 disables the jump; tremolo with
    // zero LFO period stays unity.
    let params = ZzfxParams {
        enabled: true,
        shape: ZzfxShape::Sine,
        attack: 0.005,
        decay: 0.01,
        sustain_time: 0.02,
        release: 0.01,
        pitch_jump: 100.0,
        pitch_jump_time: 0.0,
        tremolo: 0.8,
        lfo: 0.0,
        ..ZzfxParams::default()
    };
    let mut zz = ZzfxSynthesizer::default();
    let mut sum = 0.0f32;
    for _ in 0..2400 {
        let y = zz.next_sample(&params, SR);
        assert!(y.is_finite());
        sum += y.abs();
    }
    assert!(sum > 0.0);

    // Inline pipe hot-swap crossfade branch.
    let mut pipe = InlineDspPipeVoice::new(Waveform::Sawtooth, 1200.0, 0.8, 2.0);
    pipe.hot_swap(Waveform::Sine, 400.0, 1.0, 1.0, SR);
    let mut e = 0.0f32;
    for _ in 0..480 {
        let y = pipe.next_sample(220.0, SR);
        assert!(y.is_finite());
        e += y * y;
    }
    assert!(e > 0.0);

    // Karplus-Strong at the clamped minimum frequency.
    let mut ks = KarplusStrongPluck::new();
    let kp = KarplusStrongParams {
        freq_hz: 10.0,
        ..KarplusStrongParams::default()
    };
    for _ in 0..128 {
        assert!(ks.next_sample(&kp, SR).is_finite());
    }
}

// ---------------------------------------------------------------------------
// Round 2: precedence arms not exercised above (voice-local Gain/Lpf/Hpf
// evaluator buses, shared Pan/Hpf buses, crossfader Pan/Lpf scenes, the
// evaluator-mut accessor, ignored-lane fallthrough, and the len<=1
// sub-block tail), plus residual orbit/synths/modulation guard branches.
// ---------------------------------------------------------------------------

fn mk_saw_event() -> TriggerEvent {
    let mut ev = TriggerEvent::default_synth(Waveform::Sawtooth, 220.0);
    ev.attack = 0.001;
    ev.decay = 0.01;
    ev.sustain = 1.0;
    ev.duration_samples = 96_000;
    ev
}

#[test]
fn voice_local_gain_and_shared_pan_evaluator_arms() {
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 4)
    };
    assert!(energy(&plain) > 0.0);

    // Voice-local Gain lane (slot evaluator bus) at 0.25: amplitude
    // multiplier, so energy falls to ~1/16.
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::Gain,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(0.25),
    );
    let slot_gain = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert!(
        energy(&slot_gain) < energy(&plain) * 0.15,
        "voice-local Gain lane 0.25 must scale energy down: {}",
        energy(&slot_gain)
    );
    assert!(energy(&slot_gain) > 0.0);

    // Shared Pan lane at 1.0 (hard right) on orbit 0 silences the left
    // channel while the right stays audible.
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::NamedSharedBus {
            bus_index: 0,
            param: ModulatableParam::Pan,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(1.0),
    );
    let shared_pan = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert!(
        channel_energy(&shared_pan, 0) < channel_energy(&plain, 0) * 0.01,
        "shared Pan=1.0 must silence the left channel"
    );
    assert!(channel_energy(&shared_pan, 1) > 0.0);
}

#[test]
fn voice_local_lpf_and_shared_and_slot_hpf_evaluator_arms() {
    let plain_saw = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, mk_saw_event(), 4)
    };
    assert!(energy(&plain_saw) > 0.0);

    // Voice-local Lpf lane at 100 Hz heavily damps the saw partials.
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::LpfCutoffHz,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(100.0),
    );
    let slot_lpf = render_blocks(&mut e, &mut tx, mk_saw_event(), 4);
    assert!(
        energy(&slot_lpf) < energy(&plain_saw) * 0.5,
        "voice-local 100 Hz Lpf lane must attenuate: {} vs {}",
        energy(&slot_lpf),
        energy(&plain_saw)
    );

    // HPF lanes at 800 Hz: a 220 Hz sine sits well below the cutoff, so
    // both the shared-orbit and voice-local Hpf evaluator arms must
    // attenuate it strongly versus the unfiltered (hpf=0) plain render.
    let plain_sine = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 8)
    };
    assert!(energy(&plain_sine) > 0.0);

    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::NamedSharedBus {
            bus_index: 0,
            param: ModulatableParam::HpfCutoffHz,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(800.0),
    );
    let shared_hpf = render_blocks(&mut e, &mut tx, base_event(), 8);
    assert!(
        energy(&shared_hpf) < energy(&plain_sine) * 0.5,
        "shared 800 Hz Hpf lane must attenuate a 220 Hz sine: {} vs {}",
        energy(&shared_hpf),
        energy(&plain_sine)
    );

    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::HpfCutoffHz,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(800.0),
    );
    let slot_hpf = render_blocks(&mut e, &mut tx, base_event(), 8);
    assert!(
        energy(&slot_hpf) < energy(&plain_sine) * 0.5,
        "voice-local 800 Hz Hpf lane must attenuate a 220 Hz sine: {} vs {}",
        energy(&slot_hpf),
        energy(&plain_sine)
    );
    assert_ne!(shared_hpf, plain_sine);
    assert_ne!(slot_hpf, plain_sine);
}

#[test]
fn crossfader_pan_and_lpf_arms_and_slot_precedence_over_crossfader() {
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 4)
    };

    // Crossfader Pan: Scene B hard right at xfader_position 1.0.
    let (mut e, mut tx, _r) = make_engine();
    e.crossfader.set_scene_param(0, ModulatableParam::Pan, 0.0);
    e.crossfader.set_scene_param(1, ModulatableParam::Pan, 1.0);
    e.crossfader.scene_a_id = 0;
    e.crossfader.scene_b_id = 1;
    e.crossfader.xfader_position = 1.0;
    let xf_pan = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert!(
        channel_energy(&xf_pan, 0) < channel_energy(&plain, 0) * 0.01,
        "crossfader Pan=1.0 must silence the left channel"
    );
    assert!(channel_energy(&xf_pan, 1) > 0.0);

    // Precedence: the voice-local evaluator Pan lane is applied after the
    // crossfader, so a slot lane at 0.0 (hard left) overrides xf Pan=1.0.
    let (mut e, mut tx, _r) = make_engine();
    e.crossfader.set_scene_param(0, ModulatableParam::Pan, 0.0);
    e.crossfader.set_scene_param(1, ModulatableParam::Pan, 1.0);
    e.crossfader.scene_a_id = 0;
    e.crossfader.scene_b_id = 1;
    e.crossfader.xfader_position = 1.0;
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::Pan,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(0.0),
    );
    let slot_wins = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert!(
        channel_energy(&slot_wins, 1) < channel_energy(&plain, 1) * 0.01,
        "voice-local Pan=0.0 must override crossfader Pan=1.0 (right silent)"
    );
    assert!(channel_energy(&slot_wins, 0) > 0.0);

    // Crossfader Lpf: Scene B at 100 Hz damps the saw.
    let plain_saw = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, mk_saw_event(), 4)
    };
    let (mut e, mut tx, _r) = make_engine();
    e.crossfader
        .set_scene_param(0, ModulatableParam::LpfCutoffHz, 20_000.0);
    e.crossfader
        .set_scene_param(1, ModulatableParam::LpfCutoffHz, 100.0);
    e.crossfader.scene_a_id = 0;
    e.crossfader.scene_b_id = 1;
    e.crossfader.xfader_position = 1.0;
    let xf_lpf = render_blocks(&mut e, &mut tx, mk_saw_event(), 4);
    assert!(
        energy(&xf_lpf) < energy(&plain_saw) * 0.5,
        "crossfader Lpf=100 must attenuate the saw: {} vs {}",
        energy(&xf_lpf),
        energy(&plain_saw)
    );

    // Precedence over the local LFO bus: a sweeping local Lpf LFO around
    // 1000 Hz must not undo the crossfader's constant 100 Hz cutoff.
    let mut ev = mk_saw_event();
    ev.lpf = 1000.0;
    ev.mod_lpf_rate = 3.0;
    ev.mod_lpf_depth = 4.0;
    ev.mod_shape = LfoShape::Sine;
    let (mut e, mut tx, _r) = make_engine();
    e.crossfader
        .set_scene_param(1, ModulatableParam::LpfCutoffHz, 100.0);
    e.crossfader.scene_a_id = 0;
    e.crossfader.scene_b_id = 1;
    e.crossfader.xfader_position = 1.0;
    let xf_over_local = render_blocks(&mut e, &mut tx, ev, 4);
    assert!(
        energy(&xf_over_local) < energy(&plain_saw) * 0.5,
        "crossfader Lpf must override the local Lpf LFO: {}",
        energy(&xf_over_local)
    );
}

#[test]
fn gain_sources_multiply_together() {
    // Gain is the precedence exception: every active source multiplies.
    // Shared 0.5 x voice-local 0.5 x crossfader 0.5 = 0.125 amplitude,
    // i.e. ~1/64 of the plain energy.
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 4)
    };
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::NamedSharedBus {
            bus_index: 0,
            param: ModulatableParam::Gain,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(0.5),
    );
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::Gain,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(0.5),
    );
    e.crossfader.set_scene_param(1, ModulatableParam::Gain, 0.5);
    e.crossfader.scene_a_id = 0;
    e.crossfader.scene_b_id = 1;
    e.crossfader.xfader_position = 1.0;
    let combined = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert!(energy(&combined) > 0.0, "combined gain must stay audible");
    assert!(
        energy(&combined) < energy(&plain) * 0.05,
        "0.5^3 gain product must scale energy to ~1/64: {} vs {}",
        energy(&combined),
        energy(&plain)
    );
}

#[test]
fn modulation_evaluator_mut_accessor_wires_lane() {
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 4)
    };
    let (mut e, mut tx, _r) = make_engine();
    let evaluator = e.modulation_evaluator_mut();
    assert!(evaluator.is_empty());
    evaluator.register_lane(
        ControlBusId::NamedSharedBus {
            bus_index: 0,
            param: ModulatableParam::Gain,
        },
        ModulationRate::AudioRateSampleExact,
        constant_pattern(0.25),
    );
    assert_eq!(evaluator.lane_count(), 1);
    assert_eq!(e.modulation.lane_count(), 1);
    let modulated = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert!(
        energy(&modulated) < energy(&plain) * 0.15,
        "lane registered via modulation_evaluator_mut must take effect"
    );
}

#[test]
fn out_of_range_lanes_are_ignored_bit_exact() {
    // Every parameter is now routed, so the only lanes that must leave
    // the render bit-identical are ones addressing a voice slot beyond
    // the pool or an orbit bus beyond MAX_ORBITS (their frames are
    // evaluated but never applied to a sounding voice/orbit).
    let plain = {
        let (mut e, mut tx, _r) = make_engine();
        render_blocks(&mut e, &mut tx, base_event(), 4)
    };
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 99,
            param: ModulatableParam::Pan,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(1.0),
    );
    e.register_modulation_lane(
        ControlBusId::NamedSharedBus {
            bus_index: 99,
            param: ModulatableParam::Gain,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(0.0),
    );
    assert_eq!(e.modulation.lane_count(), 2);
    let ignored = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert_eq!(
        ignored, plain,
        "out-of-range lanes must not alter the render"
    );
}

#[test]
fn tail_sub_block_of_length_one_uses_end_value() {
    // A 65-frame block is 64 + 1: the tail sub-block evaluates with
    // eval_len == 1, so value_at must return the ramp end value.
    let render65 = |modulated: bool| {
        let (mut e, mut tx, _r) = make_engine();
        if modulated {
            e.register_modulation_lane(
                ControlBusId::NamedSharedBus {
                    bus_index: 0,
                    param: ModulatableParam::Gain,
                },
                ModulationRate::ControlRateSubBlock,
                constant_pattern(0.25),
            );
            e.register_modulation_lane(
                ControlBusId::VoiceLocal {
                    stream_id: 0,
                    param: ModulatableParam::Gain,
                },
                ModulationRate::ControlRateSubBlock,
                constant_pattern(0.25),
            );
        }
        let mut ev = base_event();
        ev.trigger_sample = e.current_sample_frame;
        tx.push(ev).unwrap();
        let mut out = vec![0.0f32; 65 * 2];
        e.process_block(&mut out, 2);
        out
    };
    let (plain, modulated) = (render65(false), render65(true));
    assert!(energy(&plain) > 0.0 && energy(&modulated) > 0.0);
    assert_ne!(plain, modulated);
    assert!(
        energy(&modulated) < energy(&plain) * 0.05,
        "shared 0.25 x slot 0.25 gain must scale the 65-frame render down"
    );

    // Direct len<=1 edges on the bus table and the sub-block frame.
    let mut table = ModulationBusTable::default();
    assert_eq!(table.dirty_mask, 0);
    assert!(table.apply_sub_block_ramp(ModulatableParam::Gain, 0.0, 2.0));
    assert_eq!(table.value_at(ModulatableParam::Gain, 0, 1), 2.0);
    assert_eq!(table.value_at(ModulatableParam::Gain, 7, 0), 2.0);
    // Re-applying the identical ramp reports no change and clears dirty.
    assert!(!table.apply_sub_block_ramp(ModulatableParam::Gain, 0.0, 2.0));
    assert!(!table.is_dirty(ModulatableParam::Gain));

    let fr = ControlSubBlockFrame {
        sub_block_len: 1,
        start_value: 3.0,
        end_value: 7.0,
        ..ControlSubBlockFrame::default()
    };
    assert_eq!(fr.sample_at(0), 7.0);
    assert_eq!(fr.sample_at(50), 7.0);
    let fr0 = ControlSubBlockFrame {
        sub_block_len: 0,
        start_value: 3.0,
        end_value: 7.0,
        ..ControlSubBlockFrame::default()
    };
    assert_eq!(fr0.sample_at(0), 7.0);

    // Evaluator no-op guards: zero frames, empty lane set, empty output,
    // and an output buffer too small for every lane/sub-block.
    let eval = PatternModulationEvaluator::default();
    assert!(eval.is_empty());
    let mut frames = [ControlSubBlockFrame::default(); 4];
    assert_eq!(
        eval.evaluate_modulation_sub_blocks(
            Rational64::zero(),
            Rational64::new_const(1, 480),
            0,
            64,
            &mut frames,
        ),
        0
    );
    let mut eval2 = PatternModulationEvaluator::new();
    eval2.register_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::Gain,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(1.0),
    );
    eval2.register_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::Pan,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(0.5),
    );
    assert_eq!(
        eval2.evaluate_modulation_sub_blocks(
            Rational64::zero(),
            Rational64::new_const(1, 480),
            0,
            0,
            &mut frames,
        ),
        0
    );
    let mut empty: [ControlSubBlockFrame; 0] = [];
    assert_eq!(
        eval2.evaluate_modulation_sub_blocks(
            Rational64::zero(),
            Rational64::new_const(1, 480),
            0,
            64,
            &mut empty,
        ),
        0
    );
    let mut one = [ControlSubBlockFrame::default(); 1];
    assert_eq!(
        eval2.evaluate_modulation_sub_blocks(
            Rational64::zero(),
            Rational64::new_const(1, 480),
            0,
            64,
            &mut one,
        ),
        1,
        "output overflow must stop at capacity, not panic"
    );

    // Crossfader with nothing locked interpolates the default value, and
    // its Default construction matches new().
    let bank = CrossfaderSceneBank::default();
    assert_eq!(bank, CrossfaderSceneBank::new());
    assert!(!bank.has_scene_param(ModulatableParam::Gain));
    assert_eq!(bank.interpolate_param(ModulatableParam::Gain, 0.75), 0.75);

    // Frame default is the shared Gain bus at full sub-block length.
    let dflt = ControlSubBlockFrame::default();
    assert_eq!(dflt.sub_block_len, 64);
    assert_eq!(
        dflt.bus_id,
        ControlBusId::NamedSharedBus {
            bus_index: 0,
            param: ModulatableParam::Gain,
        }
    );
    assert_eq!(dflt.rate, ModulationRate::ControlRateSubBlock);
}

#[test]
fn orbit_bypass_zero_rms_lock_and_shallow_duck_edges() {
    // Bypass limiter passes finite samples through unclamped, and a
    // zero-sample monitor reports exact silence.
    let mut mon = OrbitMonitor {
        limiter_type: LimiterType::Bypass,
        ..OrbitMonitor::default()
    };
    assert_eq!(mon.take_rms_and_peak(), (0.0, 0.0, 0.0));
    assert_eq!(mon.process_frame(2.0, -3.0), (2.0, -3.0));
    let (rms, pl, pr) = mon.take_rms_and_peak();
    assert!((rms - 6.5f32.sqrt()).abs() < 1.0e-6);
    assert_eq!((pl, pr), (2.0, 3.0));
    assert_eq!(mon.take_rms_and_peak(), (0.0, 0.0, 0.0));

    // Default monitor is the lookahead limiter at unity-ready zero state.
    let dflt = OrbitMonitor::default();
    assert_eq!(dflt.limiter_type, LimiterType::LookaheadLimiter);
    assert_eq!(dflt.sample_count, 0);

    // Zero/negative delay send is an exact early-out.
    let mut dly = OrbitDelay::new(4096);
    assert_eq!(
        dly.process_sample(0.9, 0.9, 0.0, 0.01, 0.5, false, 0.5, SR),
        (0.0, 0.0)
    );
    assert_eq!(
        dly.process_sample(0.9, 0.9, -1.0, 0.01, 0.5, false, 0.5, SR),
        (0.0, 0.0)
    );

    // Locked delay: 0.25 cycles at 0.5 cps = 0.5 s = 24000 frames, which
    // clamps to cap-1 = 4095 frames in this 4096-frame line. An impulse
    // burst at the head must echo back around that delay.
    let mut locked = OrbitDelay::new(4096);
    let mut tail = 0.0f32;
    for i in 0..9000 {
        let inp = if i < 200 { 0.9 } else { 0.0 };
        let (l, r) = locked.process_sample(inp, inp, 0.8, 0.25, 0.5, true, 0.5, SR);
        assert!(l.is_finite() && r.is_finite());
        if (4000..5200).contains(&i) {
            tail += l * l + r * r;
        }
    }
    assert!(tail > 0.0, "locked delay must echo the head burst");

    // Locked with cps == 0: the divisor clamps to 0.05, never divides by 0.
    let mut l0 = OrbitDelay::new(4096);
    for _ in 0..256 {
        let (l, r) = l0.process_sample(0.5, -0.5, 0.8, 0.25, 0.5, true, 0.0, SR);
        assert!(l.is_finite() && r.is_finite());
    }

    // A shallower duck never overrides a deeper one already in flight
    // (min semantics), and recovery still advances from the deep floor.
    let mut duck = DuckSidechainState::default();
    assert_eq!((duck.current_gain, duck.step_per_sample), (1.0, 0.0));
    duck.trigger_duck(1.0, 0.1, SR);
    assert_eq!(duck.current_gain, 0.0);
    duck.trigger_duck(0.1, 0.1, SR);
    assert_eq!(
        duck.current_gain, 0.0,
        "shallower duck must not raise the gain mid-duck"
    );
    assert_eq!(duck.next_gain(), 0.0);
    assert!(
        duck.next_gain() > 0.0,
        "recovery must advance from the floor"
    );
}

#[test]
fn synths_polyblep_guard_regions_fallback_and_defaults() {
    // poly_blep guard and region edges (exact values from the definition).
    assert_eq!(poly_blep(0.3, 0.0), 0.0);
    assert_eq!(poly_blep(0.3, -2.0), 0.0);
    assert!((poly_blep(0.0, 0.1) + 1.0).abs() < 1.0e-6);
    assert!((poly_blep(0.05, 0.1) + 0.25).abs() < 1.0e-6);
    assert_eq!(poly_blep(0.5, 0.1), 0.0);
    assert!((poly_blep(0.95, 0.1) - 0.25).abs() < 1.0e-6);
    assert!((poly_blep(1.0, 0.1) - 1.0).abs() < 1.0e-6);

    // Waveforms outside Sine/Saw/Square/Triangle hit the fallback arm,
    // which is exactly the sine formula at the same phase/dt.
    for wf in [
        Waveform::Supersaw,
        Waveform::WhiteNoise,
        Waveform::PinkNoise,
        Waveform::BrownNoise,
        Waveform::Crackle,
    ] {
        let mut sine = PolyBlepOscillator::new(0.13);
        let mut fall = PolyBlepOscillator::new(0.13);
        for _ in 0..128 {
            assert_eq!(
                sine.next_sample(Waveform::Sine, 440.0, SR),
                fall.next_sample(wf, 440.0, SR),
                "{wf:?} fallback must match the sine arm"
            );
        }
    }

    // Zero frequency: dt == 0, so the saw path is the naive ramp with the
    // poly_blep guard contributing 0, and the phase never advances.
    let mut osc = PolyBlepOscillator::new(0.25);
    let y0 = osc.next_sample(Waveform::Sawtooth, 0.0, SR);
    assert_eq!(y0, -0.5);
    assert_eq!(osc.next_sample(Waveform::Sawtooth, 0.0, SR), y0);

    // Derived/manual Default constructions match the explicit ones and
    // produce identical sample streams.
    let kp = KarplusStrongParams {
        freq_hz: 220.0,
        ..KarplusStrongParams::default()
    };
    let mut ks_d = KarplusStrongPluck::default();
    let mut ks_n = KarplusStrongPluck::new();
    for _ in 0..64 {
        assert_eq!(ks_d.next_sample(&kp, SR), ks_n.next_sample(&kp, SR));
    }

    let mut ng_d = NoiseGenerator::default();
    let mut ng_n = NoiseGenerator::new(0x1234_5678_9ABC_DEF0);
    for wf in [
        Waveform::WhiteNoise,
        Waveform::PinkNoise,
        Waveform::BrownNoise,
        Waveform::Crackle,
    ] {
        assert_eq!(ng_d.next_sample(wf), ng_n.next_sample(wf));
    }

    let mut ss_d = SupersawGenerator::default();
    let mut ss_n = SupersawGenerator::new(0x517C_C1B7_2722_0A95);
    assert_eq!(
        ss_d.next_stereo(440.0, 4, 0.01, 0.5, SR),
        ss_n.next_stereo(440.0, 4, 0.01, 0.5, SR)
    );

    let mut pipe_d = InlineDspPipeVoice::default();
    let mut pipe_n = InlineDspPipeVoice::new(Waveform::Sawtooth, 1200.0, 0.8, 2.0);
    for _ in 0..32 {
        assert_eq!(pipe_d.next_sample(220.0, SR), pipe_n.next_sample(220.0, SR));
    }

    // FM default state is zeroed phases/outputs; two defaults render the
    // identical deterministic 2-op stream.
    let ops: [FmOpParams; 8] = core::array::from_fn(|_| FmOpParams::default());
    let matrix = [[0.0f32; 8]; 8];
    let mut fm_d = FmMatrixSynthesizer::default();
    let mut fm_d2 = FmMatrixSynthesizer::default();
    assert_eq!(fm_d.phases, [0.0; 8]);
    assert_eq!(fm_d.prev_outputs, [0.0; 8]);
    for _ in 0..32 {
        let a = fm_d.next_sample(220.0, SR, 1.5, 1.0, 0.8, &ops, &matrix);
        let b = fm_d2.next_sample(220.0, SR, 1.5, 1.0, 0.8, &ops, &matrix);
        assert!(a.is_finite());
        assert_eq!(a, b);
    }
}

#[test]
fn synths_triangle_square_blep_additive_and_fm_matrix_arms() {
    // Triangle arm: integrator-based, clamped to [-1, 1], audible at 440 Hz.
    let mut tri = PolyBlepOscillator::new(0.0);
    let mut e = 0.0f32;
    for _ in 0..480 {
        let y = tri.next_sample(Waveform::Triangle, 440.0, SR);
        assert!(y.is_finite() && y.abs() <= 1.0);
        e += y * y;
    }
    assert!(e > 0.0, "triangle PolyBLEP must be audible");

    // Low-frequency square/saw take the PolyBLEP (dt < 0.06) else arms.
    for wf in [Waveform::Square, Waveform::Sawtooth] {
        let mut osc = PolyBlepOscillator::new(0.0);
        let mut e = 0.0f32;
        for _ in 0..480 {
            let y = osc.next_sample(wf, 220.0, SR);
            assert!(y.is_finite() && y.abs() < 2.0, "{wf:?}@220 unbounded");
            e += y * y;
        }
        assert!(e > 0.0, "{wf:?}@220 blep path must be audible");
    }

    // Additive oscillator: zero partials sum to exact silence; a 3-partial
    // stack at 220 Hz is audible and deterministic.
    let mut partials = [0.0f32; 64];
    partials[0] = 1.0;
    partials[1] = 0.5;
    partials[2] = 0.25;
    let phases = [0.0f32; 64];
    let mut add0 = AdditiveOscillator::default();
    assert_eq!(add0.next_sample(220.0, SR, 0, &partials, &phases), 0.0);
    let mut add = AdditiveOscillator::default();
    let mut add2 = AdditiveOscillator::default();
    let mut e = 0.0f32;
    for _ in 0..480 {
        let (a, b) = (
            add.next_sample(220.0, SR, 3, &partials, &phases),
            add2.next_sample(220.0, SR, 3, &partials, &phases),
        );
        assert!(a.is_finite());
        assert_eq!(a, b);
        e += a * a;
    }
    assert!(e > 0.0, "3-partial additive stack must be audible");

    // Nyquist zeroing: at f0=15 kHz only the fundamental survives, so a
    // 4-partial all-ones stack must match the fundamental-only render
    // sample-for-sample (same phase trajectory, same dt).
    let mut ones = [0.0f32; 64];
    ones[..4].fill(1.0);
    let mut fund = [0.0f32; 64];
    fund[0] = 1.0;
    let mut hi4 = AdditiveOscillator::default();
    let mut hi1 = AdditiveOscillator::default();
    for _ in 0..100 {
        assert_eq!(
            hi4.next_sample(15_000.0, SR, 4, &ones, &phases),
            hi1.next_sample(15_000.0, SR, 1, &fund, &phases),
            "harmonics at/above Nyquist must be zeroed"
        );
    }

    // partial_count above MAX_PARTIALS clamps to the table length.
    let mut clamped = AdditiveOscillator::default();
    for _ in 0..100 {
        assert!(
            clamped
                .next_sample(100.0, SR, 200, &partials, &phases)
                .is_finite()
        );
    }

    // FM matrix arm (matrix_active): cross-operator modulation through
    // both the current-output (src < dst) and previous-output (src >= dst)
    // paths, plus per-operator feedback, deterministically.
    let mut ops: [FmOpParams; 8] = core::array::from_fn(|_| FmOpParams::default());
    ops[0].level = 1.0;
    ops[0].ratio = 1.0;
    ops[1].level = 0.5;
    ops[1].ratio = 2.0;
    ops[1].feedback = 0.1;
    let mut matrix = [[0.0f32; 8]; 8];
    matrix[1][0] = 0.7;
    matrix[0][1] = -0.3;
    let mut fm_a = FmMatrixSynthesizer::default();
    let mut fm_b = FmMatrixSynthesizer::default();
    let mut e = 0.0f32;
    for _ in 0..64 {
        let (a, b) = (
            fm_a.next_sample(220.0, SR, 0.0, 1.0, 0.0, &ops, &matrix),
            fm_b.next_sample(220.0, SR, 0.0, 1.0, 0.0, &ops, &matrix),
        );
        assert!(a.is_finite());
        assert_eq!(a, b);
        e += a * a;
    }
    assert!(e > 0.0, "FM matrix render must be audible");
}

// ---------------------------------------------------------------------------
// Round 3: completeness proof for all 39 ModulatableParams. Each case
// picks the voice kind / event fields that make the parameter audible,
// then proves (a) a shared-orbit lane at the case value changes the
// render, and (b) a lane at the parameter's neutral (event-default)
// value renders bit-identically to the unmodulated baseline.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaseSkin {
    Synth,
    Sample,
    Granular,
}

fn make_sample_engine() -> (
    SilverWaveAudioEngine,
    SpscProducer<TriggerEvent>,
    SpscConsumer<OrbitRmsReport>,
) {
    let (event_tx, event_rx) = spsc_ring_buffer::<TriggerEvent>(1024);
    let (mut asset_tx, asset_rx) = spsc_ring_buffer::<AssetMessage>(64);
    let (rms_tx, rms_rx) = spsc_ring_buffer::<OrbitRmsReport>(256);
    let collector = DeferredCollector::<SampleBuffer>::new(4);
    let buf = collector.share(SampleBuffer::from_mono(
        (0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.8).collect(),
        48_000,
    ));
    assert!(
        asset_tx
            .push(AssetMessage::SampleLoaded {
                id: SampleId(3),
                buffer: buf,
            })
            .is_ok()
    );
    let engine = SilverWaveAudioEngine::new(
        EngineConfig {
            max_voices: 8,
            num_orbits: 4,
            ..EngineConfig::default()
        },
        EngineChannels {
            event_rx,
            asset_rx,
            rms_tx,
        },
    );
    (engine, event_tx, rms_rx)
}

fn render_case(
    skin: CaseSkin,
    lane: Option<(ModulatableParam, f64)>,
    ev: TriggerEvent,
    blocks: usize,
) -> Vec<f32> {
    match skin {
        CaseSkin::Synth => {
            let (mut e, mut tx, _r) = make_engine();
            if let Some((param, value)) = lane {
                e.register_modulation_lane(
                    ControlBusId::NamedSharedBus {
                        bus_index: 0,
                        param,
                    },
                    ModulationRate::ControlRateSubBlock,
                    constant_pattern(value),
                );
            }
            render_blocks(&mut e, &mut tx, ev, blocks)
        }
        CaseSkin::Sample | CaseSkin::Granular => {
            let (mut e, mut tx, _r) = make_sample_engine();
            if let Some((param, value)) = lane {
                e.register_modulation_lane(
                    ControlBusId::NamedSharedBus {
                        bus_index: 0,
                        param,
                    },
                    ModulationRate::ControlRateSubBlock,
                    constant_pattern(value),
                );
            }
            render_blocks(&mut e, &mut tx, ev, blocks)
        }
    }
}

/// Event configured so `param` is audible (and its neutral lane value is
/// the event default, for the bit-identical check).
fn configured_event(param: ModulatableParam) -> (TriggerEvent, CaseSkin) {
    let mut ev = base_event();
    let mut skin = CaseSkin::Synth;
    match param {
        ModulatableParam::Gain
        | ModulatableParam::Pan
        | ModulatableParam::NoteSemitones
        | ModulatableParam::PitchShiftSemitones
        | ModulatableParam::DetuneCents
        | ModulatableParam::OscillatorMetaZ1
        | ModulatableParam::OscillatorMetaZ2
        | ModulatableParam::OscillatorMetaZ4 => {}
        ModulatableParam::SpeedRatio => {
            skin = CaseSkin::Sample;
            ev.voice_kind = VoiceKind::Sample;
            ev.sample_handle = SampleId(3);
        }
        ModulatableParam::LpfCutoffHz => {
            ev.waveform = Waveform::Sawtooth;
            ev.lpf = 1000.0;
        }
        ModulatableParam::LpfResonanceQ => {
            ev.waveform = Waveform::Sawtooth;
            ev.lpf = 800.0;
        }
        ModulatableParam::HpfCutoffHz => {
            ev.hpf = 100.0;
        }
        ModulatableParam::HpfResonanceQ => {
            ev.hpf = 200.0;
        }
        ModulatableParam::BpfCutoffHz => {
            ev.bpf = 1000.0;
        }
        ModulatableParam::BpfResonanceQ => {
            ev.bpf = 220.0;
        }
        ModulatableParam::VowelFormantMorph => {
            ev.vowel = VowelFormant::A;
        }
        ModulatableParam::CrushBits
        | ModulatableParam::CoarseDownsample
        | ModulatableParam::ShapeDrive
        | ModulatableParam::DistortDrive => {}
        ModulatableParam::RingModFreqHz => {
            ev.ring_mod.ring_wet = 1.0;
            ev.ring_mod.ring_freq_hz = 100.0;
        }
        ModulatableParam::RingModDepth => {
            ev.ring_mod.ring_wet = 0.0;
            ev.ring_mod.ring_freq_hz = 200.0;
        }
        ModulatableParam::FmIndex => {
            ev.fm_index = 1.0;
            ev.fmh = 1.0;
        }
        ModulatableParam::FmRatio => {
            ev.fm_index = 3.0;
            ev.fmh = 1.0;
        }
        ModulatableParam::WavetablePosition | ModulatableParam::OscillatorMetaZ3 => {
            ev.waveform = Waveform::Sawtooth;
        }
        ModulatableParam::UnisonSpread => {
            ev.waveform = Waveform::Supersaw;
            ev.unison = 4;
            ev.detune = 0.5;
            ev.spread = 0.0;
        }
        ModulatableParam::DelaySend => {
            ev.delay = 0.0;
            ev.delay_time = 0.01;
            ev.delay_feedback = 0.35;
        }
        ModulatableParam::DelayTimeSec => {
            ev.delay = 0.8;
            ev.delay_time = 0.25;
            ev.delay_feedback = 0.35;
        }
        ModulatableParam::DelayFeedback => {
            ev.delay = 0.8;
            ev.delay_time = 0.01;
            ev.delay_feedback = 0.35;
        }
        ModulatableParam::ReverbRoomSend => {
            ev.room = 0.0;
            ev.size = 0.5;
        }
        ModulatableParam::ReverbSize => {
            ev.room = 0.8;
            ev.size = 0.5;
        }
        ModulatableParam::ReverbDamping => {
            ev.room = 0.8;
            ev.size = 0.5;
        }
        ModulatableParam::PhaserRateHz => {
            ev.phaser = 2.0;
            ev.phaser_depth = 0.8;
            ev.phaser_sweep = 800.0;
            ev.phaser_center = 1000.0;
        }
        ModulatableParam::PhaserDepth => {
            ev.phaser = 2.0;
            ev.phaser_depth = 0.0;
            ev.phaser_sweep = 800.0;
            ev.phaser_center = 1000.0;
        }
        ModulatableParam::LeslieSpeed => {
            ev.leslie = 0.8;
            ev.lrate = 6.7;
            ev.lsize = 0.3;
        }
        ModulatableParam::GrainDensityHz
        | ModulatableParam::GrainDurationSec
        | ModulatableParam::GrainPositionNormalized => {
            skin = CaseSkin::Granular;
            ev.voice_kind = VoiceKind::Granular;
            ev.sample_handle = SampleId(3);
            ev.chop = 8;
            ev.duration_samples = 96_000;
        }
    }
    (ev, skin)
}

/// Lane value that differs audibly from the configured event default.
fn modulated_lane_value(param: ModulatableParam) -> f64 {
    match param {
        ModulatableParam::Gain => 0.25,
        ModulatableParam::Pan => 1.0,
        ModulatableParam::NoteSemitones => 12.0,
        ModulatableParam::SpeedRatio => 2.0,
        ModulatableParam::PitchShiftSemitones => 7.0,
        ModulatableParam::DetuneCents => 50.0,
        ModulatableParam::LpfCutoffHz => 100.0,
        ModulatableParam::LpfResonanceQ => 12.0,
        ModulatableParam::HpfCutoffHz => 800.0,
        ModulatableParam::HpfResonanceQ => 12.0,
        ModulatableParam::BpfCutoffHz => 220.0,
        ModulatableParam::BpfResonanceQ => 12.0,
        ModulatableParam::VowelFormantMorph => 2.0,
        ModulatableParam::CrushBits => 2.0,
        ModulatableParam::CoarseDownsample => 6.0,
        ModulatableParam::ShapeDrive => 0.7,
        ModulatableParam::DistortDrive => 1.5,
        ModulatableParam::RingModFreqHz => 800.0,
        ModulatableParam::RingModDepth => 1.0,
        ModulatableParam::FmIndex => 5.0,
        ModulatableParam::FmRatio => 2.7,
        ModulatableParam::WavetablePosition => 0.85,
        ModulatableParam::UnisonSpread => 1.0,
        ModulatableParam::DelaySend => 0.8,
        ModulatableParam::DelayTimeSec => 0.01,
        ModulatableParam::DelayFeedback => 0.9,
        ModulatableParam::ReverbRoomSend => 0.8,
        ModulatableParam::ReverbSize => 0.95,
        ModulatableParam::ReverbDamping => 0.9,
        ModulatableParam::PhaserRateHz => 12.0,
        ModulatableParam::PhaserDepth => 1.0,
        ModulatableParam::LeslieSpeed => 25.0,
        ModulatableParam::GrainDensityHz => 40.0,
        ModulatableParam::GrainDurationSec => 0.5,
        ModulatableParam::GrainPositionNormalized => 0.5,
        ModulatableParam::OscillatorMetaZ1 => 100.0,
        ModulatableParam::OscillatorMetaZ2 => 1.0,
        ModulatableParam::OscillatorMetaZ3 => 1.0,
        ModulatableParam::OscillatorMetaZ4 => 0.9,
    }
}

/// Lane value equal to the configured event default (bit-identical check).
fn neutral_lane_value(param: ModulatableParam, ev: &TriggerEvent) -> f64 {
    match param {
        ModulatableParam::Gain => 1.0,
        ModulatableParam::Pan => ev.pan as f64,
        ModulatableParam::NoteSemitones => 0.0,
        ModulatableParam::SpeedRatio => 1.0,
        ModulatableParam::PitchShiftSemitones => 0.0,
        ModulatableParam::DetuneCents => 0.0,
        ModulatableParam::LpfCutoffHz => ev.lpf as f64,
        ModulatableParam::LpfResonanceQ => ev.lpq as f64,
        ModulatableParam::HpfCutoffHz => ev.hpf as f64,
        ModulatableParam::HpfResonanceQ => ev.hpq as f64,
        ModulatableParam::BpfCutoffHz => ev.bpf as f64,
        ModulatableParam::BpfResonanceQ => ev.bpq as f64,
        ModulatableParam::VowelFormantMorph => 0.0,
        ModulatableParam::CrushBits => ev.crush as f64,
        ModulatableParam::CoarseDownsample => ev.coarse as f64,
        ModulatableParam::ShapeDrive => ev.shape as f64,
        ModulatableParam::DistortDrive => ev.distort as f64,
        ModulatableParam::RingModFreqHz => ev.ring_mod.ring_freq_hz as f64,
        ModulatableParam::RingModDepth => ev.ring_mod.ring_wet as f64,
        ModulatableParam::FmIndex => ev.fm_index as f64,
        ModulatableParam::FmRatio => ev.fmh as f64,
        ModulatableParam::WavetablePosition => 0.0,
        ModulatableParam::UnisonSpread => ev.spread as f64,
        ModulatableParam::DelaySend => ev.delay as f64,
        ModulatableParam::DelayTimeSec => ev.delay_time as f64,
        ModulatableParam::DelayFeedback => ev.delay_feedback as f64,
        ModulatableParam::ReverbRoomSend => ev.room as f64,
        ModulatableParam::ReverbSize => ev.size as f64,
        ModulatableParam::ReverbDamping => 0.35,
        ModulatableParam::PhaserRateHz => ev.phaser as f64,
        ModulatableParam::PhaserDepth => ev.phaser_depth as f64,
        ModulatableParam::LeslieSpeed => ev.lrate as f64,
        // 8 grains over the configured 2 s duration = 4 Hz density.
        ModulatableParam::GrainDensityHz => 4.0,
        ModulatableParam::GrainDurationSec => 2.0,
        ModulatableParam::GrainPositionNormalized => 0.0,
        ModulatableParam::OscillatorMetaZ1 => 0.0,
        ModulatableParam::OscillatorMetaZ2 => 0.0,
        ModulatableParam::OscillatorMetaZ3 => 0.0,
        ModulatableParam::OscillatorMetaZ4 => 0.0,
    }
}

fn case_blocks(param: ModulatableParam) -> usize {
    match param {
        ModulatableParam::ReverbRoomSend
        | ModulatableParam::ReverbSize
        | ModulatableParam::ReverbDamping => 24,
        ModulatableParam::DelaySend
        | ModulatableParam::DelayTimeSec
        | ModulatableParam::DelayFeedback
        | ModulatableParam::BpfCutoffHz
        | ModulatableParam::BpfResonanceQ
        | ModulatableParam::HpfResonanceQ
        | ModulatableParam::LpfResonanceQ
        | ModulatableParam::PhaserRateHz
        | ModulatableParam::PhaserDepth
        | ModulatableParam::LeslieSpeed
        | ModulatableParam::VowelFormantMorph
        | ModulatableParam::OscillatorMetaZ2 => 8,
        _ => 4,
    }
}

#[test]
fn all_39_params_shared_lane_audible_and_neutral_bit_identical() {
    for idx in 0..ModulatableParam::COUNT {
        let param = ModulatableParam::from_index(idx).expect("param index in range");
        let (ev, skin) = configured_event(param);
        let blocks = case_blocks(param);

        let plain = render_case(skin, None, ev, blocks);
        assert!(
            energy(&plain) > 0.0,
            "{param:?}: unmodulated baseline must be audible"
        );

        let modulated = render_case(skin, Some((param, modulated_lane_value(param))), ev, blocks);
        assert!(
            energy(&modulated) > 0.0,
            "{param:?}: modulated render must remain audible"
        );
        assert_ne!(
            modulated,
            plain,
            "{param:?}: shared lane at {} must change the render",
            modulated_lane_value(param)
        );

        let neutral = render_case(
            skin,
            Some((param, neutral_lane_value(param, &ev))),
            ev,
            blocks,
        );
        assert_eq!(
            neutral, plain,
            "{param:?}: lane at its neutral value must be bit-identical to plain"
        );
    }
}

#[test]
fn wavetable_position_moves_sample_playhead_at_activation() {
    // Wavetable voices use the sample player: the position lane is an
    // activation-time playhead offset (0.5 = halfway through the buffer).
    let mk = |lane: Option<f64>| {
        let (mut e, mut tx, _r) = make_sample_engine();
        if let Some(v) = lane {
            e.register_modulation_lane(
                ControlBusId::NamedSharedBus {
                    bus_index: 0,
                    param: ModulatableParam::WavetablePosition,
                },
                ModulationRate::ControlRateSubBlock,
                constant_pattern(v),
            );
        }
        let mut ev = base_event();
        ev.voice_kind = VoiceKind::Wavetable;
        ev.sample_handle = SampleId(3);
        ev.loop_mode = silverwave_dsp::LoopMode::On;
        render_blocks(&mut e, &mut tx, ev, 4)
    };
    let plain = mk(None);
    let halfway = mk(Some(0.5));
    let at_start = mk(Some(0.0));
    assert!(energy(&plain) > 0.0);
    assert_ne!(halfway, plain, "position 0.5 must start mid-buffer");
    assert_eq!(at_start, plain, "position 0.0 must match the plain render");
}

#[test]
fn sample_pitch_lane_scales_playback_at_activation() {
    // NoteSemitones on a sample voice folds into the player step at
    // activation (an octave up = twice the step), independent of the
    // per-sample synth pitch path.
    let mk = |lane: Option<f64>| {
        let (mut e, mut tx, _r) = make_sample_engine();
        if let Some(v) = lane {
            e.register_modulation_lane(
                ControlBusId::VoiceLocal {
                    stream_id: 0,
                    param: ModulatableParam::NoteSemitones,
                },
                ModulationRate::ControlRateSubBlock,
                constant_pattern(v),
            );
        }
        let mut ev = base_event();
        ev.voice_kind = VoiceKind::Sample;
        ev.sample_handle = SampleId(3);
        render_blocks(&mut e, &mut tx, ev, 4)
    };
    let plain = mk(None);
    let octave = mk(Some(12.0));
    assert!(energy(&plain) > 0.0 && energy(&octave) > 0.0);
    assert_ne!(octave, plain, "voice-local Note lane must speed the sample");
}

#[test]
fn zzfx_and_karplus_pitch_lanes_apply_at_activation() {
    // ZZFX/Karplus generators ignore the per-sample synth pitch, so the
    // Note lane folds into their base frequency at activation.
    let mk_zzfx = |lane: Option<f64>| {
        let (mut e, mut tx, _r) = make_engine();
        if let Some(v) = lane {
            e.register_modulation_lane(
                ControlBusId::NamedSharedBus {
                    bus_index: 0,
                    param: ModulatableParam::NoteSemitones,
                },
                ModulationRate::ControlRateSubBlock,
                constant_pattern(v),
            );
        }
        let mut ev = base_event();
        ev.voice_kind = VoiceKind::Zzfx;
        ev.zzfx.enabled = true;
        ev.zzfx.freq = 220.0;
        ev.zzfx.attack = 0.005;
        ev.zzfx.decay = 0.01;
        ev.zzfx.sustain_time = 0.5;
        ev.zzfx.release = 0.05;
        render_blocks(&mut e, &mut tx, ev, 8)
    };
    assert_ne!(mk_zzfx(Some(12.0)), mk_zzfx(None));

    let mk_karplus = |lane: Option<f64>| {
        let (mut e, mut tx, _r) = make_engine();
        if let Some(v) = lane {
            e.register_modulation_lane(
                ControlBusId::NamedSharedBus {
                    bus_index: 0,
                    param: ModulatableParam::NoteSemitones,
                },
                ModulationRate::ControlRateSubBlock,
                constant_pattern(v),
            );
        }
        let mut ev = base_event();
        ev.voice_kind = VoiceKind::KarplusStrong;
        ev.karplus.freq_hz = 220.0;
        render_blocks(&mut e, &mut tx, ev, 8)
    };
    assert_ne!(mk_karplus(Some(12.0)), mk_karplus(None));
}

#[test]
fn crossfader_and_voice_local_new_param_lanes() {
    // Crossfader scene for a pitch-family lane (per-sample resolution).
    let plain = render_case(CaseSkin::Synth, None, base_event(), 4);
    let (mut e, mut tx, _r) = make_engine();
    e.crossfader
        .set_scene_param(1, ModulatableParam::NoteSemitones, 12.0);
    e.crossfader.scene_a_id = 0;
    e.crossfader.scene_b_id = 1;
    e.crossfader.xfader_position = 1.0;
    let xf_note = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert_ne!(xf_note, plain, "crossfader NoteSemitones must transpose");

    // Crossfader scene for an orbit-send lane (per-block orbit refresh).
    let mk_delay_ev = || {
        let mut ev = base_event();
        ev.delay = 0.0;
        ev.delay_time = 0.01;
        ev.delay_feedback = 0.35;
        ev
    };
    let plain_delay = render_case(CaseSkin::Synth, None, mk_delay_ev(), 8);
    let (mut e, mut tx, _r) = make_engine();
    e.crossfader
        .set_scene_param(1, ModulatableParam::DelaySend, 0.8);
    e.crossfader.scene_a_id = 0;
    e.crossfader.scene_b_id = 1;
    e.crossfader.xfader_position = 1.0;
    let xf_delay = render_blocks(&mut e, &mut tx, mk_delay_ev(), 8);
    assert_ne!(xf_delay, plain_delay, "crossfader DelaySend must echo");

    // Voice-local lane for an orbit-send lane (slot branch of the orbit
    // refresh, and the activation read for the orbit fields).
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::DelaySend,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(0.8),
    );
    let slot_delay = render_blocks(&mut e, &mut tx, mk_delay_ev(), 8);
    assert_ne!(slot_delay, plain_delay, "voice-local DelaySend must echo");

    // Voice-local lane for a resonance lane (slot evaluator bus).
    let mut saw = mk_saw_event();
    saw.lpf = 800.0;
    let plain_saw = render_case(CaseSkin::Synth, None, saw, 4);
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::LpfResonanceQ,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(12.0),
    );
    let slot_q = render_blocks(&mut e, &mut tx, saw, 4);
    assert_ne!(slot_q, plain_saw, "voice-local LpfResonanceQ must ring");
}

#[test]
fn voice_local_lane_overrides_shared_lane_for_new_param() {
    // Precedence: shared NoteSemitones=+12 overridden by voice-local
    // NoteSemitones=0 restores the plain pitch bit-for-bit.
    let plain = render_case(CaseSkin::Synth, None, base_event(), 4);
    let (mut e, mut tx, _r) = make_engine();
    e.register_modulation_lane(
        ControlBusId::NamedSharedBus {
            bus_index: 0,
            param: ModulatableParam::NoteSemitones,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(12.0),
    );
    e.register_modulation_lane(
        ControlBusId::VoiceLocal {
            stream_id: 0,
            param: ModulatableParam::NoteSemitones,
        },
        ModulationRate::ControlRateSubBlock,
        constant_pattern(0.0),
    );
    let overridden = render_blocks(&mut e, &mut tx, base_event(), 4);
    assert_eq!(
        overridden, plain,
        "voice-local lane must win over the shared lane"
    );
}

#[test]
fn zero_depth_local_lfos_remain_bit_identical() {
    // Local LFO lanes with a zero rate or zero depth are inert: the
    // render must match the no-lane baseline exactly for every local
    // target (gain / lpf / pan).
    let plain = render_case(CaseSkin::Synth, None, base_event(), 4);
    let mut zero_depth = base_event();
    zero_depth.mod_gain_rate = 5.0; // rate set, depth stays 0.0
    zero_depth.mod_lpf_rate = 3.0;
    zero_depth.mod_lpf_depth = 0.0;
    zero_depth.mod_pan_rate = 2.0;
    zero_depth.mod_pan_depth = 0.0;
    let rendered = render_case(CaseSkin::Synth, None, zero_depth, 4);
    assert_eq!(rendered, plain);
    let mut zero_rate = base_event();
    zero_rate.mod_gain_depth = 0.9; // depth set, rate stays 0.0
    zero_rate.mod_lpf_depth = 4.0;
    zero_rate.mod_pan_depth = 0.9;
    let rendered = render_case(CaseSkin::Synth, None, zero_rate, 4);
    assert_eq!(rendered, plain);
}
