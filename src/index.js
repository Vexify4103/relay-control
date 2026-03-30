require("dotenv").config();

const { Client, GatewayIntentBits } = require("discord.js");
const { config } = require("./config");
const { loadEvents } = require("./utils/loadEvents");
const { logger } = require("./utils/logger");

async function main() {
  const client = new Client({
    intents: [
      GatewayIntentBits.Guilds,
      GatewayIntentBits.GuildMessages,
      GatewayIntentBits.MessageContent,
    ],
  });

  client.config = config;
  client.logger = logger;

  await loadEvents(client);
  registerProcessHandlers(client);

  await client.login(config.token);
}

function registerProcessHandlers(client) {
  process.on("unhandledRejection", (error) => {
    client.logger.error("Unhandled Rejection", error);
  });

  process.on("uncaughtException", (error) => {
    client.logger.error("Uncaught Exception", error);
  });

  process.on("warning", (warning) => {
    client.logger.warn(`${warning.name}: ${warning.message}`);
  });
}

main().catch((error) => {
  logger.error("Failed to start bot", error);
  process.exit(1);
});
