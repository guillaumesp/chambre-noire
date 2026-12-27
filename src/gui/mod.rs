//! Desktop interface.
//!
//! - `model`: state and rules, without any drawing;
//! - `work`: threads for the library, decoding, rendering and long tasks;
//! - `view`: what is on screen;
//! - `app`: ties them together.
pub mod app;
pub mod editor;
pub mod model;
pub mod view;
pub mod work;
