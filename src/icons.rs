//! The panel's own icons. They are emojis that belong to the bot, so they work
//! in every server. `assets/make_icons.py` draws them.

use std::{collections::HashMap, time::Duration};

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use twilight_http::Client;

use crate::log_info;

/// What goes into the message text for each icon.
#[derive(Clone, Debug, PartialEq)]
pub struct Icons {
    pub ok: String,
    pub open: String,
    pub closed: String,
    pub warn: String,
    pub down: String,
}

/// Standard emojis, for when the bot's own are not available.
impl Default for Icons {
    fn default() -> Self {
        Self {
            ok: "🟢".into(),
            open: "🟢".into(),
            closed: "⚪".into(),
            warn: "⚠️".into(),
            down: "🔴".into(),
        }
    }
}

struct Image {
    /// Discord finds the icon by this name. Use a new name for a changed drawing.
    name: &'static str,
    kind: &'static str,
    bytes: &'static [u8],
}

macro_rules! image {
    ($name:literal, $kind:literal, $file:literal) => {
        Image {
            name: $name,
            kind: $kind,
            bytes: include_bytes!(concat!("../assets/icons/", $file)),
        }
    };
}

const OK: Image = image!("status_ok", "png", "ok.png");
const OPEN: Image = image!("status_open", "webp", "open.webp");
const CLOSED: Image = image!("status_closed", "png", "closed.png");
const WARN: Image = image!("status_warn", "webp", "warn.webp");
const DOWN: Image = image!("status_down", "webp", "down.webp");

/// Finds the bot's icons, and uploads the ones that are missing.
pub async fn load(discord: &Client) -> Result<Icons> {
    // The tracker waits for this, so a busy Discord must not hold it up.
    tokio::time::timeout(Duration::from_secs(30), find_or_upload(discord))
        .await
        .context("Discord took too long")?
}

async fn find_or_upload(discord: &Client) -> Result<Icons> {
    let app = discord.current_user_application().await?.model().await?.id;
    let known: HashMap<String, String> = discord
        .get_application_emojis(app)
        .await?
        .model()
        .await?
        .items
        .into_iter()
        .map(|emoji| {
            let text = markup(&emoji.name, emoji.id.get(), emoji.animated);
            (emoji.name, text)
        })
        .collect();

    let find = async |image: Image| -> Result<String> {
        if let Some(text) = known.get(image.name) {
            return Ok(text.clone());
        }
        let data = format!(
            "data:image/{};base64,{}",
            image.kind,
            STANDARD.encode(image.bytes)
        );
        let emoji = discord
            .add_application_emoji(app, image.name, &data)
            .await?
            .model()
            .await?;
        log_info!("Icon uploaded: {}", image.name);
        Ok(markup(&emoji.name, emoji.id.get(), emoji.animated))
    };
    Ok(Icons {
        ok: find(OK).await?,
        open: find(OPEN).await?,
        closed: find(CLOSED).await?,
        warn: find(WARN).await?,
        down: find(DOWN).await?,
    })
}

fn markup(name: &str, id: u64, animated: bool) -> String {
    let prefix = if animated { "a" } else { "" };
    format!("<{prefix}:{name}:{id}>")
}
