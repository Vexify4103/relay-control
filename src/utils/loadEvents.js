const fs = require("node:fs/promises");
const path = require("node:path");

async function loadEvents(client) {
  const files = await fs.readdir(client.config.eventsDir);

  for (const file of files) {
    if (!file.endsWith(".js")) {
      continue;
    }

    const eventPath = path.join(client.config.eventsDir, file);
    const event = require(eventPath);

    const handler = async (...args) => {
      try {
        await event.execute(client, ...args);
      } catch (error) {
        client.logger.error(`Event error in ${event.name}`, error);
      }
    };

    if (event.once) {
      client.once(event.name, handler);
      continue;
    }

    client.on(event.name, handler);
  }
}

module.exports = { loadEvents };
