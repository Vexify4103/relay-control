//! Re-posts each source message as one message, and keeps it in step with
//! later edits and deletions.

use std::{collections::BTreeMap, path::PathBuf, rc::Rc, sync::LazyLock, time::Duration};

use anyhow::{Context, Result, bail};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use twilight_http::Client;
use twilight_model::{
    channel::{
        Attachment, Message,
        message::{
            AllowedMentions, Component, MessageFlags,
            component::{
                ActionRow, Button, ButtonStyle, FileDisplay, MediaGallery, MediaGalleryItem,
                TextDisplay, UnfurledMediaItem,
            },
        },
    },
    http::attachment::Attachment as Upload,
    id::{
        Id,
        marker::{AttachmentMarker, ChannelMarker, MessageMarker},
    },
};

use crate::{
    config::{RelayConfig, Target},
    log_info, log_warn,
    publish::publish_later,
    status_code, storage,
};

/// Discord's limit for all text in one message.
const MAX_TEXT: usize = 4000;
/// twilight's limit for one text block.
const MAX_TEXT_BLOCK: usize = 2000;
const MAX_GALLERY_ITEMS: usize = 10;
const MAX_BUTTONS: usize = 5;
/// Files of one message are held in memory, and the Pi has little of it.
/// Files past this total are shown by link.
const MAX_UPLOAD_TOTAL: u64 = 50 * 1024 * 1024;
/// How many relayed messages can still be edited or deleted later.
const MAX_HISTORY: usize = 2000;

pub enum Job {
    Created(Message),
    Updated(Message),
}

/// What became of one source message.
#[derive(Serialize, Deserialize)]
struct Entry {
    /// The relayed message, and a native forward if one was needed.
    posts: Vec<Id<MessageMarker>>,
    /// Native forwards cannot be edited.
    editable: bool,
    fingerprint: u64,
    /// The source attachments, each with its upload name or `None` for a link.
    files: Vec<(Id<AttachmentMarker>, Option<String>)>,
}

pub struct Relay {
    discord: Rc<Client>,
    web: reqwest::Client,
    config: RelayConfig,
    history_file: PathBuf,
    /// By source message ID, so the oldest comes first.
    history: BTreeMap<u64, Entry>,
}

/// One attachment, ready to be shown.
struct File<'a> {
    source: &'a Attachment,
    upload: Option<String>,
}

impl Relay {
    pub fn new(
        discord: Rc<Client>,
        web: reqwest::Client,
        config: RelayConfig,
        history_file: PathBuf,
    ) -> Result<Self> {
        let history = storage::load(&history_file)?;
        Ok(Self {
            discord,
            web,
            config,
            history_file,
            history,
        })
    }

    pub async fn handle(&mut self, job: Job) -> Result<()> {
        match job {
            Job::Created(message) => self.create(&message).await,
            Job::Updated(message) if deleted_at_source(&message) => self.delete(&message).await,
            Job::Updated(message) => self.update(&message).await,
        }
    }

    async fn create(&mut self, message: &Message) -> Result<()> {
        // Discord can deliver a message twice after a reconnect.
        if self.history.contains_key(&message.id.get()) {
            return Ok(());
        }
        let text = sanitize(&message.content);
        let mut entry = Entry {
            posts: Vec::new(),
            editable: true,
            fingerprint: fingerprint(&text, message),
            files: Vec::new(),
        };

        if needs_forward(message) {
            match self.forward(message).await {
                Ok(post) => {
                    entry.posts.push(post);
                    entry.editable = false;
                }
                Err(error) => log_warn!("Forward failed, re-posting instead: {error:#}"),
            }
        }
        if entry.posts.is_empty() {
            if text.is_empty() && message.attachments.is_empty() {
                return Ok(());
            }
            self.repost(message, &text, &mut entry).await?;
        }

        if self.config.crosspost
            && let Target::Channel(channel) = self.config.target
        {
            for post in &entry.posts {
                publish_later(&self.discord, channel, *post);
            }
        }
        self.history.insert(message.id.get(), entry);
        while self.history.len() > MAX_HISTORY {
            self.history.pop_first();
        }
        storage::save(&self.history_file, &self.history);
        Ok(())
    }

