// The engine: the sans-IO core on the virtual host
// (conformance), the real host with `run` (M1), the http client and the desk
// (M2), the MCP surface (M3).
pub mod check;
pub mod confine;
pub mod contract;
pub mod desk;
pub mod engine;
pub mod fixture;
pub mod format;
pub mod host;
pub mod http;
pub mod json;
pub mod mcp;
pub mod mounts;
pub mod net;
pub mod peers;
pub mod proxy;
pub mod result;
pub mod run;
pub mod runner;
pub mod settings;
pub mod tally;
pub mod trace;
