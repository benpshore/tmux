//! Rust browser client. Only the generated WebAssembly loader and bindings use JS.
pub mod format;
pub mod messages;
pub mod syntax;

#[cfg(target_arch = "wasm32")]
mod app;
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(any(target_arch = "wasm32", test))]
mod uploads;
