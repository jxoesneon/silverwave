//! OSC-layer control alias parity: SilverWave-internal key spellings resolve
//! against Strudel/Tidal spec names on lookup, and emit under SuperDirt wire
//! names (`lpf` → `cutoff`, `delay_time` → `delaytime`, …).

#![forbid(unsafe_code)]

use silverwave_io::{
    ControlMap, ControlValue, CycleArc, CycleTime, DispatchEvent, OscArgDefault, OscArgSpec,
    OscEngine, OscMessage, OscPacket, OscPayloadMode, OscShape, OscTarget, OscType,
    SilverWaveOscEngine, StreamId, control_lookup, superdirt_key,
};

fn ev_with(pairs: &[(&str, ControlValue)]) -> DispatchEvent {
    let mut value = ControlMap::new();
    for (k, v) in pairs {
        value.insert(k.to_string(), v.clone());
    }
    DispatchEvent {
        whole: Some(CycleArc::new(CycleTime::zero(), CycleTime::one())),
        part: CycleArc::new(CycleTime::zero(), CycleTime::one()),
        value,
        onset_secs: 0.0,
        duration_secs: 0.5,
        cps: 0.5,
        stream_id: StreamId::numbered(1),
    }
}

fn message_args(pkt: &OscPacket) -> (String, Vec<OscType>) {
    match pkt {
        OscPacket::Message(OscMessage { addr, args }) => (addr.clone(), args.clone()),
        OscPacket::Bundle(b) => match &b.content[0] {
            OscPacket::Message(OscMessage { addr, args }) => (addr.clone(), args.clone()),
            other => panic!("expected message, got {other:?}"),
        },
    }
}

#[test]
fn superdirt_key_canonicalizes_internal_spellings() {
    assert_eq!(superdirt_key("lpf"), "cutoff");
    assert_eq!(superdirt_key("cutoff"), "cutoff");
    assert_eq!(superdirt_key("ctf"), "cutoff");
    assert_eq!(superdirt_key("lpq"), "resonance");
    assert_eq!(superdirt_key("resonance"), "resonance");
    assert_eq!(superdirt_key("hpf"), "hcutoff");
    assert_eq!(superdirt_key("hcutoff"), "hcutoff");
    assert_eq!(superdirt_key("hpq"), "hresonance");
    assert_eq!(superdirt_key("bpf"), "bandf");
    assert_eq!(superdirt_key("bandf"), "bandf");
    assert_eq!(superdirt_key("bpq"), "bandq");
    assert_eq!(superdirt_key("delay_time"), "delaytime");
    assert_eq!(superdirt_key("delaytime"), "delaytime");
    assert_eq!(superdirt_key("delay_feedback"), "delayfeedback");
    assert_eq!(superdirt_key("roomsize"), "size");
    assert_eq!(superdirt_key("gain"), "gain");
    assert_eq!(superdirt_key("pan"), "pan");
}

#[test]
fn control_lookup_resolves_aliases_both_ways() {
    let mut m = ControlMap::new();
    m.insert("lpf".to_string(), ControlValue::Float(1200.0));
    assert_eq!(
        control_lookup(&m, "cutoff"),
        Some(&ControlValue::Float(1200.0))
    );
    assert_eq!(
        control_lookup(&m, "lpf"),
        Some(&ControlValue::Float(1200.0))
    );
    assert_eq!(
        control_lookup(&m, "ctf"),
        Some(&ControlValue::Float(1200.0))
    );
    assert_eq!(control_lookup(&m, "hpf"), None);

    let mut m2 = ControlMap::new();
    m2.insert("delaytime".to_string(), ControlValue::Float(0.25));
    assert_eq!(
        control_lookup(&m2, "delay_time"),
        Some(&ControlValue::Float(0.25))
    );
}

#[test]
fn named_pairs_emits_superdirt_names_and_dedupes_aliases() {
    let target = OscTarget::superdirt_default();
    let shape = OscShape::superdirt();
    let ev = ev_with(&[
        ("lpf", ControlValue::Float(900.0)),
        ("resonance", ControlValue::Float(1.5)),
        ("delay_time", ControlValue::Float(0.3)),
        ("gain", ControlValue::Float(0.8)),
    ]);
    let pkt = SilverWaveOscEngine::encode_event(&target, &shape, &ev)
        .unwrap()
        .expect("packet");
    let (addr, args) = message_args(&pkt);
    assert_eq!(addr, "/dirt/play");
    assert!(args.contains(&OscType::String("cutoff".to_string())));
    assert!(!args.contains(&OscType::String("lpf".to_string())));
    assert!(args.contains(&OscType::String("delaytime".to_string())));
    assert!(!args.contains(&OscType::String("delay_time".to_string())));

    // Both spellings present: exactly one `cutoff` pair is emitted.
    let ev2 = ev_with(&[
        ("cutoff", ControlValue::Float(100.0)),
        ("lpf", ControlValue::Float(200.0)),
    ]);
    let pkt2 = SilverWaveOscEngine::encode_event(&target, &shape, &ev2)
        .unwrap()
        .expect("packet");
    let (_, args2) = message_args(&pkt2);
    assert_eq!(
        args2
            .iter()
            .filter(|a| **a == OscType::String("cutoff".to_string()))
            .count(),
        1
    );
}

#[test]
fn arglist_and_address_lookup_resolve_aliases() {
    let target = OscTarget {
        schedule: silverwave_io::OscScheduleMode::Live,
        ..OscTarget::superdirt_default()
    };
    // Spec asks for `cutoff` (Required); event carries `lpf`.
    let shape = OscShape {
        address_pattern: "/dirt/play".to_string(),
        payload_mode: OscPayloadMode::ArgList(vec![OscArgSpec {
            param_name: "cutoff".to_string(),
            default: OscArgDefault::Required,
        }]),
    };
    let ev = ev_with(&[("lpf", ControlValue::Float(1500.0))]);
    let pkt = SilverWaveOscEngine::encode_event(&target, &shape, &ev)
        .unwrap()
        .expect("alias must satisfy Required spec");
    let (_, args) = message_args(&pkt);
    assert_eq!(args, vec![OscType::Float(1500.0)]);

    // Address interpolation resolves `{cutoff}` from an `lpf` entry.
    let shape2 = OscShape {
        address_pattern: "/fixture/{cutoff}/set".to_string(),
        payload_mode: OscPayloadMode::ArgList(vec![]),
    };
    let ev2 = ev_with(&[("lpf", ControlValue::Int(42))]);
    let pkt2 = SilverWaveOscEngine::encode_event(&target, &shape2, &ev2)
        .unwrap()
        .expect("packet");
    let (addr2, _) = message_args(&pkt2);
    assert_eq!(addr2, "/fixture/42/set");

    // Required named-pair keys also resolve through aliases.
    let shape3 = OscShape {
        address_pattern: "/dirt/play".to_string(),
        payload_mode: OscPayloadMode::NamedPairs {
            required_keys: vec!["cutoff".to_string()],
        },
    };
    assert!(
        SilverWaveOscEngine::encode_event(&target, &shape3, &ev)
            .unwrap()
            .is_some()
    );
    let ev3 = ev_with(&[("gain", ControlValue::Float(1.0))]);
    assert!(
        SilverWaveOscEngine::encode_event(&target, &shape3, &ev3)
            .unwrap()
            .is_none()
    );
}
