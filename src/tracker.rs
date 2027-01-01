//! Turns source readings into state changes, and posts them to Discord.

use std::{
    collections::BTreeMap,
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use twilight_http::Client;
use twilight_model::{
    channel::message::MessageFlags,
    id::{Id, marker::MessageMarker},
};

use crate::{
    config::TrackerConfig,
    explain,
    icons::{self, Icons},
    log_info, log_warn, once,
    publish::publish_later,
    render,
    rsi::{self, Component, ComponentStatus, Incident, Observed, Patches, Status, Version},
    status_code, storage,
};

const STATUS_INTERVAL: Duration = Duration::from_secs(60);
const PATCH_INTERVAL: i64 = 120;
const INCIDENT_INTERVAL: i64 = 6 * 3600;
/// The panel is edited on every change, and this often to show that the bot is
/// alive. Discord limits writes in announcement channels, and alerts need them too.
const PANEL_INTERVAL: i64 = 900;
/// A change older than this is no longer news.
const ALERT_MAX_AGE: i64 = 24 * 3600;
/// Older data than this gets a warning in the panel.
pub const STALE_AFTER: i64 = 900;
/// After a longer gap, "now" is a wrong guess for when a change happened.
const LIVE_WINDOW: i64 = 1800;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelId {
    Live,
    Hotfix,
    Ptu,
}

impl ChannelId {
    pub fn name(self) -> &'static str {
        match self {
            Self::Live => "LIVE",
            Self::Hotfix => "HOTFIX",
            Self::Ptu => "PTU",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub open: bool,
    /// The current release, or the last one while the channel is closed.
    pub version: Version,
    pub build: Option<u64>,
    pub audience: Option<String>,
    pub url: String,
    pub changed_at: i64,
    /// Known only when the bot saw the channel open.
    pub opened_at: Option<i64>,
    /// Start (if known) and end of the previous open period.
    pub last_open: Option<(Option<i64>, i64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Channels {
    pub live: Option<Channel>,
    pub hotfix: Option<Channel>,
    pub ptu: Option<Channel>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComponentState {
    pub status: Status,
    pub incident: Option<Incident>,
    pub last_incident: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub version: Version,
    pub build: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PatchChange {
    Updated {
        previous: Release,
        promoted_from: Option<ChannelId>,
    },
    Opened {
        last_open: Option<(Option<i64>, i64)>,
    },
    Closed {
        opened_at: Option<i64>,
    },
    Audience {
        previous: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Patch {
        channel: ChannelId,
        release: Release,
        audience: Option<String>,
        url: String,
        change: PatchChange,
    },
    Status {
        component: Component,
        status: Status,
        incident: Option<Incident>,
    },
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    pub channels: Channels,
    pub components: BTreeMap<Component, ComponentState>,
    pub patches_checked: i64,
    pub status_checked: i64,
    incidents_checked: i64,
    panel_message: Option<Id<MessageMarker>>,
    /// Alerts not posted yet, with the time of the change.
    pending: Vec<(i64, Event)>,
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

// ---------------------------------------------------------------- changes

impl Channel {
    fn from(seen: &Observed) -> Self {
        Self {
            open: seen.open,
            version: seen.version,
            build: seen.build,
            audience: seen.audience.clone(),
            url: seen.url.clone(),
            changed_at: seen.since,
            opened_at: None,
            last_open: None,
        }
    }

    fn release(&self) -> Release {
        Release {
            version: self.version,
            build: self.build,
        }
    }
}

/// Compares one channel with its last known state.
/// The first reading is stored without an alert.
fn advance(previous: Option<&Channel>, seen: &Observed, at: i64) -> (Channel, Option<PatchChange>) {
    let mut next = Channel::from(seen);
    let Some(previous) = previous else {
        return (next, None);
    };
    next.changed_at = previous.changed_at;
    next.opened_at = previous.opened_at;
    next.last_open = previous.last_open;

    match (previous.open, seen.open) {
        (false, false) => (previous.clone(), None),
        (false, true) => {
            next.changed_at = at;
            next.opened_at = Some(at);
            let last_open = previous.last_open;
            (next, Some(PatchChange::Opened { last_open }))
        }
        (true, false) => {
            let closed = Channel {
                open: false,
                changed_at: at,
                opened_at: None,
                last_open: Some((previous.opened_at, at)),
                ..previous.clone()
            };
            let opened_at = previous.opened_at;
            (closed, Some(PatchChange::Closed { opened_at }))
        }
        (true, true) => {
            let same_version = previous.version == seen.version;
            if same_version && seen.build.is_none() {
                next.build = previous.build;
            }
            // Learning a build for the first time is not an update.
            let new_build = previous.build.is_some() && previous.build != next.build;
            if !same_version || new_build {
                next.changed_at = at;
                let change = PatchChange::Updated {
                    previous: previous.release(),
                    promoted_from: None,
                };
                (next, Some(change))
            } else if previous.audience != seen.audience && seen.audience.is_some() {
                next.changed_at = at;
                let previous = previous.audience.clone();
                (next, Some(PatchChange::Audience { previous }))
            } else {
                if seen.audience.is_none() {
                    next.audience = previous.audience.clone();
                }
                (next, None)
            }
        }
    }
}

impl State {
    /// Whether the patch notes and the service status are too old to trust.
    pub fn stale(&self, now: i64) -> (bool, bool) {
        let stale = |at: i64| now - at > STALE_AFTER;
        (stale(self.patches_checked), stale(self.status_checked))
    }

    fn apply_patches(&mut self, patches: &Patches, now: i64) {
        let watching = now - self.patches_checked < LIVE_WINDOW;
        let before = self.channels.clone();
        // LIVE never goes back. A lower version means a post was removed.
        let live_is_valid = before
            .live
            .as_ref()
            .is_none_or(|live| patches.live.version >= live.version);

        let readings = [
            (ChannelId::Live, live_is_valid.then_some(&patches.live)),
            (ChannelId::Hotfix, patches.hotfix.as_ref()),
            (ChannelId::Ptu, patches.ptu.as_ref()),
        ];
        for (id, seen) in readings {
            let Some(seen) = seen else { continue };
            let slot = match id {
                ChannelId::Live => &mut self.channels.live,
                ChannelId::Hotfix => &mut self.channels.hotfix,
                ChannelId::Ptu => &mut self.channels.ptu,
            };
            // A post can be edited long after it was made, so its date is only
            // used for changes that happened while the bot was not looking.
            let at = if watching { now } else { seen.since.min(now) };
            let (next, mut change) = advance(slot.as_ref(), seen, at);
            let mut url = next.url.clone();
            if let (
                ChannelId::Live,
                Some(PatchChange::Updated {
                    previous,
                    promoted_from,
                }),
            ) = (id, &mut change)
            {
                *promoted_from = promotion(&before, &next, previous);
                if previous.version == next.version
                    && let Some(hotfix_url) = &patches.hotfix_url
                {
                    url.clone_from(hotfix_url);
                }
            }
            if let Some(change) = change {
                let event = Event::Patch {
                    channel: id,
                    release: next.release(),
                    audience: next.audience.clone(),
                    url,
                    change,
                };
                self.pending.push((at, event));
            }
            *slot = Some(next);
        }
        self.patches_checked = now;
    }

    fn apply_status(&mut self, statuses: Vec<ComponentStatus>, now: i64) {
        for seen in statuses {
            let known = self.components.get(&seen.component);
            let changed = known.is_some_and(|known| known.status != seen.status);
            // A resolved incident leaves the page, so keep its link for the recovery alert.
            let incident = seen
                .incident
                .clone()
                .or_else(|| known.and_then(|known| known.incident.clone()));
            let mut last_incident = known.and_then(|known| known.last_incident);
            if changed && seen.status != Status::Operational {
                last_incident = Some(now);
            }
            if changed {
                let event = Event::Status {
                    component: seen.component,
                    status: seen.status,
                    incident,
                };
                self.pending.push((now, event));
            }
            self.components.insert(
                seen.component,
                ComponentState {
                    status: seen.status,
                    incident: seen.incident,
                    last_incident,
                },
            );
        }
        self.status_checked = now;
    }

    fn apply_last_incidents(&mut self, incidents: Vec<(Component, i64)>, now: i64) {
        for (component, started) in incidents {
            if let Some(state) = self.components.get_mut(&component) {
                state.last_incident = state.last_incident.max(Some(started));
            }
        }
        self.incidents_checked = now;
    }
}

/// Finds the channel that carried this release before it reached LIVE.
fn promotion(before: &Channels, live: &Channel, previous: &Release) -> Option<ChannelId> {
    let has_build = |channel: &Option<Channel>| {
        live.build.is_some() && channel.as_ref().is_some_and(|c| c.build == live.build)
    };
    let ptu_version = before
        .ptu
        .as_ref()
        .is_some_and(|ptu| ptu.version == live.version);

    if has_build(&before.hotfix) {
        Some(ChannelId::Hotfix)
    } else if has_build(&before.ptu) || (ptu_version && previous.version != live.version) {
        Some(ChannelId::Ptu)
    } else {
        None
    }
}

// ------------------------------------------------------------------- loop

/// Logs a failing source once, not on every poll.
#[derive(Default)]
struct Health(bool);

impl Health {
    fn check<T>(&mut self, source: &str, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => {
                if std::mem::take(&mut self.0) {
                    log_info!("{source} works again");
                }
                Some(value)
            }
            Err(error) => {
                if !std::mem::replace(&mut self.0, true) {
                    log_warn!("{source} failed, will keep trying: {error:#}");
                }
                None
            }
        }
    }
}

#[derive(Default)]
struct Sources {
    status: Health,
    patches: Health,
    incidents: Health,
}

impl Sources {
    /// A failed source leaves its part of the state as it was.
    async fn poll(&mut self, web: &reqwest::Client, state: &mut State) {
        let result = rsi::fetch_status(web).await;
        if let Some(statuses) = self.status.check("RSI status page", result) {
            state.apply_status(statuses, now());
        }
        // Half an interval of slack keeps timer jitter from skipping a turn.
        if now() - state.patches_checked >= PATCH_INTERVAL - 30 {
            let result = rsi::fetch_patches(web).await;
            if let Some(patches) = self.patches.check("Spectrum patch notes", result) {
                state.apply_patches(&patches, now());
            }
        }
        if now() - state.incidents_checked >= INCIDENT_INTERVAL {
            let result = rsi::fetch_last_incidents(web, now()).await;
            if let Some(incidents) = self.incidents.check("RSI incident list", result) {
                state.apply_last_incidents(incidents, now());
            }
        }
    }
}

pub async fn run(
    discord: &Rc<Client>,
    web: &reqwest::Client,
    config: &TrackerConfig,
) -> Result<()> {
    let mut state: State = storage::load(&config.state_file)?;
    storage::try_save(&config.state_file, &state)?;
    let mut sources = Sources::default();
    let (mut alerts, mut panel, mut drawings) = <(Health, Health, Health)>::default();
    let mut own_icons = None;
    let mut panel_edited = 0;
    let mut refresh = true;
    let mut stale = (false, false);

    let mut timer = tokio::time::interval(STATUS_INTERVAL);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        timer.tick().await;
        let before = (state.channels.clone(), state.components.clone());
        sources.poll(web, &mut state).await;
        let changed = before.0 != state.channels || before.1 != state.components;
        if changed {
            storage::save(&config.state_file, &state);
        }

        alerts.check(
            "Posting alerts",
            post_alerts(discord, config, &mut state).await,
        );

        // Stays set until an edit succeeds.
        refresh |= changed || now() - panel_edited >= PANEL_INTERVAL;
        let was_stale = std::mem::replace(&mut stale, state.stale(now()));
        refresh |= was_stale != stale;
        if own_icons.is_none() && config.panel_channel.is_some() {
            own_icons = drawings.check("Loading the icons", icons::load(discord).await);
            refresh |= own_icons.is_some();
        }
        let icons = own_icons.clone().unwrap_or_default();
        let result = update_panel(discord, config, &mut state, &icons, refresh).await;
        if panel.check("Updating the panel", result) == Some(true) {
            panel_edited = now();
            refresh = false;
            storage::save(&config.state_file, &state);
        }
    }
}

async fn post_alerts(
    discord: &Rc<Client>,
    config: &TrackerConfig,
    state: &mut State,
) -> Result<()> {
    let Some(channel) = config.announce_channel else {
        state.pending.clear();
        return Ok(());
    };
    while let Some((at, event)) = state.pending.first() {
        let mut posted = None;
        if now() - at < ALERT_MAX_AGE {
            let alert = render::alert(event, *at, config.announce_role);
            let result = once(
                discord
                    .create_message(channel)
                    .content(&alert.content)
                    .embeds(&alert.embeds)
                    .components(&alert.components)
                    .allowed_mentions(Some(&alert.mentions)),
            )
            .await;
            match result {
                Ok(response) => {
                    log_info!("Alert posted: {}", alert.content);
                    posted = Some(response);
                }
                // Discord will never accept this one. Do not block the rest.
                Err(error) if status_code(&error) == Some(400) => {
                    log_warn!("Alert refused by Discord: {error}, {event:?}");
                }
                Err(error) => return Err(explain(error)),
            }
        } else {
            log_warn!("Alert dropped, too old: {event:?}");
        }
        // Saved at once, to keep the chance of a repeat after a crash small.
        state.pending.remove(0);
        storage::save(&config.state_file, state);

        if let Some(response) = posted.filter(|_| config.crosspost) {
            match response.model().await {
                Ok(message) => publish_later(discord, channel, message.id),
                Err(error) => log_warn!("Alert could not be read, so not published: {error}"),
            }
        }
    }
    Ok(())
}

/// Keeps the panel as the last message of its channel, and its text current.
/// Returns true if the panel was edited or posted.
async fn update_panel(
    discord: &Client,
    config: &TrackerConfig,
    state: &mut State,
    icons: &Icons,
    refresh: bool,
) -> Result<bool> {
    let Some(channel) = config.panel_channel else {
        return Ok(false);
    };
    // Nothing useful to show until the first readings arrive.
    if state.channels.live.is_none() && state.components.is_empty() {
        return Ok(false);
    }

    if let Some(message) = state.panel_message {
        let newest = once(discord.channel(channel))
            .await
            .map_err(explain)?
            .model()
            .await?;
        let is_last = newest
            .last_message_id
            .is_none_or(|newest| newest.get() <= message.get());
        if is_last && !refresh {
            return Ok(false);
        }
        let result = if is_last {
            once(
                discord
                    .update_message(channel, message)
                    .flags(render::PANEL_FLAGS)
                    .components(Some(&render::panel(state, icons, now()))),
            )
            .await
            .map(|_| ())
        } else {
            once(discord.delete_message(channel, message))
                .await
                .map(|_| ())
        };
        match result {
            Ok(()) if is_last => return Ok(true),
            // 404: someone deleted the panel, or the channel setting changed.
            Ok(()) => {}
            Err(error) if status_code(&error) == Some(404) => {}
            Err(error) => return Err(explain(error)),
        }
        state.panel_message = None;
        storage::save(&config.state_file, state);
    }

    // Moving the panel is not news, so it must not notify anyone.
    let message = once(
        discord
            .create_message(channel)
            .flags(render::PANEL_FLAGS | MessageFlags::SUPPRESS_NOTIFICATIONS)
            .components(&render::panel(state, icons, now())),
    )
    .await
    .map_err(explain)?
    .model()
    .await?;
    state.panel_message = Some(message.id);
    Ok(true)
}

/// Reads all sources once, without Discord.
pub async fn read_once(web: &reqwest::Client) -> State {
    let mut state = State::default();
    Sources::default().poll(web, &mut state).await;
    state
}

/// Posts the real panel and one sample of each alert. Pings nobody, publishes nothing.
pub async fn preview(
    discord: &Rc<Client>,
    web: &reqwest::Client,
    config: &TrackerConfig,
) -> Result<()> {
    let config = TrackerConfig {
        panel_channel: config.panel_channel,
        announce_channel: config.announce_channel,
        announce_role: None,
        state_file: std::env::temp_dir().join("relay-control-preview.json"),
        // Samples must not reach the servers that follow the channel.
        crosspost: false,
    };
    let mut state = read_once(web).await;
    state.pending = render::samples()
        .into_iter()
        .map(|event| (now(), event))
        .collect();
    post_alerts(discord, &config, &mut state).await?;
    let icons = Health::default()
        .check("Loading the icons", icons::load(discord).await)
        .unwrap_or_default();
    update_panel(discord, &config, &mut state, &icons, true).await?;
    let _ = std::fs::remove_file(&config.state_file);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rsi::tests::current_patches;

    const T0: i64 = 1_798_826_400;

    fn seeded() -> State {
        let mut state = State::default();
        state.apply_patches(&current_patches(), T0);
        assert!(state.pending.is_empty(), "the first reading is silent");
        state
    }

    fn events(state: &mut State) -> Vec<Event> {
        std::mem::take(&mut state.pending)
            .into_iter()
            .map(|(_, event)| event)
            .collect()
    }

    fn change(event: &Event) -> (ChannelId, &PatchChange) {
        match event {
            Event::Patch {
                channel, change, ..
            } => (*channel, change),
            Event::Status { .. } => panic!("expected a patch event"),
        }
    }

    #[test]
    fn same_reading_is_silent() {
        let mut state = seeded();
        let before = state.channels.clone();
        state.apply_patches(&current_patches(), T0 + 120);
        assert!(state.pending.is_empty());
        assert_eq!(state.channels, before);
    }

    #[test]
    fn hotfix_cycle() {
        let mut state = seeded();
        let mut patches = current_patches();
        {
            let hotfix = patches.hotfix.as_mut().unwrap();
            hotfix.open = true;
            hotfix.build = Some(13_500_000);
        }
        state.apply_patches(&patches, T0 + 120);
        let found = events(&mut state);
        assert_eq!(found.len(), 1);
        assert!(matches!(
            change(&found[0]),
            (ChannelId::Hotfix, PatchChange::Opened { .. })
        ));

        // The hotfix moves to LIVE and the channel closes, in one edit.
        patches.hotfix.as_mut().unwrap().open = false;
        patches.live.build = Some(13_500_000);
        state.apply_patches(&patches, T0 + 3600);
        let found = events(&mut state);
        assert_eq!(found.len(), 2);
        assert!(matches!(
            change(&found[0]),
            (
                ChannelId::Live,
                PatchChange::Updated {
                    promoted_from: Some(ChannelId::Hotfix),
                    ..
                }
            )
        ));
        assert!(matches!(&found[0], Event::Patch { url, .. } if url.contains("hotfix-central")));
        assert_eq!(
            change(&found[1]),
            (
                ChannelId::Hotfix,
                &PatchChange::Closed {
                    opened_at: Some(T0 + 120)
                }
            )
        );
    }

    #[test]
    fn ptu_cycle() {
        let mut state = seeded();
        let mut patches = current_patches();
        let post = |build, audience: &str, since| {
            Some(Observed {
                open: true,
                version: Version(5, 1, 0),
                build: Some(build),
                audience: Some(audience.into()),
                url: "https://robertsspaceindustries.com/x".into(),
                since,
            })
        };
        patches.ptu = post(1, "Wave 1", T0 + 100);
        state.apply_patches(&patches, T0 + 120);
        assert!(matches!(
            change(&events(&mut state)[0]),
            (ChannelId::Ptu, PatchChange::Opened { .. })
        ));

        patches.ptu = post(1, "All Waves", T0 + 100);
        state.apply_patches(&patches, T0 + 240);
        assert_eq!(
            change(&events(&mut state)[0]),
            (
                ChannelId::Ptu,
                &PatchChange::Audience {
                    previous: Some("Wave 1".into())
                }
            )
        );

        // New build and new audience in one post: one alert.
        patches.ptu = post(2, "All Backers", T0 + 300);
        state.apply_patches(&patches, T0 + 360);
        let found = events(&mut state);
        assert_eq!(found.len(), 1);
        assert!(matches!(change(&found[0]).1, PatchChange::Updated { .. }));

        // 5.1 reaches LIVE.
        patches.live.version = Version(5, 1, 0);
        patches.live.build = None;
        patches.ptu.as_mut().unwrap().open = false;
        state.apply_patches(&patches, T0 + 480);
        let found = events(&mut state);
        assert!(matches!(
            change(&found[0]),
            (
                ChannelId::Live,
                PatchChange::Updated {
                    promoted_from: Some(ChannelId::Ptu),
                    ..
                }
            )
        ));
        assert!(matches!(
            change(&found[1]),
            (ChannelId::Ptu, PatchChange::Closed { .. })
        ));

        // The build number follows later, silently.
        patches.live.build = Some(3);
        state.apply_patches(&patches, T0 + 600);
        assert!(state.pending.is_empty());
        assert_eq!(state.channels.live.as_ref().unwrap().build, Some(3));
    }

    #[test]
    fn unreadable_or_older_posts_change_nothing() {
        let mut state = seeded();
        let before = state.channels.clone();
        let mut patches = current_patches();
        patches.hotfix = None;
        patches.ptu = None;
        patches.live.version = Version(4, 10, 3);
        state.apply_patches(&patches, T0 + 120);
        assert!(state.pending.is_empty());
        assert_eq!(state.channels, before);
    }

    #[test]
    fn status_cycle() {
        let reading = |status, title: Option<&str>| {
            vec![ComponentStatus {
                component: Component::Platform,
                status,
                incident: title.map(|title| Incident {
                    title: title.into(),
                    url: "https://status.robertsspaceindustries.com/x/".into(),
                }),
            }]
        };
        let mut state = State::default();
        state.apply_status(reading(Status::Operational, None), T0);
        assert!(state.pending.is_empty());

        state.apply_status(reading(Status::Outage, Some("Login down")), T0 + 60);
        state.apply_status(reading(Status::Outage, Some("Login down")), T0 + 120);
        state.apply_status(reading(Status::Operational, None), T0 + 180);
        let found = events(&mut state);
        assert_eq!(found.len(), 2);
        assert!(matches!(
            &found[1],
            Event::Status { status: Status::Operational, incident: Some(incident), .. }
                if incident.title == "Login down"
        ));
        let platform = &state.components[&Component::Platform];
        assert_eq!(platform.incident, None);
        assert_eq!(platform.last_incident, Some(T0 + 60));
    }

    /// Discord's answer when an announcement channel gets too many writes.
    #[tokio::test]
    async fn a_refused_write_is_not_repeated() {
        use std::{
            io::{Read, Write},
            sync::atomic::Ordering,
        };
        const BODY: &str = r#"{"message":"write limit","retry_after":79.5,"code":20028}"#;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap().to_string();
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = requests.clone();
        std::thread::spawn(move || {
            for stream in server.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 4096]);
                counter.fetch_add(1, Ordering::Relaxed);
                let _ = write!(
                    stream,
                    "HTTP/1.1 429 Too Many Requests\r\ncontent-length: {}\r\nconnection: close\r\n\
                     retry-after: 1\r\nx-ratelimit-scope: shared\r\nx-ratelimit-bucket: a\r\n\r\n{BODY}",
                    BODY.len()
                );
            }
        });

        crate::install_tls();
        let discord = Client::builder().proxy(address, true).build();
        let request = once(discord.delete_message(Id::new(1), Id::new(2)));
        let result = tokio::time::timeout(Duration::from_secs(5), request).await;
        let error = result.expect("must give up").unwrap_err();
        assert!(explain(error).to_string().contains("write limit"));
        assert_eq!(requests.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn state_file_round_trip() {
        let path = std::env::temp_dir().join(format!("relay-state-{}.json", std::process::id()));
        let mut state = seeded();
        state.pending = vec![(T0, render::samples().remove(0))];
        storage::try_save(&path, &state).unwrap();
        let loaded: State = storage::load(&path).unwrap();
        assert_eq!(loaded.channels, state.channels);
        assert_eq!(loaded.pending, state.pending);

        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(storage::load::<State>(&path).unwrap().patches_checked, 0);
        std::fs::remove_file(path.with_extension("bad")).unwrap();
    }
}
