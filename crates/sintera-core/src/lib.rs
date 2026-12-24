//! Models, schema compilation, validation and entry logic for sintera CMS.
//!
//! This crate has no HTTP and no database code. `sintera-store` persists what it defines and
//! `sintera-http` serves it.

pub mod blocks;
pub mod entry;
pub mod fractional;
pub mod markdown;
pub mod model;
pub mod role;
pub mod search;
pub mod time;
pub mod validate;

pub use entry::{Entry, EntryStatus, merge_data, slugify};
pub use model::{
    FieldKind, FieldValue, Model, ModelError, ModelKind, Models, PageType, is_personal_key, personal_key_prefix,
};
pub use role::Role;
pub use validate::{FieldError, SchemaValidator};
