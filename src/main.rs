//! Echo issue bot: collects players' problems, groups similar ones, and keeps a Trello board in step.
#[macro_use] mod util;
mod app; mod brain; mod db; mod discord; mod embed; mod files; mod kb; mod model; mod net; mod render; mod screens; mod service; mod similarity; mod trello; mod update;
#[cfg(feature = "testing")] mod testing;

use futures_util::StreamExt;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::Notify;
use twilight_gateway::{ConfigBuilder, Intents, Message, Shard, ShardId, ShardState};
use util::{env, now, sleep};

/// One thread does everything, with room for deep calls whatever the system's default is (only what is used takes memory).
fn main() {
    let bot = std::thread::Builder::new().name("bot".into()).stack_size(16 << 20).spawn(|| tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime").block_on(start()));
    let _ = bot.expect("thread").join();
    std::process::exit(1); // start() ends the program itself: this is only reached after a crash
}
async fn start() {
    let args: Vec<String> = std::env::args().collect();
    let _ = std::sync::Arc::unwrap_or_clone(net::provider()).install_default();
    let code = tokio::task::LocalSet::new().run_until(async move {
        match args.get(1).map(String::as_str) {
            Some("--check") => { db::settings::all(); println!("ok"); 0 } // the updater asks a new version this before using it
            Some("--brain") => { brain::run(&args[2]).await; 0 }
            Some("--vec") => { brain::vectors(&args[2], &args[3]); 0 }
            #[cfg(feature = "testing")]
            Some("--serve") => testing::serve().await,
            _ => run().await,
        }
    }).await;
    std::process::exit(code);
}

async fn run() -> i32 {
    let Some(token) = env("DISCORD_TOKEN") else { eprintln!("No bot token found: set DISCORD_TOKEN in the YAML, then start the bot again."); return 1 };
    if update::roll_back_if_needed() { return 1; } // the restart policy starts the previous version
    db::settings::all(); // open the database first, so a problem with it is clear
    let stop = Rc::new(Notify::new());
    let asked = stop.clone();
    tokio::task::spawn_local(async move { signal().await; println!("Stopping…"); asked.notify_one(); });

    let mut config = ConfigBuilder::new(token, Intents::GUILDS);
    if let Some(u) = env("DISCORD_GATEWAY") { config = config.proxy_url(u); }
    let mut shard = Shard::with_config(ShardId::ONE, config.build());
    let mut started = false;
    loop {
        let msg = tokio::select! { m = shard.next() => m, () = stop.notified() => break };
        match msg {
            Some(Ok(Message::Text(t))) => {
                // {"t":"INTERACTION_CREATE","s":3,"op":0,"d":{…}}
                let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&t) else { continue };
                if v["op"] != 0 { continue; }
                let d = v["d"].take();
                match v["t"].as_str().unwrap_or_default() {
                    "INTERACTION_CREATE" => { tokio::task::spawn_local(app::handle(discord::Click::new(d))); }
                    "READY" => {
                        let name = d["user"]["username"].as_str().unwrap_or_default().to_string();
                        discord::set_me(d["application"]["id"].as_str().unwrap_or_default(), d["user"]["id"].as_str().unwrap_or_default());
                        update::confirm(); // it got as far as logging in: a new version is good
                        if started { continue; }
                        started = true;
                        let stop = stop.clone();
                        // The servers' channels and roles arrive right after this.
                        tokio::task::spawn_local(async move { sleep(util::env_num("START_DELAY_MS", 2000.0) as u64).await; app::start(name).await; keep_updated(stop).await; });
                    }
                    k => if let Some(g) = discord::on_event(k, &d) { app::permissions_changed(&g, (k == "CHANNEL_UPDATE").then(|| d["id"].as_str().unwrap_or_default())); }
                }
            }
            Some(Ok(Message::Close(_))) => {}
            Some(Err(e)) => { eprintln!("Connection to Discord: {}", chain(&e)); sleep(1000).await; }
            None => {}
        }
        if let ShardState::FatallyClosed = shard.state() {
            eprintln!("Discord refused the connection. Most likely the bot token is wrong: reset it in the Developer Portal (Bot → Reset Token) and update DISCORD_TOKEN.");
            sleep(30_000).await; // the restart policy would try again at once, over and over
            return 1;
        }
    }
    let end = now() + 7000; // finish what is under way; Docker waits 10 seconds
    while app::busy() && now() < end { sleep(100).await; }
    shard.close(twilight_gateway::CloseFrame::NORMAL);
    let _ = tokio::time::timeout(Duration::from_millis(500), shard.next()).await;
    db::close();
    0
}
fn chain(e: &dyn std::error::Error) -> String { let mut t = e.to_string(); let mut s = e.source(); while let Some(x) = s { t += &format!(": {x}"); s = x.source(); } t }

/// Every 10 minutes: is there a newer version? Install it, wait until nobody is using the bot, and restart.
async fn keep_updated(stop: Rc<Notify>) {
    if env("AUTO_UPDATE").as_deref() != Some("on") { return; }
    sleep(60_000).await;
    while !update::check().await { sleep(600_000).await; }
    let end = now() + 1_800_000;
    while !app::quiet() && now() < end { sleep(1000).await; }
    stop.notify_one();
}
#[cfg(unix)]
async fn signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let (mut a, mut b) = (signal(SignalKind::terminate()).expect("signal"), signal(SignalKind::interrupt()).expect("signal"));
    tokio::select! { _ = a.recv() => {}, _ = b.recv() => {} }
}
#[cfg(not(unix))]
async fn signal() { let _ = tokio::signal::ctrl_c().await; }
