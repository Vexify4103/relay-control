//! Builds the Discord messages. All wording and colors live here.

use twilight_model::{
    channel::message::{
        AllowedMentions, Component, Embed, MessageFlags,
        component::{
            ActionRow, Button, ButtonStyle, Container, Section, Separator, SeparatorSpacingSize,
            TextDisplay,
        },
        embed::{EmbedField, EmbedFooter},
    },
    id::{Id, marker::RoleMarker},
    util::Timestamp,
};

use crate::{
    rsi::{self, Incident, Status, Version},
    tracker::{Channel, ChannelId, ComponentState, Event, PatchChange, Release, State},
};

/// Set this on a request before its components: twilight validates in call order.
pub const PANEL_FLAGS: MessageFlags = MessageFlags::IS_COMPONENTS_V2;

const GREEN: u32 = 0x2E_CC_71;
const AMBER: u32 = 0xFA_A6_1A;
const RED: u32 = 0xED_42_45;
const GRAY: u32 = 0xB5_BA_C1;

/// Older data than this gets a warning in the panel.
const STALE_AFTER: i64 = 900;
const LAUNCHER_TIP: &str = "-# Tip: Can't see the update? Try restarting your RSI Launcher.";

pub struct Alert {
    pub content: String,
    pub embeds: Vec<Embed>,
    pub components: Vec<Component>,
    pub mentions: AllowedMentions,
}

// ------------------------------------------------------------------ panel

pub fn panel(state: &State, now: i64) -> Vec<Component> {
    let channels = &state.channels;
    let mut items = vec![text("## Star Citizen Status".into()), separator()];

    items.extend([
        channel_row(ChannelId::Live, channels.live.as_ref()),
        channel_row(ChannelId::Hotfix, channels.hotfix.as_ref()),
        channel_row(ChannelId::Ptu, channels.ptu.as_ref()),
        separator(),
    ]);
    items.extend(
        rsi::Component::ALL
            .into_iter()
            .map(|component| component_row(component, state.components.get(&component))),
    );
    items.push(separator());

    let checked = |label: &str, at: i64| match at {
        0 => format!("⚠️ {label} not available yet"),
        at if now - at > STALE_AFTER => format!("⚠️ {label} last checked {}", relative(at)),
        at => format!("{label} checked {}", relative(at)),
    };
    items.push(text(format!(
        "-# {} · {}",
        checked("Patches", state.patches_checked),
        checked("Status", state.status_checked)
    )));

    let worst = state
        .components
        .values()
        .map(|component| component.status)
        .max();
    vec![Component::Container(Container {
        accent_color: Some(Some(worst.map_or(GRAY, status_color))),
        components: items,
        id: None,
        spoiler: None,
    })]
}

fn channel_row(id: ChannelId, channel: Option<&Channel>) -> Component {
    let name = id.name();
    let Some(channel) = channel else {
        return row(
            format!("⚪ **`{name}`**\n-# unknown"),
            disabled("No patch notes"),
        );
    };
    let changed = relative(channel.changed_at);
    if channel.open {
        let mut details = Vec::new();
        if let Some(build) = channel.build {
            details.push(format!("Build `{build}`"));
        }
        details.extend(channel.audience.clone());
        details.push(format!("updated {changed}"));
        row(
            format!(
                "🟢 **`{name}`  `v{}`**\n-# {}",
                channel.version,
                details.join(" · ")
            ),
            link("Patch notes", &channel.url),
        )
    } else {
        // The hotfix post stays current while the channel is closed. PTU posts do not.
        let button = if id == ChannelId::Hotfix {
            link("Patch notes", &channel.url)
        } else {
            disabled("No patch notes")
        };
        row(format!("⚪ **`{name}`**\n-# closed · {changed}"), button)
    }
}

fn component_row(component: rsi::Component, state: Option<&ComponentState>) -> Component {
    let name = component.name();
    let Some(state) = state else {
        return row(
            format!("⚪ **{name}**: Unknown"),
            disabled("No current incident"),
        );
    };
    let mut content = format!(
        "{} **{name}**: {}",
        status_icon(state.status),
        status_name(state.status)
    );
    if let Some(at) = state.last_incident {
        let label = if state.status == Status::Operational {
            "last incident"
        } else {
            "since"
        };
        content.push_str(&format!("\n-# {label} {}", relative(at)));
    }
    let button = match &state.incident {
        Some(incident) => link("Incident details", &incident.url),
        None => disabled("No current incident"),
    };
    row(content, button)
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

/// Discord needs a unique `custom_id` on each of these, even when disabled.
fn disabled(label: &str) -> Component {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);

    Component::Button(Button {
        custom_id: Some(format!("none-{}", NEXT.fetch_add(1, Ordering::Relaxed))),
        disabled: true,
        emoji: None,
        id: None,
        label: Some(label.into()),
        sku_id: None,
        style: ButtonStyle::Secondary,
        url: None,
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
        discord
            .create_message(Id::new(1))
            .flags(PANEL_FLAGS)
            .components(&panel(&State::default(), 1_798_826_400))
            .try_into_request()
            .unwrap();
    }

    #[test]
    fn durations() {
        assert_eq!(duration(60), "1 minute");
        assert_eq!(duration(7200), "2 hours");
        assert_eq!(duration(86_400), "1 day");
        assert_eq!(duration(2 * 86_400 + 3600), "2 days, 1 hour");
    }
}
