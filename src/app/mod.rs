mod alert;
mod background;
mod commands;
mod financials;
mod mcp;
mod pine;
mod session;
mod tabs;
mod window;

use crate::app::alert::AlertCoordinator;
use crate::app::mcp::McpState;
use crate::app::session::PersistedSpecialTab;
use crate::app::session::PersistedSpecialTabKind;
use crate::app::session::PersistedTab;
use crate::app::session::SessionState;
use crate::app::session::next_tab_id;
use crate::app::tabs::TabContent;
use crate::app::tabs::TabSlot;
use crate::app::tabs::TabState;
use crate::app::window::settings_viewport_id;
use crate::clock::now_ms;
use crate::host::alert::AlertHost;
use crate::host::editor_theme::EditorThemeHost;
use crate::host::paper::PaperHost;
use crate::host::pine::subscription::PineSubscriptionHost;
use crate::host::portfolio::PortfolioHost;
use crate::host::portfolio::card::PortfolioCardEnv;
use crate::host::settings::SettingsHost;
use crate::host::snapshot::SnapshotHost;
use crate::host::tab::link::TabLinkHost;
use crate::host::tab::title::TabTitleHost;
use crate::host::tab::window::Placement;
use crate::host::tradingview::offer::ImportOffer;
use crate::host::update::UpdateHost;
use crate::model::alert::AlertState;
use crate::model::alert::pine::ChartKey;
use crate::model::watchlist::WatchlistInstrument;
use crate::native_bridge;
use crate::pine_studio::PineStudio;
use crate::service::alert::macos_notifications::{self, Notifier};
use crate::service::fx::FxRateService;
use crate::service::portfolio::quotes::PortfolioQuoteFeed;
use crate::service::watchlist_quotes::{WatchlistQuoteBook, WatchlistQuoteCoordinator};
use crate::store::SharedStore;
use crate::store::watchlist::WatchlistStore;
use crate::ui::portfolio::tab::PortfolioTab;
use crate::workspace::ChartWorkspace;
use degenview_market_core::Timeframe;
use degenview_market_core::lock::lock;
use eframe::egui;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn open_system_settings(pane: &str) {
    #[cfg(target_os = "android")]
    {
        let _ = pane;
        crate::service::system::android::open_notification_settings();
        return;
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = std::process::Command::new("/usr/bin/open")
            .arg(format!("x-apple.systempreferences:{pane}"))
            .spawn();
    }
}

#[derive(Clone, Debug, PartialEq)]
enum AppAction {
    /// An import added Pine scripts to the library.
    ScriptsImported,
    /// Quit, after asking about unsaved scripts.
    Quit,
    /// Quit, after asking about unsaved scripts, and open the app again.
    Restart,
    /// A Pine Studio answered the "save changes?" question a quit raised.
    QuitDecided {
        proceed: bool,
    },
    OpenPortfolio,
    OpenPine,
    /// Open the Pine Studio on the source of a Pine logs message.
    OpenPineSource(crate::model::pine::logs_view::SourceTarget),
    /// The TradingView import was asked for from outside a chart tab (the offer at launch).
    /// The offer to import from TradingView was taken.
    AcceptImportOffer,
    /// Open Settings on the Alpaca page.
    OpenAlpacaSettings,
    OpenSecSettings,
    /// Open Settings on the Oanda page.
    OpenOandaSettings,
    OpenBrokerSettings,
    /// Open Settings on the AI Assistant page.
    OpenAiSettings,
    /// Open Settings on the Snapshots page.
    OpenSnapshotSettings,
    /// Open Settings on the Pine Studio page, where the editor's themes are.
    OpenEditorThemeSettings,
    OpenAlerts,
    OpenDownloads,
    /// Show a stock's financials.
    OpenFinancials(
        degenview_market_core::InstrumentId,
        Option<crate::ui::fundamentals::financials::Place>,
    ),
    /// The price-alert sheet in a chart window saved an alert.
    SavePriceAlert {
        alert: Box<crate::model::alert::PriceAlert>,
        baseline: Option<f64>,
    },
    /// The price-alert sheet's "Add in Settings".
    OpenWebhookSettings,
    /// A chart's alert line was paused or resumed.
    SetAlertState {
        id: crate::model::alert::AlertId,
        state: AlertState,
    },
    /// A chart's alert line was deleted.
    DeleteAlert(crate::model::alert::AlertId),
    /// A chart's alert line was dragged to a new level.
    MoveAlert {
        alert: Box<crate::model::alert::PriceAlert>,
        baseline: Option<f64>,
    },
    OpenWatchlistInNewTab(WatchlistInstrument),
    /// Add a Pine script to the focused chart (the Pine Studio's "Add to Chart").
    AddPineScript {
        script_id: Option<String>,
        name: String,
        source: String,
    },
    /// Create a Pine alert subscription on the focused chart (the Pine Studio's "Create Alert").
    CreatePineAlert {
        on: ChartKey,
        instance_id: u64,
        script_id: Option<String>,
        script_name: String,
        source: String,
        inputs: std::collections::HashMap<String, crate::model::pine::instance::StoredInput>,
        symbol_key: String,
        timeframe: String,
        note: String,
        webhook_endpoint_ids: Vec<u64>,
    },
}

