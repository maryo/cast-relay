//! Cast Relay: plays casts on a DLNA TV.

#[macro_use]
mod log;
mod cache;
mod config;
mod dial;
#[cfg(windows)]
mod gui;
mod didl;
mod hls;
mod lounge;
#[cfg(windows)]
mod languages;
mod mkv;
mod netid;
mod receiver;
mod renderer;
mod server;
mod service;
mod soap;
mod stream;
mod subtitles;
mod time;
mod tools;
mod gpu;
mod upnext;
mod ytdlp;

use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};

use renderer::Renderer;

#[derive(Parser)]
#[command(version, about = "Plays casts on a DLNA device")]
struct Cli {
    /// config.json to use instead of the default one
    /// (%APPDATA%\\cast-relay\\config.json).
    #[arg(long, global = true)]
    config: Option<std::path::PathBuf>,
    /// None: the window on Windows (a double click), else the help.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Args, Clone)]
struct Settings {
    /// The device (TV): its IP address, UDN, a part of its name, or its
    /// description's URL (config: device).
    #[arg(short, long, alias = "renderer")]
    device: Option<String>,
    /// The device's resolution, by its height (1080: 1920x1080): the video
    /// is fitted in it, its aspect kept, never enlarged (config:
    /// max_height, 1080).
    #[arg(long)]
    max_height: Option<u32>,
    /// The highest quality to download, as YouTube names it (its shorter
    /// side: 1440 is 2560x1440, and 1440x2560 upright): above the device's
    /// YouTube's VP9 and AV1, scaled down, have more detail than its H.264
    /// (config: source_height, 1440).
    #[arg(long)]
    source_height: Option<u32>,
    /// Audio tracks to add in these languages, when the video has them,
    /// "cs,en" (config: preferred_audio_languages).
    #[arg(long, value_delimiter = ',')]
    audio_languages: Option<Vec<String>>,
    /// Subtitle languages wanted, in order, "cs,en" (config:
    /// preferred_subtitle_languages).
    #[arg(long, value_delimiter = ',')]
    subtitle_languages: Option<Vec<String>>,
    /// YouTube's automatic subtitles when the video has none of its own
    /// (config: automatic_subtitles).
    #[arg(long)]
    automatic_subtitles: Option<bool>,
    /// Burn the subtitles into the picture (config: burn_in_subtitles).
    #[arg(long)]
    burn_in_subtitles: Option<bool>,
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
        if let Some(v) = self.device { c.device = v; }
        if let Some(v) = self.max_height { c.max_height = v; }
        if let Some(v) = self.source_height { c.source_height = v; }
        if let Some(v) = self.audio_languages { c.preferred_audio_languages = v; }
        if let Some(v) = self.subtitle_languages { c.preferred_subtitle_languages = v; }
        if let Some(v) = self.burn_in_subtitles { c.burn_in_subtitles = v; }
        if let Some(v) = self.automatic_subtitles { c.automatic_subtitles = v; }
        if let Some(v) = self.port { c.port = v; }
        if let Some(v) = self.ffmpeg { c.ffmpeg = v; }
        c
    }
}

