//! castrelay: plays casts on a DLNA TV.

mod didl;
mod renderer;
mod soap;
mod time;

use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};

use renderer::Renderer;

#[derive(Parser)]
#[command(version, about = "Plays casts on a DLNA TV")]
struct Cli {
    #[command(subcommand)]
    command: Command,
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
            let meta = didl::video_item(&title, &url, &mime, "*");
            r.set_uri(&agent, &url, &meta).context("SetAVTransportURI")?;
            r.play(&agent).context("Play")?;
            println!("playing on {r}");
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