    /// Tries uploads, then links only, then a native forward.
    async fn repost(&self, message: &Message, text: &str, entry: &mut Entry) -> Result<()> {
        let (mut files, uploads) = self.prepare_files(message).await;
        let source = source_name(message);

        let mut result = self
            .post(&layout(text, source.as_deref(), &files), &uploads)
            .await;
        if !uploads.is_empty() && result.as_ref().is_err_and(is_refused) {
            log_warn!("Upload refused, using links: {:#}", result.unwrap_err());
            files.iter_mut().for_each(|file| file.upload = None);
            result = self
                .post(&layout(text, source.as_deref(), &files), &[])
                .await;
        }
        let post = match result {
            Ok(post) => post,
            Err(error) if is_refused(&error) => {
                log_warn!("Post refused, forwarding instead: {error:#}");
                entry.posts.push(self.forward(message).await?);
                entry.editable = false;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        entry.posts.push(post);

        // A linked video without a player is useless, and a forward has one.
        let has_linked_media = files
            .iter()
            .any(|file| file.upload.is_none() && is_media(file.source));
        if has_linked_media && !self.media_loaded(post).await {
            log_warn!("Discord could not load linked media, adding a forward");
            match self.forward(message).await {
                Ok(forward) => entry.posts.push(forward),
                Err(error) => log_warn!("Forward failed: {error:#}"),
            }
        }
        entry.files = file_list(files);
        Ok(())
    }

    async fn update(&mut self, message: &Message) -> Result<()> {
        let Target::Channel(channel) = self.config.target else {
            return Ok(());
        };
        let Some(entry) = self.history.get(&message.id.get()) else {
            return Ok(());
        };
        // Discord also sends updates for link previews and the like.
        let text = sanitize(&message.content);
        let fingerprint = fingerprint(&text, message);
        if !entry.editable || entry.fingerprint == fingerprint {
            return Ok(());
        }
        let Some(&post) = entry.posts.first() else {
            return Ok(());
        };

        // With the same attachments, only the text changes and uploads stay.
        // Links come from the new event, because old ones expire.
        let same_files = message
            .attachments
            .iter()
            .map(|attachment| attachment.id)
            .eq(entry.files.iter().map(|(id, _)| *id));
        let (mut files, uploads) = if same_files {
            let names = entry.files.iter().map(|(_, upload)| upload.clone());
            let files = message.attachments.iter().zip(names);
            let files = files.map(|(source, upload)| File { source, upload });
            (files.collect(), Vec::new())
        } else {
            self.prepare_files(message).await
        };

        let source = source_name(message);
        let components = layout(&text, source.as_deref(), &files);
        if components.is_empty() {
            return Ok(());
        }
        let new_files = (!same_files).then_some(uploads.as_slice());
        let mut result = self.edit(channel, post, &components, new_files).await;
        if !uploads.is_empty() && result.as_ref().is_err_and(is_refused) {
            files.iter_mut().for_each(|file| file.upload = None);
            let components = layout(&text, source.as_deref(), &files);
            result = self.edit(channel, post, &components, Some(&[])).await;
        }
        result.context("Edit failed")?;
        log_info!("Relayed message {post} edited");

        let files = file_list(files);
        if let Some(entry) = self.history.get_mut(&message.id.get()) {
            entry.fingerprint = fingerprint;
            entry.files = files;
        }
        storage::save(&self.history_file, &self.history);
        Ok(())
    }

    /// Only for messages deleted by their author. Tidying up the source
    /// channel does not touch the relayed messages.
    async fn delete(&mut self, message: &Message) -> Result<()> {
        let Target::Channel(channel) = self.config.target else {
            return Ok(());
        };
        let Some(entry) = self.history.get_mut(&message.id.get()) else {
            return Ok(());
        };
        while let Some(&post) = entry.posts.last() {
            match self.discord.delete_message(channel, post).await {
                Ok(_) => log_info!("Relayed message {post} deleted, as at the source"),
                Err(error) if status_code(&error) == Some(404) => {}
                Err(error) => return Err(error).context("Delete failed"),
            }
            entry.posts.pop();
        }
        self.history.remove(&message.id.get());
        storage::save(&self.history_file, &self.history);
        Ok(())
    }

    // ---------------------------------------------------------- Discord calls

    async fn post(
        &self,
        components: &[Component],
        uploads: &[Upload],
    ) -> Result<Id<MessageMarker>> {
        let mentions = AllowedMentions::default();
        let posted = match &self.config.target {
            Target::Channel(channel) => {
                self.discord
                    .create_message(*channel)
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .allowed_mentions(Some(&mentions))
                    .components(components)
                    .attachments(uploads)
                    .await?
            }
            Target::Webhook(id, token) => {
                self.discord
                    .execute_webhook(*id, token)
                    .flags(MessageFlags::IS_COMPONENTS_V2)
                    .allowed_mentions(Some(&mentions))
                    .components(components)
                    .attachments(uploads)
                    .wait()
                    .await?
            }
        };
        Ok(posted.model().await?.id)
    }

    /// Keeps the uploaded files unless `new_files` replaces them.
    async fn edit(
        &self,
        channel: Id<ChannelMarker>,
        post: Id<MessageMarker>,
        components: &[Component],
        new_files: Option<&[Upload]>,
    ) -> Result<()> {
        let mentions = AllowedMentions::default();
        let mut request = self
            .discord
            .update_message(channel, post)
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .allowed_mentions(Some(&mentions))
            .components(Some(components));
        if let Some(uploads) = new_files {
            request = request.keep_attachment_ids(&[]).attachments(uploads);
        }
        request.await?;
        Ok(())
    }

    async fn forward(&self, message: &Message) -> Result<Id<MessageMarker>> {
        let Target::Channel(channel) = self.config.target else {
            bail!("only possible in channel mode");
        };
        let request = self
            .discord
            .create_message(channel)
            .forward(message.channel_id, message.id);
        Ok(request.await?.model().await?.id)
    }

    /// Waits until Discord knows the size of every picture and video.
    async fn media_loaded(&self, post: Id<MessageMarker>) -> bool {
        let Target::Channel(channel) = self.config.target else {
            return true;
        };
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_secs(3)).await;
            match self.try_media_loaded(channel, post).await {
                Ok(true) => return true,
                Ok(false) => {}
                Err(error) => log_warn!("Could not check linked media: {error:#}"),
            }
        }
        false
    }

