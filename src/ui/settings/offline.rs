//! Settings ▸ Offline: the switch that decides whether DegenView runs live or from its own
//! store, the markets a year is downloaded for, and the Exness `api` file the live tail reads.
//!
//! The numbers come from walking the store folder and the file system, so the host reads them
//! off the UI thread once a second and hands them to `OfflineState`; this view only draws and
//! returns what was asked for. Nothing here has a Save button: every change applies as it is
//! made.

use crate::i18n::{tr, tr_n};
use crate::platform;
use crate::service::offline::{self, FileStatus};
use crate::ui::icons::Icon;
use crate::ui::settings::window::{card, row, section, status_message};
use crate::ui::{kit, theme};
use eframe::egui;

/// The default markets: the two the app charts out of the box.
const DEFAULT_MARKETS: [&str; 2] = ["XAUUSD", "EURUSD"];

/// Where the chosen markets are remembered, for the host to read and write.
pub const MARKETS_KEY: &str = "offline.markets";

/// Where the WiFi-only switch is remembered: on until the settings say otherwise.
pub const WIFI_ONLY_KEY: &str = "offline.wifiOnly";

#[derive(Default)]
pub struct OfflineState {
    /// The markets a download fills, as the page left them.
    pub markets: Vec<String>,
    /// The settings were read for this visit.
    pub loaded: bool,
    /// What the host read a moment ago: the switch, the store, the api file.
    pub snapshot: Snapshot,
    pub notice: Option<Notice>,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub live: bool,
    /// Every stored market: id, days held, bytes.
    pub stored: Vec<(String, usize, u64)>,
    pub api: Option<FileStatus>,
    /// Whether a download waits for WiFi (on by default).
    pub wifi_only: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    pub is_error: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OfflineAction {
    /// The live switch was flipped: the whole app runs live or offline from here.
    SetLive(bool),
    /// The chosen markets for the download.
    SetMarkets(Vec<String>),
    /// The WiFi-only switch: with it on, a download never rides mobile data.
    SetWifiOnly(bool),
    /// Fill the chosen markets with a year of data.
    Download,
    /// Stop the download between days.
    StopDownload,
    /// Write a blank `api` file for the Exness keys.
    CreateApiFile,
    /// Show the `api` file in the file manager.
    RevealApiFile,
}

impl OfflineState {
    /// The page is no longer showing: the next visit reads the store again.
    pub fn leave(&mut self) {
        self.loaded = false;
        self.notice = None;
    }

    /// The markets chosen, or the defaults until the settings have been read.
    pub fn selection(&self) -> Vec<String> {
        if self.loaded && !self.markets.is_empty() {
            return self.markets.clone();
        }
        Self::default_selection()
    }

