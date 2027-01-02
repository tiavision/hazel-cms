//! Models, schema compilation, validation and entry logic for hazel-cms.
//!
//! This crate has no HTTP and no database code. `hazel-cms-store` persists what it defines and
//! `hazel-cms-http` serves it.

pub mod blocks;
pub mod entry;
pub mod fractional;
pub mod markdown;
pub mod model;
pub mod role;
pub mod search;
pub mod time;
pub mod validate;

pub use entry::{Entry, EntryStatus, composed, merge_data, slug_is_spelled_out, slugify};
pub use model::{
    CommentRules, FieldKind, FieldValue, HOME_SPACE, Model, ModelError, ModelKind, Models, PageType, is_space_key,
    scope_of_key, space_key_prefix,
};
pub use role::{Role, SpaceRole};
pub use validate::{FieldError, SchemaValidator};