    async fn try_media_loaded(
        &self,
        channel: Id<ChannelMarker>,
        post: Id<MessageMarker>,
    ) -> Result<bool> {
        let message = self.discord.message(channel, post).await?.model().await?;
        Ok(message.components.iter().all(|component| match component {
            Component::MediaGallery(gallery) => gallery
                .items
                .iter()
                .all(|item| item.media.width.flatten().is_some_and(|width| width > 0)),
            _ => true,
        }))
    }

    // ------------------------------------------------------------------ files

    /// Downloads what may be uploaded. Everything else becomes a link.
    async fn prepare_files<'a>(&self, message: &'a Message) -> (Vec<File<'a>>, Vec<Upload>) {
        let (mut files, mut uploads) = (Vec::new(), Vec::new());
        let mut total = 0;
        for (index, source) in message.attachments.iter().enumerate() {
            let fits = source.size <= self.config.max_upload_bytes
                && total + source.size <= MAX_UPLOAD_TOTAL;
            let mut upload = None;
            if fits {
                match self.download(&source.url).await {
                    Ok(bytes) => {
                        total += source.size;
                        let name = upload_name(index, &source.filename);
                        uploads.push(Upload::from_bytes(name.clone(), bytes, index as u64));
                        upload = Some(name);
                    }
                    Err(error) => log_warn!("Download failed, using a link: {error:#}"),
                }
            }
            files.push(File { source, upload });
        }
        (files, uploads)
    }

    async fn download(&self, url: &str) -> Result<Vec<u8>> {
        let response = self.web.get(url).send().await?.error_for_status()?;
        Ok(response.bytes().await?.into())
    }
}

