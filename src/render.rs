//! Builds the Discord messages. All wording and colors live here.

use twilight_model::{
    channel::message::{
        AllowedMentions, Component, Embed, MessageFlags,
        component::{
            ActionRow, Button, ButtonStyle, Section, Separator, SeparatorSpacingSize, TextDisplay,
        },
        embed::{EmbedField, EmbedFooter},
    },
    id::{Id, marker::RoleMarker},
    util::Timestamp,
};

use crate::{
    icons::Icons,
    rsi::{self, Incident, Status, Version},
    tracker::{Channel, ChannelId, ComponentState, Event, PatchChange, Release, State},
};

/// Set this on a request before its components: twilight validates in call order.
pub const PANEL_FLAGS: MessageFlags = MessageFlags::IS_COMPONENTS_V2;

const GREEN: u32 = 0x2E_CC_71;
const AMBER: u32 = 0xFA_A6_1A;
const RED: u32 = 0xED_42_45;
const GRAY: u32 = 0xB5_BA_C1;

const LAUNCHER_TIP: &str = "-# Tip: Can't see the update? Try restarting your RSI Launcher.";

pub struct Alert {
    pub content: String,
    pub embeds: Vec<Embed>,
    pub components: Vec<Component>,
    pub mentions: AllowedMentions,
}

// ------------------------------------------------------------------ panel

pub fn panel(state: &State, icons: &Icons, now: i64) -> Vec<Component> {
    let (old_patches, old_status) = state.stale(now);
    let (icon, headline) = headline(state, icons, old_status);
    let mut items = vec![
        text(format!("## {icon} {headline}\n-# Star Citizen status")),
        separator(),
    ];

    let channels = &state.channels;
    let versions = [
        channel_row(ChannelId::Live, channels.live.as_ref(), icons),
        channel_row(ChannelId::Hotfix, channels.hotfix.as_ref(), icons),
        channel_row(ChannelId::Ptu, channels.ptu.as_ref(), icons),
    ];
    let services = rsi::Component::ALL.map(|component| {
        service_row(
            component,
            state.components.get(&component),
            icons,
            old_status,
        )
    });
    // A problem is the first thing people look for.
    if problems(state).is_empty() {
        items.extend(versions);
        items.push(separator());
        items.extend(services);
    } else {
        items.extend(services);
        items.push(separator());
        items.extend(versions);
    }
    items.push(separator());

    items.push(text(if old_patches || old_status {
        let checked = |label: &str, at: i64, old: bool| match at {
            0 => format!("⚠️ {label} not available yet"),
            at if old => format!("⚠️ {label} last checked {}", relative(at)),
            at => format!("{label} checked {}", relative(at)),
        };
        format!(
            "-# {} · {}",
            checked("Patch notes", state.patches_checked, old_patches),
            checked("Service status", state.status_checked, old_status)
        )
    } else {
        // Edits are limited, so the panel is refreshed less often than it checks.
        format!(
            "-# Checked every 2 minutes · panel refreshed {}",
            relative(now)
        )
    }));
    items
}

/// The services that do not work normally, worst first.
fn problems(state: &State) -> Vec<(rsi::Component, Status)> {
    let mut problems: Vec<_> = state
        .components
        .iter()
        .map(|(component, state)| (*component, state.status))
        .filter(|(_, status)| *status != Status::Operational)
        .collect();
    problems.sort_by_key(|(_, status)| std::cmp::Reverse(*status));
    problems
}

/// Answers "can I play?" in one line. Never claims more than the bot knows.
fn headline<'a>(state: &State, icons: &'a Icons, stale: bool) -> (&'a str, String) {
    let problems = problems(state);
    if stale || (problems.is_empty() && state.components.len() < rsi::Component::ALL.len()) {
        return (&icons.closed, "Service status unknown".into());
    }
    let Some((_, worst)) = problems.first() else {
        return (&icons.ok, "All systems operational".into());
    };
    let phrase = |status| match status {
        Status::Operational => "operational",
        Status::Maintenance => "under maintenance",
        Status::Degraded => "degraded",
        Status::Outage => "offline",
    };
    let text = problems
        .iter()
        .map(|(component, status)| format!("{} is {}", component.name(), phrase(*status)))
        .collect::<Vec<_>>()
        .join(", ");
    (service_icon(*worst, icons), text)
}

