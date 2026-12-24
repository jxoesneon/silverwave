//! Focused coverage for the `InputHub` default constructor.

#![forbid(unsafe_code)]

use silverwave_core::Time;
use silverwave_io::InputHub;

#[test]
fn default_hub_has_fresh_state_and_live_patterns() {
    let hub = InputHub::default();

    assert_eq!(hub.mouse_position(), (0.0, 0.0));
    assert!(!hub.is_mouse_down());
    assert!(hub.pressed_keys().is_empty());
    assert_eq!(hub.last_update_cycle(), 0.0);
    assert!(hub.last_update_instant().is_none());
    assert_eq!(
        hub.mouse_x()
            .query_arc(Time::zero(), Time::one())
            .into_iter()
            .map(|hap| hap.value)
            .collect::<Vec<_>>(),
        vec![0.0]
    );

    hub.set_mouse_position((0.2, 0.8));
    hub.set_mouse_down(true);
    hub.press_key("Shift");

    assert_eq!(hub.mouse_position(), (0.2, 0.8));
    assert!(hub.is_mouse_down());
    assert_eq!(
        hub.key_down_all(&["Shift"])
            .query_arc(Time::zero(), Time::one())
            .into_iter()
            .map(|hap| hap.value)
            .collect::<Vec<_>>(),
        vec![true]
    );
}
