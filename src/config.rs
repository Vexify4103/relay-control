use std::{collections::HashMap, env, fs, path::PathBuf, str::FromStr};

use anyhow::{Context, Result, anyhow, bail};
use twilight_model::id::{
    Id,
    marker::{ChannelMarker, GuildMarker, RoleMarker, WebhookMarker},
};

/// Where relayed messages go.
pub enum Target {
    Channel(Id<ChannelMarker>),
    Webhook(Id<WebhookMarker>, String),
}

pub struct RelayConfig {
    pub source_guild: Id<GuildMarker>,
    pub source_channel: Id<ChannelMarker>,
    pub target: Target,
    pub max_upload_bytes: u64,
    pub crosspost: bool,
}

/// The tracker is optional. It stays off while neither channel is set.
pub struct TrackerConfig {
    pub panel_channel: Option<Id<ChannelMarker>>,
    pub announce_channel: Option<Id<ChannelMarker>>,
    pub announce_role: Option<Id<RoleMarker>>,
    pub state_file: PathBuf,
    pub crosspost: bool,
}

impl TrackerConfig {
    pub fn enabled(&self) -> bool {
        self.panel_channel.is_some() || self.announce_channel.is_some()
    }
}

/// Values from the process environment, then from a `.env` style file.
pub struct Vars(HashMap<String, String>);

impl Vars {
    pub fn load(path: &str, required: bool) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(Self(parse_env(&text))),
            Err(_) if !required => Ok(Self(HashMap::new())),
            Err(error) => Err(error).with_context(|| format!("Cannot read {path}")),
        }
    }

    fn get(&self, name: &str) -> Option<String> {
        env::var(name)
            .ok()
            .or_else(|| self.0.get(name).cloned())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    fn required(&self, name: &str) -> Result<String> {
        self.get(name)
            .ok_or_else(|| anyhow!("Missing required environment variable: {name}"))
    }

    /// On unless set to something other than `true`.
    fn flag(&self, name: &str) -> bool {
        self.get(name)
            .is_none_or(|value| value.eq_ignore_ascii_case("true"))
    }

    fn id<T>(&self, name: &str) -> Result<Option<Id<T>>> {
        self.get(name)
            .map(|value| {
                Id::from_str(&value).map_err(|_| anyhow!("{name} is not a valid Discord ID"))
            })
            .transpose()
    }

    fn required_id<T>(&self, name: &str) -> Result<Id<T>> {
        self.required(name)?;
        Ok(self.id(name)?.expect("checked above"))
    }

    pub fn token(&self) -> Result<String> {
        self.required("DISCORD_TOKEN")
    }

    pub fn relay(&self) -> Result<RelayConfig> {
        let mode = self
            .get("FORWARD_MODE")
            .unwrap_or_else(|| "webhook".into())
            .to_lowercase();
        let target = match mode.as_str() {
            "channel" => Target::Channel(self.required_id("TARGET_CHANNEL_ID")?),
            "webhook" => parse_webhook(&self.required("TARGET_WEBHOOK_URL")?)?,
            _ => bail!("FORWARD_MODE must be either 'webhook' or 'channel'"),
        };
        let max_mb = self
            .get("MAX_UPLOAD_MB")
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|mb| *mb > 0)
            .unwrap_or(20);

        Ok(RelayConfig {
            source_guild: self.required_id("SOURCE_GUILD_ID")?,
            source_channel: self.required_id("SOURCE_CHANNEL_ID")?,
            target,
            max_upload_bytes: max_mb * 1024 * 1024,
            crosspost: self.flag("CROSSPOST"),
        })
    }

    pub fn tracker(&self) -> Result<TrackerConfig> {
        Ok(TrackerConfig {
            panel_channel: self.id("PANEL_CHANNEL_ID")?,
            announce_channel: self.id("ANNOUNCE_CHANNEL_ID")?,
            announce_role: self.id("ANNOUNCE_ROLE_ID")?,
            state_file: self
                .get("STATE_FILE")
                .unwrap_or_else(|| "state.json".into())
                .into(),
            crosspost: self.flag("CROSSPOST"),
        })
    }
}

fn parse_webhook(url: &str) -> Result<Target> {
    let invalid = || anyhow!("TARGET_WEBHOOK_URL is not a valid webhook URL");
    let (_, rest) = url.split_once("/webhooks/").ok_or_else(invalid)?;
    let mut parts = rest.split(['/', '?']);
    let id = parts.next().and_then(|id| Id::from_str(id).ok());
    let token = parts.next().filter(|token| !token.is_empty());

    Ok(Target::Webhook(
        id.ok_or_else(invalid)?,
        token.ok_or_else(invalid)?.to_owned(),
    ))
}

/// Same rules as the `dotenv` package for the simple values this bot uses:
/// quotes are removed, and ` # comment` after an unquoted value is dropped.
fn parse_env(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim().trim_start_matches('\u{feff}');
            if line.starts_with('#') {
                return None;
            }
            let (key, value) = line.split_once('=')?;
            let value = value.trim();
            let value = match value.chars().next() {
                Some(quote @ ('"' | '\'')) => value[1..].split(quote).next()?,
                _ => value.split('#').next()?.trim(),
            };
            Some((key.trim().to_owned(), value.to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_file_drops_comments_and_quotes() {
        let vars = parse_env("# x\nFORWARD_MODE=channel # channel\nA=\"b # c\"\nEMPTY=\r\nB='d'");
        assert_eq!(vars["FORWARD_MODE"], "channel");
        assert_eq!(vars["A"], "b # c");
        assert_eq!(vars["B"], "d");
        assert_eq!(vars["EMPTY"], "");
    }

    #[test]
    fn webhook_url() {
        let Target::Webhook(id, token) =
            parse_webhook("https://discord.com/api/webhooks/123/abc-_D?wait=true").unwrap()
        else {
            panic!()
        };
        assert_eq!((id.get(), token.as_str()), (123, "abc-_D"));
        assert!(parse_webhook("https://discord.com/api/123").is_err());
    }
}
