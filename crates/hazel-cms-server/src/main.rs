//! The standalone hazel-cms binary: the `hazel-cms` library with a TOML config, the router at
//! `/`, and signal handling. Anything more belongs in the library.

use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(name = "hazel-cms", version, about = "hazel-cms: a small headless CMS")]
struct Cli {
    /// Config file (TOML). Environment variables override it: HAZEL_LISTEN,
    /// HAZEL_CMS__BASE_PATH, HAZEL_CMS__DATA_DIR, ...
    #[arg(short, long, global = true, env = "HAZEL_CONFIG")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server.
    Serve,
    /// Print an OpenAPI spec without starting the server.
    Openapi {
        /// The public read API (default).
        #[arg(long, conflicts_with_all = ["admin", "admin_ui"])]
        public: bool,
        /// The admin API.
        #[arg(long, conflicts_with = "admin_ui")]
        admin: bool,
        /// The generic admin API the admin UI is checked against (needs no models).
        #[arg(long)]
        admin_ui: bool,
    },
    /// Check the model files and print a summary.
    CheckModels,
    /// Manage API keys.
    #[command(subcommand)]
    ApiKey(ApiKeyCommand),
    /// Write published content as Markdown files with front matter, plus the media it uses.
    Export {
        /// The output directory (created if missing; existing files are overwritten).
        #[arg(long)]
        out: PathBuf,
    },
    /// Read Markdown files with front matter (an export, or a folder of notes) into the CMS.
    Import {
        /// The folder to read.
        #[arg(long)]
        from: PathBuf,
        /// Read the whole folder into this collection (a folder of notes, an Obsidian vault)
        /// instead of the export layout.
        #[arg(long)]
        collection: Option<String>,
        /// Publish what was published in the export (everything, when no file says).
        #[arg(long)]
        publish: bool,
        /// Show what would happen without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// The language of localized entries outside a language folder (default: the
        /// default language).
        #[arg(long)]
        locale: Option<String>,
    },
    /// Rebuild the search index, the links table and the parsed Markdown from the entries.
    Reindex,
}

