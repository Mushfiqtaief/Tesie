//! Passive, in-process model availability registry for the OpenCode lane.
//!
//! Authoritative observations only: a model is marked unavailable solely
//! when upstream explicitly says so (`is_model_unavailable`) and available
//! again when a request succeeds. Generic 429/403/5xx/timeout outcomes never
//! touch this registry - they are exit-IP/quota signals, not model signals.
//! State is last-observation-wins and clears on success; it is intentionally
//! not persisted (a restart simply starts from "unknown" = available).

use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassiveState {
    pub available: bool,
    pub updated_ms: i64,
}

#[derive(Debug, Default)]
pub struct PassiveAvailability {
    inner: Mutex<HashMap<String, PassiveState>>,
}

impl PassiveAvailability {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records an authoritative observation for `model`: `available=true`
    /// clears any unavailability, `false` marks the model unavailable.
    pub fn record_passive(&self, model: &str, available: bool, now_ms: i64) {
        if model.trim().is_empty() {
            return;
        }
        if let Ok(mut guard) = self.inner.lock() {
            guard.insert(
                model.to_string(),
                PassiveState {
                    available,
                    updated_ms: now_ms,
                },
            );
        }
    }

    /// True only when the last authoritative observation said unavailable.
    /// Unknown models (never observed) read as available.
    pub fn is_unavailable(&self, model: &str) -> bool {
        match self.last_state(model) {
            Some(state) => !state.available,
            None => false,
        }
    }

    pub fn last_state(&self, model: &str) -> Option<PassiveState> {
        self.inner
            .lock()
            .ok()
            .and_then(|guard| guard.get(model).copied())
    }

    pub fn clear(&self, model: &str) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.remove(model);
        }
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_model_reads_available() {
        let reg = PassiveAvailability::new();
        assert!(!reg.is_unavailable("never-seen"));
        assert_eq!(reg.last_state("never-seen"), None);
    }

    #[test]
    fn unavailable_then_success_clears_last_observation_wins() {
        let reg = PassiveAvailability::new();
        reg.record_passive("m1", false, 1_000);
        assert!(reg.is_unavailable("m1"));
        assert_eq!(
            reg.last_state("m1"),
            Some(PassiveState {
                available: false,
                updated_ms: 1_000
            })
        );
        // A later success is the last authoritative observation: available.
        reg.record_passive("m1", true, 2_000);
        assert!(!reg.is_unavailable("m1"));
        assert_eq!(reg.last_state("m1").unwrap().updated_ms, 2_000);
        // And a later authoritative failure wins again.
        reg.record_passive("m1", false, 3_000);
        assert!(reg.is_unavailable("m1"));
    }

    #[test]
    fn models_are_independent_and_clear_works() {
        let reg = PassiveAvailability::new();
        reg.record_passive("a", false, 100);
        reg.record_passive("b", true, 100);
        assert!(reg.is_unavailable("a"));
        assert!(!reg.is_unavailable("b"));
        assert_eq!(reg.len(), 2);
        reg.clear("a");
        assert!(!reg.is_unavailable("a"));
        assert_eq!(reg.len(), 1);
        assert!(!reg.is_empty());
    }

    #[test]
    fn empty_model_name_is_ignored() {
        let reg = PassiveAvailability::new();
        reg.record_passive("", false, 100);
        reg.record_passive("   ", false, 100);
        assert!(reg.is_empty());
        assert!(!reg.is_unavailable(""));
    }
}
