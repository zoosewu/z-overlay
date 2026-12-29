//! Checks for updates and installs them as zoo-release describes
//! (docs/UPDATE.md and docs/UI.md in https://github.com/zoosewu/zoo-release).
//! Network work runs on background threads that report back through a
//! channel, which the app's tick drains on the UI thread.

use crate::app::{ABOUT_TAB, Shared, State, save_settings};
use crate::{MainWindow, ProjectCard, UpdateFailure, UpdatePhase, UpdateStatus};
use slint::{ComponentHandle, Image, ModelRc, SharedPixelBuffer, VecModel};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use z_overlay::net::{self, Fetched};
use z_overlay::projects::{ALL_PROJECTS_URL, ProjectCache};
use z_overlay::system::open;
use z_overlay::update::{
    REPOSITORY, Unavailable, current_version, install_pending, installable, old_executable,
    pending_executable,
};
use zoo_update::{Availability, Manifest, Version, keys, manifest_url, release_page_url};

pub const UPDATED_ARG: &str = "--updated";
/// The first automatic check waits this long after the start.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(60);
/// How often to see whether an automatic check is due.
const DUE_INTERVAL: Duration = Duration::from_secs(60);
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;
/// Covers are shrunk to twice the size they are shown at.
const COVER_SIZE: (u32, u32) = (192, 120);
/// Beside the settings; everything in it can be loaded again.
const CACHE_DIR_NAME: &str = "cache";

/// What a background thread found.
enum Event {
    /// `None` when no release has a `latest.json` yet.
    Checked {
        manual: bool,
        result: Result<Option<Manifest>, String>,
    },
    Progress(f32),
    /// The version now waiting next to the executable; `None` when cancelled.
    Downloaded(Result<Option<Version>, Failure>),
    /// The release has nothing for this platform: send the user to its page.
    NoDownload(Option<Version>),
    /// The cached project list or covers may have changed.
    Projects {
        done: bool,
    },
}

#[derive(Debug)]
enum Failure {
    Signature,
    Network,
    Other(String),
}

impl Failure {
    fn other(error: impl ToString) -> Self {
        Failure::Other(error.to_string())
    }
}

pub struct Updater {
    sender: Sender<Event>,
    receiver: Receiver<Event>,
    next_due_check: Instant,
    checking: bool,
    /// The last check the user asked for failed.
    check_failed: bool,
    /// "Later" was chosen: no banner offer until the next start.
    dismissed: bool,
    phase: UpdatePhase,
    /// The version being downloaded or waiting to be installed.
    pending: Option<Version>,
    cancel: Arc<AtomicBool>,
    loading_projects: bool,
    project_links: Vec<String>,
}

impl Default for Updater {
    fn default() -> Self {
        let (sender, receiver) = channel();
        Self {
            sender,
            receiver,
            next_due_check: Instant::now() + FIRST_CHECK_DELAY,
            checking: false,
            check_failed: false,
            dismissed: false,
            phase: UpdatePhase::Idle,
            pending: None,
            cancel: Arc::default(),
            loading_projects: false,
            project_links: Vec::new(),
        }
    }
}

/// Wires the banner and the About page to `state`.
pub fn connect(ui: &MainWindow, state: &Shared) {
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    let handler = |action: fn(&MainWindow, &mut State)| {
        let weak = ui.as_weak();
        let state = Rc::clone(state);
        move || {
            if let Some(ui) = weak.upgrade() {
                action(&ui, &mut state.borrow_mut());
            }
        }
    };
    ui.on_update_notes(handler(|_, state| {
        let _ = open(&release_page_url(
            REPOSITORY,
            state.settings.update.latest_version(),
        ));
    }));
    ui.on_update_manual(handler(|_, state| {
        let _ = open(&release_page_url(REPOSITORY, state.updater.pending));
    }));
    ui.on_update_skip(handler(|ui, state| {
        if let Some(version) = state.settings.update.latest_version() {
            state.settings.update.skip(version);
            save_settings(ui, state);
        }
        refresh(ui, state);
    }));
    ui.on_update_later(handler(|ui, state| {
        state.updater.dismissed = true;
        if state.updater.phase == UpdatePhase::Failed {
            state.updater.phase = UpdatePhase::Idle;
        }
        refresh(ui, state);
    }));
    ui.on_update_install(handler(install));
    ui.on_update_cancel(handler(|_, state| {
        state.updater.cancel.store(true, Ordering::Relaxed);
    }));
    ui.on_update_restart(handler(restart));
    ui.on_check_updates(handler(|ui, state| check(ui, state, true)));
    ui.on_about_opened(handler(open_projects));
    let weak = ui.as_weak();
    let shared = Rc::clone(state);
    ui.on_auto_check_toggled(move |enabled| {
        if let Some(ui) = weak.upgrade() {
            let state = &mut shared.borrow_mut();
            state.settings.update.auto_check = enabled;
            save_settings(&ui, state);
        }
    });
    ui.on_open_link(|link| {
        let page = match link.as_str() {
            "releases" => release_page_url(REPOSITORY, None),
            "issues" => format!("https://github.com/{REPOSITORY}/issues"),
            "license" => format!("https://github.com/{REPOSITORY}/blob/main/LICENSE"),
            "all-projects" => ALL_PROJECTS_URL.to_string(),
            _ => format!("https://github.com/{REPOSITORY}"),
        };
        let _ = open(&page);
    });
    let shared = Rc::clone(state);
    ui.on_project_clicked(move |index| {
        let state = shared.borrow();
        if let Some(link) = usize::try_from(index)
            .ok()
            .and_then(|index| state.updater.project_links.get(index))
        {
            let _ = open(link);
        }
    });
    clean_up();
    refresh(ui, &state.borrow());
}

