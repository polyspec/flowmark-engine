//! flowmark: a record store whose files are markdown and whose schema is a mermaid diagram.
//! The design is `docs/design.ko.md`; each module names the sections it implements.

pub mod api;
pub mod check;
pub mod doc;
pub mod error;
pub mod flow;
pub mod fsio;
pub mod index;
pub mod key;
pub mod migrate;
pub mod record;
pub mod schema;
pub mod sidecar;
pub mod store;
pub mod value;

pub use error::{Error, Result};
pub use store::{Outcome, Patch, Pred, Query, Record, Store};
pub use value::{Fields, Value};
