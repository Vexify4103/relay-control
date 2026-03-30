# Star Citizen Leaks Relay

Very small Discord.js bot that listens to one source channel and forwards each new message to either:

- a webhook in the destination server, or
- a normal target channel using the bot account itself

`channel` mode is the recommended setup here because `Relay Control` is already in both servers. It is simpler to manage, and when an attachment cannot be re-uploaded because of upload limits, the bot can fall back to forwarding the original Discord message.

## Setup

1. Install dependencies:

```bash
pnpm install
```

2. Copy the env file and fill in your secrets:

```powershell
Copy-Item .env.example .env
```

3. Start the bot:

```bash
pnpm start
```

## Notes

- Enable the `MESSAGE CONTENT INTENT` in the Discord Developer Portal for this bot.
- `TARGET_WEBHOOK_URL` is only required when `FORWARD_MODE=webhook`.
- `TARGET_CHANNEL_ID` is only required when `FORWARD_MODE=channel`.
- `FORWARD_ON_ATTACHMENT_FALLBACK=true` makes the bot use `message.forward()` in `channel` mode when attachments are too large or unavailable for re-upload.
- The token and webhook you pasted into chat should be rotated because they are now exposed.
