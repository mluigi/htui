//! Worker RPC message types and server-side box-scoped dispatch (MOD-47 M2).

mod dispatch;
pub mod types;

pub use dispatch::dispatch_rpc;
pub use types::{WireMemoryRevalidation, WireNewRunMemory, WorkerRpc};
