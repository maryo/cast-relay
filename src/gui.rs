//! Windows GUI (WinUI 3 through windows-reactor, as Episodist's): the
//! service (its state, install, start, stop), the settings and the log.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows_reactor::*;

use crate::config::Config;
use crate::service::{self, State};

// ------------------------------------------------------------------ language

static CZECH: AtomicBool = AtomicBool::new(false);

/// The window's language: "cs", "en", else as Windows is set (Czech for
/// Czech, English for everything else).
fn set_language(language: &str) {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    let czech = match language.trim() {
        "cs" => true,
        "en" => false,
        // LANG_CZECH = 0x05
        _ => (unsafe { GetUserDefaultUILanguage() } & 0x3ff) == 0x05,
    };
    CZECH.store(czech, Ordering::Relaxed);
}

/// The languages to pick: as Windows is set, Czech, English.
const UI_LANGUAGES: [&str; 3] = ["", "cs", "en"];

/// Czech or English text, by the language set.
fn tr(cs: &'static str, en: &'static str) -> &'static str {
    if CZECH.load(Ordering::Relaxed) { cs } else { en }
}

/// As Windows is set; for testing the look: CAST_RELAY_THEME=dark|light.
fn theme() -> WindowTheme {
    match std::env::var("CAST_RELAY_THEME").as_deref() {
        Ok("dark") => WindowTheme::Dark,
        Ok("light") => WindowTheme::Light,
        _ => WindowTheme::System,
    }
}

/// Tooltips that wrap (Reactor's own cut a long line off), as Episodist's.
trait WrappedTip: TooltipExt {
    fn tip(self, value: impl AsRef<str>) -> View {
        self.tooltip_with(Tooltip::rich(TextBlock::new().text(value.as_ref()).text_wrapping(TextWrapping::Wrap)))
    }
}

impl<T: TooltipExt> WrappedTip for T {}

/// A check box's text: on the line of the names on the left (WinUI sets it
/// a pixel higher than other controls' text).
fn checkbox_text(text: &str) -> TextBlock {
    TextBlock::new().text(text).margin(Thickness::new(0.0, 1.0, 0.0, 0.0))
}

/// Wraps a tooltip's text at about `width` characters.
fn wrap(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut line = 0;
    for word in text.split(' ') {
        if line > 0 && line + 1 + word.chars().count() > width {
            out.push('\n');
            line = 0;
        } else if line > 0 {
            out.push(' ');
            line += 1;
        }
        out.push_str(word);
        line += word.chars().count();
    }
    out
}

/// The program's icon, its image of the size (PNG).
const ICON: &[u8] = include_bytes!("../package/cast-relay.ico");

fn icon_png(size: u8) -> Option<&'static [u8]> {
    let count = u16::from_le_bytes([ICON[4], ICON[5]]) as usize;
    (0..count).find_map(|i| {
        let at = 6 + 16 * i;
        let field = |o: usize| u32::from_le_bytes([ICON[at + o], ICON[at + o + 1], ICON[at + o + 2], ICON[at + o + 3]]) as usize;
        (ICON[at] == size).then(|| &ICON[field(12)..field(12) + field(8)])
    })
}

// ------------------------------------------------------------------ entry point

#[derive(Clone, PartialEq)]
pub struct Input {
    /// --config: the settings to edit instead of the service's or the user's.
    config: Option<PathBuf>,
}

pub fn run(config: Option<PathBuf>) -> anyhow::Result<()> {
    hide_console();
    set_language("");
    let (w, h) = window_size(800.0, 760.0);
    let policy = WindowPolicy::new().client_size(w, h).minimum_client_size(560.0, 420.0);
    App::run_component_with_policy::<MainWindow>(Input { config }, policy)
        .map_err(|e| anyhow::anyhow!("cannot open the window: {e}"))
}

/// The window's size: all of it shown, within the screen's work area (its
/// size without the taskbar, less the title bar and some room).
fn window_size(width: f64, height: f64) -> (f64, f64) {
    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, value: *mut Rect, ini: u32) -> i32;
        fn GetDpiForSystem() -> u32;
    }
    let mut r = Rect::default();
    // SPI_GETWORKAREA
    if unsafe { SystemParametersInfoW(0x30, 0, &mut r, 0) } == 0 {
        return (width, height.min(700.0));
    }
    let scale = f64::from(unsafe { GetDpiForSystem() }.max(96)) / 96.0;
    let (aw, ah) = (f64::from(r.right - r.left) / scale, f64::from(r.bottom - r.top) / scale);
    (width.min(aw - 40.0), height.min(ah - 80.0))
}

/// Started from Explorer or by a double click, the console window would
/// stay open behind ours.
fn hide_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
        fn FreeConsole() -> i32;
    }
    let mut pids = [0u32; 4];
    // only this process on the console: nobody started us from a terminal
    if unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) } == 1 {
        unsafe { FreeConsole() };
    }
}

/// The settings the window edits: --config's, else the service's when it is
/// installed (it runs with them), else the user's.
fn config_path(input: &Input, state: Option<State>) -> PathBuf {
    match (&input.config, state) {
        (Some(c), _) => c.clone(),
        (None, Some(s)) if s != State::NotInstalled => service::config_path(),
        _ => Config::default_path(),
    }
}

// ------------------------------------------------------------------ the window

/// Heights offered for the picture and the source.
const HEIGHTS: [u32; 4] = [720, 1080, 1440, 2160];
/// Containers offered, as config.json has them.
const CONTAINERS: [&str; 2] = ["matroska", "mpegts"];
const VIDEO_CODECS: [&str; 2] = ["h264", "hevc"];
const AUDIO_CODECS: [&str; 2] = ["ac3", "aac"];
/// The stream's rate at most, Mbit/s (0: as the video needs).
const MAX_RATES: [u32; 4] = [0, 25, 15, 8];

/// Languages offered: the Unicode CLDR's names (see languages).
use crate::languages::LANGUAGES;

/// A language's name, its code when not offered.
fn language_name(code: &str) -> String {
    let p = crate::subtitles::primary(code);
    LANGUAGES.iter().find(|l| l.0 == p).map(|l| tr(l.1, l.2).to_string()).unwrap_or_else(|| code.to_string())
}

/// Which list of languages.
#[derive(Clone, Copy, PartialEq)]
enum Which {
    Audio,
    Subtitles,
}

/// What a check of ffmpeg found: its version and where it is, or why not.
#[derive(Clone)]
enum FfmpegCheck {
    Checking,
    Found(String),
    Missing(String),
}


/// Runs ffmpeg -version: its first line and its path.
/// Whether yt-dlp runs (the one found as the service finds it).
fn check_ytdlp() -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new(crate::tools::ytdlp())
        .arg("--version")
        .creation_flags(0x0800_0000)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn check_ffmpeg(program: &str) -> FfmpegCheck {
    use std::os::windows::process::CommandExt;
    // the one run: beside this program first (see tools)
    let resolved = crate::tools::ffmpeg(program);
    let program = resolved.to_string_lossy().to_string();
    let program = program.as_str();
    let out = std::process::Command::new(program).arg("-version").creation_flags(0x0800_0000).output();
    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            let first = text.lines().next().unwrap_or("ffmpeg");
            // "ffmpeg version 7.1.1-full_build-www.gyan.dev Copyright …" or a
            // nightly "N-118023-g6b2a…": the version, a builder's suffix off
            let version = first.split_whitespace().nth(2).unwrap_or("").trim_end_matches("-www.gyan.dev").trim_end_matches("-full_build").trim_end_matches("-essentials_build");
            let path = if resolved.is_absolute() { Some(program.to_string()) } else { None };
            let path = path.or_else(|| std::process::Command::new("where.exe")
                .arg(program)
                .creation_flags(0x0800_0000)
                .output()
                .ok()
                .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().next().map(|l| l.trim().to_string()))
                .filter(|p| !p.is_empty()))
                .unwrap_or_else(|| program.to_string());
            FfmpegCheck::Found(format!("FFmpeg {version} ({path})"))
        }
        Ok(_) => FfmpegCheck::Missing(tr("ffmpeg skončil s chybou", "ffmpeg failed").to_string()),
        Err(_) => FfmpegCheck::Missing(tr("Nenalezen", "Not found").to_string()),
    }
}

/// This thread's visible window: ours (a dialog's owner).
fn own_window() -> windows::Win32::Foundation::HWND {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, IsWindowVisible};
    unsafe extern "system" fn first_visible(hwnd: HWND, found: LPARAM) -> windows::core::BOOL {
        if unsafe { IsWindowVisible(hwnd) }.as_bool() {
            unsafe { *(found.0 as *mut HWND) = hwnd };
            return false.into();
        }
        true.into()
    }
    let mut owner = HWND::default();
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(first_visible), LPARAM(&mut owner as *mut HWND as isize));
    }
    owner
}

/// Settings changed and not saved: closing asks first (the window's own
/// close is held back, the window asks; see watch_closing).
static UNSAVED: AtomicBool = AtomicBool::new(false);
/// Closing let through (asked, or nothing to ask).
static MAY_CLOSE: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The window's messages, for the hook on closing (on the UI thread).
    static ASK_CLOSE: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

/// Windows' WM_CLOSE held back while settings are unsaved: the window asks
/// whether to save them (windows-reactor has no closing event of its own).
fn watch_closing(ask: Box<dyn Fn()>) {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::WM_CLOSE;
    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _: usize, _: usize) -> LRESULT {
        if msg == WM_CLOSE && UNSAVED.load(Ordering::Relaxed) && !MAY_CLOSE.load(Ordering::Relaxed) {
            ASK_CLOSE.with(|a| {
                if let Some(ask) = a.borrow().as_ref() {
                    ask();
                }
            });
            return LRESULT(0);
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }
    ASK_CLOSE.with(|a| *a.borrow_mut() = Some(ask));
    let hwnd = own_window();
    if !hwnd.is_invalid() {
        unsafe {
            let _ = SetWindowSubclass(hwnd, Some(proc), 1, 0);
        }
        set_window_icon(hwnd);
    }
}

/// The window's own icons, the program's (its resource 1): Alt+Tab shows
/// the window's, which a WinUI window doesn't set (the taskbar and Explorer
/// take the program's).
fn set_window_icon(hwnd: windows::Win32::Foundation::HWND) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, SM_CXICON, SM_CXSMICON,
        SM_CYICON, SM_CYSMICON, WM_SETICON,
    };
    unsafe {
        let Ok(module) = GetModuleHandleW(PCWSTR::null()) else { return };
        for (which, cx, cy) in [(ICON_BIG, SM_CXICON, SM_CYICON), (ICON_SMALL, SM_CXSMICON, SM_CYSMICON)] {
            let icon = LoadImageW(Some(module.into()), PCWSTR(1 as *const u16), IMAGE_ICON, GetSystemMetrics(cx), GetSystemMetrics(cy), LR_DEFAULTCOLOR);
            if let Ok(icon) = icon {
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(icon.0 as isize)));
            }
        }
    }
}

/// A choice box while its choices are still being found: as it looks,
/// greyed, a ring in place of its arrow.
fn busy_box(shown: String) -> View {
    Border::new()
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(4.0)
        .background(ThemeBrush::CardBackground)
        .min_height(32.0)
        .padding(Thickness::new(11.0, 0.0, 11.0, 0.0))
        .content(Grid::new().columns([GridLength::STAR, GridLength::Auto]).children((
            TextBlock::new().text(shown).opacity(0.6).vertical_alignment(VerticalAlignment::Center).text_trimming(TextTrimming::CharacterEllipsis),
            ProgressRing::new().grid_column(1).is_active(true).width(16.0).height(16.0).vertical_alignment(VerticalAlignment::Center),
        )))
        .into()
}

/// The system's dialog to pick ffmpeg.exe; None when cancelled.
fn pick_program(title: &str, start: Option<&std::path::Path>) -> Option<PathBuf> {
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH};
    use windows::core::{HSTRING, PCWSTR};
    let owner = own_window();
    let run = || -> windows::core::Result<Option<PathBuf>> {
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetTitle(&HSTRING::from(title))?;
            let (name, spec) = (HSTRING::from(tr("Programy", "Programs")), HSTRING::from("*.exe"));
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }])?;
            if let Some(dir) = start {
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(dir.as_os_str()), None) {
                    let _ = dialog.SetFolder(&item);
                }
            }
            if dialog.Show(Some(owner)).is_err() {
                return Ok(None);
            }
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(name.to_string().unwrap_or_default());
            CoTaskMemFree(Some(name.0 as *const _));
            Ok(Some(path))
        }
    };
    run().ok().flatten()
}

/// The width of the buttons on the right (Uninstall, Firewall…, Look again,
/// Browse…): one right edge, one width.
const RIGHT_BUTTON: f64 = 120.0;
/// The room inside the strips; the settings' right edge as theirs (the
/// buttons end on one line).
const STRIP_PADDING: f64 = 8.0;

/// The width of the short choices (resolutions, the log, the networks).
const SHORT_CHOICE: f64 = 260.0;

/// The log's last lines shown.
const LOG_LINES: usize = 400;

