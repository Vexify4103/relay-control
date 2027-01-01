//! Reads the two public RSI sources: the status page and the Spectrum
//! patch-notes forum. Neither needs a login or an API key.

use std::{fmt, sync::LazyLock};

use anyhow::{Context, Result, bail};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const STATUS_URL: &str = "https://status.robertsspaceindustries.com/index.json";
const ISSUES_URL: &str = "https://status.robertsspaceindustries.com/issues/index.json";
const SPECTRUM_API: &str = "https://robertsspaceindustries.com/api/spectrum/forum";
const PATCH_NOTES_CHANNEL: &str = "190048";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Version(pub u32, pub u32, pub u32);

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// What the sources say about one channel right now.
#[derive(Clone, Debug, PartialEq)]
pub struct Observed {
    pub open: bool,
    pub version: Version,
    pub build: Option<u64>,
    pub audience: Option<String>,
    pub url: String,
    /// When this state began, as far as the source tells. Sometimes only a date.
    pub since: i64,
}

#[derive(Debug)]
pub struct Patches {
    pub live: Observed,
    /// `None` when the hotfix post could not be understood.
    pub hotfix: Option<Observed>,
    /// `None` when the listing holds no PTU post.
    pub ptu: Option<Observed>,
    /// Link for builds that reached LIVE as a hotfix.
    pub hotfix_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Component {
    PersistentUniverse,
    Platform,
}

impl Component {
    pub const ALL: [Self; 2] = [Self::PersistentUniverse, Self::Platform];

    pub fn name(self) -> &'static str {
        match self {
            Self::PersistentUniverse => "Persistent Universe",
            Self::Platform => "Platform",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Status {
    Operational,
    Maintenance,
    Degraded,
    Outage,
}

impl Status {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "operational" | "ok" => Self::Operational,
            "maintenance" | "notice" => Self::Maintenance,
            "degraded" | "partial" | "disrupted" => Self::Degraded,
            "major" | "major-outage" | "down" => Self::Outage,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Incident {
    pub title: String,
    pub url: String,
}

#[derive(Debug, PartialEq)]
pub struct ComponentStatus {
    pub component: Component,
    pub status: Status,
    pub incident: Option<Incident>,
}

// ---------------------------------------------------------------- fetching

pub async fn fetch_status(web: &reqwest::Client) -> Result<Vec<ComponentStatus>> {
    parse_status(&get(web.get(STATUS_URL)).await?)
}

/// Start time of the most recent incident for each component.
pub async fn fetch_last_incidents(
    web: &reqwest::Client,
    now: i64,
) -> Result<Vec<(Component, i64)>> {
    parse_last_incidents(&get(web.get(ISSUES_URL)).await?, now)
}

pub async fn fetch_patches(web: &reqwest::Client) -> Result<Patches> {
    let listing = get(web
        .post(format!("{SPECTRUM_API}/channel/threads"))
        .json(&json!({
            "channel_id": PATCH_NOTES_CHANNEL, "page": 1, "sort": "newest", "label_id": null,
        })))
    .await?;
    let posts = parse_listing(&listing)?;

    let central = match newest(&posts, Kind::HotfixCentral) {
        None => None,
        Some(post) => {
            let thread = get(web.post(format!("{SPECTRUM_API}/thread/nested")).json(&json!({
                "channel_id": PATCH_NOTES_CHANNEL, "slug": post.slug, "sort": "newest", "page": 1,
            })))
            .await?;
            Some(thread)
        }
    };
    derive(&posts, central.as_deref())
}

async fn get(request: reqwest::RequestBuilder) -> Result<String> {
    let response = request.send().await?.error_for_status()?;
    Ok(response.text().await?)
}

// ------------------------------------------------------------ patch notes

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Live,
    HotfixCentral,
    Ptu,
    PtuClosed,
}

#[derive(Debug)]
pub struct Post {
    pub kind: Kind,
    pub version: Version,
    pub build: Option<u64>,
    pub audience: Option<String>,
    created: i64,
    slug: String,
}

impl Post {
    fn url(&self) -> String {
        format!(
            "https://robertsspaceindustries.com/spectrum/community/SC/forum/{PATCH_NOTES_CHANNEL}/thread/{}",
            self.slug
        )
    }
}

fn spectrum_data(json: &str) -> Result<Value> {
    let mut reply: Value = serde_json::from_str(json).context("Spectrum sent invalid JSON")?;
    if reply["success"] != 1 {
        bail!("Spectrum refused the request: {}", reply["msg"]);
    }
    Ok(reply["data"].take())
}

fn parse_listing(json: &str) -> Result<Vec<Post>> {
    #[derive(Deserialize)]
    struct Thread {
        subject: String,
        slug: String,
        time_created: i64,
        #[serde(default)]
        is_erased: bool,
    }

    let threads = spectrum_data(json)?["threads"].take();
    let threads: Vec<Thread> =
        serde_json::from_value(threads).context("Spectrum thread list changed shape")?;
    Ok(threads
        .into_iter()
        .filter(|thread| !thread.is_erased)
        .filter_map(|thread| {
            let (kind, version, build, audience) = parse_title(&thread.subject)?;
            Some(Post {
                kind,
                version,
                build,
                audience,
                created: thread.time_created,
                slug: thread.slug,
            })
        })
        .collect())
}

static BUILD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{7,8}\b").unwrap());

fn find_build(text: &str) -> Option<u64> {
    BUILD.find(text)?.as_str().parse().ok()
}

/// Titles are written by hand, so builds, tags and brackets move around.
fn parse_title(title: &str) -> Option<(Kind, Version, Option<u64>, Option<String>)> {
    static VERSION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"Alpha (\d+\.\d+(?:\.\d+)?)").unwrap());
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[\[(]([^\])]+)[\])]").unwrap());

    let version = parse_version(VERSION.captures(title)?.get(1)?.as_str())?;
    let build = find_build(title);
    let tag = TAG.captures(title).map(|found| found[1].to_owned());
    let closed = tag.as_deref().is_some_and(|tag| tag.contains("Closed"));

    let kind = if title.contains("Hotfix Central") {
        Kind::HotfixCentral
    } else if title.contains("LIVE")
        && (title.contains("Release Notes") || title.contains("Hotfix"))
    {
        Kind::Live
    } else if title.contains("PTU") && build.is_some() {
        if closed { Kind::PtuClosed } else { Kind::Ptu }
    } else {
        return None;
    };
    let audience = if closed {
        None
    } else {
        tag.and_then(|tag| audience(&tag))
    };
    Some((kind, version, build, audience))
}