/// Discord understood the request and will not accept it as it is.
fn is_refused(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<twilight_http::Error>()
        .is_some_and(|error| {
            matches!(status_code(error), Some(400 | 413))
                || matches!(error.kind(), twilight_http::error::ErrorType::Validation)
        })
}

fn file_list(files: Vec<File>) -> Vec<(Id<AttachmentMarker>, Option<String>)> {
    files
        .into_iter()
        .map(|file| (file.source.id, file.upload))
        .collect()
}

fn has_flag(message: &Message, flag: MessageFlags) -> bool {
    message.flags.is_some_and(|flags| flags.contains(flag))
}

fn deleted_at_source(message: &Message) -> bool {
    has_flag(message, MessageFlags::SOURCE_MESSAGE_DELETED)
}

/// Parts that a re-post would lose: stickers, polls, forwarded posts, bot
/// embeds and bot layouts. Link previews do not count.
fn needs_forward(message: &Message) -> bool {
    !message.sticker_items.is_empty()
        || !message.message_snapshots.is_empty()
        || message.poll.is_some()
        || has_flag(message, MessageFlags::IS_COMPONENTS_V2)
        || message.author.bot && message.embeds.iter().any(|embed| embed.kind == "rich")
}

/// Followed channels post under a name like "Server #channel".
fn source_name(message: &Message) -> Option<String> {
    has_flag(message, MessageFlags::IS_CROSSPOST).then(|| {
        let mut name = String::new();
        for c in message.author.name.chars() {
            if matches!(
                c,
                '\\' | '*' | '_' | '~' | '`' | '|' | '<' | '>' | '[' | ']'
            ) {
                name.push('\\');
            }
            name.push(c);
        }
        name
    })
}

