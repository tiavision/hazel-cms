//! A host app that embeds hazel-cms at `/cms`, with its own (toy) sign-in.
//!
//! The admin UI's end-to-end tests run against it (`admin/e2e`), so they need no OIDC provider.
//! It is also the shortest example of embedding: nest the router, supply an `Identity`, run
//! the background tasks.
//!
//! ```sh
//! cargo run -p hazel-cms --example host -- 127.0.0.1:8090 /tmp/host-data
//! # then open http://127.0.0.1:8090/login?as=ana and go to /cms/admin/
//! # optional third and fourth arguments: a models folder, and content languages (`en,de`)
//! ```
//!
//! Do not copy the sign-in: anyone can be anyone here.

use axum::Router;
use axum::extract::Query;
use axum::response::{IntoResponse, Redirect};
use axum::routing::get;
use tokio_util::sync::CancellationToken;

/// The host's users and the CMS role each one has. `None`: the CMS's own role table decides, so
/// an admin gives them a role on the admin's Users page.
const USERS: &[(&str, &str, Option<hazel_cms::Role>)] = &[
    ("ana", "Ana Admin", Some(hazel_cms::Role::Admin)),
    ("eli", "Eli Editor", Some(hazel_cms::Role::Editor)),
    ("bo", "Bo Author", Some(hazel_cms::Role::Author)),
    ("vi", "Vi Viewer", Some(hazel_cms::Role::Viewer)),
    ("cy", "Cy Newcomer", None),
];

/// Signed in when the request carries the `host_user` cookie of a known user.
struct HostIdentity;

fn principal(user: &str) -> Option<hazel_cms::Principal> {
    let (id, name, role) = USERS.iter().find(|(id, ..)| *id == user)?;
    Some(hazel_cms::Principal {
        name: Some((*name).to_owned()),
        roles: role.map(|r| vec![r]),
        ..hazel_cms::Principal::new(format!("host|{id}"))
    })
}

#[async_trait::async_trait]
impl hazel_cms::Identity for HostIdentity {
    async fn principal(&self, parts: &http::request::Parts) -> Option<hazel_cms::Principal> {
        let cookies = parts.headers.get(http::header::COOKIE)?.to_str().ok()?;
        let user = cookies
            .split(';')
            .filter_map(|c| c.trim().split_once('='))
            .find_map(|(k, v)| (k == "host_user").then_some(v))?;
        principal(user)
    }

    // To add someone to a space: ana is ana@example.com.
    async fn find_person(&self, email: &str) -> Option<hazel_cms::Principal> {
        principal(email.to_lowercase().strip_suffix("@example.com")?)
    }

    // For comments: whom they can mention, and who still hears about them.
    async fn person(&self, id: &str) -> hazel_cms::Lookup {
        match id.strip_prefix("host|").and_then(principal) {
            Some(p) => hazel_cms::Lookup::Found(p),
            None => hazel_cms::Lookup::Gone,
        }
    }

    async fn people(&self, text: &str) -> Vec<hazel_cms::Principal> {
        let named = USERS.iter().filter(|(_, name, _)| name.to_lowercase().contains(text));
        named.filter_map(|(id, ..)| principal(id)).collect()
    }

    fn login_url(&self) -> Option<String> {
        Some("/login".into())
    }

    fn logout_url(&self) -> Option<String> {
        Some("/logout".into())
    }

    // Authors have nothing to do on the host's own pages.
    fn back_link(&self, role: Option<hazel_cms::Role>) -> Option<hazel_cms::BackLink> {
        (role != Some(hazel_cms::Role::Author)).then(|| hazel_cms::BackLink {
            label: "Back to the host".into(),
            url: "/login".into(),
        })
    }
}

/// `POST /logout` (the admin's Sign out button) forgets who you are and goes back to `/login`.
async fn logout() -> axum::response::Response {
    let cookie = "host_user=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0";
    ([(http::header::SET_COOKIE, cookie)], Redirect::to("/login")).into_response()
}

#[derive(serde::Deserialize)]
struct Login {
    #[serde(rename = "as")]
    user: Option<String>,
    next: Option<String>,
}

/// `/login?as=ana&next=/cms/admin/` signs in and goes on; without `as`, lists the users.
async fn login(Query(q): Query<Login>) -> axum::response::Response {
    // Only back into the CMS, never elsewhere (an open redirect).
    let next = q
        .next
        .filter(|n| n.starts_with("/cms/") && !n.contains("//"))
        .unwrap_or_else(|| "/cms/admin/".into());
    match q.user {
        Some(user) if USERS.iter().any(|(id, ..)| *id == user) => {
            let cookie = format!("host_user={user}; Path=/; HttpOnly; SameSite=Lax");
            ([(http::header::SET_COOKIE, cookie)], Redirect::to(&next)).into_response()
        }
        _ => {
            let next: String = url_encode(&next);
            let links: String = USERS
                .iter()
                .map(|(id, name, _)| format!("<p><a href=\"/login?as={id}&amp;next={next}\">Sign in as {name}</a></p>"))
                .collect();
            axum::response::Html(format!(
                "<!doctype html><html lang=\"en\"><title>Sign in</title><h1>Sign in</h1>{links}</html>"
            ))
            .into_response()
        }
    }
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let addr = args.next().unwrap_or_else(|| "127.0.0.1:8090".into());
    let data = std::path::PathBuf::from(args.next().unwrap_or_else(|| "host-data".into()));
    std::fs::create_dir_all(&data)?;
    // Optional: another models folder, and content languages (`en,de`), as the browser tests use.
    let models = args
        .next()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models"));
    let locales: Vec<String> = args
        .next()
        .map(|l| l.split(',').map(str::to_owned).collect())
        .unwrap_or_default();

    let cms = hazel_cms::Cms::builder()
        .base_path("/cms")
        .models_dir(models)
        .locales(locales)
        .database(hazel_cms::Database::path(data.join("cms.db")))
        .media(hazel_cms::Media::fs(data.join("media")))
        .identity(HostIdentity)
        .build()
        .await?;
    let app = Router::new()
        .route("/", get(|| async { Redirect::to("/cms/admin/") }))
        .route("/login", get(login))
        .route("/logout", axum::routing::post(logout))
        .nest("/cms", cms.router());
    cms.verify_mount(&app).await?;

    let shutdown = CancellationToken::new();
    let tasks = tokio::spawn(cms.clone().run(shutdown.clone()));
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    println!("listening on http://{addr}");
    // One token for both: cancelling it also ends the CMS's open event streams, which graceful
    // shutdown would otherwise wait for.
    let signal = shutdown.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        signal.cancel();
    });
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.clone().cancelled_owned())
        .await?;
    tasks.await??;
    Ok(())
}
