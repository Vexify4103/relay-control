const path = require("node:path");

function getRequired(name) {
  const value = process.env[name]?.trim();

  if (!value) {
    throw new Error(`Missing required environment variable: ${name}`);
  }

  return value;
}

function getOptional(name, fallback = "") {
  return process.env[name]?.trim() || fallback;
}

const config = {
  token: getRequired("DISCORD_TOKEN"),
  sourceGuildId: getRequired("SOURCE_GUILD_ID"),
  sourceChannelId: getRequired("SOURCE_CHANNEL_ID"),
  forwardMode: getOptional("FORWARD_MODE", "webhook").toLowerCase(),
  forwardOnAttachmentFallback:
    getOptional("FORWARD_ON_ATTACHMENT_FALLBACK", "true").toLowerCase() ===
    "true",
  targetWebhookUrl: getOptional("TARGET_WEBHOOK_URL"),
  targetGuildId: getOptional("TARGET_GUILD_ID"),
  targetChannelId: getOptional("TARGET_CHANNEL_ID"),
  maxUploadBytes:
    Math.max(1, Number.parseInt(getOptional("MAX_UPLOAD_MB", "8"), 10) || 8) *
    1024 *
    1024,
  eventsDir: path.join(__dirname, "events"),
};

if (!["webhook", "channel"].includes(config.forwardMode)) {
  throw new Error("FORWARD_MODE must be either 'webhook' or 'channel'");
}

if (config.forwardMode === "webhook" && !config.targetWebhookUrl) {
  throw new Error("TARGET_WEBHOOK_URL is required when FORWARD_MODE=webhook");
}

if (config.forwardMode === "channel" && !config.targetChannelId) {
  throw new Error("TARGET_CHANNEL_ID is required when FORWARD_MODE=channel");
}

module.exports = { config };