pub struct DegenViewApp {
    tabs: TabState,
    store: SharedStore,
    watchlist: Arc<Mutex<WatchlistStore>>,
    quote_book: WatchlistQuoteBook,
    quote_coordinator: WatchlistQuoteCoordinator,
    portfolio_quotes: PortfolioQuoteFeed,
    /// How portfolio cards on chart grids reach the portfolios.
    card_env: PortfolioCardEnv,
    portfolio: Arc<Mutex<PortfolioHost>>,
    paper: Arc<Mutex<PaperHost>>,
    /// Live broker connections, shared by every window (never reachable from MCP or scripts).
    broker_host: Arc<crate::host::broker::BrokerHost>,
    /// The venues the user trades on (paper and each connected broker), shared by every window and
    /// Settings: the one owner of a venue's lifecycle.
    trading_hub: Arc<crate::host::trading::TradingHub>,
    settings_host: Arc<Mutex<SettingsHost>>,
    /// What the user chose about chart snapshots, shared by every window and Settings.
    snapshots: SnapshotHost,
    /// The forced-liquidation feed every window's panel reads.
    liquidations: crate::host::liquidation::LiquidationHost,
    /// The Financials window.
    financials: financials::FinancialsWindow,
    /// Corporate events for every window's stock charts; absent without a cache folder.
    fundamentals: Option<crate::host::fundamentals::FundamentalsHost>,
    /// The taker-flow feed every window's panel reads.
    taker_flow: crate::host::taker_flow::TakerFlowHost,
    /// The order-book feeds, one per market a panel is looking at.
    depth: crate::host::depth::DepthHost,
    /// The editor's themes and typography, shared by every window and Settings.
    editor_themes: EditorThemeHost,
    /// The MCP server, the questions its clients raise, and what the app remembers between
    /// their requests.
    mcp: McpState,
    /// Price and script alerts: the host, the runtime, FX rates, the Alerts window, the banner.
    alerts: AlertCoordinator,
    pine_host: Arc<Mutex<PineSubscriptionHost>>,
    /// Looks for a newer release on a schedule; the tab bar and Settings ▸ About draw it.
    updates: UpdateHost,
    /// The one-time offer to import from TradingView.
    import_offer: ImportOffer,
    /// Set by Settings' Restart: open the app again when it exits, so a choice that applies at
    /// startup takes effect. Cleared when the quit is called off.
    reopen_on_exit: bool,
    /// iCloud Sync: applies other Macs' changes and carries out the Settings page's requests.
    sync: crate::host::sync::SyncHost,
    /// The Pine Studio's library as last seen by sync, to notice a save.
    script_signature: u64,
    notifier: Arc<dyn Notifier>,
    actions: Arc<Mutex<Vec<AppAction>>>,
    session: SessionState,
    /// The root window is a hidden 1×1 surface; it is asked to hide once, because every viewport
    /// command asks egui for another frame. Windows, macOS and X11 show it for eframe's first frame
    /// and this hides it. Wayland cannot hide a window, so the root is built hidden and
    /// `degenview-eframe` (eframe with a Wayland fix) never presents it there; it never maps, and its
    /// passes never wait on frame callbacks.
    root_hidden: bool,
    #[cfg(target_os = "android")]
    android_zoom_calibrated: bool,
    #[cfg(target_os = "android")]
    android_keyboard_shown: bool,
    #[cfg(target_os = "android")]
    android_pending_paste: Option<String>,
    #[cfg(target_os = "android")]
    android_last_focus: Option<egui::Id>,
    /// Whether a modal covered the UI at the end of the last frame: its rising edge lets the
    /// focus — and with it the keyboard — go of the field the modal now sits on.
    #[cfg(target_os = "android")]
    android_modal_open: bool,
}

