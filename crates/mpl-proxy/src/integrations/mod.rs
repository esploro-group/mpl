//! Integrations with outside policy services.
//!
//! Each integration is off unless its config section is present, and fails
//! closed when it is configured but cannot give an answer.
//!
//! Order for one `tools/call`: regulus check (kill switch, policy), closegate
//! gate, upstream, regulus redaction of everything stored, interaction record,
//! regulus audit event.

pub mod actor;
pub mod closegate;
pub mod proof_records;
pub mod regulus;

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
    /// regulus's decisions for the call, when regulus is configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regulus: Option<regulus::RegulusDecision>,
}

impl GateOutcome {
    /// True when no gate looked at this call.
    pub fn is_empty(&self) -> bool {
        self.closegate.is_none() && self.regulus.is_none()
    }
}
