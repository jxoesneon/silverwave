//! Auto renderer detection: env overrides, the pure probe decision, a
//! real GPU probe of the shell paint list, and runner-config wiring.
//! Env-mutating tests are serialized with a lock (edition 2024 makes
//! env mutation an unsafe operation; tests share one process).

use silverwave_desktop::app::{
    auto_prefer_cpu, env_renderer_override, make_theme_drain, prefer_cpu_for_probe,
    probe_gpu_renders_shell, runner_config,
};
use std::sync::{Arc, Mutex, atomic::AtomicBool};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    saved_renderer: Option<std::ffi::OsString>,
    saved_cpu: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn new() -> Self {
        Self {
            saved_renderer: std::env::var_os("SILVERWAVE_GUI_RENDERER"),
            saved_cpu: std::env::var_os("MARTENSITE_CPU"),
        }
    }
    fn set(&self, key: &str, value: Option<&str>) {
        // SAFETY: guarded by ENV_LOCK; no other thread reads these vars
        // concurrently within this test binary.
        unsafe {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
    fn clear(&self) {
        self.set("SILVERWAVE_GUI_RENDERER", None);
        self.set("MARTENSITE_CPU", None);
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.saved_renderer {
                Some(v) => std::env::set_var("SILVERWAVE_GUI_RENDERER", v),
                None => std::env::remove_var("SILVERWAVE_GUI_RENDERER"),
            }
            match &self.saved_cpu {
                Some(v) => std::env::set_var("MARTENSITE_CPU", v),
                None => std::env::remove_var("MARTENSITE_CPU"),
            }
        }
    }
}

#[test]
fn prefer_cpu_for_probe_truth_table() {
    assert!(prefer_cpu_for_probe(&Ok(0)));
    assert!(!prefer_cpu_for_probe(&Ok(1)));
    assert!(!prefer_cpu_for_probe(&Ok(1_024_000)));
    assert!(prefer_cpu_for_probe(&Err("no adapter".to_string())));
}

#[test]
fn env_override_cpu_gpu_and_martensite_cpu() {
    let _lock = ENV_LOCK.lock().unwrap();
    let guard = EnvGuard::new();
    guard.clear();
    assert_eq!(env_renderer_override(), None);

    guard.set("SILVERWAVE_GUI_RENDERER", Some("cpu"));
    assert_eq!(env_renderer_override(), Some(true));
    assert!(auto_prefer_cpu(), "env cpu override must win over probe");

    guard.set("SILVERWAVE_GUI_RENDERER", Some(" GPU "));
    assert_eq!(env_renderer_override(), Some(false));
    assert!(!auto_prefer_cpu(), "env gpu override must win over probe");

    guard.set("SILVERWAVE_GUI_RENDERER", Some("software"));
    assert_eq!(env_renderer_override(), Some(true));
    guard.set("SILVERWAVE_GUI_RENDERER", Some("tinyskia"));
    assert_eq!(env_renderer_override(), Some(true));
    guard.set("SILVERWAVE_GUI_RENDERER", Some("vello"));
    assert_eq!(env_renderer_override(), Some(false));
    guard.set("SILVERWAVE_GUI_RENDERER", Some("hardware"));
    assert_eq!(env_renderer_override(), Some(false));

    guard.set("SILVERWAVE_GUI_RENDERER", Some("bogus"));
    assert_eq!(env_renderer_override(), None);
    guard.set("MARTENSITE_CPU", Some("1"));
    assert_eq!(env_renderer_override(), Some(true));
    assert!(auto_prefer_cpu());

    guard.clear();
    assert_eq!(env_renderer_override(), None);
}

#[test]
fn gpu_probe_decision_is_self_consistent() {
    // Real GPU probe of the actual shell paint list. Headless hosts may
    // Err (no adapter) -> CPU; a working GPU -> its nonzero count arms
    // the decision. Either way the decision must match the outcome.
    let probe = probe_gpu_renders_shell();
    match &probe {
        Ok(n) => assert_eq!(prefer_cpu_for_probe(&probe), *n == 0, "probe={probe:?}"),
        Err(e) => {
            assert!(!e.is_empty(), "probe error must carry a reason");
            assert!(prefer_cpu_for_probe(&probe));
        }
    }
}

#[test]
fn runner_config_uses_auto_detected_renderer() {
    let _lock = ENV_LOCK.lock().unwrap();
    let guard = EnvGuard::new();
    guard.clear();
    let cfg = runner_config(make_theme_drain(Arc::new(AtomicBool::new(true))));
    assert_eq!(cfg.orchestrator.prefer_cpu, auto_prefer_cpu());
}