/// FNV-1a over everything an edit can change. It is stored, so it must stay
/// the same between versions.
fn fingerprint(text: &str, message: &Message) -> u64 {
    let ids = message
        .attachments
        .iter()
        .flat_map(|a| a.id.get().to_le_bytes());
    text.bytes()
        .chain(ids)
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

// ------------------------------------------------------------------- layout

fn layout(text: &str, source: Option<&str>, files: &[File]) -> Vec<Component> {
    let text = shorten(text, MAX_TEXT);
    let mut length = 0;
    let mut items = Vec::new();
    for block in split_text(&text) {
        length += block.chars().count();
        items.push(text_block(block.into()));
    }

    let gallery: Vec<_> = files
        .iter()
        .filter(|file| is_media(file.source))
        .map(|file| MediaGalleryItem {
            description: file
                .source
                .description
                .as_deref()
                .map(|description| description.chars().take(1024).collect()),
            media: media(file),
            spoiler: Some(is_spoiler(file.source)),
        })
        .collect();
    items.extend(gallery.chunks(MAX_GALLERY_ITEMS).map(|chunk| {
        Component::MediaGallery(MediaGallery {
            id: None,
            items: chunk.to_vec(),
        })
    }));

    let others = || files.iter().filter(|file| !is_media(file.source));
    items.extend(others().filter(|file| file.upload.is_some()).map(|file| {
        Component::File(FileDisplay {
            file: media(file),
            id: None,
            spoiler: Some(is_spoiler(file.source)),
        })
    }));
    // Discord only shows uploaded files as files.
    let buttons: Vec<_> = others()
        .filter(|file| file.upload.is_none())
        .map(|file| download_button(file.source))
        .collect();
    items.extend(buttons.chunks(MAX_BUTTONS).map(|chunk| {
        Component::ActionRow(ActionRow {
            components: chunk.to_vec(),
            id: None,
        })
    }));

    if let Some(source) = source {
        let line = format!("-# Source: {source}");
        // The message matters more than its source line.
        if !items.is_empty() && length + line.chars().count() <= MAX_TEXT {
            items.push(text_block(line));
        }
    }
    items
}

fn text_block(content: String) -> Component {
    Component::TextDisplay(TextDisplay { content, id: None })
}

fn media(file: &File) -> UnfurledMediaItem {
    UnfurledMediaItem {
        content_type: None,
        height: None,
        proxy_url: None,
        url: match &file.upload {
            Some(name) => format!("attachment://{name}"),
            None => file.source.url.clone(),
        },
        width: None,
    }
}

fn download_button(source: &Attachment) -> Component {
    let size = source.size.div_ceil(1024 * 1024);
    let name = shorten(&source.filename, 60);
    Component::Button(Button {
        custom_id: None,
        disabled: false,
        emoji: None,
        id: None,
        label: Some(format!("{name} ({size} MB)")),
        sku_id: None,
        style: ButtonStyle::Link,
        url: Some(source.url.clone()),
    })
}

/// Discord only gives a size to pictures and videos it can show.
fn is_media(source: &Attachment) -> bool {
    source.width.is_some()
        && source
            .content_type
            .as_deref()
            .is_some_and(|kind| kind.starts_with("image/") || kind.starts_with("video/"))
}

fn is_spoiler(source: &Attachment) -> bool {
    source.filename.starts_with("SPOILER_")
}

/// Unique in its message, and only with characters that Discord accepts.
fn upload_name(index: usize, name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '.' | '-' | '_' => c,
            _ => '_',
        })
        .collect();
    match name.strip_prefix("SPOILER_") {
        Some(rest) => format!("SPOILER_{}_{rest}", index + 1),
        None => format!("{}_{name}", index + 1),
    }
}

/// Removes mentions. They would show as unknown roles and users.
fn sanitize(content: &str) -> String {
    static MENTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<@[&!]?\d+>").unwrap());
    static BLANK_LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());

    let text = MENTION.replace_all(content, "");
    let text = text
        .replace("@everyone", "@\u{200b}everyone")
        .replace("@here", "@\u{200b}here");
    BLANK_LINES.replace_all(&text, "\n\n").trim().to_owned()
}

fn shorten(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(limit - 1).collect();
    short.push('…');
    short
}

