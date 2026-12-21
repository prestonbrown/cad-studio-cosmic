//! The Agent Client Protocol (https://agentclientprotocol.com) client: any
//! coding agent that speaks ACP over stdio drives the chat. [`rpc`] frames the
//! JSON-RPC lines, [`translate`] maps the agent's updates onto the engine's
//! events, [`command`] picks and resolves the agent's command, and [`run`]
//! runs one turn.
//!
//! The client advertises no file system or terminal capability: the agent
//! reads, writes and runs commands itself, and asks the user through
//! `session/request_permission`, which surfaces as
//! [`crate::agent::session::EngineEvent::PermissionRequested`].

pub mod command;
pub mod rpc;
pub mod run;
pub mod translate;
