//! Who a tool call is made by: one resolution, shared by every integration.
//!
//! The closegate gate (`X-Actor-Id`), regulus (`CallContext.agent_name`) and
//! the regulog proof record (`inputs.actor`) all take the actor from here, so
//! they always name the same actor. The actor comes only from the proxy configuration or from an incoming
//! header the deployment sets, never from the request body or tool arguments, so
//! an agent cannot pick who it acts as.
//!
//! Configure it once at the top level:
//!
//! ```yaml
//! actor:
//!   id: llm:erp-agent            # used when header_from is unset or the header is missing
//!   header_from: X-MPL-Actor-Id  # only if something in front of mpl sets it, not the agent
//! ```
//!
//! `closegate.actor_id` / `closegate.actor_header_from` still work. When either
//! is set, that pair replaces the top-level `actor` block as a whole (for the
//! gate and for the record alike).

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};

/// Top-level `actor:` section of the proxy config.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorConfig {
    /// Actor id used when `header_from` is unset or the header is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,

    /// Incoming request header the deployment sets with the agent's actor id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_from: Option<String>,
}

impl ActorConfig {
    /// True when neither an id nor a header is configured.
    pub fn is_empty(&self) -> bool {
        self.id.is_none() && self.header_from.is_none()
    }

    /// The actor for one request: the configured header if present and non-empty,
    /// else the configured id. Never anything from the body.
    pub fn resolve(&self, headers: &HeaderMap) -> Option<String> {
        let from_header = self.header_from.as_ref().and_then(|name| {
            headers
                .get(name.as_str())
                .and_then(|v| v.to_str().ok())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        });
        from_header.or_else(|| self.id.clone())
    }
}

/// The actor source in force for a proxy config: closegate's own pair if it sets
/// either field, otherwise the top-level `actor` section.
pub fn effective(config: &crate::config::ProxyConfig) -> ActorConfig {
    if let Some(cg) = &config.closegate {
        if cg.actor_id.is_some() || cg.actor_header_from.is_some() {
            return ActorConfig {
                id: cg.actor_id.clone(),
                header_from: cg.actor_header_from.clone(),
            };
        }
    }
    config.actor.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProxyConfig;
    use crate::integrations::closegate::ClosegateConfig;

    #[test]
    fn header_then_id_never_the_body() {
        let actor = ActorConfig {
            id: Some("llm:configured".into()),
            header_from: Some("X-MPL-Actor-Id".into()),
        };
        let mut headers = HeaderMap::new();
        assert_eq!(actor.resolve(&headers).as_deref(), Some("llm:configured"));
        headers.insert("x-mpl-actor-id", "  ".parse().unwrap());
        assert_eq!(actor.resolve(&headers).as_deref(), Some("llm:configured"));
        headers.insert("x-mpl-actor-id", "llm:from-header".parse().unwrap());
        assert_eq!(actor.resolve(&headers).as_deref(), Some("llm:from-header"));
        assert_eq!(ActorConfig::default().resolve(&headers), None);
    }

    #[test]
    fn closegate_pair_replaces_top_level_block() {
        let mut config = ProxyConfig {
            actor: ActorConfig {
                id: Some("llm:top".into()),
                header_from: Some("X-Top".into()),
            },
            ..Default::default()
        };
        assert_eq!(effective(&config).id.as_deref(), Some("llm:top"));

        let mut cg = ClosegateConfig::new("http://gate:8001", "llm:gate");
        cg.actor_id = None;
        config.closegate = Some(cg.clone());
        assert_eq!(
            effective(&config),
            config.actor,
            "closegate falls back to the top level"
        );

        cg.actor_id = Some("llm:gate".into());
        config.closegate = Some(cg);
        assert_eq!(
            effective(&config),
            ActorConfig {
                id: Some("llm:gate".into()),
                header_from: None
            }
        );
    }
}