#[derive(Subcommand)]
enum Command {
    /// List the devices (TVs) on the network that play what they are sent.
    #[command(alias = "renderers")]
    Devices,
    /// List the networks this computer is on and what each is told by (as
    /// allowed_networks has them): a Wi-Fi with a password by its name
    /// ("wifi:<name>"), a cable by its router's MAC address.
    Networks,
    /// Play a URL on a device.
    Play {
        /// The device (TV): its IP address, UDN, a part of its name, or its description's URL.
        #[arg(short, long, alias = "renderer")]
        device: String,
        /// The title the device shows.
        #[arg(short, long, default_value = "Cast Relay")]
        title: String,
        /// The MIME type; by the URL's extension when not given.
        #[arg(long)]
        mime: Option<String>,
        url: String,
    },
    /// Play a video from YouTube or another site yt-dlp knows on a device;
    /// serves it until the device stops.
    Cast {
        #[command(flatten)]
        settings: Settings,
        /// The video's URL, or a YouTube video ID.
        video: String,
    },
    /// Be a YouTube screen phones cast to, playing on the device.
    Receive {
        #[command(flatten)]
        settings: Settings,
        /// A video to play at the start (URL or YouTube ID).
        #[arg(long)]
        play: Option<String>,
        /// From when to play it (H:MM:SS, MM:SS or seconds).
        #[arg(long, default_value = "0")]
        at: String,
    },
    /// The service receiving casts in the background, started with the
    /// computer (Windows: as LocalService, its config and log in
    /// %ProgramData%\\cast-relay; installing asks to run as an administrator).
    Service {
        /// install, uninstall, start, stop, restart, status, or firewall
        /// with the networks to let Cast Relay in on (private,public;
        /// none)
        action: String,
        value: Option<String>,
        #[arg(long, hide = true)]
        user_sid: Option<String>,
        #[arg(long, hide = true)]
        from: Option<std::path::PathBuf>,
        #[arg(long, hide = true)]
        error_file: Option<std::path::PathBuf>,
    },
    /// Open the window: the service, the settings, the log (Windows).
    Gui,
    /// Serve a video's stream without playing it anywhere (for testing).
    Serve {
        #[command(flatten)]
        settings: Settings,
        video: String,
    },
    /// Pause a device.
    Pause {
        #[arg(short, long, alias = "renderer")]
        device: String,
    },
    /// Resume a paused device.
    Resume {
        #[arg(short, long, alias = "renderer")]
        device: String,
    },
    /// Seek a device to a time (H:MM:SS, MM:SS or seconds).
    Seek {
        #[arg(short, long, alias = "renderer")]
        device: String,
        to: String,
    },
    /// Stop a device.
    Stop {
        #[arg(short, long, alias = "renderer")]
        device: String,
    },
    /// Show what a device plays and where it is.
    Status {
        #[arg(short, long, alias = "renderer")]
        device: String,
    },
}

fn status(agent: &ureq::Agent, r: &Renderer) -> anyhow::Result<()> {
    let t = r.transport_info(agent)?;
    let p = r.position_info(agent)?;
    let fmt = |d: Option<Duration>| d.map(time::format_hms).unwrap_or_else(|| "?".into());
    println!("{} {}  {} / {}  {}", t.state, t.status, fmt(p.position), fmt(p.duration), p.uri);
    Ok(())
}

fn cast(agent: &ureq::Agent, which: &str, c: &config::Config, video: &str) -> anyhow::Result<()> {
    let r = renderer::find(agent, which)?;
    let url = ytdlp::video_url(video);
    crate::info!("resolving {url}");
    let mut item = receiver::item_for(&url, c)?;
    let (port, ffmpeg) = (0, c.ffmpeg.clone());
    let ffmpeg_path = ffmpeg.clone();
    crate::info!("stream at {:.1} Mbit/s, {} bytes", item.rate as f64 / 1e6, item.size);
    // the streams on the disk once it plays, for quick seeks
    let root = cache::root();
    cache::clean(&root);
    let dir = root.join(std::process::id().to_string());
    item.prepare(&dir, &ffmpeg_path);
    let downloads = item.clone();
    let server = server::StreamServer::start(port, ffmpeg.clone(), None)?;
    let ip = r.ip().context("the renderer's address")?;
    let stream_url = server.url_for(ip)?;
    let title = item.shown_title();
    let (duration, size) = (item.choice.duration, item.size);
    let (mime, features) = item.mime();
    server.set(item);
    let caption = receiver::caption_url(&stream_url, &server);
    let meta = didl::video_item(&title, &stream_url, mime, features, Some(duration), Some(size), caption.as_deref());
    r.set_uri(agent, &stream_url, &meta).context("SetAVTransportURI")?;
    r.play(agent).context("Play")?;
    crate::info!("playing {stream_url} on {r}");
    // serve until the renderer stops, or plays something else
    let mut played = false;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let (Ok(t), Ok(p)) = (r.transport_info(agent), r.position_info(agent)) else { continue };
        let fmt = |d: Option<Duration>| d.map(time::format_hms).unwrap_or_else(|| "?".into());
        crate::info!("{} {} / {}", t.state, fmt(p.position), fmt(p.duration));
        if !p.uri.is_empty() && p.uri != stream_url {
            crate::info!("the device plays something else now");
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

/// The config file: --config, else the default one (as Episodist).
fn config_path(given: &Option<std::path::PathBuf>) -> std::path::PathBuf {
    given.clone().unwrap_or_else(config::Config::default_path)
}

/// The config; the log's level by it.
fn load_config(given: &Option<std::path::PathBuf>) -> anyhow::Result<config::Config> {
    let c = config::Config::load(&config_path(given))?;
    log::set_level(&c.log_level);
    server::set_allowed(&c.allowed_ips);
    server::set_networks(c.allowed_networks.as_ref().map(|n| n.iter().map(|n| n.router.clone()).collect()));
    Ok(c)
}

fn renderer_of(c: &config::Config) -> anyhow::Result<String> {
    if c.device.is_empty() {
        anyhow::bail!("no device: give --device, or device in the config ({})", config::Config::default_path().display());
    }
    Ok(c.device.clone())
}

/// Windows gives a program started from Explorer a console of its own (or
/// none, by its manifest); one started from a terminal shares the
/// terminal's.
#[cfg(windows)]
fn started_outside_terminal() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    }
    let mut pids = [0u32; 4];
    unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) <= 1 }
}

