//! Static access to the components started by [`Asnoryn::boot`](crate::Asnoryn::boot).

mod cache;
mod db;
mod log;

pub use asnoryn_config::Config;

pub use self::cache::Cache;
pub use self::db::DB;
pub use self::log::Log;

use asnoryn_core::error::AsnorynError;

fn not_booted(component: &str) -> AsnorynError {
    AsnorynError::Config(format!(
        "{component} is not available; enable it before Asnoryn::boot()"
    ))
}