/// A device found on the network: its name and address.
#[derive(Clone)]
struct Device {
    label: String,
    ip: String,
    /// Its UDN ("uuid:…"): it, not the address, is kept (an address may
    /// change).
    udn: String,
}

enum Msg {
    Tab(String),
    Poll,
    State(Result<State, String>),
    Log(String),
    Service(&'static str),
    ServiceDone(Result<(), String>),
    Search,
    Devices(Vec<Device>),
    MaxHeight(Option<usize>),
    SourceHeight(Option<usize>),
    OriginalAudio(bool),
    LanguageTyped(Which, String),
    /// Clicked into (true) or left: nothing typed, the likely languages
    /// offered while in it.
    LanguageFocus(Which, bool),
    LanguageChosen(Which, String),
    /// A language's chip pressed (dragging starts), another entered while
    /// so (it takes that place), the button let go.
    ChipPressed(Which, usize),
    ChipEntered(Which, usize, bool),
    DragEnd,
    Width(f64, f64),
    OpenLog,
    RemoveLanguage(Which, String),
    AutomaticSubtitles(bool),
    Container(Option<usize>),
    VideoCodec(Option<usize>),
    AudioCodec(Option<usize>),
    VideoEncoder(Option<usize>),
    MaxRate(Option<usize>),
    Label(String),
    BurnIn(bool),
    VolumeControl(bool),
    Port(String),
    Ffmpeg(String),
    FfmpegBrowse,
    FfmpegCheckNow(u32),
    FfmpegChecked(u32, FfmpegCheck),
    /// ffmpeg missing: downloaded (its progress shown), or picked.
    FfmpegDownload,
    YtdlpDownload,
    YtdlpDownloaded(Result<(), String>),
    YtdlpChecked(bool),
    Cards(Vec<crate::gpu::Card>),
    FfmpegTick,
    FfmpegDownloaded(Result<(), String>),
    FfmpegPick,
    LogLevel(Option<usize>),
    Language(Option<usize>),
    Save,
    Saved(Result<(), String>),
    Revert,
    /// Closing with settings unsaved: asked; answered.
    CloseAsked,
    CloseAnswered(ContentDialogResult),
    FirewallState(Result<service::Firewall, String>),
    /// The networks the computer is on: routers, names.
    Networks(Vec<(String, String)>),
    NetworkMode(Option<usize>),
    DevicesMode(Option<usize>),
    AddDevice(String),
    RemoveDevice(String),
    AddNetwork(String, String),
    RemoveNetwork(String),
    FirewallOpen,
    FirewallToggle(u8, bool),
    FirewallClosed(ContentDialogResult),
    FirewallDone(Result<(), String>),
    CloseError,
}

struct MainWindow {
    state: Option<State>,
    /// What the service is being asked to do (install, start, …).
    busy: Option<&'static str>,
    service_task: Option<ComponentTask>,
    poll: Option<ComponentTimer>,
    poll_task: Option<ComponentTask>,
    error: Option<String>,
    tab: usize,
    log: String,
    /// The settings file and what it has; the form's values.
    path: PathBuf,
    saved: Config,
    config: Config,
    audio_languages: Vec<String>,
    subtitle_languages: Vec<String>,
    /// What is typed to add a language, audio's and subtitles'.
    language_typed: [String; 2],
    /// The language box clicked into (nothing typed: the likely ones
    /// offered), until one is chosen or it is left.
    language_focus: [bool; 2],
    /// A language's chip being dragged: its list and place.
    dragging: Option<(Which, usize)>,
    /// The window's size (the chips wrap by its width; the log shows the
    /// lines its height has room for).
    width: f64,
    height: f64,
    port: String,
    devices: Vec<Device>,
    search_task: Option<ComponentTask>,
    /// ffmpeg's check: the field's edit it is for (checked a moment after
    /// typing stops), what it found.
    ffmpeg_edit: u32,
    ffmpeg_check: FfmpegCheck,
    ffmpeg_timer: Option<ComponentTimer>,
    ffmpeg_task: Option<ComponentTask>,
    /// ffmpeg being downloaded: bytes done and in all.
    ffmpeg_download: Option<std::sync::Arc<(std::sync::atomic::AtomicU64, std::sync::atomic::AtomicU64)>>,
    ffmpeg_download_task: Option<ComponentTask>,
    ffmpeg_tick: Option<ComponentTimer>,
    /// Whether yt-dlp runs (None: not known yet); its download as ffmpeg's.
    ytdlp_ok: Option<bool>,
    ytdlp_task: Option<ComponentTask>,
    /// The graphics cards that convert (None: still being tried).
    cards: Option<Vec<crate::gpu::Card>>,
    cards_task: Option<ComponentTask>,
    ytdlp_download: Option<std::sync::Arc<(std::sync::atomic::AtomicU64, std::sync::atomic::AtomicU64)>>,
    ytdlp_download_task: Option<ComponentTask>,
    /// What the firewall does to Cast Relay (None: being found out); the
    /// networks picked while its dialog is open.
    firewall: Option<Result<service::Firewall, String>>,
    firewall_task: Option<ComponentTask>,
    firewall_dialog: Option<u8>,
    firewall_busy: bool,
    /// The networks the computer is on (routers and Windows' names); None
    /// while being found out.
    networks: Option<Vec<(String, String)>>,
    networks_task: Option<ComponentTask>,
    /// The hook on closing set (once the window is up); asking whether to
    /// save; closing once saved.
    watching_close: bool,
    /// Settings saved while the service runs: it takes them when restarted.
    restart_pending: bool,
    asking_close: bool,
    close_after_save: bool,
}

/// The languages likeliest wanted: Windows's, then English.
fn likely_languages() -> Vec<&'static str> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultLocaleName(name: *mut u16, len: i32) -> i32;
    }
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    let own = String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize]);
    let own = crate::subtitles::primary(&own).to_string();
    let mut v: Vec<&'static str> = LANGUAGES.iter().filter(|l| l.0 == own).map(|l| l.0).collect();
    if !v.contains(&"en") {
        v.push("en");
    }
    v
}

/// The languages offered that aren't in the list whose names have the
/// text typed (in the window's language; the first ten: those starting so,
/// Windows's and English first). Nothing typed: the likely ones while the
/// box is clicked into.
fn suggestions(list: &[String], typed: &str, focused: bool) -> Vec<String> {
    let fold = |t: &str| deunicode::deunicode(t).to_lowercase();
    let typed = fold(typed.trim());
    let likely = likely_languages();
    let not_in = |code: &str| !list.iter().any(|c| crate::subtitles::primary(c) == code);
    if typed.is_empty() {
        if !focused {
            return Vec::new();
        }
        return likely.iter().filter(|c| not_in(c)).filter_map(|c| LANGUAGES.iter().find(|l| l.0 == *c)).map(|l| tr(l.1, l.2).to_string()).collect();
    }
    let mut found: Vec<(&str, String)> = LANGUAGES
        .iter()
        .filter(|l| not_in(l.0))
        .map(|l| (l.0, tr(l.1, l.2).to_string()))
        .filter(|(_, n)| fold(n).contains(&typed))
        .collect();
    found.sort_by_key(|(c, n)| (!fold(n).starts_with(&typed), !likely.contains(c), fold(n)));
    found.truncate(10);
    found.into_iter().map(|(_, n)| n).collect()
}

/// The code of a language named so (in either language).
fn language_code(name: &str) -> Option<&'static str> {
    LANGUAGES.iter().find(|l| l.1 == name || l.2 == name).map(|l| l.0)
}

impl MainWindow {
    fn load(&mut self, path: PathBuf) {
        let config = Config::load(&path).unwrap_or_else(|e| {
            self.error = Some(format!("{e:#}"));
            Config::default()
        });
        set_language(&config.language);
        self.audio_languages = config.preferred_audio_languages.clone();
        self.subtitle_languages = config.preferred_subtitle_languages.clone();
        self.port = config.port.to_string();
        self.saved = config.clone();
        self.config = config;
        self.path = path;
    }

    /// The form as a config; None while the port is not a number.
    fn edited(&self) -> Option<Config> {
        let mut c = self.config.clone();
        c.preferred_audio_languages = self.audio_languages.clone();
        c.preferred_subtitle_languages = self.subtitle_languages.clone();
        c.port = self.port.trim().parse().ok().filter(|p| *p > 0)?;
        Some(c)
    }

    fn changed(&self) -> bool {
        self.edited().is_some_and(|c| c != self.saved)
    }

    fn poll_now(&mut self, context: &ComponentContext<Self>) {
        let want_log = self.tab == 2;
        let log_path = service::log_path();
        self.poll_task = Some(context.spawn_background(move |_| {
            if want_log {
                return Msg::Log(read_log(&log_path));
            }
            Msg::State(service::state().map_err(|e| format!("{e:#}")))
        }));
        self.poll = Some(context.set_timeout(Duration::from_secs(2), Msg::Poll));
    }

    fn check_firewall(&mut self, context: &ComponentContext<Self>) {
        self.firewall_task = Some(context.spawn_background(|_| {
            // for testing the look: CAST_RELAY_FIREWALL=blocked
            if std::env::var("CAST_RELAY_FIREWALL").as_deref() == Ok("blocked") {
                return Msg::FirewallState(Ok(service::Firewall { current: service::PUBLIC, enabled: 7, allowed: service::PRIVATE, blocked: 0 }));
            }
            Msg::FirewallState(service::firewall().map_err(|e| format!("{e:#}")))
        }));
    }

    fn set_firewall(&mut self, profiles: u8, context: &ComponentContext<Self>) {
        self.firewall_busy = true;
        let names = service::profile_names(profiles).join(",");
        let value = if names.is_empty() { "none".to_string() } else { names };
        self.firewall_task = Some(context.spawn_background(move |_| {
            Msg::FirewallDone(service::run("firewall", Some(&value), service::Elevated::default()).map_err(|e| format!("{e:#}")))
        }));
    }

    fn search(&mut self, context: &ComponentContext<Self>) {
        // the set device asked directly too: a search to all may go out on
        // another network (a VPN's)
        let set: Option<std::net::IpAddr> = self.config.device.trim().parse().ok();
        self.search_task = Some(context.spawn_background(move |_| {
            let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
            // to all and to the set one at once; then every description at once
            let (mut locations, direct) = std::thread::scope(|scope| {
                let direct = set.map(|ip| scope.spawn(move || crate::renderer::search(Some(ip), Duration::from_millis(1500)).unwrap_or_default()));
                let all = crate::renderer::search(None, Duration::from_secs(2)).unwrap_or_default();
                (all, direct.map(|d| d.join().unwrap_or_default()).unwrap_or_default())
            });
            locations.extend(direct);
            let fetched: Vec<crate::renderer::Renderer> = std::thread::scope(|scope| {
                let jobs: Vec<_> = locations.iter().map(|l| scope.spawn(|| crate::renderer::Renderer::fetch(&agent, l).ok())).collect();
                jobs.into_iter().filter_map(|j| j.join().ok().flatten()).collect()
            });
            let mut found: Vec<Device> = Vec::new();
            for r in fetched {
                let ip = r.ip().map(|i| i.to_string()).unwrap_or_default();
                if !found.iter().any(|d| d.udn == r.udn) {
                    found.push(Device { label: format!("{} ({ip})", r.friendly_name), ip, udn: r.udn.clone() });
                }
            }
            found.sort_by(|a, b| a.label.cmp(&b.label));
            Msg::Devices(found)
        }));
    }
}

/// The log's last lines.
fn read_log(path: &std::path::Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(128 * 1024)));
    let mut bytes = Vec::new();
    let _ = f.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).replace('\r', "");
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(LOG_LINES)..].join("\n")
}

impl Component for MainWindow {
    type Input = Input;
    type Message = Msg;

    fn create(input: &Input, context: &ComponentContext<Self>) -> Self {
        let mut me = MainWindow {
            state: None,
            busy: None,
            service_task: None,
            poll: None,
            poll_task: None,
            error: None,
            tab: 0,
            log: String::new(),
            path: PathBuf::new(),
            saved: Config::default(),
            config: Config::default(),
            audio_languages: Vec::new(),
            subtitle_languages: Vec::new(),
            language_typed: [String::new(), String::new()],
            language_focus: [false, false],
            dragging: None,
            width: 800.0,
            height: 760.0,
            port: String::new(),
            devices: Vec::new(),
            search_task: None,
            ffmpeg_edit: 0,
            ffmpeg_check: FfmpegCheck::Checking,
            ffmpeg_timer: None,
            ffmpeg_task: None,
            ffmpeg_download: None,
            ffmpeg_download_task: None,
            ffmpeg_tick: None,
            ytdlp_ok: None,
            ytdlp_task: None,
            cards: None,
            cards_task: None,
            ytdlp_download: None,
            ytdlp_download_task: None,
            firewall: None,
            firewall_task: None,
            firewall_dialog: None,
            firewall_busy: false,
            networks: None,
            networks_task: None,
            watching_close: false,
            restart_pending: false,
            asking_close: false,
            close_after_save: false,
        };
        // the service's state first: it says which settings to edit
        let state = service::state().ok();
        me.state = state;
        me.load(config_path(input, state));
        me.poll_now(context);
        me.search(context);
        me.update(Msg::FfmpegCheckNow(0), context);
        me.ytdlp_task = Some(context.spawn_background(|_| Msg::YtdlpChecked(check_ytdlp())));
        let ffmpeg = crate::tools::ffmpeg(&me.config.ffmpeg);
        // for testing the look: CAST_RELAY_CARDS=trying (never done)
        if std::env::var("CAST_RELAY_CARDS").as_deref() != Ok("trying") {
            me.cards_task = Some(context.spawn_background(move |_| Msg::Cards(crate::gpu::cards(&ffmpeg))));
        }
        me.check_firewall(context);
        // for testing the look: CAST_RELAY_FFMPEG=downloading
        if std::env::var("CAST_RELAY_FFMPEG").as_deref() == Ok("downloading") {
            me.ffmpeg_download = Some(std::sync::Arc::new((std::sync::atomic::AtomicU64::new(41_800_000), std::sync::atomic::AtomicU64::new(92_952_805))));
        }
        me.networks_task = Some(context.spawn_background(|_| Msg::Networks(crate::netid::named())));
        me
    }

