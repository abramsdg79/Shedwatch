//! The ESP32 device: wire protocol (`proto`), HTTP client (`client`), firmware
//! images (`image`, `files`) and the polling and updates (`manager`).

pub mod client;
pub mod proto;
pub mod image;
pub mod files;
pub mod manager;
