const { Events } = require("discord.js");
const { forwardMessage } = require("../services/forwardMessage");

module.exports = {
  name: Events.MessageCreate,
  async execute(client, message) {
    if (message.channelId !== client.config.sourceChannelId) {
      return;
    }

    if (message.guildId !== client.config.sourceGuildId) {
      return;
    }

    if (message.author?.id === client.user.id) {
      return;
    }

    await forwardMessage(client, message);
  },
};