    fn update(&mut self, message: Msg, context: &ComponentContext<Self>) {
        match message {
            Msg::Tab(t) => {
                self.tab = if t == tr("Log", "Log") {
                    2
                } else if t == tr("Pokročilé", "Advanced") {
                    1
                } else {
                    0
                };
                self.poll_now(context);
            }
            Msg::Poll => self.poll_now(context),
            Msg::State(Ok(s)) => {
                // for testing the look: CAST_RELAY_SERVICE=stopped
                let s = if std::env::var("CAST_RELAY_SERVICE").as_deref() == Ok("stopped") { State::Stopped } else { s };
                let installed_now = self.state == Some(State::NotInstalled) && s != State::NotInstalled;
                self.state = Some(s);
                // installed: from now on the service's settings (the user's copied there)
                if installed_now && !self.changed() {
                    self.load(config_path(context.input(), Some(s)));
                }
            }
            Msg::State(Err(_)) => self.state = None,
            Msg::Log(l) => {
                self.log = l;
                // the state too, now and then: the bar shows it on every tab
                self.poll_task = Some(context.spawn_background(|_| Msg::State(service::state().map_err(|e| format!("{e:#}")))));
            }
            Msg::Service(action) => {
                self.busy = Some(action);
                self.error = None;
                self.service_task = Some(context.spawn_background(move |_| {
                    Msg::ServiceDone(service::run(action, None, service::Elevated::default()).map_err(|e| format!("{e:#}")))
                }));
            }
            Msg::ServiceDone(result) => {
                let action = self.busy.take();
                // restarted (or stopped and started): it has the settings saved
                if result.is_ok() && matches!(action, Some("restart" | "stop" | "start" | "install" | "uninstall")) {
                    self.restart_pending = false;
                }
                if let Err(e) = result {
                    if e != "cancelled" {
                        self.error = Some(e);
                    }
                }
                let state = service::state().ok();
                self.state = state;
                if matches!(action, Some("install" | "uninstall")) {
                    if !self.changed() {
                        self.load(config_path(context.input(), state));
                    }
                    self.check_firewall(context);
                }
            }
            // the list kept while looking again (a ring in it says so)
            Msg::Search => self.search(context),
            Msg::Devices(d) => {
                self.devices = d;
                self.search_task = None;
                // a device set by its address (older settings): by its UDN
                // from now on (saved with the rest)
                // (not a change to save on its own: it goes with the next)
                if let Some(found) = self.devices.iter().find(|d| d.ip == self.config.device.trim() && !d.udn.is_empty()) {
                    if self.saved.device == self.config.device {
                        self.saved.device = found.udn.clone();
                    }
                    self.config.device = found.udn.clone();
                }
            }
            Msg::Networks(n) => self.networks = Some(n),
            Msg::DevicesMode(Some(0)) => self.config.devices = None,
            Msg::DevicesMode(Some(_)) => {
                if self.config.devices.is_none() {
                    self.config.devices = Some(Vec::new());
                }
            }
            Msg::DevicesMode(None) => {}
            Msg::AddDevice(udn) => {
                let list = self.config.devices.get_or_insert_with(Vec::new);
                if !list.iter().any(|d| d.eq_ignore_ascii_case(&udn)) {
                    list.push(udn);
                }
            }
            Msg::RemoveDevice(udn) => {
                if let Some(list) = self.config.devices.as_mut() {
                    list.retain(|d| !d.eq_ignore_ascii_case(&udn));
                }
            }
            Msg::NetworkMode(Some(0)) => self.config.allowed_networks = None,
            Msg::NetworkMode(Some(_)) => {
                // none ticked: the window says it serves nowhere then
                if self.config.allowed_networks.is_none() {
                    self.config.allowed_networks = Some(Vec::new());
                }
            }
            Msg::NetworkMode(None) => {}
            Msg::AddNetwork(router, name) => {
                let list = self.config.allowed_networks.get_or_insert_with(Vec::new);
                if !list.iter().any(|n| n.router == router) {
                    list.push(crate::config::AllowedNetwork { router, name });
                }
            }
            Msg::RemoveNetwork(router) => {
                if let Some(list) = self.config.allowed_networks.as_mut() {
                    list.retain(|n| n.router != router);
                }
            }
            Msg::MaxHeight(i) => {
                if let Some(h) = i.and_then(|i| HEIGHTS.get(i)) {
                    self.config.max_height = *h;
                }
            }
            Msg::SourceHeight(i) => {
                if let Some(h) = i.and_then(|i| HEIGHTS.get(i)) {
                    self.config.source_height = *h;
                }
            }
            Msg::OriginalAudio(v) => self.config.prefer_original_audio = v,
            Msg::LanguageTyped(which, t) => self.language_typed[which as usize] = t,
            Msg::LanguageFocus(which, f) => self.language_focus[which as usize] = f,
            Msg::LanguageChosen(which, name) => {
                let list = if which == Which::Audio { &mut self.audio_languages } else { &mut self.subtitle_languages };
                if let Some(code) = language_code(&name) {
                    if !list.iter().any(|c| crate::subtitles::primary(c) == code) {
                        list.push(code.to_string());
                    }
                }
                self.language_typed[which as usize].clear();
                // (not offered again at once: the list would open again)
                self.language_focus[which as usize] = false;
            }
            Msg::ChipPressed(which, i) => self.dragging = Some((which, i)),
            Msg::ChipEntered(which, j, pressed) => match self.dragging {
                // still pressed over another chip of its list: moved there
                Some((w, i)) if w == which && pressed && i != j => {
                    let list = if which == Which::Audio { &mut self.audio_languages } else { &mut self.subtitle_languages };
                    if i < list.len() && j < list.len() {
                        let code = list.remove(i);
                        list.insert(j, code);
                        self.dragging = Some((which, j));
                    }
                }
                Some(_) if !pressed => self.dragging = None,
                _ => {}
            },
            Msg::DragEnd => self.dragging = None,
            Msg::OpenLog => {
                use std::os::windows::process::CommandExt;
                // in the app .log files open in (Notepad unless set otherwise)
                let _ = std::process::Command::new("explorer.exe").arg(service::log_path()).creation_flags(0x0800_0000).spawn();
            }
            Msg::Width(w, h) => {
                self.width = w;
                self.height = h;
                // the window is up: closing watched
                if !self.watching_close {
                    self.watching_close = true;
                    let sender = context.sender();
                    watch_closing(Box::new(move || {
                        let _ = sender.send(Msg::CloseAsked);
                    }));
                }
            }
            Msg::Revert => {
                let path = self.path.clone();
                self.load(path);
                self.language_typed = [String::new(), String::new()];
            }
            Msg::CloseAsked => self.asking_close = true,
            Msg::CloseAnswered(answer) => {
                self.asking_close = false;
                match answer {
                    ContentDialogResult::Primary => {
                        self.close_after_save = true;
                        self.update(Msg::Save, context);
                    }
                    ContentDialogResult::Secondary => {
                        MAY_CLOSE.store(true, Ordering::Relaxed);
                        let _ = context.close_window();
                    }
                    _ => {}
                }
            }
            Msg::RemoveLanguage(which, code) => {
                let list = if which == Which::Audio { &mut self.audio_languages } else { &mut self.subtitle_languages };
                list.retain(|c| *c != code);
            }
            Msg::AutomaticSubtitles(v) => self.config.automatic_subtitles = v,
            Msg::Container(i) => {
                if let Some(c) = i.and_then(|i| CONTAINERS.get(i)) {
                    self.config.container = c.to_string();
                }
            }
            Msg::VideoCodec(i) => {
                if let Some(c) = i.and_then(|i| VIDEO_CODECS.get(i)) {
                    self.config.video_codec = c.to_string();
                }
            }
            Msg::AudioCodec(i) => {
                if let Some(c) = i.and_then(|i| AUDIO_CODECS.get(i)) {
                    self.config.audio_codec = c.to_string();
                }
            }
            Msg::Cards(cards) => self.cards = Some(cards),
            Msg::VideoEncoder(i) => {
                if let Some(id) = i.and_then(|i| self.encoder_choices().into_iter().nth(i)).map(|c| c.0) {
                    self.config.video_encoder = id;
                }
            }
            Msg::Label(l) => self.config.label = l.trim().to_string(),
            Msg::MaxRate(i) => {
                if let Some(r) = i.and_then(|i| MAX_RATES.get(i)) {
                    self.config.max_rate_mbps = *r;
                }
            }
            Msg::BurnIn(v) => self.config.burn_in_subtitles = v,
            Msg::VolumeControl(v) => self.config.volume_control = v,
            Msg::Port(p) => self.port = p,
            Msg::Ffmpeg(f) => {
                // empty: the default, looked for in FFmpeg by Cast Relay, then by the PATH
                let f = f.trim().to_string();
                if f != self.config.ffmpeg {
                    self.config.ffmpeg = f;
                    self.ffmpeg_edit += 1;
                    self.ffmpeg_check = FfmpegCheck::Checking;
                    self.ffmpeg_timer = Some(context.set_timeout(Duration::from_millis(700), Msg::FfmpegCheckNow(self.ffmpeg_edit)));
                }
            }
            Msg::FfmpegDownload => {
                let progress = std::sync::Arc::new((std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0)));
                self.ffmpeg_download = Some(progress.clone());
                self.ffmpeg_download_task = Some(context.spawn_background(move |_| {
                    let r = crate::tools::download_ffmpeg(&|done, total| {
                        progress.0.store(done, Ordering::Relaxed);
                        progress.1.store(total, Ordering::Relaxed);
                    });
                    Msg::FfmpegDownloaded(r.map(|_| ()).map_err(|e| format!("{e:#}")))
                }));
                self.ffmpeg_tick = Some(context.set_timeout(Duration::from_millis(400), Msg::FfmpegTick));
            }
            Msg::YtdlpDownload => {
                let progress = std::sync::Arc::new((std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0)));
                self.ytdlp_download = Some(progress.clone());
                self.ytdlp_download_task = Some(context.spawn_background(move |_| {
                    let r = crate::tools::download_ytdlp(&|done, total| {
                        progress.0.store(done, Ordering::Relaxed);
                        progress.1.store(total, Ordering::Relaxed);
                    });
                    Msg::YtdlpDownloaded(r.map(|_| ()).map_err(|e| format!("{e:#}")))
                }));
                self.ffmpeg_tick = Some(context.set_timeout(Duration::from_millis(400), Msg::FfmpegTick));
            }
            Msg::YtdlpDownloaded(r) => {
                self.ytdlp_download = None;
                if let Err(e) = r {
                    self.error = Some(format!("{} {e}", tr("yt-dlp se nepodařilo stáhnout:", "yt-dlp couldn't be downloaded:")));
                }
                self.ytdlp_task = Some(context.spawn_background(|_| Msg::YtdlpChecked(check_ytdlp())));
            }
            // for testing the look: CAST_RELAY_YTDLP=missing
            Msg::YtdlpChecked(ok) => self.ytdlp_ok = Some(ok && std::env::var("CAST_RELAY_YTDLP").as_deref() != Ok("missing")),
            // the progress shown again while downloading
            Msg::FfmpegTick => {
                if self.ffmpeg_download.is_some() || self.ytdlp_download.is_some() {
                    self.ffmpeg_tick = Some(context.set_timeout(Duration::from_millis(400), Msg::FfmpegTick));
                }
            }
            Msg::FfmpegDownloaded(r) => {
                self.ffmpeg_download = None;
                self.ffmpeg_tick = None;
                if let Err(e) = r {
                    self.error = Some(format!("{} {e}", tr("FFmpeg se nepodařilo stáhnout:", "FFmpeg couldn't be downloaded:")));
                }
                self.ffmpeg_edit += 1;
                self.update(Msg::FfmpegCheckNow(self.ffmpeg_edit), context);
            }
            // picked: kept at once (nothing plays without it)
            Msg::FfmpegPick => {
                if let Some(p) = pick_program(tr("Vyberte ffmpeg.exe", "Pick ffmpeg.exe"), None) {
                    self.update(Msg::Ffmpeg(p.display().to_string()), context);
                    self.update(Msg::Save, context);
                }
            }
            Msg::FfmpegBrowse => {
                let current = PathBuf::from(self.config.ffmpeg.trim());
                let start = current.parent().filter(|p| p.is_dir()).map(|p| p.to_path_buf());
                if let Some(p) = pick_program(tr("Vyberte ffmpeg.exe", "Pick ffmpeg.exe"), start.as_deref()) {
                    self.update(Msg::Ffmpeg(p.display().to_string()), context);
                }
            }
            Msg::FfmpegCheckNow(edit) if edit == self.ffmpeg_edit => {
                let program = self.config.ffmpeg.clone();
                self.ffmpeg_task = Some(context.spawn_background(move |_| {
                    Msg::FfmpegChecked(edit, check_ffmpeg(&program))
                }));
            }
            Msg::FfmpegCheckNow(_) => {}
            Msg::FfmpegChecked(edit, check) => {
                if edit == self.ffmpeg_edit {
                    self.ffmpeg_check = check;
                }
            }
            // shown in it at once; kept when saved
            Msg::Language(Some(i)) => {
                if let Some(l) = UI_LANGUAGES.get(i) {
                    self.config.language = l.to_string();
                    set_language(l);
                }
            }
            Msg::Language(None) => {}
            Msg::LogLevel(i) => {
                if let Some(l) = i.and_then(|i| crate::log::LEVELS.get(i)) {
                    self.config.log_level = l.to_string();
                }
            }
            Msg::Save => {
                let Some(c) = self.edited() else { return };
                let path = self.path.clone();
                // saved only: the running service takes them when restarted,
                // which the strip then offers (as dms's window), not to stop
                // what plays
                self.busy = Some("save");
                self.error = None;
                self.service_task = Some(context.spawn_background(move |_| Msg::Saved(c.save(&path).map_err(|e| format!("{e:#}")))));
            }
            Msg::Saved(r) => {
                self.busy = None;
                match r {
                    Ok(()) => {
                        let path = self.path.clone();
                        if self.state == Some(State::Running) && path == service::config_path() {
                            self.restart_pending = true;
                        }
                        self.load(path);
                        if self.close_after_save {
                            MAY_CLOSE.store(true, Ordering::Relaxed);
                            let _ = context.close_window();
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
                self.close_after_save = false;
                self.state = service::state().ok();
            }
            Msg::CloseError => self.error = None,
            Msg::FirewallState(f) => self.firewall = Some(f),
            Msg::FirewallOpen => match &self.firewall {
                // no rule yet: private networks and this one at once
                Some(Ok(fw)) if fw.allowed == 0 => {
                    let profiles = service::PRIVATE | (fw.current & fw.enabled);
                    self.set_firewall(profiles, context);
                }
                Some(Ok(fw)) => self.firewall_dialog = Some(fw.allowed),
                _ => {}
            },
            Msg::FirewallToggle(bit, on) => {
                if let Some(p) = self.firewall_dialog.as_mut() {
                    if on { *p |= bit } else { *p &= !bit }
                }
            }
            Msg::FirewallClosed(result) => {
                let picked = self.firewall_dialog.take();
                let allowed = match &self.firewall {
                    Some(Ok(fw)) => fw.allowed,
                    _ => return,
                };
                if let (ContentDialogResult::Primary, Some(p)) = (result, picked) {
                    if p != allowed {
                        self.set_firewall(p, context);
                    }
                }
            }
            Msg::FirewallDone(r) => {
                self.firewall_busy = false;
                if let Err(e) = r {
                    if e != "cancelled" {
                        self.error = Some(format!("{} {e}", tr("Firewall se nepodařilo změnit:", "The firewall couldn't be changed:")));
                    }
                }
                self.check_firewall(context);
            }
        }
    }

    fn view(&self, _input: &Input, context: &mut ViewContext<Self>) -> View {
        UNSAVED.store(self.changed(), Ordering::Relaxed);
        context.on_window_size(context.callback(|s: WindowSize| Msg::Width(s.width, s.height)));
        context.window_visuals(WindowVisuals::new().backdrop(SystemBackdrop::Mica).theme(theme()));
        context.window_title("Cast Relay");
        // the title bar with the program's icon (the taskbar takes it from the program itself)
        let mut title_bar = TitleBar::new().title("Cast Relay");
        if let Some(png) = icon_png(16) {
            title_bar = title_bar.icon(Icon::image_data(EncodedImage::from_static(png)));
        }
        // the error's row only with one (an empty row would still be spaced)
        let error = self.error.is_some();
        let at = |r: i32| if error { r + 1 } else { r };
        let mut rows = vec![GridLength::Auto, GridLength::Auto, GridLength::STAR, GridLength::Auto];
        if error {
            rows.insert(1, GridLength::Auto);
        }
        let content = Grid::new()
            .margin(Thickness::new(16.0, 4.0, 16.0, 16.0))
            .row_spacing(10.0)
            .rows(rows)
            .children((
                self.service_bar(context),
                Border::new().grid_row(if error { 1 } else { 0 }).content(if error { self.error_bar(context) } else { Border::new().into() }),
                SelectorBar::new()
                    .grid_row(at(1))
                    .margin(Thickness::new(-12.0, 0.0, 0.0, 0.0))
                    .items(
                        [tr("Přehrávání", "Playing"), tr("Pokročilé", "Advanced"), tr("Log", "Log")]
                            .iter()
                            .enumerate()
                            .map(|(i, t)| -> View { SelectorBarItem::new().text(*t).is_selected(i == self.tab).into() })
                            .collect::<Vec<View>>(),
                    )
                    .on_selected_text_changed(context.callback(|t: Option<Rc<str>>| Msg::Tab(t.map(|t| t.to_string()).unwrap_or_default()))),
                Border::new().grid_row(at(2)).content(if self.tab == 2 { self.log_view(context) } else { self.settings_view(context) }),
                Border::new().grid_row(at(3)).content(if self.tab == 2 { Border::new().into() } else { self.save_bar(context) }),
            ));
        let content = Border::new().grid_row(1).content(content);
        let content: View = match self.firewall_dialog {
            Some(picked) => content.content_dialog(self.firewall_view(picked, context)),
            None if self.asking_close => content.content_dialog(
                ContentDialog::new()
                    .is_open(true)
                    .title(tr("Uložit změny?", "Save the changes?"))
                    .content(TextBlock::new().text(tr("Nastavení se změnilo a není uložené.", "The settings changed and aren't saved.")).text_wrapping(TextWrapping::Wrap))
                    .primary_button_text(tr("Uložit", "Save"))
                    .secondary_button_text(tr("Neukládat", "Don't save"))
                    .close_button_text(tr("Zrušit", "Cancel"))
                    .default_button(ContentDialogButton::Primary)
                    .on_closed(context.callback(Msg::CloseAnswered)),
            ),
            None => content.into(),
        };
        Grid::new().rows([GridLength::Auto, GridLength::STAR]).children((title_bar, content)).into()
    }
}

impl MainWindow {
    /// The service: its state and what can be done with it.
    fn service_bar(&self, context: &ViewContext<Self>) -> View {
        let button = |text: &'static str, action: &'static str, accent: bool| -> View {
            // all as wide as the other buttons on the right (the longest
            // name's, Odinstalovat, with some room)
            let width = RIGHT_BUTTON;
            let mut b = Button::new()
                .min_width(width)
                .content(text)
                .is_enabled(self.busy.is_none())
                .on_click(context.callback(move |()| Msg::Service(action)));
            if accent {
                b = b.style(ButtonStyle::Accent);
            }
            b.into()
        };
        let (glyph, text): (&str, &str) = match (self.busy, self.state) {
            (Some(a), _) => (
                "",
                match a {
                    "install" => tr("Instaluji službu…", "Installing the service…"),
                    "uninstall" => tr("Odinstalovávám službu…", "Uninstalling the service…"),
                    "start" => tr("Spouštím službu…", "Starting the service…"),
                    "stop" => tr("Zastavuji službu…", "Stopping the service…"),
                    "restart" => tr("Restartuji službu…", "Restarting the service…"),
                    _ => tr("Ukládám…", "Saving…"),
                },
            ),
            (None, Some(State::Running)) => (
                "\u{E8FB}",
                tr("Služba Cast Relay běží", "The Cast Relay service is running"),
            ),
            (None, Some(State::Stopped)) => (
                // a thin ✕, as thin as the running one's tick (Pause was heavy)
                "\u{E711}",
                tr("Služba Cast Relay je zastavená", "The Cast Relay service is stopped"),
            ),
            (None, Some(State::Starting)) => ("", tr("Služba Cast Relay se spouští…", "The Cast Relay service is starting…")),
            (None, Some(State::Stopping)) => ("", tr("Služba Cast Relay se zastavuje…", "The Cast Relay service is stopping…")),
            (None, Some(State::NotInstalled)) => (
                "\u{E946}",
                tr("Služba Cast Relay není nainstalovaná", "The Cast Relay service isn't installed"),
            ),
            (None, None) => ("\u{E783}", tr("Stav služby se nepodařilo zjistit.", "The service's state is unknown.")),
        };
        let icon: View = if glyph.is_empty() {
            ProgressRing::new().is_active(true).width(16.0).height(16.0).into()
        } else {
            // stopped: Cancel's ✕, red; running: Accept's tick (the pair of
            // Segoe Fluent Icons alike in size and place)
            FontIcon::new()
                .glyph(glyph)
                .font_size(16.0)
                .foreground(if glyph == "\u{E711}" { ThemeBrush::SystemCritical } else { ThemeBrush::AccentText })
                // on the middle of the text's letters, not its line
                .margin(Thickness::new(0.0, 3.0, 0.0, 0.0))
                .into()
        };
        let buttons: Vec<View> = match self.state {
            _ if self.busy.is_some() => Vec::new(),
            Some(State::NotInstalled) => vec![button(tr("Nainstalovat", "Install"), "install", true)],
            Some(State::Running) => vec![
                button(tr("Restartovat", "Restart"), "restart", false),
                button(tr("Zastavit", "Stop"), "stop", false),
                button(tr("Odinstalovat", "Uninstall"), "uninstall", false),
            ],
            Some(State::Stopped) => vec![button(tr("Spustit", "Start"), "start", true), button(tr("Odinstalovat", "Uninstall"), "uninstall", false)],
            _ => Vec::new(),
        };
        // the service's strip: the icon, the text (wrapped, never under the
        // buttons), the buttons on the right; the firewall's strip under it
        // (as dms's window has them)
        let mut rows: Vec<View> = vec![
            Border::new().vertical_alignment(VerticalAlignment::Center).content(icon).into(),
            TextBlock::new().grid_column(1).text(text).text_wrapping(TextWrapping::Wrap).vertical_alignment(VerticalAlignment::Center).into(),
            StackPanel::new()
                .grid_column(2)
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .children(buttons)
                .into(),
        ];
        // two strips: the service's (a neutral card: stopped is no fault) and
        // the firewall's (white when it lets Cast Relay in, red when not)
        let restart_row = 1;
        let mut service_rows = vec![GridLength::Auto];
        // settings saved, the service not restarted yet: offered (as dms's window)
        if self.restart_pending && self.state == Some(State::Running) {
            service_rows.push(GridLength::Auto);
            rows.push(FontIcon::new().grid_row(restart_row).glyph("\u{E72C}").font_size(16.0).foreground(ThemeBrush::AccentText).vertical_alignment(VerticalAlignment::Center).into());
            rows.push(
                TextBlock::new()
                    .grid_row(restart_row)
                    .grid_column(1)
                    .text(tr(
                        "Uložené nastavení se projeví po restartu služby (přehrávání se přeruší).",
                        "The settings saved take effect when the service restarts (playing stops).",
                    ))
                    .text_wrapping(TextWrapping::Wrap)
                    .vertical_alignment(VerticalAlignment::Center)
                    .into(),
            );
            rows.push(
                Button::new()
                    .grid_row(restart_row)
                    .grid_column(2)
                    .min_width(RIGHT_BUTTON)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .style(ButtonStyle::Accent)
                    .content(tr("Restartovat", "Restart"))
                    .is_enabled(self.busy.is_none())
                    .on_click(context.callback(|()| Msg::Service("restart")))
                    .into(),
            );
        }
        let grid = |cells: Vec<View>, rows: Vec<GridLength>| {
            Grid::new()
                .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                .rows(rows)
                .column_spacing(10.0)
                .row_spacing(6.0)
                .children(cells)
        };
        let red = Color::argb(0x2E, 0xC4, 0x2B, 0x1C);
        // a 1 px border on each (the red one's too), the room inside a
        // pixel less: the buttons end where the settings' do
        let strip = |content: Grid, background: Option<Color>| {
            let b = Border::new()
                .corner_radius(6.0)
                .border_thickness(Thickness::uniform(1.0))
                .padding(Thickness::uniform(STRIP_PADDING - 1.0))
                .content(content);
            match background {
                Some(c) => b.background(c).border_brush(Color::argb(0x40, 0xC4, 0x2B, 0x1C)),
                // neutral: a card, as Windows' Settings have
                None => b.background(ThemeBrush::CardBackground).border_brush(ThemeBrush::CardStroke),
            }
        };
        let view: View = {
            let firewall_ok = match &self.firewall {
                None => true,
                Some(Err(_)) => false,
                Some(Ok(fw)) => fw.lets_in(),
            };
            // the strips there are: an empty one would still be spaced
            let mut strips: Vec<View> = vec![
                // as high as with their buttons while still finding out
                // (nothing moves when they come)
                strip(grid(rows, service_rows).min_height(32.0), None).into(),
                strip(grid(self.firewall_line(context, 0), vec![GridLength::Auto]).min_height(32.0), if firewall_ok { None } else { Some(red) }).into(),
            ];
            // no ffmpeg: nothing plays; downloaded or picked here, as high
            // with the bar as with the buttons; white while being put right
            if let Some(cells) = self.ffmpeg_strip(context) {
                strips.push(strip(grid(cells, vec![GridLength::Auto]).min_height(32.0), if self.ffmpeg_download.is_some() { None } else { Some(red) }).into());
            }
            // no yt-dlp: nothing found on YouTube; downloaded here
            if let Some(cells) = self.ytdlp_strip(context) {
                strips.push(strip(grid(cells, vec![GridLength::Auto]).min_height(32.0), if self.ytdlp_download.is_some() { None } else { Some(red) }).into());
            }
            StackPanel::new().spacing(8.0).children(strips).into()
        };
        Border::new()
            .content(view)
            .tip(wrap(
                tr(
                    "Jako služba Windows běží Cast Relay na pozadí od startu počítače, i když toto okno nikdo neotevře. Instalace si řekne o práva správce, ve firewallu povolí jen místní síť a nastavení odtud převezme.",
                    "As a Windows service Cast Relay runs in the background from the computer's start, with this window closed. Installing asks for administrator rights, lets in only the local network in the firewall and takes over these settings.",
                ),
                60,
            ))
    }

