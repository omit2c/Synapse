//! Language analyzers. Each turns one file into facts, edges and gaps, and never sees another file.
//!
//! Files join through keys, so an analyzer must build the key of a target from what the file says:
//!
//! - `MODULE#NAME` names a definition, `MODULE` the unit that holds it. The key starts with the
//!   language family, as in `ts:web/src/api#submitOrder`, so equal names never meet by accident.
//! - An edge runs from caller to callee, from reader to data. Its source is the smallest enclosing
//!   fact. Its target may be a key that no file defines, and queries then report a gap.
//! - A `forwards` edge from one module to another says that names missing in the first may be
//!   found in the second, as `export *` does.
//! - What the file leaves open, such as a call through a variable, is a gap with a reason.
//!   Never guess a target from a matching name.

use crate::index::Analyzer;

pub mod sap;
pub mod typescript;

/// Every analyzer the service runs. The first that accepts a path owns it.
pub fn all() -> Vec<Box<dyn Analyzer>> {
    vec![
        Box::new(typescript::TypeScript::default()),
        Box::new(sap::Sap::default()),
    ]
}