fn channel_row(id: ChannelId, channel: Option<&Channel>, icons: &Icons) -> Component {
    let name = id.name();
    let Some(channel) = channel else {
        return text(format!("### {} {name}\n-# Unknown", icons.closed));
    };
    let changed = relative(channel.changed_at);
    if channel.open {
        let mut details = vec![format!("Updated {changed}")];
        details.extend(channel.audience.clone());
        details.extend(channel.build.map(|build| format!("build {build}")));
        row(
            format!(
                "### {} {name} {}\n-# {}",
                icons.open,
                channel.version,
                details.join(" · ")
            ),
            link("Patch notes", &channel.url),
        )
    } else {
        let content = format!("### {} {name} closed\n-# {changed}", icons.closed);
        // The hotfix post stays current while the channel is closed. PTU posts do not.
        if id == ChannelId::Hotfix {
            row(content, link("Patch notes", &channel.url))
        } else {
            text(content)
        }
    }
}

fn service_row(
    service: rsi::Component,
    state: Option<&ComponentState>,
    icons: &Icons,
    stale: bool,
) -> Component {
    let name = service.name();
    let Some(state) = state else {
        return text(format!("### {} {name}\n-# Unknown", icons.closed));
    };
    let (icon, prefix) = if stale {
        (icons.closed.as_str(), "Last known: ")
    } else {
        (service_icon(state.status, icons), "")
    };
    let mut content = format!(
        "### {icon} {name}\n-# {prefix}{}",
        status_name(state.status)
    );
    if let Some(at) = state.last_incident {
        let label = if state.status == Status::Operational {
            "last incident"
        } else {
            "started"
        };
        content.push_str(&format!(" · {label} {}", relative(at)));
    }
    match &state.incident {
        Some(incident) => row(content, link("Incident details", &incident.url)),
        None => text(content),
    }
}

fn service_icon(status: Status, icons: &Icons) -> &str {
    match status {
        Status::Operational => &icons.ok,
        Status::Maintenance | Status::Degraded => &icons.warn,
        Status::Outage => &icons.down,
    }
}

// ----------------------------------------------------------------- alerts

pub fn alert(event: &Event, at: i64, role: Option<Id<RoleMarker>>) -> Alert {
    let (mut content, embed, button) = match event {
        Event::Patch {
            channel,
            release,
            audience,
            url,
            change,
        } => patch_alert(*channel, release, audience.as_deref(), url, change, at),
        Event::Status {
            component,
            status,
            incident,
        } => status_alert(component.name(), *status, incident.as_ref(), at),
    };
    if let Some(role) = role {
        content.push_str(&format!(" <@&{role}>"));
    }
    Alert {
        content,
        embeds: vec![embed],
        components: button
            .map(|button| {
                Component::ActionRow(ActionRow {
                    components: vec![button],
                    id: None,
                })
            })
            .into_iter()
            .collect(),
        mentions: AllowedMentions {
            roles: role.into_iter().collect(),
            ..AllowedMentions::default()
        },
    }
}