impl DegenViewApp {
    pub fn new(
        creation: &eframe::CreationContext<'_>,
        store: SharedStore,
        sync_factory: Option<Arc<dyn crate::sync::transport::TransportFactory>>,
    ) -> Self {
        let app_theme = store
            .lock()
            .ok()
            .and_then(|store| store.setting(crate::ui::theme::THEME_KEY))
            .unwrap_or_default();
        crate::ui::theme::install(&creation.egui_ctx, app_theme);
        egui_extras::install_image_loaders(&creation.egui_ctx);
        crate::service::annotation::asset_host::install(
            &creation.egui_ctx,
            crate::service::annotation::asset_host::AssetHost::new(store.clone()),
        );
        crate::service::cache::control::launch(&creation.egui_ctx);
        native_bridge::install(&creation.egui_ctx);
        if crate::ui::window::chrome::rounded_corners()
            && let Some(render_state) = creation.wgpu_render_state.as_ref()
        {
            crate::ui::window::corners::install(render_state);
        }

        let watchlist = Arc::new(Mutex::new(WatchlistStore::new(store.clone())));
        let quote_book = WatchlistQuoteBook::default();
        let repaint_ctx = creation.egui_ctx.clone();
        let quote_coordinator = WatchlistQuoteCoordinator::new(
            quote_book.clone(),
            Arc::new(move || repaint_ctx.request_repaint()),
        );
        let fx_rates = Arc::new(FxRateService::live(
            crate::service::cache::disk::global().directory(crate::service::cache::disk::Kind::Fx),
        ));
        let portfolio_repaint = creation.egui_ctx.clone();
        let portfolio_quotes = PortfolioQuoteFeed::new(
            quote_book.clone(),
            quote_coordinator.clone(),
            fx_rates.clone(),
            Arc::new(move || portfolio_repaint.request_repaint()),
        );

        let portfolio = Arc::new(Mutex::new(PortfolioHost::load(store.clone())));
        let paper = Arc::new(Mutex::new(PaperHost::load(store.clone())));
        // Live trading: shared by every window, outside the paper lock. A broker with saved
        // credentials connects now (on its own thread), so an account is live when it is wanted.
        let broker_host = crate::host::broker::BrokerHost::production(store.clone());
        broker_host.attach(&creation.egui_ctx);
        // The venues the user chose: connects every saved key and each chosen broker that needs none.
        let trading_hub = crate::host::trading::TradingHub::new(
            broker_host.clone(),
            paper.clone(),
            Some(store.clone()),
        );
        trading_hub.connect_enabled();
        let snapshots = SnapshotHost::load(store.clone());
        {
            // The secure storage is asked off the window's thread; a window that showed "checking"
            // is drawn again when it answers.
            let repaint = creation.egui_ctx.clone();
            snapshots
                .secrets()
                .set_on_ready(Arc::new(move || repaint.request_repaint()));
        }
        let tab_title_host = TabTitleHost::load(store.clone());
        let tab_link_host = TabLinkHost::load(store.clone());
        let editor_themes = {
            let loaded = lock(&store).load_editor_themes();
            let repaint = creation.egui_ctx.clone();
            let catalog = crate::service::editor_theme::fonts::FontCatalog::start(
                crate::service::editor_theme::fonts::system_font_dirs(),
                move || repaint.request_repaint(),
            );
            let host = EditorThemeHost::new(loaded, catalog);
            host.attach(&creation.egui_ctx);
            host
        };
        let updates = UpdateHost::load(&store);
        let import_offer = ImportOffer::new(store.clone(), &creation.egui_ctx);
        let settings_host = Arc::new(Mutex::new(SettingsHost::new(
            snapshots.clone(),
            editor_themes.clone(),
            tab_title_host.clone(),
        )));
        let mcp = {
            let ctx = creation.egui_ctx.clone();
            McpState::load(
                store.clone(),
                Arc::new(move || ctx.request_repaint()),
                crate::mcp::state::QuoteAccess {
                    book: quote_book.clone(),
                    coordinator: quote_coordinator.clone(),
                },
            )
        };
        let alert_host = {
            let store = lock(&store);
            AlertHost::load(&store, now_ms())
        };
        let pine_host = Arc::new(Mutex::new({
            let store = lock(&store);
            PineSubscriptionHost::load(&store)
        }));
        let sync = {
            let ctx = creation.egui_ctx.clone();
            let backups = crate::paths::data_dir()
                .map(|dir| dir.join("SyncBackups"))
                .unwrap_or_else(|| std::env::temp_dir().join("DegenViewSyncBackups"));
            crate::host::sync::SyncHost::new(
                store.clone(),
                sync_factory,
                crate::store::scripts::ScriptStore::default_location(),
                backups,
                // The sync page lives in the Settings window, a viewport of its own: waking only the
                // root one leaves that page showing stale state until the mouse moves.
                Arc::new(move || {
                    ctx.request_repaint();
                    ctx.request_repaint_of(settings_viewport_id());
                }),
            )
        };
        let actions = Arc::new(Mutex::new(Vec::new()));
        let notifier = macos_notifications::default_notifier();
        let alerts = AlertCoordinator::new(alert_host, Arc::clone(&notifier), fx_rates);

        let (saved_tabs, saved_next_id) = {
            let store = lock(&store);
            (
                store.documents::<PersistedTab>("tab"),
                store.setting::<u64>("session.next_id").unwrap_or(2),
            )
        };

        // Rows a newer version wrote stay in the table untouched; see `UnknownTab`.
        let (kept, saved_tabs): (Vec<_>, Vec<_>) = saved_tabs
            .into_iter()
            .partition(|tab| matches!(tab, PersistedTab::Unknown(_)));
        let next_id = next_tab_id(saved_next_id, &kept);

        let (slots, next_id) = if saved_tabs.is_empty() {
            let (first_id, next_id) = if kept.iter().any(|tab| tab.id() == 1) {
                (next_id, next_id + 1)
            } else {
                (1, next_id)
            };
            (
                vec![TabSlot::new(TabContent::Chart(Box::new(
                    ChartWorkspace::empty(
                        first_id,
                        Timeframe::DAY_1,
                        Arc::clone(&watchlist),
                        quote_book.clone(),
                        quote_coordinator.clone(),
                        store.clone(),
                    ),
                )))],
                next_id,
            )
        } else {
            let mut has_portfolio = false;
            let mut has_pine = false;
            let tabs = saved_tabs
                .into_iter()
                .filter_map(|saved| match saved {
                    PersistedTab::Chart(workspace) => Some(TabSlot::new(TabContent::Chart(
                        Box::new(ChartWorkspace::restored(
                            workspace,
                            Arc::clone(&watchlist),
                            quote_book.clone(),
                            quote_coordinator.clone(),
                            store.clone(),
                            &creation.egui_ctx,
                        )),
                    ))),
                    PersistedTab::Special(PersistedSpecialTab {
                        id,
                        kind: PersistedSpecialTabKind::Portfolio,
                    }) if !has_portfolio => {
                        has_portfolio = true;
                        Some(TabSlot::new(TabContent::Portfolio(Box::new(
                            PortfolioTab::new(id, portfolio_quotes.clone()),
                        ))))
                    }
                    PersistedTab::Special(PersistedSpecialTab {
                        id,
                        kind: PersistedSpecialTabKind::Pine,
                    }) if !has_pine => {
                        has_pine = true;
                        Some(TabSlot::new(TabContent::Pine(Box::new(PineStudio::new(
                            id,
                            store.clone(),
                            editor_themes.clone(),
                        )))))
                    }
                    PersistedTab::Special(_) | PersistedTab::Unknown(_) => None,
                })
                .collect();
            (tabs, next_id)
        };

        let first_window = Placement::for_work_area(native_bridge::main_work_area().map(
            |[x, y, width, height]| {
                egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height))
            },
        ));
        let tabs = TabState::restore(slots, next_id, first_window, tab_title_host, tab_link_host);
        let sec_contact = lock(&store)
            .setting::<String>(crate::service::fundamentals::CONTACT_KEY)
            .unwrap_or_default();
        let fundamentals =
            crate::host::fundamentals::FundamentalsHost::start(&creation.egui_ctx, &sec_contact);
        Self {
            tabs,
            store,
            watchlist,
            quote_book,
            quote_coordinator,
            card_env: PortfolioCardEnv::new(Arc::clone(&portfolio), portfolio_quotes.clone()),
            portfolio_quotes,
            portfolio,
            paper,
            broker_host,
            trading_hub,
            settings_host,
            snapshots,
            liquidations: crate::host::liquidation::LiquidationHost::default(),
            fundamentals,
            financials: Default::default(),
            taker_flow: crate::host::taker_flow::TakerFlowHost::default(),
            depth: crate::host::depth::DepthHost::default(),
            editor_themes,
            mcp,
            alerts,
            pine_host,
            updates,
            import_offer,
            reopen_on_exit: false,
            sync,
            script_signature: 0,
            notifier,
            actions,
            session: SessionState::new(kept),
            root_hidden: false,
            #[cfg(target_os = "android")]
            android_zoom_calibrated: false,
            #[cfg(target_os = "android")]
            android_keyboard_shown: false,
            #[cfg(target_os = "android")]
            android_pending_paste: None,
            #[cfg(target_os = "android")]
            android_last_focus: None,
            #[cfg(target_os = "android")]
            android_modal_open: false,
        }
    }

    /// The system back button: close the top of the stack the way the header's ✕ does — a
    /// dropdown first, then Settings, Alerts, the financials sheet, a picker, a dialog or a
    /// tool in hand — and with nothing of those open, send Escape to whatever the charts
    /// hold (a menu, a draft), then leave the app.
    #[cfg(target_os = "android")]
    fn android_back(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let settings_open = self
            .settings_host
            .lock()
            .map(|host| host.is_open())
            .unwrap_or(false);
        if settings_open {
            if let Ok(mut host) = self.settings_host.lock() {
                host.set_open(false);
            }
            ctx.request_repaint();
            return;
        }
        if self.alerts.is_window_open() {
            self.close_alerts_inline();
            ctx.request_repaint();
            return;
        }
        if self.financials.symbol_title().is_some() {
            self.financials.close();
            ctx.request_repaint();
            return;
        }
        // A picker sheet takes the press before the key it would otherwise send: its own close
        // does not depend on the modal noticing Escape past a popup or the keyboard.
        let mut workspace_closed = false;
        self.tabs.each_chart(|workspace| {
            if !workspace_closed && workspace.back_pressed() {
                workspace_closed = true;
            }
        });
        if workspace_closed {
            ctx.request_repaint();
            return;
        }
        for pressed in [true, false] {
            raw_input.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }
}

