# Relay Control

Relay Control is a minimal Discord.js bot built for a Star Citizen org Discord.

It listens to a source channel and forwards new messages to a target destination using either:

- direct channel sending
- a webhook

The recommended setup is `channel` mode when the bot is already in both servers.

## Features

- split event loader structure
- simple, clean Discord.js setup
- forwards message content from a single source channel
- re-uploads attachments when possible
- falls back to native Discord message forwarding when upload limits are hit
- environment-based configuration
- pnpm-friendly project setup

## Setup

1. Install dependencies:

```bash
pnpm install
```

2. Create your env file:

```powershell
Copy-Item .env.example .env
```

3. Fill in your bot token and channel IDs.

4. Start the bot:

```bash
pnpm start
```

## Required Discord Settings

Enable the following for the bot in the Discord Developer Portal:

- Message Content Intent: required

## Configuration

Example values are provided in `.env.example`.

Main options:

- `DISCORD_TOKEN`
- `SOURCE_GUILD_ID`
- `SOURCE_CHANNEL_ID`
- `FORWARD_MODE`
- `TARGET_CHANNEL_ID`
- `TARGET_WEBHOOK_URL`
- `FORWARD_ON_ATTACHMENT_FALLBACK`
- `MAX_UPLOAD_MB`

## Notes

- `channel` mode is the best option if the bot is already in both servers.
- `webhook` mode is supported, but native `message.forward()` fallback only works in `channel` mode.
- Never commit your real `.env` file.