/// Handles what the background threads found, and starts a due check.
pub fn poll(ui: &MainWindow, state: &mut State) {
    while let Ok(event) = state.updater.receiver.try_recv() {
        handle(ui, state, event);
    }
    let updater = &mut state.updater;
    if Instant::now() >= updater.next_due_check {
        updater.next_due_check = Instant::now() + DUE_INTERVAL;
        if !updater.checking && state.settings.update.check_due(now()) {
            check(ui, state, false);
        }
    }
}

fn handle(ui: &MainWindow, state: &mut State, event: Event) {
    let updater = &mut state.updater;
    match event {
        Event::Checked { manual, result } => {
            updater.checking = false;
            match result {
                Ok(manifest) => {
                    updater.check_failed = false;
                    let update = &mut state.settings.update;
                    match manifest {
                        Some(manifest) => update.record_check(now(), &manifest),
                        None => {
                            update.last_check = Some(now());
                            update.latest = None;
                        }
                    }
                    save_settings(ui, state);
                    if !manual {
                        // So About has the projects ready when it is first opened.
                        update_projects(state, true);
                    }
                }
                // Automatic checks fail quietly and try again later.
                Err(_) => updater.check_failed = manual,
            }
        }
        Event::Progress(progress) => {
            if updater.phase == UpdatePhase::Downloading {
                ui.set_update_progress(progress);
            }
            return;
        }
        Event::Downloaded(Ok(Some(version))) => {
            updater.pending = Some(version);
            updater.phase = UpdatePhase::Ready;
        }
        Event::Downloaded(Ok(None)) => updater.phase = UpdatePhase::Idle,
        Event::Downloaded(Err(failure)) => {
            let (kind, detail) = match failure {
                Failure::Signature => (UpdateFailure::Signature, String::new()),
                Failure::Network => (UpdateFailure::Network, String::new()),
                Failure::Other(detail) => (UpdateFailure::Other, detail),
            };
            ui.set_update_failure(kind);
            ui.set_update_error(detail.into());
            updater.phase = UpdatePhase::Failed;
        }
        Event::NoDownload(version) => {
            updater.phase = UpdatePhase::Idle;
            let _ = open(&release_page_url(REPOSITORY, version));
        }
        Event::Projects { done } => {
            updater.loading_projects = !done;
            if ui.get_tab() == ABOUT_TAB {
                show_projects(ui, state);
            }
            return;
        }
    }
    refresh(ui, state);
}

/// Shows the update state on the banner and the About page.
fn refresh(ui: &MainWindow, state: &State) {
    let updater = &state.updater;
    let update = &state.settings.update;
    let current = current_version();
    let availability = update.availability(current);
    let shown = updater
        .pending
        .or(availability.version())
        .map(|version| version.to_string())
        .unwrap_or_default();
    ui.set_update_version(shown.into());
    ui.set_update_phase(updater.phase);
    ui.set_update_banner(!updater.dismissed && update.should_show_banner(current));
    ui.set_update_status(if updater.checking {
        UpdateStatus::Checking
    } else if updater.check_failed {
        UpdateStatus::CheckFailed
    } else if availability != Availability::UpToDate {
        UpdateStatus::Available
    } else if update.last_check.is_some() {
        UpdateStatus::Latest
    } else {
        UpdateStatus::Unknown
    });
    ui.set_auto_check(update.auto_check);
    let (day, date, time) = update.last_check.map(last_checked).unwrap_or_default();
    ui.set_last_check_day(day);
    ui.set_last_check_date(date.into());
    ui.set_last_check_time(time.into());
}