fn patch_alert(
    channel: ChannelId,
    release: &Release,
    audience: Option<&str>,
    url: &str,
    change: &PatchChange,
    at: i64,
) -> (String, Embed, Option<Component>) {
    let name = channel.name();
    let label = release_label(release);
    let audience_field = audience.map(|audience| field("Audience", audience.into()));
    let notes = Some(link("Patch notes", url));

    match change {
        PatchChange::Updated {
            previous,
            promoted_from,
        } => {
            let mut fields = vec![field("Previous version", release_label(previous))];
            if let Some(from) = promoted_from {
                fields.push(field("Notes", format!("Promoted from `{}`", from.name())));
            }
            fields.extend(audience_field);
            (
                format!("`{name}` → {label}"),
                embed(
                    AMBER,
                    format!("🟠 {name} just updated"),
                    format!("{label} is the new version.\n{LAUNCHER_TIP}"),
                    fields,
                    at,
                ),
                notes,
            )
        }
        PatchChange::Opened { last_open } => {
            let mut fields: Vec<_> = audience_field.into_iter().collect();
            if let Some((from, until)) = last_open {
                let period = match from {
                    Some(from) => format!("{} to {}", date(*from), date(*until)),
                    None => format!("until {}", date(*until)),
                };
                fields.push(field("Last open", period));
            }
            (
                format!("`{name}` opened → {label}"),
                embed(
                    GREEN,
                    format!("🟢 {name} is now open"),
                    format!("{label} is the current version.\n{LAUNCHER_TIP}"),
                    fields,
                    at,
                ),
                notes,
            )
        }
        PatchChange::Closed { opened_at } => {
            let fields = opened_at.map_or_else(Vec::new, |from| {
                vec![
                    field("Opened from", date(from)),
                    field("Opened for", duration(at - from)),
                ]
            });
            (
                format!("`{name}` closed"),
                embed(
                    GRAY,
                    format!("⚪ {name} is now closed"),
                    format!("{label} was the current version."),
                    fields,
                    at,
                ),
                None,
            )
        }
        PatchChange::Audience { previous } => {
            let audience = audience.unwrap_or("a new audience");
            let mut fields = vec![field("Audience", audience.into())];
            fields.extend(
                previous
                    .clone()
                    .map(|previous| field("Previously", previous)),
            );
            (
                format!("`{name}` {label} is now open to {audience}"),
                embed(
                    AMBER,
                    format!("🟠 {name} audience changed"),
                    format!("{label} is now open to **{audience}**."),
                    fields,
                    at,
                ),
                notes,
            )
        }
    }
}

fn status_alert(
    name: &str,
    status: Status,
    incident: Option<&Incident>,
    at: i64,
) -> (String, Embed, Option<Component>) {
    let (icon, phrase, headline) = match status {
        Status::Operational => ("✅", "is back online", "is back online"),
        Status::Maintenance => ("🔧", "is under maintenance", "is under maintenance"),
        Status::Degraded => ("⚠️", "is degraded", "is degraded"),
        Status::Outage => ("🔴", "outage", "is experiencing an outage"),
    };
    let fields = incident
        .map(|incident| EmbedField {
            inline: false,
            name: "Incident".into(),
            value: incident.title.chars().take(1000).collect(),
        })
        .into_iter()
        .collect();
    (
        format!("{icon} {name} {phrase}"),
        embed(
            status_color(status),
            format!("{} {name} {headline}", status_icon(status)),
            format!("{name} → {}", status_name(status)),
            fields,
            at,
        ),
        incident.map(|incident| link("Incident details", &incident.url)),
    )
}

/// One example of each alert, in the order of the PatchWatch docs.
pub fn samples() -> Vec<Event> {
    let live = Release {
        version: Version(5, 0, 0),
        build: Some(13_486_822),
    };
    let ptu = Release {
        version: Version(5, 1, 0),
        build: Some(13_600_000),
    };
    let patch = |channel, release: &Release, audience: Option<&str>, change| Event::Patch {
        channel,
        release: release.clone(),
        audience: audience.map(Into::into),
        url: "https://robertsspaceindustries.com/spectrum/community/SC/forum/190048".into(),
        change,
    };
    let day = 86_400;
    let now = crate::tracker::now();
    let mut samples = vec![
        patch(
            ChannelId::Live,
            &live,
            None,
            PatchChange::Updated {
                previous: Release {
                    version: Version(4, 10, 3),
                    build: Some(13_220_821),
                },
                promoted_from: Some(ChannelId::Ptu),
            },
        ),
        patch(
            ChannelId::Ptu,
            &ptu,
            Some("Wave 1"),
            PatchChange::Opened {
                last_open: Some((Some(now - 45 * day), now - 14 * day)),
            },
        ),
        patch(
            ChannelId::Ptu,
            &ptu,
            None,
            PatchChange::Closed {
                opened_at: Some(now - 20 * day - 5 * 3600),
            },
        ),
        patch(
            ChannelId::Ptu,
            &ptu,
            Some("All Waves"),
            PatchChange::Audience {
                previous: Some("Wave 1".into()),
            },
        ),
    ];
    samples.extend(
        [
            Status::Maintenance,
            Status::Degraded,
            Status::Outage,
            Status::Operational,
        ]
        .map(|status| Event::Status {
            component: rsi::Component::PersistentUniverse,
            status,
            incident: Some(Incident {
                title: "Sample incident".into(),
                url: "https://status.robertsspaceindustries.com/".into(),
            }),
        }),
    );
    samples
}