#[derive(Subcommand)]
enum ApiKeyCommand {
    /// Create a key and print it (shown only once). Useful before anyone has signed in.
    Create {
        #[arg(long)]
        name: String,
        /// read:public, read:drafts, write:*, write:media, write:<collection>, draft:*, draft:media or draft:<collection> (drafts and
        /// new files only: no publishing, no deleting), comment:* or comment:<collection> (read and comment, change nothing),
        /// or manage:models. Repeat for several.
        #[arg(long = "scope", required = true)]
        scopes: Vec<String>,
        /// Make a key that acts for this person (email address or user id), such as for their AI agent. It reaches
        /// their personal space and the shared spaces they are in, and does nothing that they may not do.
        #[arg(long)]
        user: Option<String>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ServerConfig {
    /// Address to listen on. Port 0 picks a free port.
    listen: String,
    cms: hazel_cms::Config,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:8080".into(),
            cms: hazel_cms::Config::default(),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let config: ServerConfig = hazel_cms::config::load(cli.config.as_deref(), "HAZEL_").context("reading config")?;
    match cli.command {
        Command::Serve => serve(config).await,
        Command::Openapi { admin_ui: true, .. } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&hazel_cms::openapi::admin_ui(&config.cms))?
            );
            Ok(())
        }
        Command::Openapi { admin, .. } => {
            let models = hazel_cms::Models::load_dir(&config.cms.models_dir)?;
            let spec = if admin {
                hazel_cms::openapi::admin(&models, &config.cms)
            } else {
                hazel_cms::openapi::public(&models, &config.cms)
            };
            println!("{}", serde_json::to_string_pretty(&spec)?);
            Ok(())
        }
        Command::CheckModels => {
            let models = hazel_cms::Models::load_dir(&config.cms.models_dir)?;
            for m in models.iter() {
                println!("{:<24} {:<10} {} field(s)", m.name, m.kind.as_str(), m.fields.len());
            }
            println!("{} model(s) OK, revision {}", models.len(), models.revision());
            Ok(())
        }
        Command::Export { out } => {
            let cms = hazel_cms::Cms::builder().config(&config.cms).build().await?;
            let r = cms.export(&out).await?;
            eprintln!(
                "Exported {} entries and {} media file(s) to {}",
                r.entries,
                r.media,
                out.display()
            );
            Ok(())
        }
        Command::Import {
            from,
            collection,
            publish,
            dry_run,
            locale,
        } => {
            let cms = hazel_cms::Cms::builder().config(&config.cms).build().await?;
            let opts = hazel_cms::ImportOptions {
                collection,
                publish,
                dry_run,
                locale,
            };
            let r = cms.import(&from, &opts).await?;
            for p in &r.notes {
                eprintln!("note: {}: {}", p.file, p.message);
            }
            for p in &r.skipped {
                eprintln!("skipped: {}: {}", p.file, p.message);
            }
            eprintln!(
                "{}{} created, {} updated, {} unchanged, {} published, {} media file(s), {} skipped",
                if dry_run { "Dry run, nothing written: " } else { "" },
                r.created,
                r.updated,
                r.unchanged,
                r.published,
                r.media,
                r.skipped.len()
            );
            if r.skipped.is_empty() {
                Ok(())
            } else {
                Err(anyhow::anyhow!("{} file(s) were not imported", r.skipped.len()))
            }
        }
        Command::Reindex => {
            let cms = hazel_cms::Cms::builder().config(&config.cms).build().await?;
            let n = cms.reindex().await?;
            eprintln!("Reindexed {n} entries");
            Ok(())
        }
        Command::ApiKey(ApiKeyCommand::Create { name, scopes, user }) => {
            let cms = hazel_cms::Cms::builder().config(&config.cms).build().await?;
            let (id, key) = match user {
                Some(user) => cms.create_personal_api_key(&user, &name, scopes).await?,
                None => cms.create_api_key(&name, scopes).await?,
            };
            eprintln!("Created API key {id}. It is shown only now:");
            println!("{key}");
            Ok(())
        }
    }
}

async fn serve(config: ServerConfig) -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into()),
        )
        .with_writer(std::io::stderr)
        // Plain text where the output is not a terminal (containers, journald).
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
    let cms = hazel_cms::Cms::builder().config(&config.cms).build().await?;
    let app = match cms.base_path() {
        "" => cms.router(),
        base => axum::Router::new().nest(base, cms.router()),
    };
    cms.verify_mount(&app).await?;
    if config.cms.auth.local_sign_in {
        tracing::warn!(
            "local_sign_in is on: whoever reaches this server can become an admin. Keep it on this computer"
        );
    } else if config.cms.auth.providers.is_empty() {
        tracing::warn!(
            "no OIDC provider in [[cms.auth.providers]]; only API keys can use the admin API (to try hazel on your own \
             computer, set local_sign_in)"
        );
    }

    let shutdown = CancellationToken::new();
    let tasks = tokio::spawn(cms.clone().run(shutdown.clone()));
    let listener = tokio::net::TcpListener::bind(&config.listen)
        .await
        .with_context(|| format!("binding {}", config.listen))?;
    let addr = listener.local_addr()?;
    // Tests and scripts read this line to find the port.
    println!("hazel-cms listening on http://{addr}{}", cms.base_path());
    tracing::info!(%addr, base_path = cms.base_path(), "listening");

    let signal = shutdown.clone();
    tokio::spawn(async move {
        wait_for_signal().await;
        signal.cancel();
    });
    // Who connects matters to the local sign-in.
    let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.clone().cancelled_owned())
        .await?;
    shutdown.cancel();
    tasks.await??;
    Ok(())
}

async fn wait_for_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
        tokio::select! {
            _ = ctrl_c => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = ctrl_c.await;
}
