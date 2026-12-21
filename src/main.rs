//! castrelay: plays casts on a DLNA TV.

mod cache;
mod config;
mod dial;
mod didl;
mod hls;
mod lounge;
mod receiver;
mod renderer;
mod server;
mod soap;
mod stream;
mod time;
mod upnext;
mod ytdlp;

use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};

use renderer::Renderer;

#[derive(Parser)]
#[command(version, about = "Plays casts on a DLNA TV")]
struct Cli {
    /// The config file: else config.json beside castrelay.exe when there is
    /// one, else %APPDATA%\\castrelay\\config.json.
    #[arg(long, global = true)]
    config: Option<std::path::PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args, Clone)]
struct Settings {
    /// The renderer: its IP address, UDN, a part of its name, or its
    /// description's URL (config: renderer).
    #[arg(short, long)]
    renderer: Option<String>,
    /// The height of the video on the renderer: a higher source is scaled
    /// down to it (config: max_height, 1080).
    #[arg(long)]
    max_height: Option<u32>,
    /// The highest source to take: above max-height YouTube's VP9 and AV1,
    /// scaled down, have more detail than its H.264 (config:
    /// source_height, 1440).
    #[arg(long)]
    source_height: Option<u32>,
    /// Audio tracks to add in these languages after the original, when the
    /// video has them, "cs,en" (config: audio_languages).
    #[arg(long, value_delimiter = ',')]
    audio_languages: Option<Vec<String>>,
    /// The HTTP port (config: port, 18100).
    #[arg(long)]
    port: Option<u16>,
    /// ffmpeg to run (config: ffmpeg).
    #[arg(long)]
    ffmpeg: Option<String>,
}

impl Settings {
    /// The config with these options over it.
    fn over(self, mut c: config::Config) -> config::Config {
        if let Some(v) = self.renderer { c.renderer = v; }
        if let Some(v) = self.max_height { c.max_height = v; }
        if let Some(v) = self.source_height { c.source_height = v; }
        if let Some(v) = self.audio_languages { c.audio_languages = v; }
        if let Some(v) = self.port { c.port = v; }
        if let Some(v) = self.ffmpeg { c.ffmpeg = v; }
        c
    }
}

#[derive(Subcommand)]
enum Command {
    /// List the renderers (TVs) on the network.
    Renderers,
    /// Play a URL on a renderer.
    Play {
        /// The renderer: its IP address, UDN, a part of its name, or its description's URL.
        #[arg(short, long)]
        renderer: String,
        /// The title the renderer shows.
        #[arg(short, long, default_value = "castrelay")]
        title: String,
        /// The MIME type; by the URL's extension when not given.
        #[arg(long)]
        mime: Option<String>,
        url: String,
    },
    /// Play a video from YouTube or another site yt-dlp knows on a renderer;
    /// serves it until the renderer stops.
    Cast {
        #[command(flatten)]
        settings: Settings,
        /// The video's URL, or a YouTube video ID.
        video: String,
    },
    /// Be a YouTube screen phones cast to, playing on the renderer.
    Receive {
        #[command(flatten)]
        settings: Settings,
        /// The name phones show; the renderer's with the quality after it
        /// when neither this nor the config's name is given.
        #[arg(short, long)]
        name: Option<String>,
        /// A video to play at the start (URL or YouTube ID).
        #[arg(long)]
        play: Option<String>,
        /// From when to play it (H:MM:SS, MM:SS or seconds).
        #[arg(long, default_value = "0")]
        at: String,
    },
    /// Serve a video's stream without playing it anywhere (for testing).
    Serve {
        #[command(flatten)]
        settings: Settings,
        video: String,
    },
    /// Pause a renderer.
    Pause {
        #[arg(short, long)]
        renderer: String,
    },
    /// Resume a paused renderer.
    Resume {
        #[arg(short, long)]
        renderer: String,
    },
    /// Seek a renderer to a time (H:MM:SS, MM:SS or seconds).
    Seek {
        #[arg(short, long)]
        renderer: String,
        to: String,
    },
    /// Stop a renderer.
    Stop {
        #[arg(short, long)]
        renderer: String,
    },
    /// Show what a renderer plays and where it is.
    Status {
        #[arg(short, long)]
        renderer: String,
    },
}

fn status(agent: &ureq::Agent, r: &Renderer) -> anyhow::Result<()> {
    let t = r.transport_info(agent)?;
    let p = r.position_info(agent)?;
    let fmt = |d: Option<Duration>| d.map(time::format_hms).unwrap_or_else(|| "?".into());
    println!("{} {}  {} / {}  {}", t.state, t.status, fmt(p.position), fmt(p.duration), p.uri);
    Ok(())
}