impl eframe::App for DegenViewApp {
    /// Clear where windows round their corners (`ui::window::corners`); otherwise eframe's default.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if crate::ui::window::chrome::rounded_corners() {
            [0.0; 4]
        } else {
            egui::Color32::from_rgba_unmultiplied(12, 12, 12, 180).to_normalized_gamma_f32()
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::ui::theme::sync(ctx);
        self.process_commands(ctx);
        self.sync_viewports(ctx);
        self.sync_settings_viewport(ctx);
        self.sync_alerts_viewport(ctx);
        self.financials.sync_viewport(
            ctx,
            self.fundamentals
                .clone()
                .map(|fundamentals| financials::Sources {
                    fundamentals,
                    quotes: self.quote_book.clone(),
                    coordinator: self.quote_coordinator.clone(),
                }),
        );
        self.tick_alerts();
        // Runs once per frame (not in `ui`, which also fires for the root viewport).
        self.tick_pine(ctx);
        if crate::platform::has_mcp_server() {
            self.tick_mcp(ctx);
        }
        if crate::platform::has_self_update() {
            self.updates.tick(ctx);
        }
        if self.import_offer.poll() {
            self.tabs.repaint_windows(ctx);
        }
        self.tick_sync(ctx);
        self.tick_editor_themes();
        self.tabs.tick_quotes(
            ctx,
            &self.quote_book,
            &self.quote_coordinator,
            self.broker_host.revision(),
        );
        self.tick_broker_notices();
        self.tick_paper_sound();
        self.broker_host.tick_quotes();
        self.tabs.tick_links(ctx);
        self.tabs.windows().restore_frames(
            ctx,
            native_bridge::screen_layout(),
            now_ms().max(0) as u64,
        );
        if self.session.is_due() {
            self.save_session();
        }
        self.alerts.show_banner(ctx, now_ms());
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    #[cfg(target_os = "android")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        crate::service::system::android::poll_text_input(raw_input);
        // The keyboard's buffer belongs to whichever field had it: a field that just took the
        // focus resyncs instead of hearing the old field's text as a commit.
        let focused = ctx.memory(|memory| memory.focused());
        if focused != self.android_last_focus {
            self.android_last_focus = focused;
            crate::service::system::android::resync_text_input(raw_input);
        }
        if crate::service::system::android::take_back_press() {
            self.android_back(ctx, raw_input);
        }
        // The keyboard's selection menu: Cut, Copy, Paste and Select all arrive as one
        // action code, turned into the event the focused field already handles.
        match crate::service::system::android::take_menu_action() {
            crate::service::system::android::MENU_CUT => {
                raw_input.events.push(egui::Event::Cut);
            }
            crate::service::system::android::MENU_COPY => {
                raw_input.events.push(egui::Event::Copy);
            }
            crate::service::system::android::MENU_PASTE => {
                if let Some(text) = crate::service::system::android::clipboard_get_text()
                    && !text.is_empty()
                {
                    raw_input.events.push(egui::Event::Paste(text));
                }
            }
            crate::service::system::android::MENU_SELECT_ALL => {
                raw_input.events.push(egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers {
                        alt: false,
                        ctrl: true,
                        shift: false,
                        mac_cmd: false,
                        command: true,
                    },
                });
            }
            _ => {}
        }
        if let Some(text) = self.android_pending_paste.take()
            && !text.is_empty()
        {
            raw_input.events.push(egui::Event::Paste(text));
        }
        let has_paste = raw_input
            .events
            .iter()
            .any(|event| matches!(event, egui::Event::Paste(_)));
        let ctrl_v = raw_input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::V,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.ctrl || modifiers.command
            )
        });
        if !has_paste
            && ctrl_v
            && let Some(text) = crate::service::system::android::clipboard_get_text()
            && !text.is_empty()
        {
            raw_input.events.push(egui::Event::Paste(text));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "android")]
        {
            let ctx = ui.ctx().clone();
            if !self.android_zoom_calibrated {
                let raw = ctx.input(|input| input.content_rect().size());
                let min_side = raw.x.min(raw.y);
                if min_side > 100.0 {
                    self.android_zoom_calibrated = true;
                    if min_side < 430.0 && (ctx.zoom_factor() - 1.0).abs() < 0.01 {
                        ctx.set_zoom_factor(0.88);
                    }
                }
            }
            self.process_commands(&ctx);
            let insets_px = crate::service::system::android::safe_insets_px();
            crate::ui::window::chrome::apply_safe_insets(ui, insets_px);

            let settings_open = self
                .settings_host
                .lock()
                .map(|host| host.is_open())
                .unwrap_or(false);
            let alerts_open = self.alerts.is_window_open();
            let financials_title = self.financials.symbol_title();

            if settings_open {
                if crate::ui::window::chrome::android_modal_header(ui, crate::i18n::tr!("Settings"))
                {
                    if let Ok(mut host) = self.settings_host.lock() {
                        host.set_open(false);
                    }
                    ctx.request_repaint();
                } else {
                    self.show_settings_inline(ui);
                }
            } else if alerts_open {
                if crate::ui::window::chrome::android_modal_header(ui, crate::i18n::tr!("Alerts")) {
                    self.close_alerts_inline();
                    ctx.request_repaint();
                } else {
                    self.show_alerts_inline(ui);
                }
            } else if let Some(title) = financials_title {
                if crate::ui::window::chrome::android_modal_header(ui, &title) {
                    self.financials.close();
                    ctx.request_repaint();
                } else {
                    let sources =
                        self.fundamentals
                            .clone()
                            .map(|fundamentals| financials::Sources {
                                fundamentals,
                                quotes: self.quote_book.clone(),
                                coordinator: self.quote_coordinator.clone(),
                            });
                    self.financials.show_inline(ui, sources);
                }
            } else {
                self.show_main_window_inline(ui);
            }

            let mut workspace_back = false;
            self.tabs.each_chart(|workspace| {
                if !workspace_back && workspace.can_go_back() {
                    workspace_back = true;
                }
            });
            let modal_open = ctx.memory(|memory| memory.top_modal_layer().is_some());
            let back_available = settings_open
                || alerts_open
                || self.financials.symbol_title().is_some()
                || workspace_back
                || egui::Popup::is_any_open(&ctx)
                || crate::ui::kit::popover::is_open(&ctx)
                || modal_open;
            crate::service::system::android::note_back_available(back_available);

            self.tick_alerts();
            self.alerts.show_banner(&ctx, now_ms());

            // A picker that opens over a text field leaves that field focused underneath:
            // let go of it, so the keyboard that belonged to the field below does not hover
            // over the picker. A tap on a field inside the picker focuses it again and
            // brings the keyboard back.
            let mut focus_surrendered = false;
            if modal_open
                && !self.android_modal_open
                && let Some(focused) = ctx.memory(|memory| memory.focused())
            {
                ctx.memory_mut(|memory| memory.surrender_focus(focused));
                focus_surrendered = true;
            }
            self.android_modal_open = modal_open;

            // The keyboard belongs to a text field — egui says which one with its IME
            // output. Any other focus (a menu row, a tool tile, a chart control) must not
            // raise it.
            let wants_kb = !focus_surrendered && ctx.output(|output| output.ime.is_some());
            if wants_kb != self.android_keyboard_shown {
                self.android_keyboard_shown = wants_kb;
                crate::service::system::android::set_soft_keyboard_visible(wants_kb);
            }
            for command in ctx.output(|output| output.commands.clone()) {
                match command {
                    egui::OutputCommand::CopyText(text) => {
                        crate::service::system::android::clipboard_set_text(&text);
                    }
                    egui::OutputCommand::CopyImage(image) => {
                        if let Ok(png) = crate::service::snapshot::export::encode_png(&image) {
                            crate::service::system::android::clipboard_set_image_png(&png);
                        }
                    }
                    egui::OutputCommand::OpenUrl(open) => {
                        crate::service::system::android::open_url(&open.url);
                    }
                }
            }
            return;
        }
        #[cfg(not(target_os = "android"))]
        {
            let ctx = ui.ctx().clone();
            self.process_commands(&ctx);
            self.sync_viewports(&ctx);
            self.sync_settings_viewport(&ctx);
            self.sync_alerts_viewport(&ctx);
            self.tick_alerts();
            self.alerts.show_banner(&ctx, now_ms());
            if !std::mem::replace(&mut self.root_hidden, true) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }
    }

    /// The app is going: start the new version if "Restart Now" was chosen for an update and the quit
    /// was not called off. Only here is exit certain; starting it earlier left a second instance
    /// beside this one whenever the quit was cancelled or slow.
    fn on_exit(&mut self) {
        // Stops the MCP server and writes the activity log's last rows (they are otherwise
        // written about once a second, so a quit would lose the final moments).
        self.mcp.shutdown();
        if let Err(error) = self.updates.relaunch_if_armed() {
            eprintln!("{error}");
        }
        if self.reopen_on_exit
            && let Err(error) = crate::service::update::install::relaunch_running_app()
        {
            eprintln!("{error}");
        }
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        if let Ok(store) = self.store.lock() {
            self.editor_themes.flush(&store);
        }
        // A layout with Autosave on is written before the session goes, even mid-debounce.
        self.tabs.each_chart(|workspace| {
            workspace.flush_autosave();
        });
        self.save_session();
    }
}

#[cfg(test)]
mod tests;
