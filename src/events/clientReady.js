const { ActivityType, Events } = require("discord.js");
const { getDestination } = require("../services/destination");

module.exports = {
  name: Events.ClientReady,
  once: true,
  async execute(client) {
    await getDestination(client);

    client.user.setPresence({
      status: "online",
      activities: [
        {
          name: "Stanton intel",
          type: ActivityType.Watching,
        },
      ],
    });

    client.logger.info(
      `Logged in as ${client.user.tag} | mode=${client.config.forwardMode}`,
    );
  },
};
