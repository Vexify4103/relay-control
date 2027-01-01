//! Publishes messages in announcement channels to the servers that follow them.

use std::rc::Rc;

use anyhow::Result;
use twilight_http::Client;
use twilight_model::{
    channel::ChannelType,
    id::{
        Id,
        marker::{ChannelMarker, MessageMarker},
    },
};

use crate::log_warn;

/// Publishes a message that was just posted. Does nothing outside
/// announcement channels.
///
/// Discord allows about 10 publishes per hour and channel. The client waits
/// until the limit allows the next one, so this runs in the background and
/// never holds up posting. Waiting publishes are lost when the bot stops.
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
        discord.crosspost_message(channel, message).await?;
    }
    Ok(())
}