    /// The kinds of networks in words: "soukromé síti", "soukromé a veřejné síti".
    fn networks(p: u8, plural: bool) -> String {
        let names: Vec<&str> = [
            (service::PRIVATE, tr("soukromé", "private")),
            (service::PUBLIC, tr("veřejné", "public")),
            (service::DOMAIN, tr("doménové", "domain")),
        ]
        .iter()
        .filter(|(b, _)| p & b != 0)
        .map(|(_, n)| *n)
        .collect();
        let joined = match names.len() {
            0 => return tr("žádné síti", "no network").to_string(),
            1 => names[0].to_string(),
            n => format!("{} {} {}", names[..n - 1].join(", "), tr("a", "and"), names[n - 1]),
        };
        let noun = match (plural || names.len() > 1, CZECH.load(Ordering::Relaxed)) {
            (true, true) => "sítích",
            (false, true) => "síti",
            (true, false) => "networks",
            (false, false) => "network",
        };
        format!("{joined} {noun}")
    }

    /// What the firewall does to Cast Relay, and a button to change it.
    fn firewall_line(&self, context: &ViewContext<Self>, row: i32) -> Vec<View> {
        let (glyph, color, text, tip, button): (&str, Brush, String, String, Option<&str>) = match &self.firewall {
            None => ("\u{E895}", ThemeBrush::AccentText.into(), tr("Zjišťuji, co dělá firewall…", "Finding out what the firewall does…").into(), String::new(), None),
            Some(Err(e)) => ("\u{E783}", ThemeBrush::SystemCritical.into(), tr("Nastavení firewallu nejde zjistit.", "The firewall's settings can't be read.").into(), e.clone(), None),
            Some(Ok(fw)) => {
                let here = Self::networks(fw.current, false);
                let guarded = fw.current & fw.enabled;
                let tip = format!(
                    "{} {}",
                    if fw.allowed != 0 {
                        format!("{} {}.", tr("Cast Relay je povolený v", "Cast Relay is allowed on"), Self::networks(fw.allowed, true))
                    } else {
                        tr("Cast Relay není povolený v žádné síti.", "Cast Relay isn't allowed on any network.").to_string()
                    },
                    tr("Vždy jen z místní sítě, ne z internetu.", "Always from the local network only, not the internet.")
                );
                let button = Some(if fw.allowed == 0 { tr("Povolit", "Allow") } else { tr("Firewall…", "Firewall…") });
                if fw.current == 0 {
                    ("\u{E946}", ThemeBrush::AccentText.into(), tr("Počítač není připojený k síti.", "This computer isn't on a network.").into(), tip, button)
                } else if guarded == 0 {
                    ("\u{E946}", ThemeBrush::AccentText.into(), format!("{} {here}{}", tr("Firewall Windows je v této", "Windows Firewall is off on this"), tr(" vypnutý.", ".")), tip, button)
                } else if !fw.lets_in() {
                    (
                        "\u{E7BA}",
                        ThemeBrush::SystemCritical.into(),
                        format!("{} {here}{}", tr("Firewall blokuje Cast Relay v této", "The firewall blocks Cast Relay on this"), tr(", zařízení ho nevidí.", ", so devices don't see it.")),
                        tip,
                        button,
                    )
                } else {
                    // blue as the service's tick above it (green is pale on the strip)
                    ("\u{E8FB}", ThemeBrush::AccentText.into(), format!("{} {here}.", tr("Firewall povoluje Cast Relay v této", "The firewall allows Cast Relay on this")), tip, button)
                }
            }
        };
        let mut cells: Vec<View> = vec![
            FontIcon::new()
                .grid_row(row)
                .glyph(glyph)
                .font_size(16.0)
                .foreground(color)
                .vertical_alignment(VerticalAlignment::Center)
                .margin(Thickness::new(0.0, 3.0, 0.0, 0.0))
                .into(),
            TextBlock::new()
                .grid_row(row)
                .grid_column(1)
                .text(text)
                .text_wrapping(TextWrapping::Wrap)
                .vertical_alignment(VerticalAlignment::Center)
                .tip(wrap(&tip, 60)),
        ];
        if self.firewall_busy {
            cells.push(ProgressRing::new().grid_row(row).grid_column(2).is_active(true).width(16.0).height(16.0).horizontal_alignment(HorizontalAlignment::Right).into());
        } else if let Some(b) = button {
            cells.push(
                Button::new()
                    .grid_row(row)
                    .grid_column(2)
                    .min_width(RIGHT_BUTTON)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .content(b)
                    .on_click(context.callback(|()| Msg::FirewallOpen))
                    .into(),
            );
        }
        cells
    }

