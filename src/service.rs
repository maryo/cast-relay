//! The service, the system's way: on Windows WinSW (inside this program,
//! written out as cast-relay-service.exe) runs `cast-relay receive` as
//! LocalService, started with the computer; the wrapper, its settings, the
//! config, state.json and the log are in %ProgramData%\cast-relay. Whoever
//! installed it may start and stop it without being an administrator.
//! (Linux, a systemd user service, is to come.)

#![cfg_attr(not(windows), allow(dead_code))]

use std::path::PathBuf;

/// The service's name (Windows' services list shows DISPLAY).
pub const NAME: &str = "cast-relay";
#[cfg_attr(not(windows), allow(dead_code))]
const DISPLAY: &str = "Cast Relay";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    NotInstalled,
    Stopped,
    Starting,
    Running,
    Stopping,
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            State::NotInstalled => "not installed",
            State::Stopped => "stopped",
            State::Starting => "starting",
            State::Running => "running",
            State::Stopping => "stopping",
        })
    }
}

/// The service's folder: %ProgramData%\cast-relay.
pub fn folder() -> PathBuf {
    let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join(NAME)
}

/// The config the service runs with.
pub fn config_path() -> PathBuf {
    folder().join("config.json")
}

/// The service's log: what the receiver writes (its error output; WinSW
/// keeps it, rolled by size).
pub fn log_path() -> PathBuf {
    folder().join(format!("{NAME}.err.log"))
}

/// Networks as Windows' firewall has them (its profiles).
pub const DOMAIN: u8 = 1;
pub const PRIVATE: u8 = 2;
pub const PUBLIC: u8 = 4;

/// What the firewall does to Cast Relay: the kinds of the networks the
/// computer is on, those the firewall is on for, those its rules let Cast
/// Relay in on and those they block it on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Firewall {
    pub current: u8,
    pub enabled: u8,
    pub allowed: u8,
    pub blocked: u8,
}

impl Firewall {
    /// Let in on every network the computer is on.
    pub fn lets_in(&self) -> bool {
        let guarded = self.current & self.enabled;
        guarded & !self.allowed == 0 && guarded & self.blocked == 0
    }
}

/// Profiles as netsh and PowerShell name them.
pub fn profile_names(p: u8) -> Vec<&'static str> {
    [(DOMAIN, "domain"), (PRIVATE, "private"), (PUBLIC, "public")].iter().filter(|(b, _)| p & b != 0).map(|(_, n)| *n).collect()
}

pub fn parse_profiles(s: &str) -> u8 {
    s.split([',', ' ']).map(|w| match w.trim().to_ascii_lowercase().as_str() {
        "domain" | "domainauthenticated" => DOMAIN,
        "private" => PRIVATE,
        "public" => PUBLIC,
        "any" | "all" => DOMAIN | PRIVATE | PUBLIC,
        _ => 0,
    }).fold(0, |a, b| a | b)
}

/// The hidden options of the instance run as an administrator.
#[derive(Default)]
pub struct Elevated {
    /// The user who asked: let start and stop the service, the folder theirs too.
    pub user_sid: Option<String>,
    /// Their settings folder: its config and state.json copied to the service's.
    pub from: Option<PathBuf>,
    /// Where to write the error for the instance that asked.
    pub error_file: Option<PathBuf>,
}

#[cfg(windows)]
pub use windows_impl::*;

#[cfg(not(windows))]
mod other {
    use super::*;
    use anyhow::{bail, Result};

