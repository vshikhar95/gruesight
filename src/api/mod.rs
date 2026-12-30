//! The viewer backend: one function per resource, shared by `view`, the later
//! `serve`, the operator MCP role and the `api` debug CLI. Functions take `&Ctx` and a typed request, return a
//! typed response or an `ApiError`, and never print; the callers render.
mod envelope;
// ponytail: not called until `playtrace api` / serve / the operator MCP role land (B5/B7); the role matrix and schemas are tested.
#[allow(dead_code)]
mod feedback;
pub(crate) mod ids;
// ponytail: not called until `playtrace api` / serve / the operator MCP role land (B5/B7); the role matrix and schemas are tested.
mod author;
#[allow(dead_code)]
mod notebook;
mod rules;
pub(crate) mod runs;
mod schema;
pub(crate) mod sealed;
mod stored;
pub(crate) mod studies;
pub(crate) mod timeline;

pub use envelope::{ApiError, Code, Envelope};
pub use ids::{Role, Roots};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// What a caller holds: the role (resolved fail-closed) and the registry.
pub struct Ctx {
    pub role: Role,
    pub roots: Roots,
}

// ponytail: not called until `playtrace api` / serve / the operator MCP role land (B5/B7); the role matrix and schemas are tested.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Read,
    ReplayRead,
    Action,
    PaidAction,
}

/// One registry entry (§1). The role matrix is tested against this table, not the dispatch.
#[allow(dead_code)] // ponytail: see Kind
pub struct Entry {
    pub name: &'static str,
    pub kind: Kind,
    pub roles: &'static [Role],
    pub tier: u8,
}

#[allow(dead_code)] // ponytail: see Kind
fn typed<Q: DeserializeOwned, R: Serialize>(
    ctx: &Ctx,
    req: Value,
    f: fn(&Ctx, Q) -> Result<R, ApiError>,
) -> Result<Value, ApiError> {
    let q: Q = serde_path_to_error::deserialize(req).map_err(|e| {
        ApiError::usage(
            format!("bad request: {e}"),
            "see the request schema in schema/api/",
        )
    })?;
    serde_json::to_value(f(ctx, q)?).map_err(ApiError::internal)
}

macro_rules! registry {
    ($($name:literal $kind:ident [$($role:ident),*] $tier:literal $f:path, $req:ty, $resp:ty;)*) => {
        #[allow(dead_code)]
        pub const REGISTRY: &[Entry] = &[$(Entry { name: $name, kind: Kind::$kind, roles: &[$(Role::$role),*], tier: $tier }),*];
        #[allow(dead_code)]
        fn dispatch(ctx: &Ctx, name: &str, req: Value) -> Result<Value, ApiError> {
            match name {
                $($name => typed::<$req, $resp>(ctx, req, $f),)*
                _ => Err(ApiError::internal("unregistered resource")),
            }
        }
        /// `(file stem, schema)` for every request and response.
        #[allow(dead_code)]
        pub fn schemas() -> Vec<(String, schemars::Schema)> {
            vec![$((format!("{}.request", $name), schemars::schema_for!($req)), (format!("{}.response", $name), schemars::schema_for!($resp)),)*
                 ("envelope".into(), schemars::schema_for!(Envelope))]
        }
    };
}

registry! {
    "runs.list" Read [Owner, Operator] 1 runs::list, runs::ListReq, runs::List;
    "run.show" Read [Owner, Operator] 1 runs::show, runs::ShowReq, runs::Show;
    "run.timeline" Read [Owner, Operator] 1 timeline::timeline, timeline::TimelineReq, timeline::Timeline;
    "run.observations" ReplayRead [Owner, Operator] 1 timeline::observations, timeline::ObservationsReq, timeline::Observations;
    "run.group" ReplayRead [Owner, Operator] 1 timeline::group, timeline::GroupReq, timeline::Group;
    "study.show" Read [Owner, Operator] 1 studies::show, studies::ShowReq, studies::Show;
    "notebook.show" Read [Owner, Operator] 1 notebook::show, notebook::ShowReq, notebook::Show;
    "feedback.list" Read [Owner, Operator] 1 feedback::list, feedback::ListReq, feedback::List;
}

#[allow(dead_code)] // ponytail: see Kind
/// Call a resource by name. The role is checked against the registry before the request is parsed.
pub fn call(ctx: &Ctx, name: &str, req: Value) -> Envelope {
    let r = match REGISTRY.iter().find(|e| e.name == name) {
        None => Err(ApiError::usage(
            format!("no resource {name:?}"),
            format!(
                "one of: {}",
                REGISTRY
                    .iter()
                    .map(|e| e.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
        Some(e) if !e.roles.contains(&ctx.role) => Err(ApiError::new(
            Code::NotInRole,
            format!("{name} is not open to this role"),
            "ask the owner",
        )),
        Some(_) => dispatch(ctx, name, req),
    };
    Envelope::of(name, r)
}

#[cfg(test)]
pub(crate) mod tests;