    /// ffmpeg missing (or being downloaded): the strip's cells; None when found.
    fn ffmpeg_strip(&self, context: &ViewContext<Self>) -> Option<Vec<View>> {
        let downloading = self.ffmpeg_download.as_ref().map(|p| (p.0.load(Ordering::Relaxed), p.1.load(Ordering::Relaxed)));
        if downloading.is_none() && !matches!(self.ffmpeg_check, FfmpegCheck::Missing(_)) {
            return None;
        }
        let icon: View = if downloading.is_some() {
            ProgressRing::new().is_active(true).width(16.0).height(16.0).into()
        } else {
            FontIcon::new().glyph("\u{E7BA}").font_size(16.0).foreground(ThemeBrush::SystemCritical).margin(Thickness::new(0.0, 3.0, 0.0, 0.0)).into()
        };
        let text = match downloading {
            Some((done, total)) if total > 0 => format!(
                "{} {} % ({} / {} MB)",
                tr("Stahuji FFmpeg…", "Downloading FFmpeg…"),
                done * 100 / total,
                done / 1_000_000,
                total / 1_000_000
            ),
            Some((done, _)) => format!("{} {} MB", tr("Stahuji FFmpeg…", "Downloading FFmpeg…"), done / 1_000_000),
            None => tr("Chybí FFmpeg: bez něj se video nepřehraje.", "FFmpeg is missing: nothing plays without it.").to_string(),
        };
        let mut cells: Vec<View> = vec![
            Border::new().vertical_alignment(VerticalAlignment::Center).content(icon).into(),
            TextBlock::new().grid_column(1).text(text).text_wrapping(TextWrapping::Wrap).vertical_alignment(VerticalAlignment::Center).into(),
        ];
        // downloading: a bar where the buttons were
        if let Some((done, total)) = downloading {
            cells.push(
                ProgressBar::new()
                    .grid_column(2)
                    .width(2.0 * RIGHT_BUTTON + 8.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .maximum(total.max(1) as f64)
                    .value(done as f64)
                    .is_indeterminate(total == 0)
                    .into(),
            );
        }
        if downloading.is_none() {
            cells.push(
                StackPanel::new()
                    .grid_column(2)
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .children((
                        Button::new()
                            .min_width(RIGHT_BUTTON)
                            .style(ButtonStyle::Accent)
                            .content(tr("Stáhnout", "Download"))
                            .on_click(context.callback(|()| Msg::FfmpegDownload))
                            .tip(wrap(
                                tr(
                                    "Stáhne FFmpeg (sestavení BtbN pro Windows, odkazované z ffmpeg.org, asi 93 MB) do složky FFmpeg vedle Cast Relay.",
                                    "Downloads FFmpeg (BtbN's Windows build, linked from ffmpeg.org, about 93 MB) into the FFmpeg folder beside Cast Relay.",
                                ),
                                50,
                            )),
                        Button::new()
                            .min_width(RIGHT_BUTTON)
                            .content(tr("Vybrat…", "Choose…"))
                            .on_click(context.callback(|()| Msg::FfmpegPick))
                            .tip(tr("Vybrat ffmpeg.exe, který už máte", "Pick an ffmpeg.exe you have")),
                    ))
                    .into(),
            );
        }
        Some(cells)
    }

    /// What may convert the picture: (config's video_encoder, the name
    /// shown): the processor, the cards that convert (Intel's untried), the
    /// one set when it isn't (or isn't known yet).
    fn encoder_choices(&self) -> Vec<(String, String)> {
        use crate::gpu::Vendor;
        let mut v = vec![("cpu".to_string(), tr("Procesor", "Processor").to_string())];
        for c in self.cards.iter().flatten() {
            let note = match c.vendor {
                Vendor::Intel => tr(" (nevyzkoušeno)", " (untried)"),
                Vendor::Nvidia | Vendor::Amd | Vendor::Phone => "",
            };
            v.push((c.id.clone(), format!("{}{note}", c.id)));
        }
        let set = self.config.video_encoder.trim();
        // "gpu", as first written: the first NVIDIA card
        if set == "gpu" {
            if let Some(c) = self.cards.iter().flatten().find(|c| c.vendor == Vendor::Nvidia) {
                return v.into_iter().map(|(id, n)| (if id == c.id { "gpu".into() } else { id }, n)).collect();
            }
        }
        if !set.is_empty() && !v.iter().any(|c| c.0 == set) {
            let shown = if set == "gpu" { tr("Grafická karta NVIDIA", "NVIDIA graphics card").to_string() } else { set.to_string() };
            let note = if self.cards.is_some() { tr(" (nenalezena)", " (not found)") } else { "" };
            v.push((set.to_string(), format!("{shown}{note}")));
        }
        v
    }

    /// yt-dlp missing: a red strip with Download; downloading: the progress.
    fn ytdlp_strip(&self, context: &ViewContext<Self>) -> Option<Vec<View>> {
        let downloading = self.ytdlp_download.as_ref().map(|p| (p.0.load(Ordering::Relaxed), p.1.load(Ordering::Relaxed)));
        if downloading.is_none() && self.ytdlp_ok != Some(false) {
            return None;
        }
        let icon: View = if downloading.is_some() {
            ProgressRing::new().is_active(true).width(16.0).height(16.0).into()
        } else {
            FontIcon::new().glyph("\u{E7BA}").font_size(16.0).foreground(ThemeBrush::SystemCritical).margin(Thickness::new(0.0, 3.0, 0.0, 0.0)).into()
        };
        let text = match downloading {
            Some((done, total)) if total > 0 => format!(
                "{} {} % ({} / {} MB)",
                tr("Stahuji yt-dlp…", "Downloading yt-dlp…"),
                done * 100 / total,
                done / 1_000_000,
                total / 1_000_000
            ),
            Some((done, _)) => format!("{} {} MB", tr("Stahuji yt-dlp…", "Downloading yt-dlp…"), done / 1_000_000),
            None => tr("Chybí yt-dlp: bez něj se video z YouTube nenajde.", "yt-dlp is missing: no YouTube video is found without it.").to_string(),
        };
        let mut cells: Vec<View> = vec![
            Border::new().vertical_alignment(VerticalAlignment::Center).content(icon).into(),
            TextBlock::new().grid_column(1).text(text).text_wrapping(TextWrapping::Wrap).vertical_alignment(VerticalAlignment::Center).into(),
        ];
        match downloading {
            Some((done, total)) => cells.push(
                ProgressBar::new()
                    .grid_column(2)
                    .width(2.0 * RIGHT_BUTTON + 8.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .maximum(total.max(1) as f64)
                    .value(done as f64)
                    .is_indeterminate(total == 0)
                    .into(),
            ),
            None => cells.push(
                Button::new()
                    .grid_column(2)
                    .min_width(RIGHT_BUTTON)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .style(ButtonStyle::Accent)
                    .content(tr("Stáhnout", "Download"))
                    .on_click(context.callback(|()| Msg::YtdlpDownload))
                    .tip(wrap(
                        tr(
                            "Stáhne yt-dlp (jeho vlastní sestavení pro Windows, asi 18 MB). Služba ho pak sama aktualizuje.",
                            "Downloads yt-dlp (its own Windows build, about 18 MB). The service then keeps it up to date.",
                        ),
                        50,
                    ))
                    .into(),
            ),
        }
        Some(cells)
    }

    /// The networks to let Cast Relay in on, as dms's window asks.
    fn firewall_view(&self, picked: u8, context: &ViewContext<Self>) -> ContentDialog {
        let current = match &self.firewall {
            Some(Ok(fw)) => fw.current,
            _ => 0,
        };
        let check = |bit: u8, text: &'static str| -> View {
            CheckBox::new()
                .is_checked(picked & bit != 0)
                .content(text)
                .on_is_checked_changed(context.callback(move |v: Option<bool>| Msg::FirewallToggle(bit, v.unwrap_or(false))))
                .into()
        };
        let mut parts: Vec<View> = vec![
            TextBlock::new()
                .text(tr(
                    "Povolit Cast Relay v těchto sítích, aby byl dostupný pro zařízení v nich. Vždy jen z místní sítě, ne z internetu.",
                    "Allow Cast Relay on these networks, so that devices on them reach it. Always from the local network only, not the internet.",
                ))
                .text_wrapping(TextWrapping::Wrap)
                .into(),
            // as Windows 11 tells them: public is its default, at home too
            check(service::PRIVATE, tr("Soukromé sítě (důvěryhodné)", "Private networks (trusted)")),
            check(service::PUBLIC, tr("Veřejné sítě (výchozí ve Windows 11, i doma)", "Public networks (Windows 11's default, at home too)")),
        ];
        // domain networks (an organisation's) only on one
        if current & service::DOMAIN != 0 {
            parts.push(check(service::DOMAIN, tr("Doménové sítě", "Domain networks")));
        }
        // on a public network, Cast Relay served on all: how to keep it to
        // this one (installing there does so by default)
        if current & service::PUBLIC != 0 && picked & service::PUBLIC != 0 && self.config.allowed_networks.is_none() {
            // a warning, orange: it may be wanted, but served on any
            // public network is risky
            parts.push(
                Grid::new()
                    .columns([GridLength::Auto, GridLength::STAR])
                    .column_spacing(10.0)
                    .children((
                        FontIcon::new().glyph("\u{E7BA}").font_size(16.0).foreground(Color::rgb(0xD2, 0x92, 0x00)).vertical_alignment(VerticalAlignment::Top).margin(Thickness::new(0.0, 2.0, 0.0, 0.0)),
                        TextBlock::new()
                            .grid_column(1)
                            .text(tr(
                                "Cast Relay je dostupný v každé veřejné síti, ke které se počítač připojí. Aby byl dostupný jen ve vybraných sítích (třeba doma), zvolte na záložce „Pokročilé“ volbu „Vybrané sítě“.",
                                "Cast Relay is served on every public network this computer joins. To have it served only on networks chosen (at home, say), choose “Chosen networks” on the “Advanced” tab.",
                            ))
                            .text_wrapping(TextWrapping::Wrap),
                    ))
                    .into(),
            );
        }
        ContentDialog::new()
            .is_open(true)
            .title(tr("Firewall", "Firewall"))
            .content(StackPanel::new().spacing(12.0).width(420.0).children(parts))
            .primary_button_text(tr("Uložit", "Save"))
            .close_button_text(tr("Zrušit", "Cancel"))
            .default_button(ContentDialogButton::Primary)
            .on_closed(context.callback(Msg::FirewallClosed))
    }

    /// The networks known (those allowed, the ones the computer is on), each
    /// ticked when allowed.
    /// The devices to tick (chosen devices): those found, those chosen
    /// not found now; a ring while looking.
    fn devices_list(&self, context: &ViewContext<Self>, searching: bool) -> View {
        let Some(list) = &self.config.devices else { return Border::new().into() };
        let mut rows: Vec<(String, String)> = self.devices.iter().map(|d| (d.udn.clone(), d.label.clone())).collect();
        for udn in list {
            if !rows.iter().any(|r| r.0.eq_ignore_ascii_case(udn)) {
                rows.push((udn.clone(), format!("{udn} ({})", tr("nenalezeno", "not found"))));
            }
        }
        let mut children: Vec<View> = rows
            .into_iter()
            .map(|(udn, label)| -> View {
                let ticked = list.iter().any(|d| d.eq_ignore_ascii_case(&udn));
                let u = udn.clone();
                CheckBox::new()
                    .is_checked(ticked)
                    .content(checkbox_text(&label))
                    .on_is_checked_changed(context.callback(move |v: Option<bool>| {
                        if v.unwrap_or(false) { Msg::AddDevice(u.clone()) } else { Msg::RemoveDevice(u.clone()) }
                    }))
                    .into()
            })
            .collect();
        if searching {
            children.push(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        ProgressRing::new().is_active(true).width(16.0).height(16.0),
                        TextBlock::new().text(tr("Hledám zařízení…", "Looking for devices…")).opacity(0.6),
                    ))
                    .into(),
            );
        } else if list.is_empty() {
            children.push(
                TextBlock::new()
                    .text(tr("Žádné zařízení: Cast Relay se v aplikacích neukáže.", "No device: Cast Relay won't show in the apps."))
                    .foreground(ThemeBrush::SystemCritical)
                    .into(),
            );
        }
        StackPanel::new().spacing(2.0).children(children).into()
    }