/// Splits at a line break when there is one. The blocks follow each other in
/// the same message.
fn split_text(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut remaining = text;
    while !remaining.is_empty() {
        let end = match remaining.char_indices().nth(MAX_TEXT_BLOCK) {
            None => remaining.len(),
            Some((limit, _)) => remaining[..limit]
                .rfind('\n')
                .filter(|position| *position > 0)
                .unwrap_or(limit),
        };
        blocks.push(&remaining[..end]);
        remaining = remaining[end..].trim_start_matches('\n');
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn attachment(id: u64, name: &str, kind: &str, size: u64) -> Attachment {
        let shown = kind.starts_with("image/") || kind.starts_with("video/");
        serde_json::from_value(json!({
            "id": id.to_string(), "filename": name, "content_type": kind, "size": size,
            "url": format!("https://cdn.discordapp.com/{id}/{name}"), "proxy_url": "",
            "width": shown.then_some(1920), "height": shown.then_some(1080),
        }))
        .unwrap()
    }

    fn message(content: &str, flags: u64, attachments: &[Attachment]) -> Message {
        serde_json::from_value(json!({
            "id": "10", "channel_id": "20", "content": content, "flags": flags, "type": 0,
            "attachments": attachments, "embeds": [], "components": [], "mentions": [],
            "mention_roles": [], "mention_everyone": false, "pinned": false, "tts": false,
            "timestamp": "2027-01-01T00:00:00.000000+00:00", "edited_timestamp": null,
            "author": {"id": "30", "username": "Leak_Server #news", "discriminator": "0000",
                       "avatar": null, "bot": true},
        }))
        .unwrap()
    }

    /// Builds the real request, so twilight checks it against Discord's rules.
    fn validate(components: &[Component]) {
        use twilight_http::request::TryIntoRequest;
        crate::install_tls();
        Client::new("test".into())
            .create_message(Id::new(1))
            .flags(MessageFlags::IS_COMPONENTS_V2)
            .components(components)
            .try_into_request()
            .unwrap();
    }

    fn kinds(components: &[Component]) -> Vec<&'static str> {
        components
            .iter()
            .map(|component| match component {
                Component::TextDisplay(_) => "text",
                Component::MediaGallery(_) => "gallery",
                Component::File(_) => "file",
                Component::ActionRow(_) => "buttons",
                _ => "other",
            })
            .collect()
    }

    #[tokio::test]
    async fn one_message_holds_everything() {
        let sources = [
            attachment(1, "a.png", "image/png", 1),
            attachment(2, "b.mp4", "video/mp4", 300 << 20),
            attachment(3, "c.pdf", "application/pdf", 1),
            attachment(4, "d.zip", "application/zip", 30 << 20),
        ];
        let uploads = [Some("1_a.png"), None, Some("3_c.pdf"), None];
        let files: Vec<_> = sources
            .iter()
            .zip(uploads)
            .map(|(source, upload)| File {
                source,
                upload: upload.map(Into::into),
            })
            .collect();
        let text = format!("{}\n{}", "a".repeat(1900), "b".repeat(1900));
        let components = layout(&text, Some("Server"), &files);
        assert_eq!(
            kinds(&components),
            ["text", "text", "gallery", "file", "buttons", "text"]
        );
        validate(&components);

        let Component::MediaGallery(gallery) = &components[2] else {
            panic!()
        };
        assert_eq!(gallery.items[0].media.url, "attachment://1_a.png");
        assert_eq!(gallery.items[1].media.url, sources[1].url);
    }

    #[tokio::test]
    async fn text_never_exceeds_the_limit() {
        let length = |components: &[Component]| -> usize {
            components
                .iter()
                .map(|component| match component {
                    Component::TextDisplay(text) => text.content.chars().count(),
                    _ => 0,
                })
                .sum()
        };
        for count in [1, 2000, 2001, 3985, 4000, 4500] {
            let components = layout(&"ü".repeat(count), Some("Server #news"), &[]);
            assert!(length(&components) <= MAX_TEXT, "{count}");
            assert!(length(&components) >= count.min(MAX_TEXT), "{count}");
            validate(&components);
        }
        assert!(layout("", Some("Server"), &[]).is_empty());
    }

    #[test]
    fn sanitize_removes_mentions() {
        assert_eq!(sanitize("<@&1> hi <@!2><@3>"), "hi");
        assert_eq!(
            sanitize("@everyone @here"),
            "@\u{200b}everyone @\u{200b}here"
        );
        assert_eq!(sanitize("a\n\n\n\nb https://a.b"), "a\n\nb https://a.b");
    }

    #[test]
    fn upload_names_are_unique_and_keep_spoilers() {
        assert_eq!(upload_name(0, "image.png"), "1_image.png");
        assert_eq!(upload_name(1, "image.png"), "2_image.png");
        assert_eq!(upload_name(2, "SPOILER_ä b.png"), "SPOILER_3___b.png");
    }

    #[test]
    fn source_line_only_for_followed_channels() {
        let followed = message("x", MessageFlags::IS_CROSSPOST.bits(), &[]);
        assert_eq!(source_name(&followed).unwrap(), "Leak\\_Server #news");
        assert_eq!(source_name(&message("x", 0, &[])), None);
    }

    #[test]
    fn fingerprint_sees_text_and_files() {
        let plain = message("x", 0, &[]);
        let with_file = message("x", 0, &[attachment(1, "a.png", "image/png", 1)]);
        assert_eq!(fingerprint("x", &plain), fingerprint("x", &plain));
        assert_ne!(fingerprint("x", &plain), fingerprint("y", &plain));
        assert_ne!(fingerprint("x", &plain), fingerprint("x", &with_file));
    }

    /// Relays real source messages into a test channel, then edits one and
    /// deletes one: `TEST_CHANNEL_ID=... cargo test live -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "posts to Discord"]
    async fn live_relay() {
        crate::install_tls();
        let vars = crate::config::Vars::load(".env", true).unwrap();
        let mut config = vars.relay().unwrap();
        let channel = std::env::var("TEST_CHANNEL_ID").unwrap().parse().unwrap();
        config.target = Target::Channel(channel);
        config.max_upload_bytes = 20 << 20;
        let source = config.source_channel;
        let discord = Rc::new(Client::new(vars.token().unwrap()));
        let request = discord.channel_messages(source).limit(100);
        let messages = request.await.unwrap().model().await.unwrap();

        let pick = |what: &str, test: &dyn Fn(&Message) -> bool| {
            let found = messages.iter().find(|message| test(message)).cloned();
            println!("{what}: {}", if found.is_some() { "found" } else { "none" });
            found
        };
        let largest = |m: &Message| m.attachments.iter().map(|a| a.size).max().unwrap_or(0);
        let long = pick("long text", &|m| m.content.chars().count() > 2500);
        let album = pick("several files", &|m| {
            m.attachments.len() > 2 && largest(m) < 20 << 20
        });
        let video = pick("large video", &|m| largest(m) > 20 << 20);

        let history = std::env::temp_dir().join("relay-live-test.json");
        let _ = std::fs::remove_file(&history);
        let mut relay =
            Relay::new(discord, reqwest::Client::new(), config, history.clone()).unwrap();
        let tasks = tokio::task::LocalSet::new();
        tasks
            .run_until(async {
                for message in [&long, &album, &video].into_iter().flatten() {
                    relay.handle(Job::Created(message.clone())).await.unwrap();
                    let posts = relay.history[&message.id.get()].posts.clone();
                    relay.handle(Job::Created(message.clone())).await.unwrap();
                    assert_eq!(relay.history[&message.id.get()].posts, posts);
                    let entry = &relay.history[&message.id.get()];
                    let linked = entry.files.iter().filter(|(_, name)| name.is_none());
                    println!(
                        "posts {} files {} linked {}",
                        entry.posts.len(),
                        entry.files.len(),
                        linked.count()
                    );
                    assert_eq!(entry.posts.len(), 1);
                }
                // Same files, new text. Then one file less.
                let mut album = album.unwrap();
                let before = relay.history[&album.id.get()].fingerprint;
                album.content = format!("**Edit test**\n{}", shorten(&album.content, 1000));
                relay.handle(Job::Updated(album.clone())).await.unwrap();
                assert_ne!(relay.history[&album.id.get()].fingerprint, before);
                album.attachments.pop();
                relay.handle(Job::Updated(album.clone())).await.unwrap();
                let entry = &relay.history[&album.id.get()];
                assert_eq!(entry.files.len(), album.attachments.len());
                // Deleted at the source.
                let mut long = long.unwrap();
                long.flags = Some(MessageFlags::SOURCE_MESSAGE_DELETED);
                relay.handle(Job::Updated(long.clone())).await.unwrap();
                assert!(!relay.history.contains_key(&long.id.get()));
            })
            .await;
        tasks.await;
        std::fs::remove_file(history).unwrap();
    }
}
