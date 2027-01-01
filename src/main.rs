mod config;
mod icons;
mod publish;
mod relay;
mod render;
mod rsi;
mod storage;
mod tracker;

use std::{
    env,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use tokio::{sync::mpsc, task::LocalSet};
use twilight_gateway::{
    CloseFrame, ConfigBuilder, Event, EventTypeFlags, Intents, Shard, ShardId, StreamExt as _,
};
use twilight_http::{Client, Response, response::ResponseFuture};
use twilight_model::gateway::{
    payload::outgoing::update_presence::UpdatePresencePayload,
    presence::{ActivityType, MinimalActivity, Status},
};

use config::{Target, Vars};
use relay::Job;

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => { println!("[INFO] {}", format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => { eprintln!("[WARN] {}", format_args!($($arg)*)) };
}

const USAGE: &str = "Usage: relay-control [--env FILE] [run | dry-run | preview]

  run      Relay messages and track Star Citizen status (default)
  dry-run  Read the RSI sources once and print the result. Does not use Discord
  preview  Post the panel and one sample of each alert to their channels";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut env_file = None;
    let mut command = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--env" => env_file = Some(args.next().context(USAGE)?),
            "run" | "dry-run" | "preview" if command.is_none() => command = Some(arg),
            _ => bail!(USAGE),
        }
    }

    install_tls();
    let web = reqwest::Client::builder()
        .user_agent(concat!("relay-control/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()?;

    let command = command.as_deref().unwrap_or("run");
    if command == "dry-run" {
        let state = tracker::read_once(&web).await;
        println!("{}", serde_json::to_string_pretty(&state)?);
        let panel = render::panel(&state, &icons::Icons::default(), tracker::now());
        println!("{}", serde_json::to_string_pretty(&panel)?);
        return Ok(());
    }

    let vars = Vars::load(env_file.as_deref().unwrap_or(".env"), env_file.is_some())?;
    if command == "preview" {
        let tracker = vars.tracker()?;
        if !tracker.enabled() {
            bail!("Set ANNOUNCE_CHANNEL_ID or PANEL_CHANNEL_ID first");
        }
        return tracker::preview(&Rc::new(Client::new(vars.token()?)), &web, &tracker).await;
    }
    LocalSet::new().run_until(run(vars, web)).await
}

/// `ring` is deprecated for its lack of post-quantum algorithms, but the
/// alternative needs a C toolchain with CMake to cross-compile for the Pi.
#[allow(deprecated)]
fn install_tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

async fn run(vars: Vars, web: reqwest::Client) -> Result<()> {
    let token = vars.token()?;
    let config = vars.relay()?;
    let tracker = vars.tracker()?;
    let tracker_state = tracker.state_file.clone();
    let discord = Rc::new(Client::new(token.clone()));
    let me = discord.current_user().await?.model().await?;

    if tracker.enabled() {
        let (discord, web) = (discord.clone(), web.clone());
        tokio::task::spawn_local(async move {
            // The relay keeps working when the tracker cannot.
            if let Err(error) = tracker::run(&discord, &web, &tracker).await {
                log_warn!("Tracker stopped: {error:#}");
            }
        });
    } else {
        log_info!("Tracker is off: PANEL_CHANNEL_ID and ANNOUNCE_CHANNEL_ID are not set");
    }

    let (source_guild, source_channel) = (config.source_guild, config.source_channel);
    let mode = match config.target {
        Target::Channel(_) => "channel",
        Target::Webhook(..) => "webhook",
    };
    // One worker keeps relayed messages in order while the gateway stays responsive.
    let history_file = tracker_state.with_file_name("relay.json");
    let mut relay = relay::Relay::new(discord, web, config, history_file)?;
    let (queue, mut jobs) = mpsc::unbounded_channel();
    let worker = tokio::task::spawn_local(async move {
        while let Some(job) = jobs.recv().await {
            if let Err(error) = relay.handle(job).await {
                log_warn!("Relay failed: {error:#}");
            }
        }
    });

    let activity = MinimalActivity {
        kind: ActivityType::Watching,
        name: "Stanton intel".into(),
        url: None,
    };
    let gateway = ConfigBuilder::new(token, Intents::GUILD_MESSAGES | Intents::MESSAGE_CONTENT)
        .presence(UpdatePresencePayload::new(
            vec![activity.into()],
            false,
            None,
            Status::Online,
        )?)
        .build();
    let mut shard = Shard::with_config(ShardId::ONE, gateway);
    let wanted =
        EventTypeFlags::READY | EventTypeFlags::MESSAGE_CREATE | EventTypeFlags::MESSAGE_UPDATE;
    let mut stop = std::pin::pin!(stop_signal());
    let mut stopping = false;

    loop {
        let event = tokio::select! {
            () = &mut stop, if !stopping => {
                stopping = true;
                shard.close(CloseFrame::NORMAL);
                continue;
            }
            event = shard.next_event(wanted) => event,
        };
        match event {
            Some(Ok(Event::Ready(ready))) => {
                log_info!("Logged in as {} | mode={mode}", ready.user.name);
            }
            Some(Ok(Event::MessageCreate(message)))
                if message.channel_id == source_channel
                    && message.guild_id == Some(source_guild)
                    && message.author.id != me.id =>
            {
                queue.send(Job::Created(message.message))?;
            }
            Some(Ok(Event::MessageUpdate(message)))
                if message.channel_id == source_channel && message.author.id != me.id =>
            {
                queue.send(Job::Updated(message.0))?;
            }
            Some(Ok(Event::GatewayClose(_))) if stopping => break,
            Some(Ok(_)) => {}
            Some(Err(error)) => log_warn!("Gateway error: {error}"),
            None if stopping => break,
            None => bail!("Discord closed the connection for good. Check the token and intents"),
        }
    }

    // Finish messages that were already received.
    drop(queue);
    let _ = tokio::time::timeout(Duration::from_secs(15), worker).await;
    log_info!("Stopped");
    Ok(())
}

/// The HTTP status of an answer from Discord.
pub fn status_code(error: &twilight_http::Error) -> Option<u16> {
    match error.kind() {
        twilight_http::error::ErrorType::Response { status, .. } => Some(status.get()),
        _ => None,
    }
}

/// Sends a request one time. On its own, twilight repeats a refused request every
/// second or two, for as long as Discord refuses it. In announcement channels that
/// took up to 15 minutes, in which nothing else was checked.
pub async fn once<T: Unpin>(
    request: impl IntoFuture<IntoFuture = ResponseFuture<T>>,
) -> Result<Response<T>, twilight_http::Error> {
    let mut request = request.into_future();
    let sent = AtomicBool::new(false);
    request.set_pre_flight(move || !sent.swap(true, Ordering::Relaxed));
    request.await
}

pub fn explain(error: twilight_http::Error) -> anyhow::Error {
    match error.kind() {
        twilight_http::error::ErrorType::RequestCanceled => {
            anyhow::anyhow!("Discord's write limit for this channel is reached")
        }
        _ => error.into(),
    }
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate()).expect("signal handler");
        tokio::select! {
            _ = terminate.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