    fn networks_list(&self, context: &ViewContext<Self>) -> Grid {
        let Some(list) = &self.config.allowed_networks else { return Grid::new().grid_column(1) };
        let here = self.networks.clone().unwrap_or_default();
        let mut known: Vec<(String, String, bool)> = list.iter().map(|n| (n.router.clone(), n.name.clone(), false)).collect();
        for (router, name) in &here {
            match known.iter_mut().find(|k| &k.0 == router) {
                Some(k) => k.2 = true,
                None => known.push((router.clone(), name.clone(), true)),
            }
        }
        // Wi-Fis without a password (told by their routers): said so
        let open: Vec<String> = crate::netid::current().into_iter().filter(|n| n.open_wifi).filter_map(|n| n.router).collect();
        let mut children: Vec<View> = known
            .into_iter()
            .map(|(router, name, current)| -> View {
                let ticked = list.iter().any(|n| n.router == router);
                let label = format!(
                    "{}{}{}",
                    if name.is_empty() { router.as_str() } else { name.as_str() },
                    if open.contains(&router) { tr(" (Wi-Fi bez hesla)", " (Wi-Fi without a password)") } else { "" },
                    if current { tr(" (aktuální)", " (this one)") } else { "" }
                );
                let (r, n) = (router.clone(), name.clone());
                CheckBox::new()
                    .is_checked(ticked)
                    .content(checkbox_text(&label))
                    .on_is_checked_changed(context.callback(move |v: Option<bool>| {
                        if v.unwrap_or(false) { Msg::AddNetwork(r.clone(), n.clone()) } else { Msg::RemoveNetwork(r.clone()) }
                    }))
                    .tip(match router.strip_prefix("wifi:") {
                        Some(ssid) => format!("{} {ssid}", tr("Wi-Fi s heslem:", "Wi-Fi with a password:")),
                        None => format!("{} {router}", tr("Router", "Router")),
                    })
                    .into()
            })
            .collect();
        // none ticked: served nowhere (but on networks without a router)
        if list.is_empty() {
            children.push(
                TextBlock::new()
                    .text(tr("Žádná síť: Cast Relay nebude dostupný nikde.", "No network: Cast Relay won't be served anywhere."))
                    .foreground(ThemeBrush::SystemCritical)
                    .margin(Thickness::new(0.0, 6.0, 0.0, 0.0))
                    .into(),
            );
        }
        Grid::new().grid_column(1).children(vec![StackPanel::new().spacing(2.0).children(children).into()])
    }

    /// The languages of a list, each removable, and a list to add one more.
    fn language_picker(&self, which: Which, context: &ViewContext<Self>) -> View {
        let list = if which == Which::Audio { &self.audio_languages } else { &self.subtitle_languages };
        // the languages in order (the first wanted first): dragged to
        // change it (pressed, then over another one's place), ✕ removes one
        let chips: Vec<(f64, View)> = list
            .iter()
            .enumerate()
            .map(|(i, code)| {
                let c = code.clone();
                let name = language_name(code);
                let dragged = self.dragging == Some((which, i));
                // its width, about: the name's letters, the margins and ✕
                let width = name.chars().count() as f64 * 7.4 + 46.0;
                // as high as the box to add one: every line alike
                let chip: View = Border::new()
                    .height(32.0)
                    // the move cursor: it can be dragged
                    .pointer_cursor(InputSystemCursorShape::SizeAll)
                    .background(ThemeBrush::CardBackground)
                    .border_brush(if dragged { ThemeBrush::Accent } else { ThemeBrush::CardStroke })
                    .border_thickness(Thickness::uniform(if dragged { 2.0 } else { 1.0 }))
                    .corner_radius(4.0)
                    .padding(Thickness::new(if dragged { 9.0 } else { 10.0 }, if dragged { 0.0 } else { 1.0 }, 2.0, if dragged { 0.0 } else { 1.0 }))
                    .on_pointer_pressed(context.callback(move |_: PointerEventInfo| Msg::ChipPressed(which, i)))
                    .on_pointer_entered(context.callback(move |p: PointerEventInfo| Msg::ChipEntered(which, i, p.is_left_button_pressed)))
                    .on_pointer_released(context.callback(|_: PointerEventInfo| Msg::DragEnd))
                    .content(StackPanel::new().orientation(Orientation::Horizontal).children((
                        TextBlock::new().text(name).vertical_alignment(VerticalAlignment::Center).margin(Thickness::new(0.0, 0.0, 2.0, 0.0)),
                        Button::new()
                            .style(ButtonStyle::Subtle)
                            .padding(Thickness::new(5.0, 4.0, 5.0, 4.0))
                            .content(FontIcon::new().glyph("\u{E711}").font_size(10.0))
                            .on_click(context.callback(move |()| Msg::RemoveLanguage(which, c.clone())))
                            .tip(tr("Odebrat", "Remove")),
                    )))
                    .tip(tr("Přetažením změníte pořadí (první má přednost)", "Drag to change the order (the first comes first)"))
                    .into();
                (width, chip)
            })
            .collect();
        let typed = &self.language_typed[which as usize];
        let add = AutoSuggestBox::new()
            .width(170.0)
            .placeholder_text(tr("Přidat jazyk…", "Add a language…"))
            // a search box, not a button: a magnifier in it
            .query_icon(Icon::symbol(Symbol::Find))
            .text(typed.as_str())
            .items_source(suggestions(list, typed, self.language_focus[which as usize]))
            .on_text_changed(context.callback(move |t: Rc<str>| Msg::LanguageTyped(which, t.to_string())))
            .on_suggestion_chosen(context.callback(move |t: Rc<str>| Msg::LanguageChosen(which, t.to_string())));
        // its focus told by a border around it (the box has no such events)
        let add: View = Border::new()
            .content(add)
            .on_got_focus(context.callback(move |_: FocusEventInfo| Msg::LanguageFocus(which, true)))
            .on_lost_focus(context.callback(move |_: FocusEventInfo| Msg::LanguageFocus(which, false)))
            .into();
        // lines as wide as the column (the window's less the names and margins)
        let room = (self.width - 290.0).max(200.0);
        let mut lines: Vec<Vec<View>> = vec![Vec::new()];
        let mut used = 0.0;
        for (w, chip) in chips.into_iter().chain(std::iter::once((170.0, add))) {
            if used > 0.0 && used + w > room {
                lines.push(Vec::new());
                used = 0.0;
            }
            used += w + 8.0;
            lines.last_mut().unwrap().push(chip);
        }
        StackPanel::new()
            .spacing(6.0)
            .children(lines.into_iter().map(|l| -> View { StackPanel::new().orientation(Orientation::Horizontal).spacing(8.0).children(l).into() }).collect::<Vec<View>>())
            .into()
    }

    fn error_bar(&self, context: &ViewContext<Self>) -> View {
        match &self.error {
            Some(e) => InfoBar::new()
                .is_open(true)
                .severity(InfoBarSeverity::Error)
                .title(tr("Chyba", "Error"))
                .message(e.as_str())
                .on_closed(context.callback(|_| Msg::CloseError))
                .into(),
            None => Border::new().into(),
        }
    }