    pub fn state() -> Result<State> {
        Ok(State::NotInstalled)
    }
    pub fn firewall() -> Result<Firewall> {
        bail!("no firewall here")
    }
    pub fn run(_action: &str, _value: Option<&str>, _elevated: Elevated) -> Result<()> {
        bail!("the service is only on Windows so far")
    }
}
#[cfg(not(windows))]
pub use other::*;

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use anyhow::{bail, Context, Result};
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Output};
    use std::time::{Duration, Instant};

    static WINSW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/winsw.exe"));

    /// No console window flashing up (from the GUI).
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn command(program: &str, args: &[&str]) -> Result<Output> {
        Command::new(program)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .with_context(|| format!("cannot run {program}"))
    }

    /// A command that must succeed; its output becomes the error.
    fn must(program: &str, args: &[&str]) -> Result<()> {
        let out = command(program, args)?;
        if !out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
            bail!("{program} {}: {}", args.first().unwrap_or(&""), text.trim());
        }
        Ok(())
    }

    fn wrapper() -> PathBuf {
        folder().join(format!("{NAME}-service.exe"))
    }

    /// The service's state. sc's labels are in the system's language; the
    /// state is the number on its second line with one ("TYPE : 10 …",
    /// "STATE : 4 RUNNING").
    pub fn state() -> Result<State> {
        let out = command("sc.exe", &["query", NAME])?;
        if out.status.code() == Some(1060) {
            return Ok(State::NotInstalled);
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let numbers: Vec<u32> = text
            .lines()
            .filter_map(|l| l.split_once(':'))
            .filter_map(|(_, v)| v.split_whitespace().next()?.parse().ok())
            .collect();
        Ok(match numbers.get(1) {
            Some(2) => State::Starting,
            Some(3) => State::Stopping,
            Some(4) => State::Running,
            Some(1) => State::Stopped,
            _ => bail!("sc query: {}", text.trim()),
        })
    }

    fn wait_for(state: State) -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            if super::state()? == state {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        bail!("the service is not {state} after 30 seconds")
    }

    fn is_admin() -> bool {
        // fltmc answers only an administrator
        command("fltmc.exe", &[]).is_ok_and(|o| o.status.success())
    }

    fn user_sid() -> Result<String> {
        let out = command("whoami.exe", &["/user", "/fo", "csv", "/nh"])?;
        let text = String::from_utf8_lossy(&out.stdout);
        let sid = text.trim().rsplit(',').next().unwrap_or("").trim_matches('"').to_string();
        if !sid.starts_with("S-1-") {
            bail!("cannot find the user's SID: {}", text.trim());
        }
        Ok(sid)
    }

    fn xml_text(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
    }

    /// What the firewall does to this program (PowerShell's NetSecurity).
    pub fn firewall() -> Result<Firewall> {
        let exe = std::env::current_exe().context("cannot find cast-relay.exe")?;
        let script = format!(
            "$ErrorActionPreference = 'SilentlyContinue'; [Console]::OutputEncoding = [Text.Encoding]::UTF8; \
             $c = @(Get-NetConnectionProfile | ForEach-Object {{ $_.NetworkCategory.ToString() }}); \
             $e = @(Get-NetFirewallProfile | Where-Object {{ $_.Enabled -eq 'True' }} | ForEach-Object {{ $_.Name }}); \
             $r = @(Get-NetFirewallApplicationFilter -Program '{}' | Get-NetFirewallRule | \
                 Where-Object {{ $_.Enabled -eq 'True' -and $_.Direction -eq 'Inbound' }} | \
                 ForEach-Object {{ $_.Action.ToString() + ':' + $_.Profile.ToString() }}); \
             (($c -join ','), ($e -join ','), ($r -join ';')) -join '|'",
            exe.display().to_string().replace('\'', "''")
        );
        let out = command("powershell.exe", &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let parts: Vec<&str> = text.split('|').collect();
        if parts.len() != 3 {
            bail!("the firewall's settings can't be read: {text}");
        }
        let mut fw = Firewall { current: parse_profiles(parts[0]), enabled: parse_profiles(parts[1]), ..Default::default() };
        for rule in parts[2].split(';').filter(|r| !r.is_empty()) {
            let (action, profiles) = rule.split_once(':').unwrap_or((rule, ""));
            let p = parse_profiles(profiles);
            if action.eq_ignore_ascii_case("allow") { fw.allowed |= p } else { fw.blocked |= p }
        }
        Ok(fw)
    }

    /// The firewall's rule for this program made anew for the networks, as
    /// an administrator: from the local subnet only (even on a public
    /// network); none for none.
    fn set_firewall(profiles: u8) -> Result<()> {
        let exe = std::env::current_exe().context("cannot find cast-relay.exe")?;
        // the rule of the old name goes too
        let _ = command("netsh.exe", &["advfirewall", "firewall", "delete", "rule", "name=castrelay"]);
        let _ = command("netsh.exe", &["advfirewall", "firewall", "delete", "rule", &format!("name={DISPLAY}")]);
        if profiles == 0 {
            return Ok(());
        }
        must(
            "netsh.exe",
            &[
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name={DISPLAY}"),
                "dir=in",
                "action=allow",
                &format!("program={}", exe.display()),
                &format!("profile={}", profile_names(profiles).join(",")),
                "remoteip=localsubnet",
                "enable=yes",
            ],
        )
    }

    /// Installs the service, as an administrator: the folder (the system,
    /// administrators, LocalService and the user), the user's config and
    /// state.json copied there when it has none, the wrapper and its
    /// settings, the service (LocalService, started with the computer,
    /// restarted when it fails, the user let start and stop it), the
    /// firewall's rule, then started.
    fn install(sid: &str, from: Option<&Path>) -> Result<()> {
        let dir = folder();
        let exe = std::env::current_exe().context("cannot find cast-relay.exe")?;
        if WINSW.is_empty() {
            bail!("WinSW is not in this program (built without it)");
        }
        if super::state()? != State::NotInstalled {
            uninstall()?;
        }
        // its settings from an install before (kept as chosen, see below)
        let had_config = config_path().exists();
        std::fs::create_dir_all(&dir).with_context(|| format!("cannot make {}", dir.display()))?;
        let d = dir.display().to_string();
        let user = format!("*{sid}:(OI)(CI)M");
        must("icacls.exe", &[&d, "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*S-1-5-19:(OI)(CI)M", &user, "/Q"])?;
        // what is in it already (installed before) inherits that: only the
        // folder's own access is set above, files given theirs would have
        // none
        // (the service's own files, its logs, are LocalService's: taken over
        // by administrators first, as one without access can't be changed)
        if std::fs::read_dir(&dir).is_ok_and(|mut e| e.next().is_some()) {
            let all = format!(r"{d}\*");
            let _ = command("takeown.exe", &["/F", &all, "/A"]);
            must("icacls.exe", &[&all, "/reset", "/T", "/C", "/Q"])?;
        }
        // yt-dlp in a folder of its own beside the program, which the
        // service may write in (it updates yt-dlp); one put beside the
        // program by hand moved into it
        if let Some(ytdlp) = crate::tools::ytdlp_folder() {
            std::fs::create_dir_all(&ytdlp).with_context(|| format!("cannot create {}", ytdlp.display()))?;
            if let Some(loose) = ytdlp.parent().map(|d| d.join("yt-dlp.exe")).filter(|p| p.is_file()) {
                let into = ytdlp.join("yt-dlp.exe");
                if !into.exists() {
                    std::fs::rename(&loose, &into).with_context(|| format!("cannot move {}", loose.display()))?;
                }
            }
            // Local Service: S-1-5-19
            let folder = ytdlp.to_string_lossy().to_string();
            must("icacls.exe", &[&folder, "/grant", "*S-1-5-19:(OI)(CI)M", "/Q"])?;
        }
        if let Some(from) = from {
            for f in ["config.json", "state.json"] {
                let (src, dst) = (from.join(f), dir.join(f));
                if src.exists() && !dst.exists() {
                    std::fs::copy(&src, &dst).with_context(|| format!("cannot copy {}", src.display()))?;
                }
            }
        }
        // settings of its own new (the first install: they outlive an
        // uninstall, a reinstall keeps them as chosen, all networks being
        // saved as no networks), the computer on a public network (as
        // Windows has it), not a private one: only the network it is
        // installed on (a café's would serve it too)
        let config_file = config_path();
        let fresh = !had_config && std::fs::read_to_string(&config_file).map(|t| !t.contains("\"allowed_networks\"")).unwrap_or(true);
        let kinds = super::firewall().map(|f| f.current).unwrap_or(0);
        if fresh && kinds & PUBLIC != 0 && kinds & PRIVATE == 0 {
            let mut c = crate::config::Config::load(&config_file)?;
            c.allowed_networks = Some(crate::netid::named().into_iter().map(|(router, name)| crate::config::AllowedNetwork { router, name }).collect());
            c.save(&config_file)?;
        }
        std::fs::write(wrapper(), WINSW).with_context(|| format!("cannot write {}", wrapper().display()))?;
        let xml = format!(
            "<service>\r\n  <id>{NAME}</id>\r\n  <name>{DISPLAY}</name>\r\n  <description>Cast Relay: plays casts on a DLNA device</description>\r\n  \
             <executable>{exe}</executable>\r\n  <arguments>receive --config {config}</arguments>\r\n  <workingdirectory>%BASE%</workingdirectory>\r\n  \
             <stoptimeout>15 sec</stoptimeout>\r\n  <logpath>%BASE%</logpath>\r\n  <logname>{NAME}</logname>\r\n  <log mode=\"roll-by-size\">\r\n    \
             <sizeThreshold>5120</sizeThreshold>\r\n    <keepFiles>2</keepFiles>\r\n  </log>\r\n</service>\r\n",
            exe = xml_text(&exe.display().to_string()),
            config = xml_text(&format!("\"{}\"", config_path().display())),
        );
        let xml_path = dir.join(format!("{NAME}-service.xml"));
        std::fs::write(&xml_path, xml).with_context(|| format!("cannot write {}", xml_path.display()))?;
        let bin = format!("\"{}\"", wrapper().display());
        must(
            "sc.exe",
            &["create", NAME, "binPath=", &bin, "start=", "auto", "obj=", r"NT AUTHORITY\LocalService", "password=", "", "DisplayName=", DISPLAY],
        )?;
        must("sc.exe", &["description", NAME, "Cast Relay: receives YouTube casts and plays them on a DLNA device."])?;
        must("sc.exe", &["failure", NAME, "reset=", "86400", "actions=", "restart/10000/restart/10000/restart/60000"])?;
        // the user may query, start and stop it: an ACE added before the
        // audit part of its security descriptor
        let out = command("sc.exe", &["sdshow", NAME])?;
        let sd = String::from_utf8_lossy(&out.stdout).lines().map(str::trim).find(|l| l.starts_with("D:")).unwrap_or("").to_string();
        if !sd.is_empty() {
            let ace = format!("(A;;CCLCSWRPWPLORC;;;{sid})");
            let sd = match sd.find("S:") {
                Some(i) => format!("{}{ace}{}", &sd[..i], &sd[i..]),
                None => format!("{sd}{ace}"),
            };
            must("sc.exe", &["sdset", NAME, &sd])?;
        }
        // the firewall lets in private networks and the one the computer
        // is on (a public one, maybe), from the local subnet only; the
        // window changes that
        let here = super::firewall().map(|f| f.current).unwrap_or(0);
        set_firewall(PRIVATE | here)?;
        must("sc.exe", &["start", NAME])?;
        wait_for(State::Running)
    }

    /// Stops and removes the service and its firewall rule, as an
    /// administrator; its folder stays (the config, state.json, the log).
    fn uninstall() -> Result<()> {
        stop_if_running()?;
        must("sc.exe", &["delete", NAME])?;
        let _ = command("netsh.exe", &["advfirewall", "firewall", "delete", "rule", &format!("name={DISPLAY}")]);
        // gone once nothing has it open
        let start = Instant::now();
        while super::state()? != State::NotInstalled && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(300));
        }
        Ok(())
    }

    fn stop_if_running() -> Result<()> {
        match super::state()? {
            State::Running | State::Starting => {
                must("sc.exe", &["stop", NAME])?;
                wait_for(State::Stopped)
            }
            State::Stopping => wait_for(State::Stopped),
            _ => Ok(()),
        }
    }

    /// Starts, stops or restarts it; false when this user may not.
    fn control(action: &str) -> Result<bool> {
        let sc = |verb: &str| -> Result<bool> {
            let out = command("sc.exe", &[verb, NAME])?;
            match out.status.code() {
                Some(0) => Ok(true),
                Some(5) => Ok(false), // access denied
                Some(1062) if verb == "stop" => Ok(true), // not running
                Some(1056) if verb == "start" => Ok(true), // already running
                _ => bail!("sc {verb}: {}", String::from_utf8_lossy(&out.stdout).trim()),
            }
        };
        if matches!(action, "stop" | "restart") {
            if !sc("stop")? {
                return Ok(false);
            }
            wait_for(State::Stopped)?;
        }
        if matches!(action, "start" | "restart") {
            if !sc("start")? {
                return Ok(false);
            }
            wait_for(State::Running)?;
        }
        Ok(true)
    }

    /// This program again as an administrator (Windows asks), for the
    /// action; its error comes back through a file.
    fn run_elevated(action: &str, sid: &str, from: Option<&Path>, value: Option<&str>) -> Result<()> {
        let exe = std::env::current_exe().context("cannot find cast-relay.exe")?;
        let error_file = std::env::temp_dir().join(format!("{NAME}-{}.err", std::process::id()));
        let _ = std::fs::remove_file(&error_file);
        let quote = |s: &str| format!("\"{s}\"");
        let mut args = vec!["service".to_string(), action.to_string()];
        if let Some(v) = value {
            args.push(v.to_string());
        }
        args.extend(["--user-sid".into(), sid.into()]);
        args.extend(["--error-file".into(), quote(&error_file.display().to_string())]);
        if let Some(from) = from {
            args.extend(["--from".into(), quote(&from.display().to_string())]);
        }
        let ps = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let script = format!(
            "$p = Start-Process -FilePath {} -ArgumentList {} -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
            ps(&exe.display().to_string()),
            ps(&args.join(" "))
        );
        let out = command("powershell.exe", &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])?;
        let err = std::fs::read_to_string(&error_file).unwrap_or_default();
        let _ = std::fs::remove_file(&error_file);
        if out.status.success() {
            return Ok(());
        }
        if !err.trim().is_empty() {
            bail!("{}", err.trim());
        }
        let ps_err = String::from_utf8_lossy(&out.stderr);
        if ps_err.contains("canceled") || ps_err.contains("zrušil") || ps_err.contains("cancelled") {
            bail!("cancelled");
        }
        bail!("could not run as an administrator: {}", ps_err.trim())
    }

    /// The action: install, uninstall, start, stop, restart, status. Not as
    /// an administrator, those that need it run this program again as one.
    pub fn run(action: &str, value: Option<&str>, elevated: Elevated) -> Result<()> {
        let result = (|| -> Result<()> {
            match action {
                "status" => {
                    println!("{}", super::state()?);
                    Ok(())
                }
                "install" | "uninstall" => {
                    let from = elevated.from.clone().or_else(|| Some(crate::config::dir()));
                    if !is_admin() {
                        return run_elevated(action, &user_sid()?, from.as_deref(), None);
                    }
                    let sid = match &elevated.user_sid {
                        Some(s) => s.clone(),
                        None => user_sid()?,
                    };
                    if action == "install" { install(&sid, from.as_deref()) } else { uninstall() }
                }
                "firewall" => {
                    let profiles = parse_profiles(value.unwrap_or(""));
                    if value.is_none_or(|v| profiles == 0 && !v.trim().eq_ignore_ascii_case("none")) {
                        bail!("firewall: the networks to let Cast Relay in on: private, public, domain (comma-separated), or none");
                    }
                    if !is_admin() {
                        let names = profile_names(profiles).join(",");
                        let value = if names.is_empty() { "none" } else { names.as_str() };
                        return run_elevated(action, &user_sid()?, None, Some(value));
                    }
                    set_firewall(profiles)
                }
                "start" | "stop" | "restart" => {
                    if super::state()? == State::NotInstalled {
                        bail!("the service is not installed");
                    }
                    if control(action)? {
                        return Ok(());
                    }
                    if is_admin() {
                        bail!("access denied");
                    }
                    run_elevated(action, &user_sid()?, None, None)
                }
                _ => bail!("unknown action {action:?}: install, uninstall, start, stop, restart, status or firewall"),
            }
        })();
        if let (Err(e), Some(f)) = (&result, &elevated.error_file) {
            let _ = std::fs::write(f, format!("{e:#}"));
        }
        result
    }
}
