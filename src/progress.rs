use anyhow::Result;
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use std::{
    fmt::Write as _,
    io::IsTerminal,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Install-wide accounting. Only successfully verified files become completed files.
pub(crate) struct InstallProgress {
    bar: ProgressBar,
    state: Arc<Mutex<State>>,
}

#[derive(Debug)]
struct State {
    id: String,
    title: String,
    activity: String,
    resolving_since: Option<Instant>,
    server: String,
    current: String,
    last: String,
    planned: bool,
    file_basis: bool,
    stopped: bool,
    files: usize,
    completed: usize,
    cached: usize,
    known_bytes: u64,
    unknown: usize,
    processed: u64,
    network: u64,
    connections: usize,
    transfers: usize,
    max_connections: usize,
    transfer_started: Option<Instant>,
    transfer_elapsed: Duration,
    success: bool,
}

impl State {
    fn new(id: &str) -> Self {
        Self {
            id: clean(id),
            title: "Installing Minecraft".into(),
            activity: "Resolving manifest".into(),
            resolving_since: Some(Instant::now()),
            server: "--".into(),
            current: "--".into(),
            last: "--".into(),
            planned: false,
            file_basis: false,
            stopped: false,
            files: 0,
            completed: 0,
            cached: 0,
            known_bytes: 0,
            unknown: 0,
            processed: 0,
            network: 0,
            connections: 0,
            transfers: 0,
            max_connections: 1,
            transfer_started: None,
            transfer_elapsed: Duration::ZERO,
            success: false,
        }
    }
    fn stop_transfer(&mut self, now: Instant) {
        if let Some(start) = self.transfer_started.take() {
            self.transfer_elapsed += now.saturating_duration_since(start);
        }
    }
    fn rate(&self, now: Instant) -> f64 {
        let elapsed = self.transfer_elapsed
            + self
                .transfer_started
                .map_or(Duration::ZERO, |start| now.saturating_duration_since(start));
        if elapsed.is_zero() {
            0.0
        } else {
            self.network as f64 / elapsed.as_secs_f64()
        }
    }
    // Pick the basis once: discovering HTTP sizes must never move the bar backwards.
    fn percent(&self) -> Option<u64> {
        if self.success {
            return Some(100);
        }
        if !self.planned {
            return None;
        }
        let fraction = if self.file_basis {
            if self.files == 0 {
                0.0
            } else {
                self.completed as f64 / self.files as f64
            }
        } else if self.known_bytes == 0 {
            0.0
        } else {
            self.processed as f64 / self.known_bytes as f64
        };
        Some((fraction * 100.0).floor().min(99.0) as u64)
    }
    fn render(&self, width: usize, now: Instant) -> String {
        let width = width.max(4);
        let inner = width - 4;
        let mut out = String::new();
        let edge = format!("+{}+", "-".repeat(width - 2));
        let _ = writeln!(out, "{edge}");
        let mut row = |text: String| {
            let text = if console::measure_text_width(&text) > inner {
                console::truncate_str(&text, inner, &"..."[..inner.min(3)])
            } else {
                std::borrow::Cow::Borrowed(text.as_str())
            };
            let padding = inner.saturating_sub(console::measure_text_width(&text));
            let _ = writeln!(out, "| {text}{} |", " ".repeat(padding));
        };
        row(format!("{} {}", self.title, self.id));
        let activity = &self.activity;
        if width >= 70 {
            row(format!(
                "{:<24} {:<13} {}",
                "Server", "Connections", "State"
            ));
            let server = console::pad_str(&self.server, 24, console::Alignment::Left, Some("..."));
            let connections = format!("{}/{}", self.connections, self.max_connections);
            row(format!("{server} {connections:<13} {activity}"));
        } else {
            row(format!("Server: {}", self.server));
            row(format!(
                "Connections: {}/{}",
                self.connections, self.max_connections
            ));
            row(format!("State: {activity}"));
        }
        if let Some(start) = self.resolving_since {
            row(format!(
                "Elapsed: {}s",
                now.saturating_duration_since(start).as_secs()
            ));
        }
        row(format!("File: {}", self.current));
        row(format!("Last: {}", self.last));
        let percentage = self
            .percent()
            .map_or_else(|| "--%".into(), |p| format!("{p}%"));
        let progress_label = if self.file_basis {
            format!("{percentage} files")
        } else {
            percentage
        };
        let bar_width = inner.saturating_sub(3 + console::measure_text_width(&progress_label));
        let filled = self.percent().unwrap_or(0) as usize * bar_width / 100;
        row(format!(
            "[{}{}] {progress_label}",
            "=".repeat(filled),
            "-".repeat(bar_width - filled)
        ));
        let files = if self.planned {
            format!(
                "Files: {}/{}  Cached: {}",
                self.completed, self.files, self.cached
            )
        } else {
            "Files: --/--  Cached: 0".into()
        };
        let total = if self.planned && self.unknown == 0 {
            bytes(self.known_bytes)
        } else {
            "unknown".into()
        };
        let data = format!("Data: {} / {total}", bytes(self.processed));
        if width >= 70
            && console::measure_text_width(&files) + console::measure_text_width(&data) + 3 <= inner
        {
            row(format!("{files}   {data}"));
        } else {
            row(files);
            row(data);
        }
        let rate = self.rate(now);
        let eta = if self.success {
            "0s".into()
        } else if self.planned && self.unknown == 0 && rate > 0.0 {
            format!(
                "{}s",
                ((self.known_bytes.saturating_sub(self.processed)) as f64 / rate).ceil() as u64
            )
        } else {
            "--".into()
        };
        let speed = format!("Speed: {}/s", bytes(rate as u64));
        let eta = format!("ETA: {eta}");
        if console::measure_text_width(&speed) + console::measure_text_width(&eta) + 2 <= inner {
            row(format!("{speed}  {eta}"));
        } else {
            row(speed);
            row(eta);
        }
        out.push_str(&edge);
        out
    }
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct ProgressObserver(Arc<Mutex<State>>);
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct ProgressSnapshot {
    pub processed: u64,
    pub total: Option<u64>,
    pub network: u64,
    pub completed: usize,
    pub cached: usize,
    pub stopped: bool,
    pub success: bool,
}
#[cfg(test)]
impl ProgressObserver {
    pub(crate) fn render_after(&self, elapsed: Duration) -> String {
        let state = self.0.lock().unwrap();
        let now = state.resolving_since.unwrap_or_else(Instant::now) + elapsed;
        state.render(80, now)
    }
    pub(crate) fn snapshot(&self) -> ProgressSnapshot {
        let state = self.0.lock().unwrap();
        ProgressSnapshot {
            processed: state.processed,
            total: (state.planned && state.unknown == 0).then_some(state.known_bytes),
            network: state.network,
            completed: state.completed,
            cached: state.cached,
            stopped: state.stopped,
            success: state.success,
        }
    }
}
impl InstallProgress {
    #[cfg(test)]
    pub(crate) fn observer(&self) -> ProgressObserver {
        ProgressObserver(Arc::clone(&self.state))
    }
    pub(crate) fn new(id: &str) -> Result<Self> {
        Self::with_title("Installing Minecraft", id)
    }
    pub(crate) fn with_title(title: &str, id: &str) -> Result<Self> {
        let mut initial = State::new(id);
        initial.title = clean(title);
        let state = Arc::new(Mutex::new(initial));
        let shared = Arc::clone(&state);
        let terminal = terminal_enabled(
            std::io::stderr().is_terminal(),
            std::env::var("TERM").ok().as_deref(),
        );
        let color = color_enabled(terminal, std::env::var_os("NO_COLOR").is_some());
        let style = ProgressStyle::with_template("{panel}")?.with_key(
            "panel",
            move |_: &indicatif::ProgressState, writer: &mut dyn std::fmt::Write| {
                let width = usize::from(console::Term::stderr().size().1).clamp(4, 80);
                let plain = shared.lock().unwrap().render(width, Instant::now());
                let _ = writer.write_str(&accent_panel(&plain, color));
            },
        );
        let bar = ProgressBar::new_spinner();
        bar.set_draw_target(if terminal {
            ProgressDrawTarget::stderr_with_hz(10)
        } else {
            ProgressDrawTarget::hidden()
        });
        bar.set_style(style);
        bar.enable_steady_tick(Duration::from_millis(100));
        Ok(Self { bar, state })
    }
    pub(crate) fn resolving(&mut self, activity: &str, url: Option<&str>) {
        {
            let mut state = self.state.lock().unwrap();
            let now = Instant::now();
            state.stop_transfer(now);
            state.resolving_since = Some(now);
            state.activity = format!("Resolving: {}", clean(activity));
            state.server = host(url);
        }
        self.bar.tick();
    }
    pub(crate) fn checking_installation(&mut self) {
        {
            let mut state = self.state.lock().unwrap();
            state.activity = "Checking installed Minecraft files".into();
            state.resolving_since = Some(Instant::now());
        }
        self.bar.tick();
    }
    pub(crate) fn finish_check(&mut self) {
        self.finish_with_message("Minecraft files verified");
    }
    pub(crate) fn finish_with_message(&mut self, message: &str) {
        {
            let mut state = self.state.lock().unwrap();
            state.stop_transfer(Instant::now());
            state.resolving_since = None;
            state.success = true;
            state.activity = clean(message);
        }
        self.bar.finish();
        self.bar.disable_steady_tick();
    }
    pub(crate) fn plan(&mut self, sizes: impl IntoIterator<Item = Option<u64>>) {
        let mut state = self.state.lock().unwrap();
        state.planned = true;
        state.resolving_since = None;
        for size in sizes {
            state.files += 1;
            if let Some(size) = size {
                state.known_bytes = state.known_bytes.saturating_add(size);
            } else {
                state.unknown += 1;
            }
        }
        state.file_basis = state.unknown != 0;
        state.activity = "Preparing files".into();
    }
    pub(crate) fn set_concurrency(&self, count: usize) {
        self.state.lock().unwrap().max_connections = count;
    }
    pub(crate) fn begin(&self, label: &str, url: &str, size: Option<u64>) -> DownloadProgress {
        let label = clean(label);
        {
            let mut state = self.state.lock().unwrap();
            state.current = label.clone();
            state.server = host(Some(url));
            state.activity = "Checking cache".into();
        }
        DownloadProgress {
            state: Arc::clone(&self.state),
            label,
            size,
            bytes: 0,
            connected: false,
            transferring: false,
        }
    }
    pub(crate) fn verifying(&mut self) {
        let mut state = self.state.lock().unwrap();
        state.stop_transfer(Instant::now());
        state.activity = "Verifying installation".into();
    }
    pub(crate) fn finish(&mut self) {
        self.finish_with_message("Installed successfully");
    }
}
pub(crate) struct DownloadProgress {
    state: Arc<Mutex<State>>,
    label: String,
    size: Option<u64>,
    bytes: u64,
    connected: bool,
    transferring: bool,
}
impl DownloadProgress {
    pub(crate) fn connecting(&mut self) {
        let mut state = self.state.lock().unwrap();
        if !self.connected {
            state.connections += 1;
            self.connected = true;
        }
        state.activity = "Connecting / waiting for response".into();
    }
    pub(crate) fn response_size(&mut self, size: Option<u64>) {
        let mut state = self.state.lock().unwrap();
        if self.size.is_none() {
            if let Some(size) = size {
                self.size = Some(size);
                state.unknown -= 1;
                state.known_bytes = state.known_bytes.saturating_add(size);
            }
        }
        if !self.connected {
            state.connections += 1;
            self.connected = true;
        }
        if !self.transferring {
            if state.transfers == 0 {
                state.transfer_started = Some(Instant::now());
            }
            state.transfers += 1;
            self.transferring = true;
        }
        state.activity = "Downloading".into();
    }
    pub(crate) fn advance(&mut self, bytes: u64) {
        self.bytes += bytes;
        let mut state = self.state.lock().unwrap();
        state.processed += bytes;
        state.network += bytes;
    }
    pub(crate) fn cached(&mut self, bytes: u64) {
        let mut state = self.state.lock().unwrap();
        if self.size.is_none() {
            state.unknown -= 1;
            state.known_bytes = state.known_bytes.saturating_add(bytes);
        }
        state.processed += bytes;
        state.cached += 1;
        state.completed += 1;
        state.last = self.label.clone();
        state.activity = if state.transfers > 0 {
            "Downloading"
        } else {
            "Cached"
        }
        .into();
    }
    pub(crate) fn completed(&mut self) {
        let mut state = self.state.lock().unwrap();
        if self.size.is_none() {
            state.unknown -= 1;
            state.known_bytes = state.known_bytes.saturating_add(self.bytes);
        }
        state.completed += 1;
        state.last = self.label.clone();
        state.activity = if state.transfers > usize::from(self.transferring) {
            "Downloading"
        } else {
            "Verified"
        }
        .into();
    }
}
impl Drop for DownloadProgress {
    fn drop(&mut self) {
        if self.connected {
            let mut state = self.state.lock().unwrap();
            state.connections -= 1;
            if self.transferring {
                state.transfers -= 1;
                if state.transfers == 0 {
                    state.stop_transfer(Instant::now());
                }
            }
        }
    }
}
impl Drop for InstallProgress {
    fn drop(&mut self) {
        self.bar.disable_steady_tick();
        let success = {
            let mut state = self.state.lock().unwrap();
            state.stopped = true;
            state.stop_transfer(Instant::now());
            if !state.success {
                state.activity = "Installation stopped".into();
            }
            state.success
        };
        if !success {
            self.bar.abandon();
        }
    }
}
fn color_enabled(terminal: bool, no_color: bool) -> bool {
    terminal && !no_color
}
fn accent_panel(plain: &str, color: bool) -> std::borrow::Cow<'_, str> {
    if !color {
        return std::borrow::Cow::Borrowed(plain);
    }
    let green = console::Style::new().green().force_styling(true);
    let cyan = console::Style::new().cyan().force_styling(true);
    let title = console::Style::new().bold().force_styling(true);
    let mut out = String::with_capacity(plain.len() + 512);
    for (index, line) in plain.lines().enumerate() {
        if index != 0 {
            out.push('\n');
        }
        if let Some(content) = line
            .strip_prefix("| ")
            .and_then(|line| line.strip_suffix(" |"))
        {
            let _ = write!(out, "{} ", green.apply_to("|"));
            if content.starts_with('[') {
                let _ = write!(out, "{}", cyan.apply_to(content));
            } else if content.starts_with("Installing Minecraft") {
                let _ = write!(out, "{}", title.apply_to(content));
            } else if content.starts_with("Server ") {
                let _ = write!(out, "{}", green.apply_to(content));
            } else if let Some((label, value)) = content.split_once(':') {
                let _ = write!(out, "{}{}", green.apply_to(format_args!("{label}:")), value);
            } else {
                out.push_str(content);
            }
            let _ = write!(out, " {}", green.apply_to("|"));
        } else {
            let _ = write!(out, "{}", green.apply_to(line));
        }
    }
    std::borrow::Cow::Owned(out)
}
fn terminal_enabled(is_terminal: bool, term: Option<&str>) -> bool {
    is_terminal && term != Some("dumb")
}
fn host(url: Option<&str>) -> String {
    url.and_then(|url| reqwest::Url::parse(url).ok())
        .and_then(|url| url.host_str().map(clean))
        .unwrap_or_else(|| "--".into())
}
fn clean(text: &str) -> String {
    // Strip entire ANSI sequences, then disallow terminal controls including line breaks.
    console::strip_ansi_codes(text).chars().filter(|c| !c.is_control() && !matches!(*c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')).collect()
}
fn bytes(value: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut amount = value as f64;
    let mut unit = 0;
    while amount >= 1024.0 && unit < UNITS.len() - 1 {
        amount /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{value} B")
    } else {
        format!("{amount:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_policy_and_plain_rendering() {
        assert!(!terminal_enabled(false, Some("xterm")));
        assert!(!terminal_enabled(true, Some("dumb")));
        assert!(terminal_enabled(true, None));
        assert!(terminal_enabled(true, Some("xterm")));
        assert!(!color_enabled(true, true));
        assert!(!color_enabled(false, false));
        assert!(color_enabled(true, false));
        for width in [40, 80] {
            let plain = State::new("test").render(width, Instant::now());
            assert!(!accent_panel(&plain, false).contains('\x1b'));
            let colored = accent_panel(&plain, true);
            assert!(colored.contains('\x1b'));
            assert_eq!(console::strip_ansi_codes(&colored), plain);
            assert!(
                colored
                    .lines()
                    .all(|line| console::measure_text_width(line) <= width)
            );
        }
    }
    #[test]
    fn component_displays_waiting_before_response() {
        let mut progress =
            InstallProgress::with_title("Installing Fabric for Minecraft", "1.0").unwrap();
        progress.resolving(
            "Fetching Fabric loaders",
            Some("https://meta.fabricmc.net/loader"),
        );
        {
            let state = progress.state.lock().unwrap();
            let panel = state.render(80, Instant::now());
            assert!(panel.contains("Installing Fabric for Minecraft 1.0"));
            assert!(panel.contains("Resolving: Fetching Fabric loaders"));
            assert!(panel.contains("meta.fabricmc.net"));
        }
        progress.plan([None]);
        let mut transfer =
            progress.begin("loader.jar", "https://maven.fabricmc.net/loader.jar", None);
        transfer.connecting();
        let panel = progress.state.lock().unwrap().render(80, Instant::now());
        assert!(panel.contains("Connecting / waiting for response"));
        assert!(panel.contains("loader.jar"));
        assert!(panel.contains("maven.fabricmc.net"));
    }
    #[test]
    fn waiting_connections_and_overlapping_transfers_are_accounted_separately() {
        let mut progress = InstallProgress::new("parallel").unwrap();
        progress.plan([Some(1), Some(1)]);
        let mut first = progress.begin("first", "https://example.com/a", Some(1));
        let mut second = progress.begin("second", "https://example.com/b", Some(1));
        first.connecting();
        second.connecting();
        {
            let state = progress.state.lock().unwrap();
            assert_eq!((state.connections, state.transfers), (2, 0));
            assert!(state.transfer_started.is_none());
        }
        first.response_size(None);
        drop(first);
        {
            let state = progress.state.lock().unwrap();
            assert_eq!((state.connections, state.transfers), (1, 0));
            assert!(state.transfer_started.is_none());
        }
        drop(second);
        assert_eq!(progress.state.lock().unwrap().connections, 0);
    }
    #[test]
    fn finishing_with_a_live_transfer_preserves_its_connection_accounting() {
        let mut progress = InstallProgress::new("test").unwrap();
        progress.plan([Some(1)]);
        let mut file = progress.begin("file", "https://example.com", Some(1));
        file.connecting();
        file.response_size(None);
        progress.finish_with_message("Manifest ready\n\x1b[31m!");
        drop(file);
        let state = progress.state.lock().unwrap();
        assert_eq!((state.connections, state.transfers), (0, 0));
        assert!(state.success);
        assert_eq!(state.activity, "Manifest ready!");
        assert!(state.resolving_since.is_none());
    }
    #[test]
    fn panel_handles_extremely_narrow_terminal_widths() {
        let state = State::new("test");
        for width in 4..=8 {
            let rendered = state.render(width, Instant::now());
            assert!(
                rendered
                    .lines()
                    .all(|line| console::measure_text_width(line) <= width)
            );
        }
    }
    #[test]
    fn rate_uses_only_transferred_bytes_and_transfer_time() {
        let mut state = State::new("test");
        state.processed = 10_000;
        state.network = 100;
        state.cached = 9;
        state.transfer_elapsed = Duration::from_secs(2);
        assert_eq!(state.rate(Instant::now()), 50.0);
    }
    #[test]
    fn cumulative_files_and_cached_bytes_do_not_inflate_network_rate() {
        let mut progress = InstallProgress::new("test").unwrap();
        progress.plan([Some(100), Some(200)]);
        let mut file = progress.begin("library", "https://example.com/file", Some(100));
        file.response_size(None);
        file.advance(50);
        assert_eq!(progress.state.lock().unwrap().percent(), Some(16));
        file.advance(50);
        file.completed();
        drop(file);
        let mut file = progress.begin("client", "https://example.com/client", Some(200));
        file.cached(200);
        let state = progress.state.lock().unwrap();
        assert_eq!(
            (
                state.completed,
                state.cached,
                state.processed,
                state.network
            ),
            (2, 1, 300, 100)
        );
        assert_eq!(state.percent(), Some(99));
        assert!(state.render(80, Instant::now()).contains("Last: client"));
    }
    #[test]
    fn unknown_sizes_stay_unknown_until_response_or_verified_completion() {
        let mut progress = InstallProgress::new("test").unwrap();
        progress.plan([None, None]);
        let mut file = progress.begin("http length", "https://example.com", None);
        file.response_size(Some(10));
        file.advance(5);
        {
            let state = progress.state.lock().unwrap();
            assert_eq!(state.processed, 5);
            assert_eq!(state.completed, 0);
            assert_eq!(state.percent(), Some(0));
        }
        file.advance(5);
        file.completed();
        drop(file);
        let mut file = progress.begin("chunked", "https://example.com", None);
        file.response_size(None);
        file.advance(7);
        {
            let state = progress.state.lock().unwrap();
            assert_eq!(state.completed, 1);
            assert!(state.render(40, Instant::now()).contains("unknown"));
        }
        file.completed();
        let state = progress.state.lock().unwrap();
        assert_eq!(
            (state.known_bytes, state.processed, state.completed),
            (17, 17, 2)
        );
        assert_eq!(state.percent(), Some(99));
    }
    #[test]
    fn overlapping_transfers_keep_independent_sizes_and_connections() {
        let mut progress = InstallProgress::new("parallel").unwrap();
        progress.plan([None, None, Some(3)]);
        progress.set_concurrency(3);
        let mut first = progress.begin("first", "https://example.com/a", None);
        let mut second = progress.begin("second", "https://example.com/b", None);
        let mut cached = progress.begin("cached", "https://example.com/c", Some(3));
        first.response_size(Some(4));
        second.response_size(None);
        first.advance(4);
        second.advance(2);
        cached.cached(3);
        first.completed();
        drop(first);
        {
            let state = progress.state.lock().unwrap();
            assert_eq!(
                (
                    state.connections,
                    state.completed,
                    state.cached,
                    state.processed,
                    state.network
                ),
                (1, 2, 1, 9, 6)
            );
            assert_eq!(state.unknown, 1);
            assert_eq!(state.last, "first");
        }
        second.completed();
        drop(second);
        let state = progress.state.lock().unwrap();
        assert_eq!(
            (
                state.connections,
                state.unknown,
                state.known_bytes,
                state.completed
            ),
            (0, 0, 9, 3)
        );
        assert_eq!(state.last, "second");
    }
    #[test]
    fn failed_transfer_is_not_a_completed_file() {
        let mut progress = InstallProgress::new("test").unwrap();
        progress.plan([Some(4)]);
        let mut file = progress.begin("bad.jar", "https://example.com", Some(4));
        file.response_size(None);
        file.advance(4);
        let state = progress.state.lock().unwrap();
        assert_eq!(state.completed, 0);
        assert_eq!(state.last, "--");
        assert!(!state.render(80, Instant::now()).contains("100%"));
    }
    #[test]
    fn empty_zero_and_cache_only_plans_require_success_verification() {
        for sizes in [vec![], vec![Some(0)], vec![Some(2)]] {
            let mut progress = InstallProgress::new("test").unwrap();
            progress.plan(sizes.iter().copied());
            for size in sizes {
                let mut file = progress.begin("cached", "https://example.com", size);
                file.cached(size.unwrap());
            }
            assert_ne!(progress.state.lock().unwrap().percent(), Some(100));
            assert_eq!(progress.state.lock().unwrap().network, 0);
            progress.finish();
            assert_eq!(progress.state.lock().unwrap().percent(), Some(100));
        }
    }
    #[test]
    fn percentage_suffix_is_visible_at_every_progress_stage() {
        let mut state = State::new("test");
        state.planned = true;
        state.known_bytes = 100;
        state.files = 1;
        for width in [40, 80] {
            for (processed, success, expected) in [
                (0, false, "0%"),
                (25, false, "25%"),
                (50, false, "50%"),
                (75, false, "75%"),
                (100, false, "99%"),
                (100, true, "100%"),
            ] {
                state.processed = processed;
                state.success = success;
                let rendered = state.render(width, Instant::now());
                let bar = rendered
                    .lines()
                    .find(|line| line.starts_with("| ["))
                    .unwrap();
                assert!(bar.contains(&format!("] {expected}")), "{bar}");
                assert!(!bar.contains("..."));
                assert!(console::measure_text_width(bar) <= width);
            }
        }
    }
    #[test]
    fn panel_fits_narrow_terminals_and_sanitizes_remote_labels() {
        let mut progress = InstallProgress::new("版本\n\x1b[31mtest").unwrap();
        progress.plan([Some(1)]);
        progress.begin(
            &"音楽\r\n\x1b[2J资源".repeat(30),
            "https://user:secret@example.com:123/path",
            Some(1),
        );
        for width in [40, 80] {
            let rendered = progress.state.lock().unwrap().render(width, Instant::now());
            assert!(
                rendered
                    .lines()
                    .all(|line| console::measure_text_width(line) <= width)
            );
            assert!(!rendered.contains('\x1b'));
            assert!(!rendered.contains('\r'));
            assert!(rendered.contains("Server"));
            assert!(rendered.contains("example.com"));
            assert!(!rendered.contains("secret"));
            assert!(rendered.contains("Connections"));
            assert!(rendered.contains("Checking cache"));
            assert!(rendered.contains("Speed: 0 B/s"));
            assert!(rendered.contains("ETA: --"));
        }
    }
}