fn audience(tag: &str) -> Option<String> {
    let words: Vec<&str> = tag
        .split_whitespace()
        .filter(|word| !["PTU", "NDA"].contains(word))
        .collect();
    let name = words.join(" ");
    Some(match name.to_lowercase().as_str() {
        "" => return None,
        "evo" | "evocati" => "Evocati".into(),
        "all wave" | "all waves" => "All Waves".into(),
        "all backer" | "all backers" => "All Backers".into(),
        _ => name,
    })
}

fn parse_version(text: &str) -> Option<Version> {
    let mut parts = text.split('.').map(str::parse);
    Some(Version(
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next().unwrap_or(Ok(0)).ok()?,
    ))
}

fn newest(posts: &[Post], kind: Kind) -> Option<&Post> {
    posts
        .iter()
        .filter(|post| post.kind == kind)
        .max_by_key(|post| post.created)
}

/// The header of a "Hotfix Central" post.
struct Central {
    version: Version,
    date: i64,
    open: bool,
    live_build: Option<u64>,
    newest_hotfix: Option<u64>,
}

fn parse_central(json: &str) -> Result<Option<Central>> {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)current (\d+\.\d+(?:\.\d+)?) live status\s*\|\s*(\d+)\.(\d+)\.(\d{4})")
            .unwrap()
    });

    let data = spectrum_data(json)?;
    let lines: Vec<&str> = data["content_blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["data"]["blocks"].as_array())
        .flatten()
        .filter_map(|line| line["text"].as_str())
        .flat_map(str::lines)
        .collect();

    let Some(header) = lines.iter().find_map(|line| HEADER.captures(line)) else {
        return Ok(None);
    };
    let number = |group: usize| header[group].parse::<i64>().unwrap_or(0);
    let open = lines.iter().find_map(|line| {
        let line = line.trim().to_lowercase();
        if !line.starts_with("status:") || !line.contains("hotfix") {
            None
        } else if line.contains("closed") {
            Some(false)
        } else if line.contains("open") {
            Some(true)
        } else {
            None
        }
    });
    let (Some(version), Some(open)) = (parse_version(&header[1]), open) else {
        return Ok(None);
    };

    Ok(Some(Central {
        version,
        date: unix_time([number(4), number(2), number(3), 12, 0, 0]),
        open,
        live_build: lines
            .iter()
            .find(|line| line.to_lowercase().contains("latest live client cl"))
            .and_then(|line| find_build(line)),
        newest_hotfix: lines
            .iter()
            .find(|line| line.trim_start().starts_with('►'))
            .and_then(|line| find_build(line)),
    }))
}

