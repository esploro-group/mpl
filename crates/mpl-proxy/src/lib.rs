//! MPL Sidecar Proxy Library
//!
//! Provides the core components for the MPL proxy that intercepts
//! MCP/A2A traffic and adds MPL validation.

mod audit;
pub mod config;
pub mod handlers;
pub mod integrations;
pub mod metrics;
pub mod middleware;
pub mod proxy;
pub mod qom_recorder;
pub mod tls;
pub mod traffic;