    fn settings_view(&self, context: &ViewContext<Self>) -> View {
        // the names on the left: a pixel higher than centred, on the line
        // of the text in the controls beside them
        let heading = |t: &'static str, row: i32| -> View {
            TextBlock::new()
                .grid_row(row)
                .text(t)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .margin(Thickness::new(0.0, 0.0, 0.0, 2.0))
                .into()
        };
        // the name of a list, at its top: on the line of its first item's
        // text (`down`: how far that is from the top)
        let heading_top = |t: &'static str, row: i32, down: f64| -> View {
            TextBlock::new()
                .grid_row(row)
                .text(t)
                .horizontal_alignment(HorizontalAlignment::Right)
                .vertical_alignment(VerticalAlignment::Top)
                .margin(Thickness::new(0.0, down, 0.0, 0.0))
                .into()
        };
        // the device's screen, and the quality downloaded (YouTube's names)
        let max_items: Vec<String> = HEIGHTS
            .iter()
            .map(|h| {
                let name = match h {
                    720 => "HD",
                    1080 => "Full HD",
                    1440 => "QHD",
                    _ => "4K",
                };
                format!("{name} ({} × {h})", h * 16 / 9)
            })
            .collect();
        let max_sel = HEIGHTS.iter().position(|x| *x == self.config.max_height);
        let src_items = max_items.clone();
        let src_sel = HEIGHTS.iter().position(|x| *x == self.config.source_height);
        let searching = self.search_task.is_some();
        let rows: Vec<View> = vec![
            heading_top(tr("Zařízení", "Devices"), 0, 7.0),
            // all devices found, or those ticked: as the networks served
            StackPanel::new()
                .grid_row(0)
                .grid_column(1)
                .spacing(6.0)
                .children(vec![
                    Grid::new()
                        .columns([GridLength::STAR, GridLength::Auto])
                        .children((
                            StackPanel::new()
                                .orientation(Orientation::Horizontal)
                                .spacing(16.0)
                                .vertical_alignment(VerticalAlignment::Center)
                                .children((
                                    RadioButton::new()
                                        .group_name("devices")
                                        .content(tr("Všechna zařízení", "All devices"))
                                        .is_checked(self.config.devices.is_none())
                                        .on_checked(context.callback(|v: Option<bool>| if v == Some(true) { Msg::DevicesMode(Some(0)) } else { Msg::DevicesMode(None) }))
                                        .tip(wrap(
                                            tr(
                                                "Každé zařízení (DLNA přehrávač, třeba televize) v síti se v aplikacích ukáže jako „<zařízení> via <název>“, i to, které se zapne později.",
                                                "Every device (a DLNA renderer, a TV say) on the network shows in the apps as “<device> via <name>”, one switched on later too.",
                                            ),
                                            50,
                                        )),
                                    RadioButton::new()
                                        .group_name("devices")
                                        .content(tr("Vybraná zařízení", "Chosen devices"))
                                        .is_checked(self.config.devices.is_some())
                                        .on_checked(context.callback(|v: Option<bool>| if v == Some(true) { Msg::DevicesMode(Some(1)) } else { Msg::DevicesMode(None) })),
                                )),
                            Button::new()
                                .grid_column(1)
                                .min_width(RIGHT_BUTTON)
                                .content(tr("Hledat znovu", "Look again"))
                                .is_enabled(!searching)
                                .on_click(context.callback(|()| Msg::Search)),
                        ))
                        .into(),
                    self.devices_list(context, searching),
                ])
                .into(),
            heading(tr("Rozlišení zařízení", "Device resolution"), 1),
            ComboBox::new()
                .grid_row(1)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                .items_source(max_items)
                .selected_index(max_sel)
                .on_selection_changed(context.callback(Msg::MaxHeight))
                .tip(wrap(tr(
                    "Rozlišení obrazovky zařízení: nejvýš to, co zařízení umí přehrát. Větší video se do něj zmenší se zachovaným poměrem stran (široký film podle šířky, svislé video podle výšky); menší se pošle, jak je, nezvětšuje se.",
                    "The device screen's resolution: at most what the device plays. A larger video is scaled down to fit it, its aspect kept (a wide film by its width, an upright video by its height); a smaller one is sent as it is, not enlarged.",
                ), 50))
                .into(),
            heading(tr("Nejvyšší stahovaná kvalita", "Highest quality downloaded"), 2),
            ComboBox::new()
                .grid_row(2)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                .items_source(src_items)
                .selected_index(src_sel)
                .on_selection_changed(context.callback(Msg::SourceHeight))
                .tip(wrap(
                    tr(
                        "Nejvyšší kvalita, ve které se video stáhne (u svislého videa platí rozměr naležato, třeba 1080 × 1920 je Full HD). Vyšší než rozlišení zařízení se zmenší a má víc detailů, protože ji YouTube kóduje lépe. Nižší stáhne méně dat a pošle se, jak je, nezvětšuje se.",
                        "The highest quality the video is downloaded in (an upright video counts lying down: 1080 × 1920 is Full HD). Above the device's resolution it is scaled down, with more detail, as YouTube codes it better. Lower downloads less and is sent as it is, not enlarged.",
                    ),
                    50,
                ))
                .into(),
            CheckBox::new()
                .grid_row(3)
                .grid_column(1)
                // no more tracks: nothing else to put first, the original plays
                .is_enabled(!self.audio_languages.is_empty())
                .is_checked(self.config.prefer_original_audio || self.audio_languages.is_empty())
                .content(checkbox_text(tr("Původní zvuk jako výchozí", "The original audio first")))
                .on_is_checked_changed(context.callback(|v: Option<bool>| Msg::OriginalAudio(v.unwrap_or(false))))
                .tip(wrap(
                    tr(
                        "Zaškrtnuté: hraje původní zvuk a další stopy (třeba dabing) jdou přepnout na zařízení. Nezaškrtnuté: hraje první z dalších stop, kterou video má, původní jde přepnout. Bez dalších stop hraje vždy původní zvuk.",
                        "Checked: the original audio plays and the more tracks (dubs, say) can be switched to on the device. Unchecked: the first of the more tracks the video has plays, the original can be switched to. Without more tracks the original always plays.",
                    ),
                    50,
                ))
                .into(),
            heading_top(tr("Další zvukové stopy", "More audio tracks"), 4, 7.0),
            Border::new()
                .grid_row(4)
                .grid_column(1)
                .content(self.language_picker(Which::Audio, context))
                .tip(wrap(
                    tr(
                        "Zvukové stopy v těchto jazycích se přidají k původní, když je video má (třeba dabing). Přepínají se na zařízení.",
                        "Audio tracks in these languages are added to the original one when the video has them (dubs, for example). They are switched on the device.",
                    ),
                    50,
                ))
                .into(),
            heading_top(tr("Titulky", "Subtitles"), 5, 7.0),
            Border::new()
                .grid_row(5)
                .grid_column(1)
                .content(self.language_picker(Which::Subtitles, context))
                .tip(wrap(
                    tr(
                        "Titulky v těchto jazycích, v tomto pořadí: zapnou se první, které video má, ostatní jdou zapnout na zařízení. Žádný jazyk: bez titulků. Titulky vybrané v aplikaci, ze které video posíláte, mají přednost.",
                        "Subtitles in these languages, in this order: the first the video has are on, the others can be switched to on the device. No language: no subtitles. Subtitles chosen in the app the video is sent from come first.",
                    ),
                    50,
                ))
                .into(),
            // the subtitles' two choices close together, as Windows lists
            // check boxes (a row apart they looked further than the fields:
            // a box is smaller than its row)
            StackPanel::new()
                .grid_row(6)
                .grid_column(1)
                .children(vec![
                    CheckBox::new()
                        .is_checked(self.config.automatic_subtitles)
                        .content(checkbox_text(tr("Automatické titulky YouTube", "YouTube's automatic subtitles")))
                        .on_is_checked_changed(context.callback(|v: Option<bool>| Msg::AutomaticSubtitles(v.unwrap_or(false))))
                        .tip(wrap(
                            tr(
                                "Titulky z rozpoznané řeči, když video nemá vlastní titulky v žádném z jazyků. Bývají nepřesné a se zvukovými poznámkami („[hudba]“). Strojově přeložené titulky YouTube nevydá.",
                                "Subtitles from recognized speech when the video has no own subtitles in any of the languages. Often wrong, with sound notes (“[music]”). YouTube gives no machine translations.",
                            ),
                            50,
                        ))
                        .into(),
                    CheckBox::new()
                        .is_checked(self.config.burn_in_subtitles)
                        .content(checkbox_text(tr("Vypálit titulky do obrazu", "Burn the subtitles into the picture")))
                        .on_is_checked_changed(context.callback(|v: Option<bool>| Msg::BurnIn(v.unwrap_or(false))))
                        .tip(wrap(
                            tr(
                                "Titulky jako součást obrazu, vždy zobrazené: pro zařízení, která titulky neukazují. Vypnout je pak nejde.",
                                "Subtitles as part of the picture, always shown: for devices that show no subtitles. They can't be switched off then.",
                            ),
                            50,
                        ))
                        .into(),
                ])
                .into(),
            heading(tr("Formát", "Format"), 7),
            ComboBox::new()
                .grid_row(7)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                .items_source(vec![
                    "Matroska".to_string(),
                    "MPEG-TS".to_string(),
                ])
                .selected_index(CONTAINERS.iter().position(|c| *c == self.config.container))
                .on_selection_changed(context.callback(Msg::Container))
                .tip(wrap(
                    tr(
                        "Formát videa posílaného do zařízení. Matroska nese titulky i další zvukové stopy v sobě, takže je zařízení umí zapnout, vypnout a přepnout. MPEG-TS přehraje skoro každé zařízení; titulky dostane jako soubor (záleží na zařízení, jestli ho načte) nebo vypálené do obrazu.",
                        "The format of the video sent to the device. Matroska carries the subtitles and more audio tracks in it, so the device switches them on, off and between languages. Nearly any device plays MPEG-TS; subtitles go to it as a file (whether it takes one depends on the device) or burnt into the picture.",
                    ),
                    50,
                ))
                .into(),
            heading(tr("Kodek obrazu", "Picture codec"), 8),
            ComboBox::new()
                .grid_row(8)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                .items_source(vec!["H.264".to_string(), "HEVC (H.265)".to_string()])
                .selected_index(VIDEO_CODECS.iter().position(|c| *c == self.config.video_codec).or(Some(0)))
                .on_selection_changed(context.callback(Msg::VideoCodec))
                .tip(wrap(
                    tr(
                        "H.264 přehraje každé zařízení. HEVC má při stejném obrazu zhruba poloviční datový tok (slabší Wi-Fi, 4K), ale umí ho jen novější zařízení a převod je náročnější: hodí se s převodem na grafické kartě (Pokročilé).",
                        "Any device plays H.264. HEVC takes about half the data for the same picture (a weak Wi-Fi, 4K), but only newer devices play it and converting to it takes more: best with the graphics card converting (Advanced).",
                    ),
                    50,
                ))
                .into(),
            heading(tr("Kodek zvuku", "Sound codec"), 9),
            ComboBox::new()
                .grid_row(9)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                .items_source(vec!["AC-3 (Dolby Digital)".to_string(), "AAC".to_string()])
                .selected_index(AUDIO_CODECS.iter().position(|c| *c == self.config.audio_codec).or(Some(0)))
                .on_selection_changed(context.callback(Msg::AudioCodec))
                .tip(wrap(
                    tr(
                        "AC-3 přehraje skoro každá televize a pošle ho dál do zesilovače (HDMI, optika) beze změny. AAC pro zařízení, která AC-3 neumí.",
                        "Nearly any TV plays AC-3 and passes it on to an amplifier (HDMI, optical) as it is. AAC for devices without AC-3.",
                    ),
                    50,
                ))
                .into(),
            CheckBox::new()
                .grid_row(10)
                .grid_column(1)
                .is_checked(self.config.volume_control)
                .content(checkbox_text(tr("Ovládat hlasitost zařízení z aplikací", "Control the device's volume from the apps")))
                .on_is_checked_changed(context.callback(|v: Option<bool>| Msg::VolumeControl(v.unwrap_or(false))))
                .tip(wrap(
                    tr(
                        "Hlasitost v aplikaci, ze které video posíláte, mění hlasitost zařízení. Vypnuté: hlasitost zařízení zůstane, jak je (třeba když ji ovládáte na zesilovači).",
                        "The volume in the app the video is sent from sets the device's. Off: the device's volume is left as it is (when an amplifier is turned instead, say).",
                    ),
                    50,
                ))
                .into(),
        ];
        // the second tab: what is rarely changed
        let advanced: Vec<View> = vec![
            heading(tr("Jazyk", "Language"), 0),
            ComboBox::new()
                .grid_row(0)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                // each in its own language
                .items_source(vec![tr("Podle Windows", "As Windows is set").to_string(), "Čeština".to_string(), "English".to_string()])
                .selected_index(UI_LANGUAGES.iter().position(|l| *l == self.config.language.trim()).or(Some(0)))
                .on_selection_changed(context.callback(Msg::Language))
                .tip(tr("Jazyk tohoto okna", "This window's language"))
                .into(),
            heading(tr("Port", "Port"), 1),
            NumberBox::new()
                .grid_row(1)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                .minimum(1.0)
                .maximum(65535.0)
                .value(self.port.trim().parse::<f64>().ok())
                .on_value_changed(context.callback(|v: Option<f64>| Msg::Port(v.map(|v| (v.round() as u32).to_string()).unwrap_or_default())))
                .tip(wrap(
                    tr("Port HTTP, který Cast Relay používá v místní síti (výchozí 18100).", "The HTTP port Cast Relay uses on the local network (default 18100)."),
                    50,
                ))
                .into(),
            heading(tr("Cesta k FFmpeg", "FFmpeg path"), 2),
            Grid::new()
                .grid_row(2)
                .grid_column(1)
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(8.0)
                .children((
                    TextBox::new()
                        // empty, the default: its hint says what it does
                        .text(self.config.ffmpeg.as_str())
                        .placeholder_text(tr("Automaticky (složka FFmpeg u Cast Relay nebo dle proměnné PATH)", "Automatic (the FFmpeg folder by Cast Relay or by the PATH variable)"))
                        .on_text_changed(context.callback(|t: Rc<str>| Msg::Ffmpeg(t.to_string())))
                        .tip(wrap(
                            tr(
                                "Cast Relay převádí video z YouTube programem FFmpeg do formátu, který zařízení přehraje. Bez něj se video nepřehraje. Prázdné: najde se sám (složka FFmpeg u Cast Relay, kam ho uloží tlačítko Stáhnout, nebo dle proměnné prostředí PATH); jinak vyberte ffmpeg.exe tlačítkem Procházet. Stáhnout ho jde z ffmpeg.org.",
                                "Cast Relay converts the video from YouTube with FFmpeg into a format the device plays. Without it nothing plays. Empty: it is found (the FFmpeg folder by Cast Relay, where Download puts it, or by the PATH environment variable); else pick ffmpeg.exe by Browse. It can be downloaded from ffmpeg.org.",
                            ),
                            50,
                        )),
                    Button::new().grid_column(1).min_width(RIGHT_BUTTON).content(tr("Procházet…", "Browse…")).on_click(context.callback(|()| Msg::FfmpegBrowse)),
                ))
                .into(),
            {
                let (glyph, text, color): (&str, String, Brush) = match &self.ffmpeg_check {
                    FfmpegCheck::Checking => ("\u{E895}", tr("Kontroluji…", "Checking…").to_string(), ThemeBrush::AccentText.into()),
                    FfmpegCheck::Found(t) => ("\u{E8FB}", t.clone(), Color::rgb(0x2E, 0x9E, 0x44).into()),
                    FfmpegCheck::Missing(why) => (
                        "\u{E783}",
                        format!("{why}: {}", tr("bez FFmpeg se video nepřehraje", "nothing plays without FFmpeg")),
                        ThemeBrush::SystemCritical.into(),
                    ),
                };
                let line: Vec<View> = vec![
                    FontIcon::new().glyph(glyph).font_size(12.0).foreground(color).vertical_alignment(VerticalAlignment::Center).into(),
                    TextBlock::new().text(text).font_size(12.0).opacity(0.8).text_trimming(TextTrimming::CharacterEllipsis).vertical_alignment(VerticalAlignment::Center).into(),
                ];
                StackPanel::new()
                    .grid_row(3)
                    .grid_column(1)
                    .orientation(Orientation::Horizontal)
                    .spacing(6.0)
                    .margin(Thickness::new(2.0, -4.0, 0.0, 0.0))
                    .children(line)
                    .into()
            },
            heading(tr("Úroveň logu", "Log level"), 4),
            ComboBox::new()
                .grid_row(4)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                .items_source(vec![
                    tr("Jen chyby", "Errors only").to_string(),
                    tr("Běžná", "Normal").to_string(),
                    tr("Podrobná", "Detailed").to_string(),
                ])
                .selected_index(crate::log::LEVELS.iter().position(|l| l.eq_ignore_ascii_case(self.config.log_level.trim())).or(Some(1)))
                .on_selection_changed(context.callback(Msg::LogLevel))
                .tip(wrap(
                    tr(
                        "Co se zapisuje do logu služby. Běžný: co se děje (castování, přehrávání, přetáčení, chyby). Podrobný: navíc hledání v síti a zprávy YouTube, pro hledání chyb.",
                        "What the service's log has. Normal: what happens (casts, playing, seeking, errors). Detailed: searches on the network and YouTube's messages too, for finding faults.",
                    ),
                    50,
                ))
                .into(),
            heading(tr("Převod obrazu", "Picture converted by"), 5),
            // while the cards are being tried: the box as it is, a ring in
            // place of its arrow
            if self.cards.is_none() {
                let shown = self.encoder_choices().into_iter().find(|c| c.0 == self.config.video_encoder).map(|c| c.1).unwrap_or_default();
                Border::new().grid_row(5).grid_column(1).width(SHORT_CHOICE).horizontal_alignment(HorizontalAlignment::Left).content(busy_box(shown)).into()
            } else {
                ComboBox::new()
                    .grid_row(5)
                    .grid_column(1)
                    .width(SHORT_CHOICE)
                    .horizontal_alignment(HorizontalAlignment::Left)
                    .items_source(self.encoder_choices().into_iter().map(|c| c.1).collect::<Vec<_>>())
                    .selected_index(self.encoder_choices().iter().position(|c| c.0 == self.config.video_encoder).or(Some(0)))
                    .on_selection_changed(context.callback(Msg::VideoEncoder))
                    .tip(wrap(
                        tr(
                            "Co převádí obraz. Grafická karta převádí několikrát rychleji než procesor a ulehčí mu, hlavně u HEVC. Nabízejí se karty, na kterých převod funguje: NVIDIA, AMD, Intel (nevyzkoušený). Když karta převádět nemůže, převádí procesor.",
                            "What converts the picture. A graphics card converts several times as fast as the processor and spares it, HEVC above all. Offered are the cards converting works on: NVIDIA, AMD, Intel (untried). When the card cannot convert, the processor does.",
                        ),
                        50,
                    ))
                    .into()
            },
            heading(tr("Datový tok do zařízení", "Data rate to the device"), 6),
            ComboBox::new()
                .grid_row(6)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                .items_source(vec![tr("Automaticky", "Automatic").to_string(), tr("Nejvýš 25 Mbit/s", "25 Mbit/s at most").to_string(), tr("Nejvýš 15 Mbit/s", "15 Mbit/s at most").to_string(), tr("Nejvýš 8 Mbit/s", "8 Mbit/s at most").to_string()])
                .selected_index(MAX_RATES.iter().position(|r| *r == self.config.max_rate_mbps).or(Some(0)))
                .on_selection_changed(context.callback(Msg::MaxRate))
                .tip(wrap(
                    tr(
                        "Kolik dat se posílá do zařízení. Automaticky: podle videa (Full HD zhruba 10 Mbit/s, HEVC méně). Strop pro slabší Wi-Fi, za cenu horšího obrazu.",
                        "How much data goes to the device. Automatic: as the video needs (Full HD about 10 Mbit/s, HEVC less). A limit for a weak Wi-Fi, at the cost of the picture.",
                    ),
                    50,
                ))
                .into(),
            heading(tr("Název", "Name"), 8),
            TextBox::new()
                .grid_row(8)
                .grid_column(1)
                .width(SHORT_CHOICE)
                .horizontal_alignment(HorizontalAlignment::Left)
                .text(self.config.label.clone())
                .placeholder_text(format!("{} {}", tr("Podle počítače:", "The computer's:"), crate::receiver::host_name()))
                .on_text_changed(context.callback(|t: Rc<str>| Msg::Label(t.to_string())))
                .tip(wrap(
                    tr(
                        "Jak se zařízení jmenují v aplikacích: „[TV]Samsung LED55 via DESKTOP“. Rozliší stejné zařízení nabízené z jiného počítače nebo telefonu.",
                        "How the devices are named in the apps: “[TV]Samsung LED55 via DESKTOP”. Tells the same device offered from another computer or phone apart.",
                    ),
                    50,
                ))
                .into(),
            heading_top(tr("Dostupnost v sítích", "Networks served"), 7, 7.0),
            // the radio buttons and the networks to tick under them, one row
            // (an empty row of its own would still be spaced)
            StackPanel::new()
                .grid_row(7)
                .grid_column(1)
                .spacing(6.0)
                .children(vec![
            // two radio buttons side by side, close (RadioButtons gave each
            // a column as wide as the row, and room above)
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(24.0)
                .children((
                    // "only those ticked" first: over the ticks under it
                    RadioButton::new()
                        .group_name("networks")
                        .min_width(0.0)
                        .is_checked(self.config.allowed_networks.is_some())
                        .content(tr("Vybrané sítě", "Chosen networks"))
                        .on_checked(context.callback(|v: Option<bool>| if v == Some(true) { Msg::NetworkMode(Some(1)) } else { Msg::NetworkMode(None) })),
                    RadioButton::new()
                        .group_name("networks")
                        .min_width(0.0)
                        .is_checked(self.config.allowed_networks.is_none())
                        .content(tr("Všechny sítě", "All networks"))
                        .on_checked(context.callback(|v: Option<bool>| if v == Some(true) { Msg::NetworkMode(Some(0)) } else { Msg::NetworkMode(None) })),
                ))
                .tip(wrap(
                    tr(
                        "Kde je Cast Relay dostupný: ve vybraných sítích třeba doma, ne v kavárně (síť se pozná podle routeru). Jinde se neohlásí a nic nepřijme. Sítě bez routeru (VPN) platí vždy. Vždy jen z místní sítě, ne z internetu.",
                        "Where Cast Relay is served: on the networks chosen, at home, say, not in a café (a network is told by its router). Elsewhere it doesn't announce itself nor take anything. Networks without a router (VPNs) always count. Always from the local network only, not the internet.",
                    ),
                    50,
                ))
                .into(),
                    self.networks_list(context).into(),
                ])
                .into(),

        ];
        ScrollViewer::new()
            .content(
                Grid::new()
                    .margin(Thickness::new(0.0, 0.0, STRIP_PADDING, 0.0))
                    .columns([GridLength::Pixel(190.0), GridLength::STAR])
                    .rows(vec![GridLength::Auto; 12])
                    .column_spacing(12.0)
                    .row_spacing(10.0)
                    .children(if self.tab == 1 { advanced } else { rows }),
            )
            .into()
    }

    fn save_bar(&self, context: &ViewContext<Self>) -> View {
        let restart = self.state == Some(State::Running) && self.path == service::config_path();
        // its right edge as the settings' and the strips' buttons'
        Grid::new()
            .margin(Thickness::new(0.0, 0.0, STRIP_PADDING, 0.0))
            .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
            .column_spacing(8.0)
            .children((
                TextBlock::new()
                    .text(self.path.display().to_string())
                    .opacity(0.6)
                    .font_size(12.0)
                    .text_trimming(TextTrimming::CharacterEllipsis)
                    .vertical_alignment(VerticalAlignment::Center)
                    .tip(tr("Soubor s nastavením", "The settings file")),

                // as Windows has them: the main one first (OK, Cancel)
                Button::new()
                    .grid_column(1)
                    .min_width(RIGHT_BUTTON)
                    .style(ButtonStyle::Accent)
                    .content(tr("Uložit", "Save"))
                    .is_enabled(self.busy.is_none() && self.changed())
                    .on_click(context.callback(|()| Msg::Save))
                    .tip(if restart {
                        tr("Uložit nastavení; služba ho převezme, až ji restartujete.", "Save the settings; the service takes them when you restart it.")
                    } else {
                        tr("Uložit nastavení", "Save the settings")
                    }),
                Button::new()
                    .grid_column(2)
                    .min_width(RIGHT_BUTTON)
                    .content(tr("Vrátit změny", "Revert"))
                    .is_enabled(self.busy.is_none() && self.changed())
                    .on_click(context.callback(|()| Msg::Revert))
                    .tip(tr("Vrátit nastavení na uložené", "Back to the settings saved")),
            ))
            .into()
    }

    /// The log's last lines, as many as there is room for (the newest at
    /// the bottom, as in a terminal; lines not wrapped, scrolled sideways),
    /// and a button to open all of it.
    fn log_view(&self, context: &ViewContext<Self>) -> View {
        let text = if self.log.is_empty() {
            tr("Log služby je prázdný, nebo služba není nainstalovaná.", "The service's log is empty, or the service is not installed.").to_string()
        } else {
            // the room under the strips, the tabs, and over the button: lines of 16 px
            let room = ((self.height - 300.0) / 16.0).max(5.0) as usize;
            let lines: Vec<&str> = self.log.lines().collect();
            lines[lines.len().saturating_sub(room)..].join("\n")
        };
        Grid::new()
            .rows([GridLength::STAR, GridLength::Auto])
            .row_spacing(10.0)
            .children((
                ScrollView::new()
                    .content_orientation(ScrollingContentOrientation::Horizontal)
                    .content(
                        TextBlock::new()
                            .text(text)
                            .font_family("Cascadia Mono, Consolas")
                            .font_size(12.0)
                            .line_height(16.0)
                            .is_text_selection_enabled(true)
                            .margin(Thickness::new(0.0, 0.0, STRIP_PADDING, 0.0)),
                    ),
                Button::new()
                    .grid_row(1)
                    .min_width(RIGHT_BUTTON)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .margin(Thickness::new(0.0, 0.0, STRIP_PADDING, 0.0))
                    .content(tr("Otevřít celý log", "Open the whole log"))
                    .on_click(context.callback(|()| Msg::OpenLog)),
            ))
            .into()
    }
}