/// The error in a message box: started from Explorer there is no console to
/// say it in.
#[cfg(windows)]
fn message_box(text: &str) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(window: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
    }
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    // MB_ICONERROR
    unsafe { MessageBoxW(0, wide(text).as_ptr(), wide("Cast Relay").as_ptr(), 0x10) };
}

fn main() -> anyhow::Result<()> {
    // run by the Android app: ended with it (its end closes our input),
    // not left running when the system kills the app
    if std::env::var_os("CAST_RELAY_EXIT_WITH_PARENT").is_some() {
        std::thread::spawn(|| {
            use std::io::Read;
            let mut buf = [0u8; 64];
            while matches!(std::io::stdin().read(&mut buf), Ok(n) if n > 0) {}
            std::process::exit(0);
        });
    }
    // Started without anything from Explorer (a double click, a shortcut):
    // the window. From a terminal it is a command line tool (`gui` opens
    // the window there).
    #[cfg(windows)]
    {
        let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
        if args.len() == 1 && started_outside_terminal() {
            if let Err(e) = gui::run(None) {
                message_box(&format!("Cast Relay se nepodařilo spustit / could not start:\n\n{e:#}"));
                return Err(e);
            }
            return Ok(());
        }
    }
    let mut cli = Cli::parse();
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build();
    let command = match cli.command.take() {
        Some(c) => c,
        None if cfg!(windows) => Command::Gui,
        None => {
            use clap::CommandFactory;
            Cli::command().print_help()?;
            return Ok(());
        }
    };
    match command {
        Command::Networks => {
            for n in netid::current() {
                let addresses: Vec<String> = n.addresses.iter().map(|(a, l)| format!("{a}/{l}")).collect();
                let told = n.router.as_deref().unwrap_or(if n.gateway.is_some() { "(the router unknown)" } else { "(no gateway)" });
                let open = if n.open_wifi { " (a Wi-Fi without a password: by its router)" } else { "" };
                println!("{}: {} {}{open}", n.interface, addresses.join(" "), told);
            }
        }
        Command::Devices => {
            for l in renderer::search(None, Duration::from_secs(3))? {
                match Renderer::fetch(&agent, &l) {
                    Ok(r) => println!("{r}"),
                    Err(e) => crate::error!("{l}: {e:#}"),
                }
            }
        }
        Command::Play { device, title, mime, url } => {
            let r = renderer::find(&agent, &device)?;
            let mime = mime.unwrap_or_else(|| didl::mime_for(&url).to_string());
            let meta = didl::video_item(&title, &url, &mime, "*", None, None, None);
            r.set_uri(&agent, &url, &meta).context("SetAVTransportURI")?;
            r.play(&agent).context("Play")?;
            println!("playing on {r}");
        }
        Command::Cast { settings, video } => {
            let c = settings.over(load_config(&cli.config)?);
            cast(&agent, &renderer_of(&c)?, &c, &video)?
        }
        Command::Receive { settings, play, at } => {
            let one = settings.device.is_some() || play.is_some();
            let c = settings.over(load_config(&cli.config)?);
            // without ffmpeg nothing plays: said at once, not when a video
            // is to (the Android app's runs inside it)
            let in_app = std::env::var_os("CAST_RELAY_FFMPEG_URL").is_some();
            match std::process::Command::new(crate::tools::ffmpeg(&c.ffmpeg)).arg("-version").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status() {
                _ if in_app => {}
                Ok(s) if s.success() => {}
                Ok(_) => crate::error!("ffmpeg ({}) fails: videos can't be converted, nothing will play", c.ffmpeg),
                Err(e) => crate::error!("no ffmpeg ({}): {e}; videos can't be converted, nothing will play (set ffmpeg in the config)", c.ffmpeg),
            }
            // every device offered, as they come and go
            if !one {
                let dir = config::state_path(&config_path(&cli.config)).parent().map(|d| d.to_path_buf()).unwrap_or_else(config::dir);
                return receiver::run_all(c, dir);
            }
            // one device (--device): a service starts with the computer,
            // the TV may be off: it is looked for until it answers
            let which = renderer_of(&c)?;
            let r = loop {
                match renderer::find(&agent, &which) {
                    Ok(r) => break r,
                    Err(e) => {
                        crate::info!("{e:#}; looking again in 30 s");
                        std::thread::sleep(Duration::from_secs(30));
                    }
                }
            };
            let at = time::parse_hms(&at).context("--at: H:MM:SS, MM:SS or seconds")?.as_secs_f64();
            let name = receiver::name_for(&r.friendly_name, &receiver::label(&c));
            let opts = receiver::Options {
                name,
                play: play.map(|p| (p, at)),
                state: config::state_path(&config_path(&cli.config)),
                config: c,
            };
            receiver::run(r, opts)?
        }
        Command::Serve { settings, video } => {
            let c = settings.over(load_config(&cli.config)?);
            let mut item = receiver::item_for(&ytdlp::video_url(&video), &c)?;
            let ffmpeg_path = c.ffmpeg.clone();
            let root = cache::root();
            cache::clean(&root);
            let dir = root.join(std::process::id().to_string());
            item.prepare(&dir, &ffmpeg_path);
            item.download(&dir);
            let server = server::StreamServer::start(c.port, c.ffmpeg, None)?;
            crate::info!("{}: {} bytes at {:.1} Mbit/s on http://127.0.0.1:{}/stream/1.ts", item.choice.title, item.size, item.rate as f64 / 1e6, server.port);
            server.set(item);
            loop {
                std::thread::park();
            }
        }
        Command::Service { action, value, user_sid, from, error_file } => {
            service::run(&action, value.as_deref(), service::Elevated { user_sid, from, error_file })?
        }
        #[cfg(windows)]
        Command::Gui => gui::run(cli.config.clone())?,
        #[cfg(not(windows))]
        Command::Gui => anyhow::bail!("the window is only on Windows so far"),
        Command::Pause { device } => renderer::find(&agent, &device)?.pause(&agent)?,
        Command::Resume { device } => renderer::find(&agent, &device)?.play(&agent)?,
        Command::Seek { device, to } => {
            let to = time::parse_hms(&to).context("the time: H:MM:SS, MM:SS or seconds")?;
            renderer::find(&agent, &device)?.seek(&agent, to)?
        }
        Command::Stop { device } => renderer::find(&agent, &device)?.stop(&agent)?,
        Command::Status { device } => status(&agent, &renderer::find(&agent, &device)?)?,
    }
    Ok(())
}
