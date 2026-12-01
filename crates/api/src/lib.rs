//! Hypixel / Mojang API access shared by the StatLens overlay and the StatLens server.

mod client;
mod error;
pub mod mojang;
pub mod wire;

pub use client::{HypixelApiClient, build_agent};
pub use error::{ApiClientError, FetchError};