// ---------------------------------------------------------------- helpers

fn release_label(release: &Release) -> String {
    match release.build {
        Some(build) => format!("`{}` build `{build}`", release.version),
        None => format!("`{}`", release.version),
    }
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Operational => "Operational",
        Status::Maintenance => "Maintenance",
        Status::Degraded => "Degraded",
        Status::Outage => "Offline",
    }
}

fn status_icon(status: Status) -> &'static str {
    match status {
        Status::Operational => "🟢",
        Status::Maintenance | Status::Degraded => "🟠",
        Status::Outage => "🔴",
    }
}

fn status_color(status: Status) -> u32 {
    match status {
        Status::Operational => GREEN,
        Status::Maintenance | Status::Degraded => AMBER,
        Status::Outage => RED,
    }
}

fn relative(at: i64) -> String {
    format!("<t:{at}:R>")
}

fn date(at: i64) -> String {
    format!("<t:{at}:D>")
}

fn duration(seconds: i64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    let unit = |count: i64, name: &str| match count {
        1 => format!("1 {name}"),
        _ => format!("{count} {name}s"),
    };
    match (days, hours) {
        (0, 0) => unit(minutes, "minute"),
        (0, _) => unit(hours, "hour"),
        (_, 0) => unit(days, "day"),
        _ => format!("{}, {}", unit(days, "day"), unit(hours, "hour")),
    }
}

fn embed(
    color: u32,
    title: String,
    description: String,
    fields: Vec<EmbedField>,
    at: i64,
) -> Embed {
    Embed {
        author: None,
        color: Some(color),
        description: Some(description),
        fields,
        flags: None,
        footer: Some(EmbedFooter {
            icon_url: None,
            proxy_icon_url: None,
            text: "Source: robertsspaceindustries.com".into(),
        }),
        image: None,
        kind: "rich".into(),
        provider: None,
        thumbnail: None,
        timestamp: Timestamp::from_secs(at).ok(),
        title: Some(title),
        url: None,
        video: None,
    }
}

fn field(name: &str, value: String) -> EmbedField {
    EmbedField {
        inline: true,
        name: name.into(),
        value,
    }
}

fn text(content: String) -> Component {
    Component::TextDisplay(TextDisplay { content, id: None })
}

fn row(content: String, accessory: Component) -> Component {
    Component::Section(Section {
        accessory: Box::new(accessory),
        components: vec![text(content)],
        id: None,
    })
}

fn separator() -> Component {
    Component::Separator(Separator {
        divider: Some(true),
        id: None,
        spacing: Some(SeparatorSpacingSize::Small),
    })
}

