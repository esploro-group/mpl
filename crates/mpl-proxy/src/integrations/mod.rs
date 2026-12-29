//! Integrations with outside policy services.
//!
//! Each integration is off unless its config section is present, and fails
//! closed when it is configured but cannot give an answer.

pub mod closegate;

use serde::{Deserialize, Serialize};

/// Decisions taken for one call before it was forwarded (or not).
///
/// It rides on the response extensions of a forwarded call and on the QoM
/// event log, so the interaction record can carry it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GateOutcome {
    /// closegate's tool-call gate decision, when the call was gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closegate: Option<closegate::ClosegateDecision>,
}

impl GateOutcome {
    /// True when no gate looked at this call.
    pub fn is_empty(&self) -> bool {
        self.closegate.is_none()
    }
}
