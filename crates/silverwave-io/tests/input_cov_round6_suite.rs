//! Round-6 coverage for `InputHub`: derived `Debug`/`Clone`, every producer
//! and reader API, and the continuous key/mouse patterns.

#![forbid(unsafe_code)]

use silverwave_core::{Pattern, Time};
use silverwave_io::{InputHub, global_input_hub};

fn sample<T: Clone + 'static>(pattern: &Pattern<T>) -> Vec<T> {
    pattern
        .query_arc(Time::zero(), Time::one())
        .into_iter()
        .map(|hap| hap.value)
        .collect()
}

#[test]
fn debug_clone_and_state_transitions() {
    let hub = InputHub::new();
    let clone = hub.clone();

    // Derived Debug on the hub (and the private state behind the mutex).
    let fresh = format!("{hub:?}");
    assert!(fresh.contains("InputHub"), "{fresh}");
    assert!(fresh.contains("InputState"), "{fresh}");
    assert!(fresh.contains("mouse_down: false"), "{fresh}");
    assert!(fresh.contains("last_update_instant: None"), "{fresh}");

    hub.set_mouse(3.5, -2.0);
    hub.set_mouse_down(true);
    hub.press_key("Alt");
    hub.press_key("Alt"); // idempotent insert
    hub.note_update_cycle(7.25);
    let live = format!("{clone:?}");
    assert!(live.contains("mouse: (3.5, -2.0)"), "{live}");
    assert!(live.contains("mouse_down: true"), "{live}");
    assert!(live.contains("\"Alt\""), "{live}");
    assert!(live.contains("last_update_cycle: 7.25"), "{live}");
    assert!(live.contains("Some("), "{live}");

    // Clones observe the same state.
    assert_eq!(clone.mouse_position(), (3.5, -2.0));
    assert!(clone.is_mouse_down());
    assert_eq!(clone.pressed_keys(), vec!["Alt"]);
    assert_eq!(clone.last_update_cycle(), 7.25);
    assert!(clone.last_update_instant().is_some());

    hub.set_mouse_down(false);
    assert!(!clone.is_mouse_down());
    // Releasing a key that is not held is a no-op.
    hub.release_key("NotHeld");
    assert_eq!(hub.pressed_keys(), vec!["Alt"]);
    hub.release_key("Alt");
    assert!(hub.pressed_keys().is_empty());
}

#[test]
fn mouse_and_key_patterns_track_live_state() {
    let hub = InputHub::default();

    assert_eq!(sample(&hub.mouse_x()), vec![0.0]);
    assert_eq!(sample(&hub.mouse_y()), vec![0.0]);
    assert_eq!(sample(&hub.mousex()), vec![0.0]);
    assert_eq!(sample(&hub.mousey()), vec![0.0]);

    // Built before the state changes: patterns read the live hub.
    let x = hub.mouse_x();
    let y = hub.mouse_y();
    let key = hub.key_down("Enter");
    let alias = hub.key_down_continuous("Enter");
    let chord = hub.key_down_all(&["Control", "Shift", "s"]);
    let empty_chord = hub.key_down_all(&[]);

    assert_eq!(sample(&key), vec![false]);
    assert_eq!(sample(&alias), vec![false]);
    assert_eq!(sample(&chord), vec![false]);
    // `all` over zero keys is vacuously true.
    assert_eq!(sample(&empty_chord), vec![true]);

    hub.set_mouse_position((0.125, 0.875));
    assert_eq!(sample(&x), vec![0.125]);
    assert_eq!(sample(&y), vec![0.875]);

    hub.press_key("Enter");
    assert_eq!(sample(&key), vec![true]);
    assert_eq!(sample(&alias), vec![true]);

    hub.press_key("Control");
    hub.press_key("Shift");
    assert_eq!(sample(&chord), vec![false], "one chord key still missing");
    hub.press_key("s");
    assert_eq!(sample(&chord), vec![true]);
    hub.release_key("Shift");
    assert_eq!(sample(&chord), vec![false]);

    assert_eq!(
        hub.get_current_keyboard_state(),
        vec!["Control", "Enter", "s"]
    );
    hub.clear_keys();
    assert_eq!(sample(&key), vec![false]);
    assert!(hub.pressed_keys().is_empty());
}

#[test]
fn global_hub_handles_are_shared_and_independent_of_fresh_hubs() {
    let a = InputHub::global();
    let b = global_input_hub();
    a.press_key("__round6_probe__");
    assert!(b.is_key_down("__round6_probe__"));
    assert!(sample(&b.key_down("__round6_probe__")) == vec![true]);
    b.release_key("__round6_probe__");
    assert!(!a.is_key_down("__round6_probe__"));

    // A fresh hub never sees the global's keys.
    let fresh = InputHub::new();
    assert!(!fresh.is_key_down("__round6_probe__"));
}
