//! # `silverwave-core` (`v0.1.0`)
//!
//! Pure-Rust, `#![no_std]`-compatible (`alloc`) core pattern, rational time, signal,
//! tonal/harmony/microtonal, and stateful live-coding engine for **SilverWave**.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod algebra;
pub mod combinators;
pub mod extensions;
pub mod pattern;
pub mod rational;
pub mod signals;
pub mod span;
pub mod stateful;
pub mod stepwise;
pub mod tonal;
pub mod value;

pub use algebra::{
    BoxedFn, PatternApplicative, PatternFunctor, PatternMonad, PatternTrigJoin, app_whole,
    lift_a2_both, lift_a2_left, lift_a2_right, reset_join, restart_join, sweep_line_join,
};
pub use combinators::{
    ControlPatternOps, StereoJux, add, add_value, and_pat, average_array_pat, band, band_value,
    base, bite, blshift, blshift_value, bor, bor_value, brak, brshift, brshift_value, bxor,
    bxor_value, cat, constant, ctrl_param, div, div_value, eq, eqt, fastcat, from_bipolar,
    from_list, gain, gcd_pat, gt, gte, is_pattern, last_of, lcm_pat, lpf, lt, lte, mask, mod_,
    mod_value, morph, mul, mul_value, n, ne, net, note, or_pat, pan, pick, pick_cycle, pick_f,
    pick_indexed, pick_out, pick_reset, pick_restart, pickmod, pickmod_f, pickmod_indexed,
    pickmod_out, pickmod_reset, pickmod_restart, pow, pow_value, pr, press, press_by, pure, ratio,
    reify, revv, run, s, scan, sequence, silence, slowcat, slowcat_prime, squeeze, stack, steady,
    sub, sub_value, timecat, to_bipolar, zip, zip_with,
};
pub use extensions::{
    TrigCondition, TrigConditionLedger, arrange, asap, once, qtrigger, seq_p, transitions,
};
pub use pattern::{ControlPattern, IntoPattern, Pattern, QueryFn, global_controller};
pub use rational::{Rational, Rational64, Time, TimeExt};
pub use signals::{
    SignalRange, berlin, binary, binary_bool, binary_l, binary_l_pat, binary_n, binary_n_bool,
    binary_n_pat, binary_nl, binary_nl_pat, binary_pat, brand, brand_by, brand_by_pat, bypass,
    choose, choose_cycles, choose_in, choose_in_with, choose_with, cos_f64, cosine, cosine2,
    cycles_per, degrade_by_with, get_rands_at_time, irand, isaw, isaw2, isquare, isquare2, itri,
    itri2, ln_f64, log2_f64, partials, per, per_cycle, perlin, perx, phases, rand, rand_l,
    rand_range, rand2, randcat, randrun, range2, rotate, saw, saw2, seconds_per, seconds_per_cps,
    seed, signal, sin_f64, sine, sine2, splitmix64, square, square2, time_to_rand,
    time_to_rand_seeded, tri, tri2, wchoose, wchoose_cycles, with_seed_fn, wrandcat, wrandcat_f64,
};
pub use span::{Arc, Context, Event, Hap, SourceLocation, TimeSpan};
pub use stateful::{
    CycleStateCheckpointer, LruCycleStateCheckpointer, MAX_STATE_CHECKPOINTS_PER_STREAM,
    StatefulPattern, lsystem_expand, markov_pattern, tie_contiguous,
};
pub use stepwise::{
    SamplePatternOps, bjorklund, gap, morph_rhythm, pm, poly_bind, polymeter, polyrhythm, stack_by,
    stack_center, stack_centre, stack_left, stack_repeat, stack_right, step_bind, stepalt, stepcat,
    stepcat_weighted,
};
pub use tonal::{
    ParsedChord, ScalaTuning, TonalExt, accidental_offset, arp, arp_indices, arp_mode_order,
    arp_with, chroma_to_pc_name, control_value_to_midi, freq_to_midi, get_accidentals_offset,
    get_freq, get_frequency, get_frequency_control, get_playable_note_value,
    get_playable_note_value_control, get_sound_index, is_note, is_note_with_octave, midi_to_chroma,
    midi_to_freq, midi_to_note, midi_to_note_name, midi2note, nearest_number_index, note_to_chroma,
    note_to_midi, note_to_octave, parse_chord_symbol, parse_scale_descriptor, pc_name_to_pc,
    pitch_to_chroma, resolve_scale_degree, rotate_chroma, scale_intervals, scale_step_to_semitones,
    sol_to_note_name, sol2note, step_in_named_scale, tokenize_note, value_to_midi,
};
pub use value::{
    ControlMap, EngineCompatibilityProfile, GlideCurve, LegatoGlideSpec, NoteValue, QueryContext,
    State, Value, average_array, average_values, base64_to_unicode, ceil_f64, clamp_f64, code2hash,
    exp2_f64, floor_f64, fract_f64, gcd_i64, hash2code, is_fraction_value, is_note_str,
    is_note_with_octave_str, js_round, lcm_i64, list_range, nan_fallback_f64, nan_fallback_value,
    object_map, pairs_list, parse_numeral_str, parse_numeral_value, pow_f64, rem_euclid_f64,
    round_away_f64, split_at_list, split_at_value, sqrt_f64, trunc_f64, unicode_to_base64,
    union_with_obj, uniq_sort_r_vec, uniq_sort_vec, uniq_vec,
};
