//! Read-only data derivations backing `playtrace view` (runs, timelines, and games).
//! Full interactive server-dispatch scaffolding lives on branch `wip/viewer-server`.

mod author;
mod envelope;
pub(crate) mod ids;
mod rules;
pub(crate) mod runs;
mod stored;
pub(crate) mod timeline;

pub use envelope::ApiError;
pub use ids::Roots;

/// Caller context: registered game roots.
pub struct Ctx {
    pub roots: Roots,
}

#[cfg(test)]
pub(crate) mod tests;
