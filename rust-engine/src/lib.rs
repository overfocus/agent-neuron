// The engine: the sans-IO core on the virtual host
// (conformance), the real host with `run` (M1), the http client and the desk
// (M2), the MCP surface (M3). Off unix the library builds for the page host's
// WebAssembly (decision 0033): what only processes need is left out there.
#![cfg_attr(not(unix), allow(dead_code, unused_mut))]
pub mod approval;
pub mod approver;
pub mod asks;
pub mod check;
pub mod confine;
pub mod contract;
pub mod curl;
pub mod desk;
pub mod engine;
pub mod fixture;
pub mod format;
pub mod gzip;
#[cfg(target_os = "linux")]
pub mod hold;
pub mod host;
pub mod http;
pub mod journal;
pub mod json;
pub mod machines;
pub mod mcp;
#[cfg(unix)]
pub mod mcp_neuron;
pub mod mounts;
pub mod net;
pub mod notify;
pub mod peers;
pub mod proxy;
pub mod result;
pub mod run;
pub mod runner;
pub mod settings;
pub mod tally;
pub mod through;
pub mod trace;
