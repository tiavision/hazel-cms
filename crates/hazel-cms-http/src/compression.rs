//! Compressed answers (gzip, for clients that accept it), for JSON and the admin's pages, scripts and styles.

use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{And, Predicate, SizeAbove};

/// Files of the media library stay as they are: most are compressed already, and people ask for parts of them.
/// Event streams must not wait in a compressor.
#[derive(Clone, Copy)]
pub(crate) struct IsText;

impl Predicate for IsText {
    fn should_compress<B>(&self, response: &http::Response<B>) -> bool
    where
        B: axum::body::HttpBody,
    {
        let h = response.headers();
        let mime = h
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .unwrap_or("");
        // Only files are sent with a disposition.
        !h.contains_key(http::header::CONTENT_DISPOSITION)
            && matches!(
                mime,
                "application/json" | "text/html" | "text/css" | "text/javascript" | "application/javascript"
            )
    }
}

/// Smaller answers fit in one packet either way.
const MIN_BYTES: u64 = 1024;

pub(crate) fn layer() -> CompressionLayer<And<SizeAbove, IsText>> {
    CompressionLayer::new()
        // Fast; Brotli at a level as fast saves only a few percent more.
        .quality(CompressionLevel::Precise(4))
        .compress_when(SizeAbove::new(MIN_BYTES).and(IsText))
}