    /// The two markets the app charts out of the box.
    pub fn default_selection() -> Vec<String> {
        DEFAULT_MARKETS.iter().map(|id| (*id).to_owned()).collect()
    }
}

// MARK: Pure labels

// MARK: View

pub fn body(ui: &mut egui::Ui, state: &mut OfflineState, actions: &mut Vec<OfflineAction>) {
    if !state.loaded {
        state.loaded = true;
        // Until the host has read the settings, the page shows the defaults as chosen.
        if state.markets.is_empty() {
            state.markets = DEFAULT_MARKETS.iter().map(|id| (*id).to_owned()).collect();
        }
    }

    live_section(ui, state, actions);
    ui.add_space(14.0);
    markets_section(ui, state, actions);
    ui.add_space(14.0);
    download_section(ui, state, actions);
    ui.add_space(14.0);
    exness_section(ui, state, actions);
}

fn live_section(ui: &mut egui::Ui, state: &mut OfflineState, actions: &mut Vec<OfflineAction>) {
    section(
        ui,
        tr!("Live data"),
        Some(tr!(
            "Off keeps DegenView on the data saved on this computer — charts, indicators and alerts keep working, and nothing is requested over the network."
        )),
        |ui| {
            card(ui, |ui| {
                let mut live = state.snapshot.live;
                let label = tr!("Live");
                if kit::switch(ui, &mut live, label).clicked() && live != state.snapshot.live {
                    state.snapshot.live = live;
                    actions.push(OfflineAction::SetLive(live));
                }
                ui.add_space(6.0);
                let words = if live {
                    tr!("On: charts fill from the network as things happen.")
                } else {
                    tr!("Off: only data saved on this computer is shown.")
                };
                ui.add(
                    egui::Label::new(kit::text(
                        words,
                        kit::size::CAPTION + 0.5,
                        kit::REGULAR,
                        theme::text_secondary(),
                    ))
                    .wrap(),
                );
            });
        },
    );
}

fn markets_section(ui: &mut egui::Ui, state: &mut OfflineState, actions: &mut Vec<OfflineAction>) {
    section(
        ui,
        tr!("Markets to download"),
        Some(tr!(
            "A year of minute data per market. Every timeframe on the chart is folded out of these minutes."
        )),
        |ui| {
            card(ui, |ui| {
                let instruments = offline::downloadable_markets();
                for (index, instrument) in instruments.iter().enumerate() {
                    if index > 0 {
                        kit::divider(ui);
                    }
                    let chosen = state.selection().iter().any(|id| id == instrument.id);
                    row(ui, instrument.id, |ui| {
                        let on_label = format!("{} {}", tr!("Download"), instrument.id);
                        let mut on = chosen;
                        if kit::switch(ui, &mut on, &on_label).clicked() {
                            let mut markets = state.selection();
                            if on {
                                if !markets.iter().any(|id| id == instrument.id) {
                                    markets.push(instrument.id.to_owned());
                                }
                            } else {
                                markets.retain(|id| id != instrument.id);
                            }
                            markets.sort_by_key(|id| {
                                instruments
                                    .iter()
                                    .position(|entry| entry.id == *id)
                                    .unwrap_or(usize::MAX)
                            });
                            state.markets = markets.clone();
                            actions.push(OfflineAction::SetMarkets(markets));
                        }
                        ui.add_space(8.0);
                        let name = format!("{} / {}", instrument.base, instrument.quote);
                        ui.add(
                            egui::Label::new(kit::text(
                                name,
                                kit::size::CAPTION + 0.5,
                                kit::REGULAR,
                                theme::text_secondary(),
                            ))
                            .wrap(),
                        );
                    });
                }
            });
        },
    );
}

fn download_section(ui: &mut egui::Ui, state: &mut OfflineState, actions: &mut Vec<OfflineAction>) {
    let progress = offline::download_progress();
    let running = progress.as_ref().is_some_and(|progress| progress.running);
    let stored_days: usize = state.snapshot.stored.iter().map(|(_, days, _)| *days).sum();
    let stored_bytes: u64 = state
        .snapshot
        .stored
        .iter()
        .map(|(_, _, bytes)| *bytes)
        .sum();
    let selection = state.selection();

    section(
        ui,
        tr!("Download"),
        Some(tr!(
            "Fills the chosen markets back one year, and prunes the oldest data out as new days arrive."
        )),
        |ui| {
            card(ui, |ui| {
                if state.snapshot.stored.is_empty() {
                    ui.add(
                        egui::Label::new(kit::text(
                            tr!("Nothing downloaded yet."),
                            kit::size::CAPTION + 0.5,
                            kit::REGULAR,
                            theme::text_secondary(),
                        ))
                        .wrap(),
                    );
                } else {
                    let markets = tr_n!(
                        state.snapshot.stored.len(),
                        "{count} market",
                        "{count} markets"
                    );
                    let days = tr_n!(stored_days, "{count} day", "{count} days");
                    let total = format!(
                        "{markets} · {days} · {}",
                        crate::ui::settings::storage::format_bytes(stored_bytes)
                    );
                    row(ui, tr!("Saved"), |ui| {
                        ui.add(
                            egui::Label::new(kit::text(
                                total,
                                kit::size::CAPTION + 0.5,
                                kit::REGULAR,
                                theme::text_secondary(),
                            ))
                            .wrap(),
                        );
                    });
                }

                ui.add_space(8.0);
                let mut wifi_only = state.snapshot.wifi_only;
                if kit::switch(ui, &mut wifi_only, tr!("WiFi only")).clicked()
                    && wifi_only != state.snapshot.wifi_only
                {
                    state.snapshot.wifi_only = wifi_only;
                    actions.push(OfflineAction::SetWifiOnly(wifi_only));
                }
                ui.add_space(4.0);
                let words = if wifi_only {
                    tr!("On: downloads wait for WiFi and never use mobile data.")
                } else {
                    tr!("Off: downloads may use mobile data.")
                };
                ui.add(
                    egui::Label::new(kit::text(
                        words,
                        kit::size::CAPTION + 0.5,
                        kit::REGULAR,
                        theme::text_secondary(),
                    ))
                    .wrap(),
                );

                if let Some(progress) = &progress
                    && progress.running
                {
                    ui.add_space(8.0);
                    let fraction = if progress.total > 0 {
                        progress.done as f32 / progress.total as f32
                    } else {
                        0.0
                    };
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .desired_height(6.0)
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(4.0);
                    let line = if progress.symbol.is_empty() {
                        tr!("Starting…").to_owned()
                    } else {
                        tr!(
                            "{symbol}: {done} of {total} days",
                            symbol = progress.symbol,
                            done = progress.done,
                            total = progress.total
                        )
                    };
                    ui.add(
                        egui::Label::new(kit::text(
                            line,
                            kit::size::CAPTION + 0.5,
                            kit::REGULAR,
                            theme::text_secondary(),
                        ))
                        .wrap(),
                    );
                }

                ui.add_space(8.0);
                let (label, enabled) = if running {
                    (tr!("Stop"), true)
                } else {
                    (tr!("Download"), !selection.is_empty())
                };
                let icon = if running { None } else { Some(Icon::Download) };
                if kit::push_button(ui, icon, label, enabled).clicked() {
                    if running {
                        actions.push(OfflineAction::StopDownload);
                    } else {
                        actions.push(OfflineAction::Download);
                    }
                }
                if !running && selection.is_empty() {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(kit::text(
                            tr!("Choose at least one market above."),
                            kit::size::CAPTION + 0.5,
                            kit::REGULAR,
                            theme::text_secondary(),
                        ))
                        .wrap(),
                    );
                }
                if let Some(report) = progress
                    .as_ref()
                    .and_then(|progress| progress.report.as_ref())
                    && !running
                {
                    ui.add_space(8.0);
                    let failed = report.days_failed();
                    let notice = if report.cancelled {
                        tr!("Stopped after {days} days.", days = report.days_written())
                    } else if failed == 0 {
                        tr!("Downloaded {days} days.", days = report.days_written())
                    } else {
                        tr_n!(
                            failed,
                            "Downloaded {days} days; {count} day failed.",
                            "Downloaded {days} days; {count} days failed.",
                            days = report.days_written(),
                            count = failed
                        )
                    };
                    status_message(ui, &notice, failed > 0);
                }
                if let Some(notice) = &state.notice {
                    ui.add_space(8.0);
                    status_message(ui, &notice.text, notice.is_error);
                }
            });
        },
    );
}

