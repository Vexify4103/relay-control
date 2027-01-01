# Relay Control

Relay Control is a small Discord bot for a Star Citizen org Discord, written in Rust.

It does two jobs:

- **Relay:** re-posts messages from a source channel to a target channel or webhook, and keeps them in step with later edits.
- **Tracker:** keeps a status panel up to date, and posts an alert when a patch or a service status changes.

## Relay

Each source message becomes one message, with its text, pictures, videos and files together.

- **Long text:** up to 4000 characters stay in one message.
- **Large files:** files over `MAX_UPLOAD_MB` are not uploaded. Pictures and videos are shown from their original link, with the normal player. Other files get a download button. These disappear if the original is deleted.
- **Edits and deletions:** an edit at the source changes the relayed message. If the author deletes the original of a followed message, the relayed message is deleted too. Deleting messages in the source channel itself changes nothing. The bot remembers the last 2000 messages for this, in `relay.json` next to `STATE_FILE`.
- **Source line:** messages from followed channels end with the name of the server they came from.
- **Forwards:** stickers, polls, bot embeds and forwarded posts use Discord's own forward. So does a message that Discord refuses or whose linked media does not load.

Edits, deletions and forwards need `channel` mode.

## Tracker

The tracker reads public RSI pages. It needs no API key and no RSI login.

| Data | Source |
| --- | --- |
| Persistent Universe and Platform status | `status.robertsspaceindustries.com` |
| LIVE and HOTFIX builds | "Hotfix Central" post in the Spectrum patch-notes forum |
| PTU builds and test waves | Patch notes posts in the same forum |

It checks the status page every minute and the forum every two minutes. The panel changes when something changes, and otherwise every 15 minutes, because Discord limits writes in announcement channels.

The panel stays the last message in its channel. When something is posted below it, the bot deletes the panel and posts it again at the bottom, within a minute and without a notification.

The panel's icons are emojis that belong to the bot. It uploads them itself the first time it runs. `assets/make_icons.py` draws them.

There are eight alerts: version changed, channel opened, channel closed, audience changed, maintenance, degraded, outage and recovery.

Limits to know about:

- Patch alerts follow CIG's posts, not the launcher. A build that CIG has not posted about is not seen.
- Spectrum has no documented API, so a change on RSI's side can break patch tracking. The bot then keeps the last known state, logs a warning and marks the panel data as old.

## Announcement channels

The bot detects when it posts in an announcement channel, and publishes the message to the servers that follow it. This covers relayed messages (`channel` mode) and alerts. The panel is never published, because it is edited all the time.

Discord allows about 10 publishes per hour in each channel. Past that, messages are still posted at once, and published when the limit allows. Publishes that still wait when the bot stops are lost.

## Commands

```bash
relay-control            # run the bot
relay-control dry-run    # read the sources once and print the result, without Discord
relay-control preview    # post the panel and one sample of each alert, without pings
```

Add `--env FILE` to read settings from a file other than `.env`.

## Configuration

Copy `.env.example` to `.env` and fill it in. Never commit the real file.

| Variable | Meaning |
| --- | --- |
| `DISCORD_TOKEN` | Bot token. Turn on Message Content Intent in the Developer Portal |
| `SOURCE_GUILD_ID`, `SOURCE_CHANNEL_ID` | Where messages are relayed from |
| `FORWARD_MODE` | `channel` (recommended) or `webhook`. Default `webhook` |
| `TARGET_CHANNEL_ID`, `TARGET_WEBHOOK_URL` | Where messages are relayed to |
| `MAX_UPLOAD_MB` | Largest file to upload. Default 20, which is Discord's limit without server boosts |
| `PANEL_CHANNEL_ID` | Channel for the status panel |
| `ANNOUNCE_CHANNEL_ID` | Channel for alerts |
| `ANNOUNCE_ROLE_ID` | Role to ping with each alert. Optional |
| `STATE_FILE` | Where the tracker remembers its state. Default `state.json` |
| `CROSSPOST` | Publish posts in announcement channels to following servers. Default `true` |

The bot needs View Channel, Send Messages, Embed Links and Attach Files in the channels it posts to.

## Build for a Raspberry Pi

Needs Rust and [zig](https://ziglang.org). Works from Git Bash on Windows:

```bash
./deploy/build-pi.sh
```

The result is one static file. `deploy/relay-control.service` runs it under systemd, with the binary in `/opt/relay-control/` and the settings in `/etc/relay-control/env`.

## Tests

```bash
cargo test
```

One test is off by default because it posts to Discord. It relays a few recent source messages into a test channel, edits one and deletes one:

```bash
TEST_CHANNEL_ID=... cargo test live -- --ignored --nocapture
```

The fixtures in `tests/fixtures` are trimmed copies of real RSI responses.
