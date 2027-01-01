//! Image sizes (M13): analysis on upload, `/img` variants by width, crop and `Accept`, who may
//! fetch them, caching in the blob store, and clean-up with the original.

mod common;

use std::io::Cursor;

use axum::Router;
use common::*;
use http::StatusCode;
use image::{DynamicImage, ImageFormat, RgbImage, RgbaImage};
use serde_json::json;

const PAGES: &str = "/admin/api/collections/pages/entries";
const ANON: (&str, &str) = ("x-test-anonymous", "1");
const BROWSER: (&str, &str) = ("accept", "image/avif,image/webp,image/apng,image/*,*/*;q=0.8");
const OLD_BROWSER: (&str, &str) = ("accept", "image/png,image/*;q=0.8");

struct Setup {
    app: Router,
    dir: tempfile::TempDir,
}

async fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let cms = hazel_cms::Cms::builder()
        .models_dir(models_dir())
        .database(hazel_cms::Database::path(dir.path().join("cms.db")))
        .media(hazel_cms::Media::fs(dir.path().join("media")))
        .identity(TestIdentity)
        .build()
        .await
        .unwrap();
    Setup { app: cms.router(), dir }
}

fn encode(img: DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, format).unwrap();
    out.into_inner()
}

/// A noisy gradient: a photo.
fn photo(w: u32, h: u32) -> Vec<u8> {
    let mut seed = 3u32;
    let img = RgbImage::from_fn(w, h, |x, y| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let n = ((seed >> 16) & 15) as u8;
        image::Rgb([(x * 180 / w) as u8 + n, (y * 180 / h) as u8 + n, 90 + n])
    });
    encode(DynamicImage::ImageRgb8(img), ImageFormat::Jpeg)
}

/// Flat blocks with a see-through corner: a graphic with alpha.
fn graphic(w: u32, h: u32) -> Vec<u8> {
    let img = RgbaImage::from_fn(w, h, |x, y| match (x < 20 && y < 20, (x / 50 + y / 50) % 2) {
        (true, _) => image::Rgba([0, 0, 0, 0]),
        (_, 0) => image::Rgba([200, 30, 30, 255]),
        _ => image::Rgba([255, 255, 255, 255]),
    });
    encode(DynamicImage::ImageRgba8(img), ImageFormat::Png)
}

fn size(bytes: &[u8]) -> (u32, u32) {
    let img = image::load_from_memory(bytes).unwrap();
    (img.width(), img.height())
}

/// The files in the blob store.
fn blobs(dir: &std::path::Path) -> usize {
    fn walk(p: &std::path::Path) -> usize {
        std::fs::read_dir(p)
            .map(|d| {
                d.map(|e| {
                    let e = e.unwrap();
                    if e.file_type().unwrap().is_dir() {
                        walk(&e.path())
                    } else {
                        1
                    }
                })
                .sum()
            })
            .unwrap_or(0)
    }
    walk(&dir.join("media"))
}