fn check(ui: &MainWindow, state: &mut State, manual: bool) {
    if state.updater.checking {
        return;
    }
    state.updater.checking = true;
    state.updater.check_failed = false;
    let sender = state.updater.sender.clone();
    std::thread::spawn(move || {
        let result = fetch_manifest().map_err(|error| error.to_string());
        let _ = sender.send(Event::Checked { manual, result });
    });
    refresh(ui, state);
}

fn fetch_manifest() -> z_overlay::Result<Option<Manifest>> {
    match net::get(&manifest_url(REPOSITORY), MAX_MANIFEST)? {
        Fetched::Body(body) => Ok(Some(Manifest::parse(&String::from_utf8(body)?)?)),
        Fetched::NotFound => Ok(None),
    }
}

/// Downloads the newest release next to the executable, once it is verified.
fn install(ui: &MainWindow, state: &mut State) {
    let updater = &mut state.updater;
    if matches!(updater.phase, UpdatePhase::Downloading | UpdatePhase::Ready) {
        return;
    }
    updater.phase = UpdatePhase::Downloading;
    updater.pending = state.settings.update.latest_version();
    updater.cancel = Arc::default();
    ui.set_update_progress(0.0);
    let sender = updater.sender.clone();
    let cancel = Arc::clone(&updater.cancel);
    std::thread::spawn(move || {
        let event = download(&sender, &cancel);
        let _ = sender.send(event);
    });
    refresh(ui, state);
}

fn download(sender: &Sender<Event>, cancel: &AtomicBool) -> Event {
    let manifest = match fetch_manifest() {
        Ok(Some(manifest)) => manifest,
        Ok(None) => return Event::Downloaded(Err(Failure::other("latest.json was not found"))),
        Err(_) => return Event::Downloaded(Err(Failure::Network)),
    };
    let asset = match installable(&manifest, current_version()) {
        Ok(asset) => asset,
        Err(Unavailable::NoAsset) => return Event::NoDownload(manifest.version()),
        Err(Unavailable::NotNewer) => return Event::Downloaded(Ok(None)),
        Err(Unavailable::Elsewhere(url)) => {
            return Event::Downloaded(Err(Failure::other(format!("unexpected download {url}"))));
        }
    };
    let progress = |fraction| {
        let _ = sender.send(Event::Progress(fraction));
    };
    let data = match net::download(&asset.url, MAX_DOWNLOAD, progress, || {
        cancel.load(Ordering::Relaxed)
    }) {
        Ok(Some(data)) => data,
        Ok(None) => return Event::Downloaded(Ok(None)),
        Err(_) => return Event::Downloaded(Err(Failure::Network)),
    };
    if let Err(error) = asset.verify(&data, keys::ALL) {
        return Event::Downloaded(Err(match error {
            zoo_update::Error::Signature | zoo_update::Error::SignatureFormat => Failure::Signature,
            error => Failure::other(error),
        }));
    }
    let saved = std::env::current_exe()
        .map(|executable| pending_executable(&executable))
        .and_then(|pending| std::fs::write(pending, &data));
    Event::Downloaded(saved.map(|()| manifest.version()).map_err(Failure::other))
}

/// Swaps the download in and starts it; it waits for this process to exit.
fn restart(ui: &MainWindow, state: &mut State) {
    let result = (|| -> z_overlay::Result<()> {
        let executable = std::env::current_exe()?;
        install_pending(&executable)?;
        std::process::Command::new(&executable)
            .arg(UPDATED_ARG)
            .spawn()?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            state.updater.phase = UpdatePhase::Idle;
            let _ = slint::quit_event_loop();
        }
        Err(error) => {
            ui.set_update_failure(UpdateFailure::Other);
            ui.set_update_error(error.to_string().into());
            state.updater.phase = UpdatePhase::Failed;
            refresh(ui, state);
        }
    }
}

/// On the way out, puts a downloaded update in place for the next start.
pub fn finish(state: &State) {
    if state.updater.phase == UpdatePhase::Ready
        && let Ok(executable) = std::env::current_exe()
    {
        let _ = install_pending(&executable);
    }
}