fn derive(posts: &[Post], central_json: Option<&str>) -> Result<Patches> {
    let release = newest(posts, Kind::Live).context("No LIVE release post in the listing")?;
    let central_post = newest(posts, Kind::HotfixCentral);
    let central = central_json.map(parse_central).transpose()?.flatten();
    let hotfix_url = central_post.map(Post::url);

    let mut live = Observed {
        open: true,
        version: release.version,
        build: release.build,
        audience: None,
        url: release.url(),
        since: release.created,
    };
    // The release post is not updated for hotfixes. The hotfix post is.
    if let Some(central) = &central
        && central.version >= release.version
        && let Some(build) = central.live_build
        && live
            .build
            .is_none_or(|known| build > known || central.version > live.version)
    {
        live.version = central.version;
        live.build = Some(build);
        live.since = live.since.max(central.date);
    }

    let hotfix = central.as_ref().map(|central| Observed {
        open: central.open,
        version: central.version,
        build: central.newest_hotfix,
        audience: None,
        url: hotfix_url.clone().unwrap_or_default(),
        since: central.date,
    });

    // A PTU cycle ends when its version reaches LIVE. CIG rarely announces it.
    let ptu = match newest(posts, Kind::Ptu) {
        Some(post) => {
            let open = post.created > release.created || post.version > live.version;
            Some(Observed {
                open,
                version: post.version,
                build: post.build,
                audience: post.audience.clone(),
                url: post.url(),
                since: if open { post.created } else { release.created },
            })
        }
        None => newest(posts, Kind::PtuClosed).map(|post| Observed {
            open: false,
            version: post.version,
            build: post.build,
            audience: None,
            url: post.url(),
            since: post.created,
        }),
    };

    Ok(Patches {
        live,
        hotfix,
        ptu,
        hotfix_url,
    })
}

// ------------------------------------------------------------ status page

