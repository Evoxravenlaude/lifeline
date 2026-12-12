//! Port of `lifeline-ts/src/policy/registry.ts`: every action by name, in registration order.

use crate::policy::types::Action;
use std::sync::{Arc, LazyLock, RwLock};

static ACTIONS: LazyLock<RwLock<Vec<Arc<Action>>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// `register(...list)`. A duplicate name is a programming error, as in TypeScript.
pub fn register(list: Vec<Action>) {
    let mut g = ACTIONS.write().unwrap_or_else(|e| e.into_inner());
    for a in list {
        if g.iter().any(|x| x.name == a.name) {
            panic!("duplicate action {}", a.name);
        }
        g.push(Arc::new(a));
    }
}

pub fn get_action(name: &str) -> Option<Arc<Action>> {
    ACTIONS.read().unwrap_or_else(|e| e.into_inner()).iter().find(|a| a.name == name).cloned()
}

pub fn all_actions() -> Vec<Arc<Action>> {
    ACTIONS.read().unwrap_or_else(|e| e.into_inner()).clone()
}