fn link(label: &str, url: &str) -> Component {
    Component::Button(Button {
        custom_id: None,
        disabled: false,
        emoji: None,
        id: None,
        label: Some(label.into()),
        sku_id: None,
        style: ButtonStyle::Link,
        url: Some(url.into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use twilight_http::{Client, request::TryIntoRequest};

    /// twilight checks Discord's limits when it builds the request.
    #[tokio::test]
    async fn all_messages_pass_validation() {
        crate::install_tls();
        let discord = Client::new("test".into());
        let role = Id::new(42);
        for event in samples() {
            let alert = alert(&event, 1_798_826_400, Some(role));
            assert!(alert.content.ends_with("<@&42>"));
            assert_eq!(alert.mentions.roles, [role]);
            assert!(alert.mentions.parse.is_empty());
            discord
                .create_message(Id::new(1))
                .content(&alert.content)
                .embeds(&alert.embeds)
                .components(&alert.components)
                .allowed_mentions(Some(&alert.mentions))
                .try_into_request()
                .unwrap();
        }
        for state in [State::default(), example(), outage()] {
            discord
                .create_message(Id::new(1))
                .flags(PANEL_FLAGS)
                .components(&panel(&state, &Icons::default(), NOW))
                .try_into_request()
                .unwrap();
        }
    }

    const NOW: i64 = 1_798_826_400;

    /// All services up, LIVE and PTU open, HOTFIX closed.
    fn example() -> State {
        let channel = |open, version, audience: Option<&str>| {
            Some(Channel {
                open,
                version,
                build: Some(13_486_822),
                audience: audience.map(Into::into),
                url: "https://robertsspaceindustries.com/spectrum/community/SC/forum/190048".into(),
                changed_at: NOW - 9 * 86_400,
                opened_at: None,
                last_open: None,
            })
        };
        let mut state = State::default();
        state.channels.live = channel(true, Version(5, 0, 0), None);
        state.channels.hotfix = channel(false, Version(5, 0, 0), None);
        state.channels.ptu = channel(true, Version(5, 1, 0), Some("Wave 1"));
        for service in rsi::Component::ALL {
            state.components.insert(
                service,
                ComponentState {
                    status: Status::Operational,
                    incident: None,
                    last_incident: Some(NOW - 2 * 86_400),
                },
            );
        }
        (state.patches_checked, state.status_checked) = (NOW - 90, NOW - 30);
        state
    }

    fn outage() -> State {
        let mut state = example();
        let service = rsi::Component::PersistentUniverse;
        let universe = state.components.get_mut(&service).unwrap();
        *universe = ComponentState {
            status: Status::Outage,
            incident: Some(Incident {
                title: "Sample incident".into(),
                url: "https://status.robertsspaceindustries.com/".into(),
            }),
            last_incident: Some(NOW - 720),
        };
        state
    }

    /// The panel's text, top to bottom.
    fn lines(state: &State) -> String {
        let parts = panel(state, &Icons::default(), NOW);
        let text = |component: &Component| match component {
            Component::TextDisplay(text) => text.content.clone(),
            _ => String::new(),
        };
        parts
            .iter()
            .map(|part| match part {
                Component::Section(section) => text(&section.components[0]),
                other => text(other),
            })
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn panel_puts_the_important_part_first() {
        let fine = lines(&example());
        assert!(fine.starts_with("## 🟢 All systems operational\n"));
        assert!(fine.find("LIVE 5.0.0") < fine.find("### 🟢 Platform"));
        assert!(fine.ends_with(&format!("panel refreshed <t:{NOW}:R>")));

        let mut state = outage();
        let down = lines(&state);
        assert!(down.starts_with("## 🔴 Persistent Universe is offline\n"));
        assert!(down.find("### 🟢 Platform") < down.find("LIVE 5.0.0"));

        let platform = rsi::Component::Platform;
        state.components.get_mut(&platform).unwrap().status = Status::Degraded;
        assert!(
            lines(&state)
                .starts_with("## 🔴 Persistent Universe is offline, Platform is degraded\n")
        );
    }

    #[test]
    fn panel_does_not_guess() {
        let unknown = "## ⚪ Service status unknown\n";
        assert!(lines(&State::default()).starts_with(unknown));

        let mut state = example();
        state.status_checked = NOW - crate::tracker::STALE_AFTER - 1;
        let old = lines(&state);
        assert!(old.starts_with(unknown));
        assert!(old.contains("⚠️ Service status last checked"));
        assert!(old.contains("### ⚪ Platform\n-# Last known: Operational"));

        let mut state = example();
        state.components.remove(&rsi::Component::Platform);
        assert!(lines(&state).starts_with(unknown));
    }

    /// Posts both example panels: `TEST_CHANNEL_ID=... cargo test live_panel -- --ignored`
    #[tokio::test]
    #[ignore = "posts to Discord"]
    async fn live_panel() {
        crate::install_tls();
        let vars = crate::config::Vars::load(".env", true).unwrap();
        let channel = std::env::var("TEST_CHANNEL_ID").unwrap().parse().unwrap();
        let discord = Client::new(vars.token().unwrap());
        let icons = crate::icons::load(&discord).await.unwrap();
        assert_eq!(crate::icons::load(&discord).await.unwrap(), icons);
        println!("{icons:?}");
        for state in [outage(), example()] {
            discord
                .create_message(channel)
                .flags(PANEL_FLAGS)
                .components(&panel(&state, &icons, NOW))
                .await
                .unwrap();
        }
    }

    #[test]
    fn durations() {
        assert_eq!(duration(60), "1 minute");
        assert_eq!(duration(7200), "2 hours");
        assert_eq!(duration(86_400), "1 day");
        assert_eq!(duration(2 * 86_400 + 3600), "2 days, 1 hour");
    }
}