/// Removes what an earlier update left behind: the replaced executable once
/// its process has exited, and a download that was never installed.
fn clean_up() {
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    let _ = std::fs::remove_file(pending_executable(&executable));
    let old = old_executable(&executable);
    if !old.exists() {
        return;
    }
    std::thread::spawn(move || remove_when_free(&old));
}

fn remove_when_free(path: &Path) {
    for _ in 0..40 {
        if std::fs::remove_file(path).is_ok() || !path.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Shows the author's other projects as last loaded, and loads them again in
/// the background when that is more than a day old.
fn open_projects(ui: &MainWindow, state: &mut State) {
    show_projects(ui, state);
    let cache = project_cache(state);
    if cache.is_stale() || cache.lacks_covers(project_locale(state)) {
        update_projects(state, cache.is_stale());
    }
}

/// Fills the section from the cache; without one it stays hidden.
fn show_projects(ui: &MainWindow, state: &mut State) {
    let cache = project_cache(state);
    let projects = cache.projects(project_locale(state)).unwrap_or_default();
    state.updater.project_links = projects.iter().map(|p| p.repo.clone()).collect();
    let cards: Vec<ProjectCard> = projects
        .into_iter()
        .map(|project| ProjectCard {
            // A missing cover leaves an empty frame, not a missing project.
            cover: project
                .cover
                .and_then(|url| decode_cover(&cache.cover(&url)?))
                .unwrap_or_default(),
            name: project.name.into(),
            tagline: project.tagline.into(),
            platforms: project.platforms.into(),
        })
        .collect();
    ui.set_other_projects(ModelRc::new(VecModel::from(cards)));
}

/// Brings the cache up to date on a background thread. A failure keeps what
/// there is; the next check or visit to About tries again.
fn update_projects(state: &mut State, list: bool) {
    if state.updater.loading_projects {
        return;
    }
    state.updater.loading_projects = true;
    let cache = project_cache(state);
    let locale = project_locale(state);
    let sender = state.updater.sender.clone();
    std::thread::spawn(move || {
        if !list || cache.update_list(fetch).is_ok() {
            let _ = sender.send(Event::Projects { done: false });
            cache.update_covers(locale, fetch);
        }
        let _ = sender.send(Event::Projects { done: true });
    });
}

fn project_cache(state: &State) -> ProjectCache {
    ProjectCache::new(state.base_dir.join(CACHE_DIR_NAME))
}

fn project_locale(state: &State) -> &'static str {
    let system = sys_locale::get_locale();
    if state
        .settings
        .language
        .translation(system.as_deref())
        .is_empty()
    {
        "en"
    } else {
        "zh-TW"
    }
}

fn fetch(url: &str) -> z_overlay::Result<Vec<u8>> {
    match net::get(url, MAX_MANIFEST)? {
        Fetched::Body(body) => Ok(body),
        Fetched::NotFound => Err(format!("{url} was not found").into()),
    }
}

fn decode_cover(data: &[u8]) -> Option<Image> {
    let cover = image::load_from_memory(data)
        .ok()?
        .resize_to_fill(
            COVER_SIZE.0,
            COVER_SIZE.1,
            image::imageops::FilterType::Triangle,
        )
        .to_rgba8();
    Some(Image::from_rgba8(SharedPixelBuffer::clone_from_slice(
        cover.as_raw(),
        cover.width(),
        cover.height(),
    )))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// When `unix` was in local time: 0 today, 1 yesterday or 2 earlier, with the
/// date and the 24-hour time.
fn last_checked(unix: u64) -> (i32, String, String) {
    let Some(then) = local_time(unix) else {
        return Default::default();
    };
    let mut today: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut today) };
    let day = match day_number(&today) - day_number(&then) {
        0 => 0,
        1 => 1,
        _ => 2,
    };
    (
        day,
        format!("{}-{:02}-{:02}", then.wYear, then.wMonth, then.wDay),
        format!("{:02}:{:02}", then.wHour, then.wMinute),
    )
}

fn local_time(unix: u64) -> Option<SYSTEMTIME> {
    // FILETIME counts 100 ns steps from 1601.
    let ticks = (unix + 11_644_473_600) * 10_000_000;
    let file_time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
    let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        (FileTimeToSystemTime(&file_time, &mut utc) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0)
            .then_some(local)
    }
}

/// Days since the start of the calendar, to tell today from yesterday.
fn day_number(time: &SYSTEMTIME) -> i64 {
    let (year, month, day) = (
        i64::from(time.wYear),
        i64::from(time.wMonth),
        i64::from(time.wDay),
    );
    // Days from civil, counting March as the first month.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let of_cycle = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    era * 146_097 + of_cycle
}