fn exness_section(ui: &mut egui::Ui, state: &mut OfflineState, actions: &mut Vec<OfflineAction>) {
    section(
        ui,
        tr!("Exness API"),
        Some(tr!(
            "The newest minutes come from your Exness account, signed with the keys in the api file."
        )),
        |ui| {
            card(ui, |ui| {
                match state.snapshot.api.as_ref() {
                    None => {
                        ui.add(
                            egui::Label::new(kit::text(
                                tr!("Checking for the api file…"),
                                kit::size::CAPTION + 0.5,
                                kit::REGULAR,
                                theme::text_secondary(),
                            ))
                            .wrap(),
                        );
                    }
                    Some(FileStatus::Missing) => {
                        status_message(ui, tr!("No api file found."), true);
                        ui.add_space(8.0);
                        if kit::push_button(ui, Some(Icon::DocText), tr!("Create api file"), true)
                            .clicked()
                        {
                            actions.push(OfflineAction::CreateApiFile);
                        }
                        ui.add_space(6.0);
                        ui.add(
                            egui::Label::new(kit::text(
                                tr!(
                                    "Writes a blank file with places for your Exness API key, secret key and account."
                                ),
                                kit::size::CAPTION + 0.5,
                                kit::REGULAR,
                                theme::text_secondary(),
                            ))
                            .wrap(),
                        );
                    }
                    Some(FileStatus::Unreadable(path)) => {
                        status_message(ui, tr!("The api file could not be read."), true);
                        ui.add_space(4.0);
                        path_line(ui, &path.display().to_string());
                    }
                    Some(FileStatus::Found {
                        path,
                        has_key,
                        has_account,
                        has_base,
                    }) => {
                        let ready = *has_key && *has_account && *has_base;
                        if ready {
                            status_message(ui, tr!("Keys found. The live tail is ready."), false);
                        } else {
                            status_message(ui, tr!("The api file is not complete yet."), true);
                        }
                        ui.add_space(6.0);
                        if !*has_key {
                            missing_line(ui, tr!("Exness API key"));
                        }
                        if !*has_account {
                            missing_line(ui, tr!("Exness account id"));
                        }
                        if !*has_base {
                            missing_line(ui, tr!("Exness access point"));
                        }
                        ui.add_space(6.0);
                        path_line(ui, &path.display().to_string());
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if kit::push_button(ui, None, platform::show_in_file_manager(), true)
                                .clicked()
                            {
                                actions.push(OfflineAction::RevealApiFile);
                            }
                        });
                    }
                }
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(kit::text(
                        tr!(
                            "The keys stay in this file on your computer. They are never copied into the app's settings or sent anywhere but Exness."
                        ),
                        kit::size::CAPTION + 0.5,
                        kit::REGULAR,
                        theme::text_secondary(),
                    ))
                    .wrap(),
                );
            });
        },
    );
}

fn path_line(ui: &mut egui::Ui, path: &str) {
    ui.add(
        egui::Label::new(kit::text(
            path,
            kit::size::CAPTION + 0.5,
            kit::REGULAR,
            theme::text_secondary(),
        ))
        .wrap()
        .selectable(true),
    );
}

fn missing_line(ui: &mut egui::Ui, field: &str) {
    ui.add(
        egui::Label::new(kit::text(
            tr!("Not set: {field}", field = field),
            kit::size::CAPTION + 0.5,
            kit::REGULAR,
            theme::text_secondary(),
        ))
        .wrap(),
    );
}
