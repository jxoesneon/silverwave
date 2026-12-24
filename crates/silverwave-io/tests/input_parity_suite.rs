//! Parity: `InputHub` live mouse/keyboard state and its continuous
//! patterns (`mouseX`/`mouseY`/`keyDown`/`getCurrentKeyboardState`).

#![forbid(unsafe_code)]

use silverwave_core::Time;
use silverwave_io::InputHub;
use std::sync::Arc;
use std::thread;

fn sample<T: Clone + 'static>(pat: &silverwave_core::Pattern<T>) -> Vec<T> {
    pat.query_arc(Time::zero(), Time::one())
        .into_iter()
        .map(|h| h.value)
        .collect()
}

#[test]
fn hub_set_get_mouse_and_keys() {
    let hub = InputHub::new();
    assert_eq!(hub.mouse_position(), (0.0, 0.0));
    assert!(hub.get_current_keyboard_state().is_empty());
    assert!(hub.last_update_instant().is_none());

    hub.set_mouse(0.25, 0.75);
    assert_eq!(hub.mouse_position(), (0.25, 0.75));
    assert!(hub.last_update_instant().is_some());

    hub.press_key("a");
    hub.press_key("Control");
    assert!(hub.is_key_down("a"));
    assert!(hub.is_key_down("Control"));
    assert_eq!(hub.get_current_keyboard_state(), vec!["Control", "a"]);
    assert_eq!(hub.pressed_keys(), vec!["Control", "a"]);

    hub.release_key("a");
    assert!(!hub.is_key_down("a"));
    assert_eq!(hub.get_current_keyboard_state(), vec!["Control"]);

    hub.clear_keys();
    assert!(hub.get_current_keyboard_state().is_empty());

    hub.note_update_cycle(3.5);
    assert_eq!(hub.last_update_cycle(), 3.5);

    hub.set_mouse_down(true);
    assert!(hub.is_mouse_down());
    hub.set_mouse_down(false);
    assert!(!hub.is_mouse_down());
}

#[test]
fn mouse_patterns_reflect_hub_state_changes() {
    let hub = InputHub::new();
    hub.set_mouse(0.1, 0.9);
    let x = hub.mouse_x();
    let y = hub.mousey();
    assert_eq!(sample(&x), vec![0.1]);
    assert_eq!(sample(&y), vec![0.9]);
    assert_eq!(sample(&hub.mousex()), vec![0.1]);
    assert_eq!(sample(&hub.mouse_y()), vec![0.9]);

    // Patterns are live views: later hub updates show up on re-query.
    hub.set_mouse_position((0.4, 0.6));
    assert_eq!(sample(&x), vec![0.4]);
    assert_eq!(sample(&y), vec![0.6]);
}

#[test]
fn key_down_patterns_reflect_hub_state_changes() {
    let hub = InputHub::new();
    let pat = hub.key_down("k");
    assert_eq!(sample(&pat), vec![false]);

    hub.press_key("Control");
    hub.press_key("k");
    assert_eq!(sample(&pat), vec![true]);
    assert_eq!(sample(&hub.key_down_continuous("k")), vec![true]);
    assert_eq!(sample(&hub.key_down_all(&["Control", "k"])), vec![true]);
    assert_eq!(sample(&hub.key_down_all(&["Control", "j"])), vec![false]);

    hub.release_key("k");
    assert_eq!(sample(&pat), vec![false]);
}

#[test]
fn hub_clones_share_state_and_thread_safety_smoke() {
    let hub = InputHub::new();
    let clone = hub.clone();
    clone.set_mouse(0.33, 0.66);
    assert_eq!(hub.mouse_position(), (0.33, 0.66));

    let shared = Arc::new(hub);
    let mut handles = Vec::new();
    for i in 0..8 {
        let h = Arc::clone(&shared);
        handles.push(thread::spawn(move || {
            for n in 0..50 {
                h.set_mouse(i as f64, n as f64);
                h.press_key(&format!("k{i}"));
                h.release_key(&format!("k{i}"));
                let _ = h.mouse_position();
                let _ = h.get_current_keyboard_state();
                let pat = h.mouse_x();
                let _ = sample(&pat);
            }
        }));
    }
    for handle in handles {
        handle.join().expect("worker thread panicked");
    }
    shared.clear_keys();
    assert!(shared.get_current_keyboard_state().is_empty());
}

#[test]
fn global_hub_is_shared() {
    let a = InputHub::global();
    let b = silverwave_io::global_input_hub();
    a.press_key("__parity_probe__");
    assert!(b.is_key_down("__parity_probe__"));
    b.release_key("__parity_probe__");
    assert!(!a.is_key_down("__parity_probe__"));
}