fn parse_status(json: &str) -> Result<Vec<ComponentStatus>> {
    #[derive(Deserialize)]
    struct Page {
        systems: Vec<System>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct System {
        name: String,
        status: String,
        #[serde(default)]
        unresolved_issues: Vec<Value>,
    }

    let page: Page = serde_json::from_str(json).context("RSI status page changed shape")?;
    let mut found = Vec::new();
    for system in page.systems {
        let Some(component) = Component::ALL
            .into_iter()
            .find(|component| component.name() == system.name)
        else {
            continue;
        };
        let worst_issue = system
            .unresolved_issues
            .iter()
            .filter_map(|issue| Status::parse(issue["severity"].as_str()?))
            .max();
        let Some(status) = Status::parse(&system.status).or(worst_issue) else {
            bail!("Unknown status \"{}\" for {}", system.status, system.name);
        };
        let incident = system.unresolved_issues.iter().find_map(|issue| {
            Some(Incident {
                title: issue["title"].as_str()?.to_owned(),
                url: issue["permalink"]
                    .as_str()
                    .filter(|url| url.starts_with("https://"))?
                    .to_owned(),
            })
        });
        found.push(ComponentStatus {
            component,
            status,
            incident,
        });
    }
    if found.is_empty() {
        bail!("RSI status page lists no known component");
    }
    Ok(found)
}

fn parse_last_incidents(json: &str, now: i64) -> Result<Vec<(Component, i64)>> {
    #[derive(Deserialize)]
    struct Page {
        pages: Vec<Issue>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Issue {
        created_at: String,
        #[serde(default)]
        affected: Vec<String>,
    }

    let page: Page = serde_json::from_str(json).context("RSI issue list changed shape")?;
    Ok(Component::ALL
        .into_iter()
        .filter_map(|component| {
            page.pages
                .iter()
                // Old entries combine names: "Platform - Persistent Universe".
                .filter(|issue| {
                    issue
                        .affected
                        .iter()
                        .flat_map(|names| names.split(" - "))
                        .any(|name| name == component.name())
                })
                .filter_map(|issue| parse_utc(&issue.created_at))
                .filter(|created| *created <= now)
                .max()
                .map(|created| (component, created))
        })
        .collect())
}

// ------------------------------------------------------------------- time

/// Parses `2026-12-31 03:09:00 +0000 UTC`.
fn parse_utc(text: &str) -> Option<i64> {
    let mut numbers = text
        .get(..19)?
        .split(['-', ' ', ':'])
        .map(|part| part.parse::<i64>().ok());
    let mut next = || numbers.next().flatten();
    Some(unix_time([
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
    ]))
}

/// Unix time of a UTC calendar date (days-from-civil algorithm).
fn unix_time([year, month, day, hour, minute, second]: [i64; 6]) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    days * 86_400 + hour * 3_600 + minute * 60 + second
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const LISTING: &str = include_str!("../tests/fixtures/threads_page1.json");
    const ALL_THREADS: &str = include_str!("../tests/fixtures/threads_all.json");
    const CENTRAL_50: &str = include_str!("../tests/fixtures/hotfix_50.json");
    const CENTRAL_4103: &str = include_str!("../tests/fixtures/hotfix_4103.json");

    pub fn current_patches() -> Patches {
        derive(&parse_listing(LISTING).unwrap(), Some(CENTRAL_50)).unwrap()
    }

    #[test]
    fn unix_time_known_values() {
        assert_eq!(unix_time([1970, 1, 1, 0, 0, 0]), 0);
        assert_eq!(unix_time([2000, 2, 29, 0, 0, 0]), 951_782_400);
        assert_eq!(
            parse_utc("2026-12-31 03:09:00 +0000 UTC"),
            Some(1_798_686_540)
        );
        assert_eq!(parse_utc("soon"), None);
    }

    /// The real state on 2027-01-01, as PatchWatch showed it that day.
    #[test]
    fn current_state_matches_patchwatch() {
        let Patches {
            live, hotfix, ptu, ..
        } = current_patches();
        assert_eq!(live.version.to_string(), "5.0.0");
        assert_eq!(live.build, Some(13_486_822));
        assert_eq!(live.since, unix_time([2026, 12, 23, 12, 0, 0]));

        let hotfix = hotfix.unwrap();
        assert!(!hotfix.open);
        assert_eq!(hotfix.since, unix_time([2026, 12, 23, 12, 0, 0]));

        let ptu = ptu.unwrap();
        assert!(!ptu.open);
        assert_eq!(ptu.build, Some(13_459_838));
        assert_eq!(
            ptu.since / 86_400,
            unix_time([2026, 12, 18, 0, 0, 0]) / 86_400
        );
    }

    /// Replays 18 months of real posts: every position must derive cleanly.
    #[test]
    fn history_replays() {
        let mut posts = parse_listing(ALL_THREADS).unwrap();
        posts.sort_by_key(|post| post.created);
        let first_live = posts
            .iter()
            .position(|post| post.kind == Kind::Live)
            .unwrap();
        let mut last_live = Version(0, 0, 0);
        for end in first_live + 1..=posts.len() {
            let patches = derive(&posts[..end], None).unwrap();
            assert!(patches.live.version >= last_live);
            last_live = patches.live.version;
            let ptu = patches.ptu.unwrap();
            match posts[end - 1].kind {
                Kind::Ptu => assert!(ptu.open, "{:?}", posts[end - 1]),
                Kind::Live => assert!(!ptu.open || ptu.version > last_live),
                _ => {}
            }
        }
    }

    #[test]
    fn every_real_title_is_classified() {
        let data = spectrum_data(ALL_THREADS).unwrap();
        let titles: Vec<&str> = data["threads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|thread| thread["subject"].as_str().unwrap())
            .collect();
        let skipped: Vec<&&str> = titles
            .iter()
            .filter(|title| parse_title(title).is_none())
            .collect();
        assert_eq!(
            skipped,
            [
                &"[All Backer] TTK TTD Balance Test Tech-Preview #3",
                &"Star Citizen Alpha 4.5.0 PTU: Engineering Design Doc",
            ]
        );

        let mut audiences: Vec<String> = titles
            .iter()
            .filter_map(|title| parse_title(title)?.3)
            .collect();
        audiences.sort();
        audiences.dedup();
        assert_eq!(
            audiences,
            [
                "All Backers",
                "All Waves",
                "ETF",
                "Evocati",
                "Wave 1",
                "Wave 3"
            ]
        );
    }

    #[test]
    fn title_variants() {
        let parse = |title| parse_title(title).unwrap();
        assert_eq!(
            parse("[Evocati PTU NDA) Star Citizen Alpha 4.4.0 PTU 10591300 Patch Notes"),
            (
                Kind::Ptu,
                Version(4, 4, 0),
                Some(10_591_300),
                Some("Evocati".into())
            )
        );
        assert_eq!(
            parse("[Now Closed] Star Citizen Alpha 5.0 PTU 13119881 - Genesis, QDSM").0,
            Kind::PtuClosed
        );
        assert_eq!(
            parse("Star Citizen Alpha 4.2.1 LIVE 9958723 Release Notes"),
            (Kind::Live, Version(4, 2, 1), Some(9_958_723), None)
        );
        assert_eq!(
            parse("Star Citizen Alpha 4.8.2 LIVE - Hotfix 12030094").0,
            Kind::Live
        );
        assert_eq!(
            parse("Star Citizen Alpha 5.0 LIVE - Hotfix Central (Updated 12.23.2026)").0,
            Kind::HotfixCentral
        );
    }

    #[test]
    fn hotfix_post() {
        let central = parse_central(CENTRAL_4103).unwrap().unwrap();
        assert_eq!(central.version, Version(4, 10, 3));
        assert_eq!(central.live_build, Some(13_220_821));
        assert!(!central.open);

        let open = CENTRAL_50.replace("Currently CLOSED", "Currently OPEN");
        assert!(parse_central(&open).unwrap().unwrap().open);
        // An unreadable state must not look like "closed".
        let odd = CENTRAL_50.replace("Currently CLOSED", "Currently ???");
        assert!(parse_central(&odd).unwrap().is_none());
    }

    #[test]
    fn a_stale_hotfix_post_does_not_change_live() {
        let posts = parse_listing(LISTING).unwrap();
        let patches = derive(&posts, Some(CENTRAL_4103)).unwrap();
        assert_eq!(patches.live.version, Version(5, 0, 0));
        assert_eq!(patches.live.build, None);
    }

    #[test]
    fn refused_or_empty_listing_is_an_error() {
        assert!(parse_listing(r#"{"success":0,"msg":"no","data":null}"#).is_err());
        assert!(parse_listing(r#"{"success":1,"data":{}}"#).is_err());
        assert!(derive(&[], None).is_err());
    }

    #[test]
    fn status_page() {
        let page = include_str!("../tests/fixtures/status_index.json");
        let status = parse_status(page).unwrap();
        assert_eq!(status.len(), 2);
        assert!(status.iter().all(|s| s.status == Status::Operational));

        let outage = r#"{"systems":[{"name":"Platform","status":"major","unresolvedIssues":[
            {"title":"Login down","permalink":"https://status.robertsspaceindustries.com/x/","severity":"major"}]}]}"#;
        let status = parse_status(outage).unwrap();
        assert_eq!(status[0].status, Status::Outage);
        assert_eq!(status[0].incident.as_ref().unwrap().title, "Login down");

        let unknown = r#"{"systems":[{"name":"Platform","status":"purple"}]}"#;
        assert!(parse_status(unknown).is_err());
    }

    #[test]
    fn last_incidents() {
        let issues = include_str!("../tests/fixtures/issues.json");
        let now = unix_time([2027, 1, 1, 0, 0, 0]);
        assert_eq!(
            parse_last_incidents(issues, now).unwrap(),
            [
                (
                    Component::PersistentUniverse,
                    unix_time([2026, 12, 31, 3, 9, 0])
                ),
                (Component::Platform, unix_time([2026, 10, 21, 14, 30, 0])),
            ]
        );
    }
}