fn cast(agent: &ureq::Agent, which: &str, max_height: u32, source_height: u32, languages: &[String], port: u16, ffmpeg: String, video: &str) -> anyhow::Result<()> {
    let r = renderer::find(agent, which)?;
    let url = ytdlp::video_url(video);
    eprintln!("resolving {url}");
    let choice = ytdlp::choose(&ytdlp::info(&url)?, source_height.max(max_height), languages)?;
    eprintln!(
        "{}: video {} ({} {}p{} {:.0} kbit/s){}, {:.0} s",
        choice.title,
        choice.video.format_id,
        choice.video.vcodec,
        choice.video.height,
        choice.video.fps,
        choice.video.kbps,
        choice.audio.as_ref().map(|a| format!(", audio {} ({})", a.format_id, a.acodec)).unwrap_or_default(),
        choice.duration
    );
    let item = stream::Item::new(choice, max_height);
    eprintln!("stream at {:.1} Mbit/s, {} bytes", item.rate as f64 / 1e6, item.size);
    // the streams on the disk once it plays, for quick seeks
    let root = cache::root();
    cache::clean(&root);
    let dir = root.join(std::process::id().to_string());
    item.prepare(&dir);
    let downloads = item.clone();
    let server = server::StreamServer::start(port, ffmpeg.clone(), None)?;
    let ip = r.ip().context("the renderer's address")?;
    let stream_url = server.url_for(ip)?;
    let title = item.choice.title.clone();
    let (duration, size) = (item.choice.duration, item.size);
    server.set(item);
    let meta = didl::video_item(&title, &stream_url, stream::MIME, stream::CONTENT_FEATURES, Some(duration), Some(size));
    r.set_uri(agent, &stream_url, &meta).context("SetAVTransportURI")?;
    r.play(agent).context("Play")?;
    eprintln!("playing {stream_url} on {r}");
    // serve until the renderer stops, or plays something else
    let mut played = false;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let (Ok(t), Ok(p)) = (r.transport_info(agent), r.position_info(agent)) else { continue };
        let fmt = |d: Option<Duration>| d.map(time::format_hms).unwrap_or_else(|| "?".into());
        eprintln!("{} {} / {}", t.state, fmt(p.position), fmt(p.duration));
        if !p.uri.is_empty() && p.uri != stream_url {
            eprintln!("the renderer plays something else now");
            break;
        }
        match t.state.as_str() {
            "PLAYING" | "PAUSED_PLAYBACK" => {
                if !played {
                    downloads.download(&dir);
                }
                played = true
            }
            "STOPPED" | "NO_MEDIA_PRESENT" if played => break,
            _ => {}
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

/// The config file: --config, else config.json beside castrelay.exe when
/// there is one (a portable install), else the default.
fn config_path(given: &Option<std::path::PathBuf>) -> std::path::PathBuf {
    if let Some(p) = given {
        return p.clone();
    }
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("config.json")));
    beside.filter(|p| p.exists()).unwrap_or_else(config::Config::default_path)
}

fn load_config(given: &Option<std::path::PathBuf>) -> anyhow::Result<config::Config> {
    config::Config::load(&config_path(given))
}

fn renderer_of(c: &config::Config) -> anyhow::Result<String> {
    if c.renderer.is_empty() {
        anyhow::bail!("no renderer: give --renderer, or renderer in the config ({})", config::Config::default_path().display());
    }
    Ok(c.renderer.clone())
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build();
    match cli.command {
        Command::Renderers => {
            for l in renderer::search(None, Duration::from_secs(3))? {
                match Renderer::fetch(&agent, &l) {
                    Ok(r) => println!("{r}"),
                    Err(e) => eprintln!("{l}: {e:#}"),
                }
            }
        }
        Command::Play { renderer, title, mime, url } => {
            let r = renderer::find(&agent, &renderer)?;
            let mime = mime.unwrap_or_else(|| didl::mime_for(&url).to_string());
            let meta = didl::video_item(&title, &url, &mime, "*", None, None);
            r.set_uri(&agent, &url, &meta).context("SetAVTransportURI")?;
            r.play(&agent).context("Play")?;
            println!("playing on {r}");
        }
        Command::Cast { settings, video } => {
            let c = settings.over(load_config(&cli.config)?);
            cast(&agent, &renderer_of(&c)?, c.max_height, c.source_height, &c.audio_languages, 0, c.ffmpeg.clone(), &video)?
        }
        Command::Receive { settings, name, play, at } => {
            let c = settings.over(load_config(&cli.config)?);
            let r = renderer::find(&agent, &renderer_of(&c)?)?;
            let at = time::parse_hms(&at).context("--at: H:MM:SS, MM:SS or seconds")?.as_secs_f64();
            let name = name
                .or_else(|| (!c.name.is_empty()).then(|| c.name.clone()))
                .unwrap_or_else(|| receiver::default_name(&r.friendly_name, c.max_height));
            let opts = receiver::Options {
                name,
                port: c.port,
                ffmpeg: c.ffmpeg,
                max_height: c.max_height,
                source_height: c.source_height,
                audio_languages: c.audio_languages,
                play: play.map(|p| (p, at)),
                state: config::state_path(&config_path(&cli.config)),
            };
            receiver::run(r, opts)?
        }
        Command::Serve { settings, video } => {
            let c = settings.over(load_config(&cli.config)?);
            let choice = ytdlp::choose(&ytdlp::info(&ytdlp::video_url(&video))?, c.source_height.max(c.max_height), &c.audio_languages)?;
            let item = stream::Item::new(choice, c.max_height);
            let root = cache::root();
            cache::clean(&root);
            let dir = root.join(std::process::id().to_string());
            item.prepare(&dir);
            item.download(&dir);
            let server = server::StreamServer::start(c.port, c.ffmpeg, None)?;
            eprintln!("{}: {} bytes at {:.1} Mbit/s on http://127.0.0.1:{}/stream/1.ts", item.choice.title, item.size, item.rate as f64 / 1e6, server.port);
            server.set(item);
            loop {
                std::thread::park();
            }
        }
        Command::Pause { renderer } => renderer::find(&agent, &renderer)?.pause(&agent)?,
        Command::Resume { renderer } => renderer::find(&agent, &renderer)?.play(&agent)?,
        Command::Seek { renderer, to } => {
            let to = time::parse_hms(&to).context("the time: H:MM:SS, MM:SS or seconds")?;
            renderer::find(&agent, &renderer)?.seek(&agent, to)?
        }
        Command::Stop { renderer } => renderer::find(&agent, &renderer)?.stop(&agent)?,
        Command::Status { renderer } => status(&agent, &renderer::find(&agent, &renderer)?)?,
    }
    Ok(())
}