async fn publish_page_using(app: &Router, url: &str) {
    let page = post(
        app,
        PAGES,
        json!({ "data": { "title": "Pictures", "body": format!("![x]({url})") } }),
    )
    .await;
    assert_eq!(page.status, StatusCode::CREATED, "{}", page.body);
    let id = page.body["id"].as_str().unwrap();
    let r = post(app, &format!("{PAGES}/{id}/publish"), json!(null)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

fn img_url(media: &str, rest: &str) -> String {
    format!("/img?url={}&{rest}", media.replace('/', "%2F"))
}

#[tokio::test]
async fn uploads_are_analysed_and_variants_follow_sinters_rules() {
    let s = setup().await;
    let r = upload(&s.app, "beach.jpg", "image/jpeg", &photo(1200, 800), Some("Beach"), &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.body["kind"], "photo");
    assert!(r.body["color"].as_str().unwrap().starts_with('#'));
    assert_eq!(
        (r.body["width"].as_i64(), r.body["height"].as_i64()),
        (Some(1200), Some(800))
    );
    let url = r.body["url"].as_str().unwrap().to_owned();

    // Before anything published uses it, only the library's readers get variants.
    let (status, _, _) = get_raw(&s.app, &img_url(&url, "w=480"), &[ANON]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, h, body) = get_raw(&s.app, &img_url(&url, "w=480"), &[OLD_BROWSER]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h["cache-control"], "private, max-age=3600");
    assert_eq!(h["content-type"], "image/jpeg");
    assert_eq!(size(&body), (480, 320));

    publish_page_using(&s.app, &url).await;

    // A browser that takes AVIF gets AVIF; widths round up to the next step.
    let (status, h, body) = get_raw(&s.app, &img_url(&url, "w=500&q=75"), &[ANON, BROWSER]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h["content-type"], "image/avif");
    assert_eq!(h["vary"], "Accept");
    assert_eq!(h["cache-control"], "public, max-age=31536000, immutable");
    assert_eq!(&body[4..12], b"ftypavif");
    // Without AVIF a photo is a JPEG, 640 wide for 500.
    let (_, h, body) = get_raw(&s.app, &img_url(&url, "w=500"), &[ANON, OLD_BROWSER]).await;
    assert_eq!(h["content-type"], "image/jpeg");
    assert_eq!(size(&body), (640, 427));
    // Never wider than the original.
    let (_, _, body) = get_raw(&s.app, &img_url(&url, "w=2560"), &[ANON, OLD_BROWSER]).await;
    assert_eq!(size(&body), (1200, 800));
    // A cover crop keeps the asked ratio at the rounded width.
    let (_, _, body) = get_raw(&s.app, &img_url(&url, "w=300&h=300&fit=cover"), &[ANON, OLD_BROWSER]).await;
    assert_eq!(size(&body), (320, 320));
    // An absolute URL of the CMS works the same.
    let abs = format!("https://cms.example.com{url}");
    let (status, h, _) = get_raw(&s.app, &img_url(&abs, "w=500"), &[ANON, OLD_BROWSER]).await;
    assert_eq!(status, StatusCode::OK);

    // Each variant is encoded once and kept; the ETag answers 304.
    let stored = blobs(s.dir.path());
    assert_eq!(stored, 1 + 5, "the original and five variants");
    let (status, h2, _) = get_raw(&s.app, &img_url(&url, "w=500"), &[ANON, OLD_BROWSER]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(h2["etag"], h["etag"]);
    assert_eq!(blobs(s.dir.path()), stored);
    let etag = h["etag"].to_str().unwrap();
    let (status, _, _) = get_raw(
        &s.app,
        &img_url(&url, "w=500"),
        &[ANON, OLD_BROWSER, ("if-none-match", etag)],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn photos_in_high_quality() {
    let s = setup().await;
    let r = upload(&s.app, "beach.jpg", "image/jpeg", &photo(1200, 800), None, &[]).await;
    let url = r.body["url"].as_str().unwrap().to_owned();
    let (_, plain, small) = get_raw(&s.app, &img_url(&url, "w=960"), &[OLD_BROWSER]).await;
    let (status, high, large) = get_raw(&s.app, &img_url(&url, "w=960&quality=high"), &[OLD_BROWSER]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(size(&large), (960, 640));
    assert!(large.len() > small.len() * 5 / 4, "{} {}", large.len(), small.len());
    assert_ne!(plain["etag"], high["etag"]);
    let (status, _, _) = get_raw(&s.app, &img_url(&url, "w=960&quality=best"), &[OLD_BROWSER]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A graphic is exact either way.
    let r = upload(&s.app, "chart.png", "image/png", &graphic(800, 400), None, &[]).await;
    let url = r.body["url"].as_str().unwrap().to_owned();
    let (_, plain, _) = get_raw(&s.app, &img_url(&url, "w=400"), &[BROWSER]).await;
    let (_, high, _) = get_raw(&s.app, &img_url(&url, "w=400&quality=high"), &[BROWSER]).await;
    assert_eq!(plain["etag"], high["etag"]);
}

#[tokio::test]
async fn an_upload_loses_its_position_only() {
    let s = setup().await;
    let photo = photo(100, 100);
    let xmp = |at: &str| {
        let data = [
            b"http://ns.adobe.com/xap/1.0/\0<x exif:GPSLatitude=\"",
            at.as_bytes(),
            b"\" by=\"Me\"/>",
        ]
        .concat();
        let length = (data.len() as u16 + 2).to_be_bytes();
        [&photo[..2], b"\xff\xe1", &length, &data, &photo[2..]].concat()
    };
    let file = xmp("52,31.2N");
    let r = upload(&s.app, "home.jpg", "image/jpeg", &file, None, &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let (_, _, kept) = get_raw(&s.app, r.body["url"].as_str().unwrap(), &[]).await;
    let kept = kept.to_vec();
    assert_eq!(kept.len(), file.len());
    assert!(!kept.windows(8).any(|w| w == b"52,31.2N"));
    assert!(kept.windows(7).any(|w| w == b"by=\"Me\""));
    assert_eq!(kept[kept.len() - photo.len() + 2..], photo[2..]);
}

#[tokio::test]
async fn graphics_are_lossless_webp_or_png() {
    let s = setup().await;
    let r = upload(&s.app, "chart.png", "image/png", &graphic(800, 400), None, &[]).await;
    assert_eq!(r.body["kind"], "graphic");
    assert_eq!(r.body["color"], json!(null), "no placeholder colour with alpha");
    let url = r.body["url"].as_str().unwrap().to_owned();
    let (_, h, body) = get_raw(&s.app, &img_url(&url, "w=400"), &[BROWSER]).await;
    assert_eq!(h["content-type"], "image/webp");
    let img = image::load_from_memory(&body).unwrap();
    assert_eq!((img.width(), img.height()), (480, 240));
    assert!(img.color().has_alpha());
    let (_, h, body) = get_raw(&s.app, &img_url(&url, "w=400"), &[OLD_BROWSER]).await;
    assert_eq!(h["content-type"], "image/png");
    assert_eq!(size(&body), (480, 240));
}

#[tokio::test]
async fn only_media_of_this_cms_and_sensible_sizes() {
    let s = setup().await;
    let r = upload(&s.app, "a.jpg", "image/jpeg", &photo(100, 100), None, &[]).await;
    let url = r.body["url"].as_str().unwrap().to_owned();
    let pdf = upload(&s.app, "a.pdf", "application/pdf", b"%PDF-1.4\n%\xe2\xe3\n", None, &[]).await;
    let pdf_url = pdf.body["url"].as_str().unwrap().to_owned();
    for (uri, status) in [
        ("/img?w=100".to_owned(), StatusCode::BAD_REQUEST),
        (img_url(&url, ""), StatusCode::BAD_REQUEST),
        (img_url(&url, "w=0"), StatusCode::BAD_REQUEST),
        (img_url(&url, "w=abc"), StatusCode::BAD_REQUEST),
        (img_url(&url, "w=100&q=101"), StatusCode::BAD_REQUEST),
        (img_url(&url, "w=100&h=100"), StatusCode::BAD_REQUEST),
        (img_url(&url, "w=100&fit=cover"), StatusCode::BAD_REQUEST),
        (img_url(&url, "w=100&h=10&fit=contain"), StatusCode::BAD_REQUEST),
        (img_url("https://example.com/cat.jpg", "w=100"), StatusCode::BAD_REQUEST),
        (img_url("/api/v1/pages", "w=100"), StatusCode::BAD_REQUEST),
        (
            img_url("/media/01J0000000000000000000000/x.jpg", "w=100"),
            StatusCode::NOT_FOUND,
        ),
        (img_url(&pdf_url, "w=100"), StatusCode::UNPROCESSABLE_ENTITY),
        (img_url(&url, "w=100"), StatusCode::OK),
    ] {
        let (got, _, body) = get_raw(&s.app, &uri, &[]).await;
        assert_eq!(got, status, "{uri}: {}", String::from_utf8_lossy(&body));
    }
}

#[tokio::test]
async fn images_uploaded_before_are_analysed_on_first_use() {
    let s = setup().await;
    let r = upload(&s.app, "old.jpg", "image/jpeg", &photo(600, 300), None, &[]).await;
    let id = r.body["id"].as_str().unwrap().to_owned();
    let url = r.body["url"].as_str().unwrap().to_owned();
    // as a database from before M13 has it
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", s.dir.path().join("cms.db").display()))
        .await
        .unwrap();
    sqlx::query("UPDATE hazel_media SET kind = NULL, color = NULL, alpha = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let before = get(&s.app, &format!("/admin/api/media/{id}")).await;
    assert_eq!(before.body["kind"], json!(null));

    let (status, _, body) = get_raw(&s.app, &img_url(&url, "w=300"), &[OLD_BROWSER]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(size(&body), (320, 160));
    let after = get(&s.app, &format!("/admin/api/media/{id}")).await;
    assert_eq!(after.body["kind"], "photo");
    assert!(after.body["color"].is_string());
}

#[tokio::test]
async fn variants_go_with_the_last_record_of_their_bytes() {
    let s = setup().await;
    let a = upload(&s.app, "a.jpg", "image/jpeg", &photo(500, 500), None, &[])
        .await
        .body;
    let b = upload(&s.app, "b.jpg", "image/jpeg", &photo(500, 500), None, &[])
        .await
        .body;
    for w in ["100", "200"] {
        let (status, _, _) = get_raw(&s.app, &img_url(a["url"].as_str().unwrap(), &format!("w={w}")), &[]).await;
        assert_eq!(status, StatusCode::OK);
    }
    assert_eq!(blobs(s.dir.path()), 3);
    let del = |id: &serde_json::Value| {
        let uri = format!("/admin/api/media/{}", id.as_str().unwrap());
        let app = s.app.clone();
        async move { send(&app, http::Method::DELETE, &uri, None, &[]).await.status }
    };
    assert_eq!(del(&a["id"]).await, StatusCode::NO_CONTENT);
    assert_eq!(
        blobs(s.dir.path()),
        3,
        "b still has the bytes, and its variants are the same"
    );
    assert_eq!(del(&b["id"]).await, StatusCode::NO_CONTENT);
    assert_eq!(blobs(s.dir.path()), 0);
}

#[tokio::test]
async fn gif_is_served_as_it_is() {
    let s = setup().await;
    let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let r = upload(&s.app, "dot.gif", "image/gif", gif, None, &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let url = r.body["url"].as_str().unwrap().to_owned();
    let (status, h, _) = get_raw(&s.app, &img_url(&url, "w=100"), &[]).await;
    assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(h["location"], url.as_str());
}

/// Waits until the blob store holds `n` files.
async fn until_blobs(dir: &std::path::Path, n: usize) {
    for _ in 0..600 {
        if blobs(dir) >= n {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(blobs(dir), n);
}

#[tokio::test]
async fn an_upload_can_have_sizes_made_ahead() {
    let s = setup().await;
    let uri = "/admin/api/media?prepare=300,480,200x200";
    // 300 and 320 are the same size.
    let r = upload_to(&s.app, &format!("{uri},320"), "beach.jpg", &photo(1200, 800), &[]).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    until_blobs(s.dir.path(), 1 + 3).await;
    let url = r.body["url"].as_str().unwrap().to_owned();
    for rest in ["w=320", "w=480", "w=200&h=200&fit=cover"] {
        let (status, h, _) = get_raw(&s.app, &img_url(&url, rest), &[BROWSER]).await;
        assert_eq!(
            (status, &h["content-type"]),
            (StatusCode::OK, &"image/avif".parse().unwrap())
        );
    }
    assert_eq!(blobs(s.dir.path()), 4, "they were the ones made ahead");
    let (_, h, _) = get_raw(&s.app, &img_url(&url, "w=480"), &[OLD_BROWSER]).await;
    assert_eq!(h["content-type"], "image/jpeg");
    assert_eq!(blobs(s.dir.path()), 5);

    // They go with the file.
    let id = r.body["id"].as_str().unwrap();
    let r = send(
        &s.app,
        http::Method::DELETE,
        &format!("/admin/api/media/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(blobs(s.dir.path()), 0);

    let r = upload_to(&s.app, uri, "logo.png", &graphic(600, 300), &[]).await;
    until_blobs(s.dir.path(), 4).await;
    let (_, h, _) = get_raw(&s.app, &img_url(r.body["url"].as_str().unwrap(), "w=480"), &[BROWSER]).await;
    assert_eq!(h["content-type"], "image/webp");
    assert_eq!(blobs(s.dir.path()), 4);
}

#[tokio::test]
async fn sizes_to_make_ahead_are_checked_before_the_file_is_stored() {
    let s = setup().await;
    for bad in [
        "prepare=",
        "prepare=big",
        "prepare=1,2,3,4,5,6,7,8,9",
        "prepare=480&prepare=960",
    ] {
        let r = upload_to(
            &s.app,
            &format!("/admin/api/media?{bad}"),
            "a.png",
            &graphic(60, 60),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    assert_eq!(blobs(s.dir.path()), 0);
}

#[tokio::test]
async fn a_file_deleted_before_its_sizes_are_made_leaves_none() {
    let s = setup().await;
    let uri = "/admin/api/media?prepare=1200,960,768,640,480";
    let r = upload_to(&s.app, uri, "a.jpg", &photo(1200, 800), &[]).await;
    let id = r.body["id"].as_str().unwrap();
    let r = send(
        &s.app,
        http::Method::DELETE,
        &format!("/admin/api/media/{id}"),
        None,
        &[],
    )
    .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // Another file's sizes come after those.
    upload_to(&s.app, "/admin/api/media?prepare=64", "b.png", &graphic(200, 200), &[]).await;
    until_blobs(s.dir.path(), 2).await;
}
