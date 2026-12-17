//! Local, project-bound memory. Time is supplied by the caller in Unix seconds.
mod domain;
mod store;
pub use domain::*;
pub use store::Center;
