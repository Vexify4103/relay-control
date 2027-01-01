//! Publishes messages in announcement channels to the servers that follow them.

use std::{rc::Rc, time::Duration};

use anyhow::{Result, bail};
use twilight_http::{Client, error::ErrorType};
use twilight_model::{
    channel::ChannelType,
    id::{
        Id,
        marker::{ChannelMarker, MessageMarker},
    },
};

use crate::{log_warn, once};

/// The publish limit is counted per hour.
const ATTEMPTS: u32 = 90;
const RETRY_DELAY: Duration = Duration::from_secs(60);

/// Publishes a message that was just posted. Does nothing outside
/// announcement channels.
///
/// Discord allows about 10 publishes per hour and channel. This waits
/// until the limit allows the next one, in the background, so it never
/// holds up posting. Waiting publishes are lost when the bot stops.
pub fn publish_later(discord: &Rc<Client>, channel: Id<ChannelMarker>, message: Id<MessageMarker>) {
    let discord = discord.clone();
    tokio::task::spawn_local(async move {
        if let Err(error) = publish(&discord, channel, message).await {
            log_warn!("Message {message} was posted but not published: {error:#}");
        }
    });
}

async fn publish(
    discord: &Client,
    channel: Id<ChannelMarker>,
    message: Id<MessageMarker>,
) -> Result<()> {
    // Asked each time, so a converted channel needs no restart.
    let kind = discord.channel(channel).await?.model().await?.kind;
    if kind == ChannelType::GuildAnnouncement {
        for _ in 0..ATTEMPTS {
            match once(discord.crosspost_message(channel, message)).await {
                Err(error) if matches!(error.kind(), ErrorType::RequestCanceled) => {
                    tokio::time::sleep(RETRY_DELAY).await;
                }
                result => return result.map(|_| ()).map_err(Into::into),
            }
        }
        bail!("Discord refused it for {ATTEMPTS} minutes");
    }
    Ok(())
}
