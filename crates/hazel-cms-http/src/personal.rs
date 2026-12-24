//! Personal collections: what a person owns, apart from the collections everyone shares.
//!
//! Each person's entries of a personal model are stored under a key of their own
//! ([`hazel_cms_core::Model::key`]), so lists, trees, search and links of one person cannot reach another's, and
//! code that knows nothing of owners finds nothing at all.

use hazel_cms_store::{PersonalData, StoreError};

use crate::state::AppState;

/// Deletes the personal entries and media of `owner` (see [`crate::auth::Access::owner`]), with
/// the files nothing else uses.
pub async fn delete_personal(state: &AppState, owner: &str) -> Result<PersonalData, StoreError> {
    let gone = state.store().delete_personal(owner).await?;
    for hash in &gone.unused_hashes {
        if let Some(blobs) = state.blobs()
            && let Err(e) = blobs.delete(hash).await
        {
            tracing::warn!(error = %e, %hash, "could not delete a media file");
        }
        crate::images::delete_variants(state, hash).await;
    }
    Ok(gone)
}
