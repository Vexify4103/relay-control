const { WebhookClient } = require("discord.js");

async function getDestination(client) {
  if (client.destination) {
    return client.destination;
  }

  if (client.config.forwardMode === "webhook") {
    const webhook = new WebhookClient({ url: client.config.targetWebhookUrl });

    client.destination = {
      supportsForward: false,
      async send(payload) {
        return webhook.send(payload);
      },
    };

    return client.destination;
  }

  const channel = await client.channels.fetch(client.config.targetChannelId);

  if (!channel?.isTextBased()) {
    throw new Error("Target channel is not text-based");
  }

  client.destination = {
    supportsForward: true,
    channel,
    async send(payload) {
      return channel.send(payload);
    },
    async forwardMessage(message) {
      return message.forward(channel);
    },
  };

  return client.destination;
}

module.exports = { getDestination };
