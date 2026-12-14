//! bubbleTranslate — a bubble translator for macOS and Linux.
//!
//! Select text in any app that lets you select text — a PDF, a terminal, a
//! browser, a code editor — and a small bubble appears at the cursor with the
//! translation. Three backends are tried in order (Google, then MyMemory, then
//! DeepL) so a throttled or unconfigured one falls through to the next.
//!
//! Threads:
//!   main      — the egui bubble viewport
//!   monitor   — watches for finished selections, however this system reports
//!               them; see [`platform`]
//!   engine    — capture + HTTP, kept off the UI thread

// A Windows app that owns a console window flashes a black rectangle on every
// launch from the Start menu, and leaves one sitting behind the interface for
// the rest of the session. So it does not get one — and the commands below
// that do print borrow the console of whatever terminal started them instead;
// see `shell::attach_console`.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod claude_usage;
mod config;
mod context;
mod engine;
mod health;
mod i18n;
mod ipc;
mod license;
mod main_window;
mod outbox;
mod page;
mod picture;
mod platform;
mod quota;
mod remote;
mod speech;
mod telemetry;
mod trace;
mod translate;
mod ui;
mod update;
mod vision;

/// The platform boundary, re-exported so the rest of the crate can say
/// `capture::` and `shell::` without caring which implementation it got.
pub(crate) use platform::{capture, monitor, shell};

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::config::Config;
use crate::engine::{Engine, Request};
use crate::license::{License, Licensing};
use crate::main_window::MainState;
use crate::quota::Quota;
use crate::ui::{BUBBLE_WIDTH, BubbleApp};

/// Loads the config and the counter, in that order and always together.
///
/// These two cannot be created apart. The counter reads "config.toml exists
/// but usage.json does not" as an install that predates metering, and hands it
/// unlimited use forever — see [`quota::Counter::legacy_unlimited`]. So a path
/// that writes the config without also creating the counter grants the *next*
/// launch a free upgrade. `--check` and `--translate` both did exactly that,
/// and `--check` is the command the installer prints, which made it the
/// ordinary way to arrive at an unmetered install rather than an obscure one.
///
/// Sampling whether the config existed has to happen before it is loaded,
/// because loading writes the file when it is missing.
fn load_state() -> (Config, Quota) {
    let config_existed = Config::path().exists();
    let config = Config::load();
    let quota = Quota::load(config_existed);
    (config, quota)
}

fn main() -> eframe::Result<()> {
    // Before anything prints. Does nothing when there is no terminal to print
    // to, which is every launch that came from an icon.
    #[cfg(target_os = "windows")]
    shell::attach_console();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(pos) = args.iter().position(|a| a == "--translate") {
        let text = args[pos + 1..].join(" ");
        std::process::exit(translate_once(&text));
    }
    if args.iter().any(|a| a == "--translate-selection") {
        // The command a keybinding runs. It carries no text: the instance
        // that is already watching has the selection, and it is the one that
        // knows where the pointer is.
        if ipc::request_translate() {
            std::process::exit(0);
        }
        eprintln!(
            "bubbleTranslate: nothing is running to translate the selection — \
             start bubbleTranslate first."
        );
        std::process::exit(1);
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--read-screen") {
        // Ctrl+Shift+E as a command, for a desktop keybinding on a session
        // where the keyboard cannot be read directly.
        if ipc::request_read_screen() {
            std::process::exit(0);
        }
        eprintln!(
            "bubbleTranslate: nothing is running to read the screen — \
             start bubbleTranslate first."
        );
        std::process::exit(1);
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--read-page") {
        // Ctrl+Shift+F as a command, for the same sessions.
        if ipc::request_read_page() {
            std::process::exit(0);
        }
        eprintln!(
            "bubbleTranslate: nothing is running to translate the screen — \
             start bubbleTranslate first."
        );
        std::process::exit(1);
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--toggle") {
        // A click on the Omarchy bar widget.
        if ipc::request_toggle_auto() {
            std::process::exit(0);
        }
        eprintln!("bubbleTranslate: nothing is running to toggle — start bubbleTranslate first.");
        std::process::exit(1);
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--status") {
        std::process::exit(print_status());
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--omarchy-remove") {
        std::process::exit(platform::omarchy::remove_bar_widget());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        // The Store build says so, and that is not decoration: `release.ps1`
        // reads this line and refuses to publish a binary that says "store",
        // because the two builds are the same file name and telling them
        // apart by eye is exactly the mistake worth making impossible.
        println!(concat!("bubbleTranslate ", env!("CARGO_PKG_VERSION")));
        #[cfg(feature = "store")]
        println!("channel   store");
        std::process::exit(0);
    }
    if args.iter().any(|a| a == "--health") {
        std::process::exit(show_health());
    }
    if args.iter().any(|a| a == "--check") {
        std::process::exit(check_providers());
    }
    if args.iter().any(|a| a == "--license") {
        std::process::exit(license_status());
    }
    #[cfg(debug_assertions)]
    if let Some(pos) = args.iter().position(|a| a == "--dev-license") {
        std::process::exit(mint_dev_license(args.get(pos + 1).map(String::as_str)));
    }
    #[cfg(debug_assertions)]
    if args.iter().any(|a| a == "--dev-reset-quota") {
        std::process::exit(reset_quota());
    }

    // A download started from Downloads installs itself and carries on as the
    // installed copy, before it asks whether another copy is running: the
    // installed copy is the one that should answer that.
    #[cfg(target_os = "linux")]
    platform::install::install_and_relaunch(&args);

    // Nothing on Windows stops a user launching the app again while it is
    // already running, and two copies would mean two tray icons, two sets of
    // input hooks and two translators racing for the same selection. So the
    // second launch is read as what it almost always means — "show me the
    // window" — and this process stands down.
    //
    // Almost always, but not when the copy just launched is a newer build:
    // that is what installing an update looks like on Windows, and the old
    // copy is the one that quits. `request_open` says which of the two this
    // is, and only the copy that is told to stand down does.
    //
    // macOS routes the same gesture back into the running process itself, as a
    // reopen event, which is why this is not shared code.
    //
    // Linux asks the same question for one more reason: with no tray icon,
    // launching the app again is how a closed window comes back.
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    if ipc::request_open() {
        crate::trace!("another copy is running; asked it to show its window");
        std::process::exit(0);
    }

    let (loaded_config, loaded_quota) = load_state();
    telemetry::enable(loaded_config.usage_ping);
    telemetry::install_panic_hook();
    telemetry::record("app", "started");
    i18n::set(loaded_config.ui_lang);
    let config = Arc::new(Mutex::new(loaded_config));
    #[cfg(target_os = "linux")]
    {
        // The Omarchy bar widget's click. Saved at once, so the widget's next
        // `--status`, which reads the file, already shows the new state.
        let config = config.clone();
        ipc::on_toggle_auto(move || {
            let mut cfg = config.lock().unwrap();
            cfg.auto_translate = !cfg.auto_translate;
            let _ = cfg.save();
        });
    }
    let licensing = Licensing {
        license: Arc::new(Mutex::new(License::load())),
        quota: Arc::new(Mutex::new(loaded_quota)),
    };

    // Whether to come up with no interface at all. The flag is for autostart
    // entries and for trying it once without committing; the setting is for
    // making it the habit. Either is enough — this is the kind of switch a
    // desktop file should be able to set without the config agreeing.
    let background =
        args.iter().any(|a| a == "--background") || config.lock().unwrap().start_in_background;

    platform::set_start_at_login(config.lock().unwrap().start_at_login);

    // Asked up front because the answer shapes the whole session: on macOS
    // this is what pops the permission dialog, at most once, and on Linux it
    // is where the compositor's protocols are probed.
    let readiness = capture::readiness();
    // Recorded alongside capture_not_ready so the two together say how many
    // installs that started without the permission went on to have it.
    if readiness.ok {
        telemetry::record("app", "capture_ready");
    } else {
        telemetry::record("app", "capture_not_ready");
        eprintln!("bubbleTranslate: {}", readiness.detail);
        // Open the page rather than leave the sentence to be followed. The
        // system's own dialog offers the same trip, but only once and only if
        // it is answered rather than dismissed — and a translator that cannot
        // read a selection has nothing else to offer anyone who lands in the
        // window instead. Not while starting in the background, which is what
        // a login item does: nobody asked for System Settings at login.
        if !background && let Some(fix) = &readiness.fix {
            shell::open_url(fix.url);
        }
    }
    let warning = (!readiness.ok).then(|| readiness.summary.clone());

    let (ui_tx, ui_rx) = channel();

    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([BUBBLE_WIDTH, 120.0])
        .with_min_inner_size([BUBBLE_WIDTH, 60.0])
        // Everywhere but Windows, where a window built without a frame is one
        // the graphics stack may never paint — the bubble there keeps a frame
        // and cuts it away instead. See [`platform::shape_bubble`].
        .with_decorations(cfg!(target_os = "windows"))
        // Not everywhere: see [`ui::TRANSPARENT_BUBBLE`] for why Windows gets
        // an opaque card instead of a floating one.
        .with_transparent(ui::TRANSPARENT_BUBBLE)
        .with_resizable(false)
        .with_always_on_top()
        // Start hidden: the bubble only exists once there is something to say.
        .with_visible(false)
        // Never take focus. The app being read must stay frontmost, or its
        // selection would be dropped the moment we appeared.
        .with_active(false)
        .with_taskbar(false)
        // The X11 `WM_CLASS` and the Wayland app id, so a window manager can
        // be told about the bubble by name.
        .with_app_id("bubbleTranslate")
        // On Linux, not the title the main window has: Hyprland rules tell
        // the two apart by it. See `platform::linux::window`. Elsewhere the
        // app name, which is what the bubble was always titled.
        .with_title(if cfg!(target_os = "linux") {
            "bubbleTranslate bubble"
        } else {
            "bubbleTranslate"
        });

    let options = eframe::NativeOptions {
        viewport,
        // Direct3D on Windows, OpenGL everywhere else.
        //
        // The toolkit draws through OpenGL by default, and on a machine whose
        // graphics card is a virtual one — a VMware or Hyper-V guest, a remote
        // desktop — the driver's OpenGL is the part most likely to be missing
        // or broken. What that looks like is not an error: the window comes up
        // and is never painted, so the bubble is a black rectangle, and the
        // thread waiting on the driver hangs hard enough that the process
        // cannot be killed and keeps the single-copy lock, after which every
        // later launch starts as a second copy with its own bubble. Direct3D
        // is the interface those drivers implement first and test most, and it
        // is what the desktop itself is already being drawn with.
        #[cfg(target_os = "windows")]
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    let final_config = config.clone();
    let final_license = licensing.license.clone();
    let result = eframe::run_native(
        "bubbleTranslate",
        options,
        Box::new(move |cc| {
            shell::run_in_background();

            let engine = Engine::start(config.clone(), licensing.clone(), ui_tx, {
                let ctx = cc.egui_ctx.clone();
                move || ctx.request_repaint()
            });

            // Renew a token that is nearing its expiry. Off the UI thread, and
            // silent either way: a subscriber whose refresh fails today still
            // has weeks of validity in the token they are holding.
            if licensing.license.lock().unwrap().wants_refresh() {
                engine.request(Request::RefreshLicense);
            }

            // Content-free cumulative metrics and presence every five minutes.
            // Re-read consent each turn; remote controls do not depend on analytics.
            {
                let config = config.clone();
                let license = licensing.license.clone();
                let ctx = cc.egui_ctx.clone();
                std::thread::spawn(move || {
                    let agent = ureq::Agent::new_with_config(
                        ureq::Agent::config_builder()
                            .timeout_global(Some(std::time::Duration::from_secs(15)))
                            .http_status_as_error(false)
                            .user_agent(concat!("bubbleTranslate/", env!("CARGO_PKG_VERSION")))
                            .build(),
                    );
                    // Remote settings (and the message at the top of the window) every
                    // minute; cumulative metrics every five, including during day one.
                    for turn in 0u64.. {
                        remote::refresh(&agent);
                        ctx.request_repaint();
                        let enabled = config.lock().unwrap().usage_ping;
                        telemetry::enable(enabled);
                        if enabled && turn % 5 == 0 {
                            let pro = license.lock().unwrap().entitlement.is_pro();
                            license::ping(&agent, pro);
                        }
                        std::thread::sleep(std::time::Duration::from_secs(60));
                    }
                });
            }

            // Says when a newer build is on GitHub; the window shows it.
            //
            // Not in the Microsoft Store build, which is told about new
            // versions by the Store itself. This one call is the whole of it:
            // everything downstream reads `update::available()`, which stays
            // empty when nothing fills it, so the window's banner, the
            // bubble's Update link and the installer are all unreachable
            // without a second condition anywhere.
            #[cfg(not(feature = "store"))]
            {
                let ctx = cc.egui_ctx.clone();
                update::spawn(move || ctx.request_repaint());
            }

            let main = Arc::new(Mutex::new(MainState::new(
                engine.sender(),
                readiness,
                !background,
                config.lock().unwrap().license_key.clone(),
            )));

            // On macOS this is the status item, and it is what makes closing
            // the main window safe: with no Dock icon it is the only way back
            // to the window, and the only Quit affordance. The Linux tray icon
            // plays the same part; launching the app again also brings the
            // window back there.
            shell::install(cc.egui_ctx.clone());

            // The Omarchy bar widget was withdrawn; take it off any bar an
            // older version put it on.
            #[cfg(target_os = "linux")]
            platform::omarchy::remove_stale_bar_widget();

            // The keybinding route into the same pipeline a selection takes.
            // It asks for no anchor of its own: the bubble goes to the pointer
            // exactly as it would have, which on a session that will not say
            // where that is means the same corner as always.
            {
                let requests = engine.sender();
                if let Err(err) = ipc::listen(move || {
                    let _ = requests.send(Request::Hotkey(crate::platform::Trigger {
                        at: crate::platform::cursor_position(),
                        clipboard_before: None,
                        on_text: true,
                    }));
                }) {
                    crate::trace!("ipc: not listening for the hotkey — {err}");
                }
            }

            // Esc while the bubble is up: wake the interface to put it away.
            crate::platform::on_escape({
                let ctx = cc.egui_ctx.clone();
                move || ctx.request_repaint()
            });

            // Ctrl+Shift+E: read a rectangle of the screen instead of a
            // selection. Registered the same way everywhere; on a platform
            // that has no such gesture yet the callback is simply never
            // called, so nothing here needs to know which platform it is.
            {
                let requests = engine.sender();
                crate::platform::on_screen_region_request(move || {
                    let _ = requests.send(Request::ScreenRegion);
                });
            }

            // Ctrl+Shift+F, Cmd+Shift+F on a Mac: translate the whole
            // screen. Built on all three now.
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            {
                let requests = engine.sender();
                crate::platform::on_screen_page_request(move || {
                    if engine::page_busy() {
                        crate::trace!("page      already translating the screen; ignored");
                        return;
                    }
                    let _ = requests.send(Request::ScreenPage);
                });
            }

            let requests = engine.sender();
            if let Err(err) = monitor::spawn(move |trigger| {
                // Nothing here may block. This runs inside the event tap
                // callback, and macOS disables a tap that dwells too long — so
                // reading the auto-translate switch here, behind a mutex the UI
                // holds while it draws, is enough to kill the tap. The engine
                // applies the switch instead; it can afford to wait for it.
                let _ = requests.send(Request::Selection(trigger));
            }) {
                telemetry::record("app", "monitor_failed");
                eprintln!("bubbleTranslate: could not start the selection monitor: {err}");
            }

            Ok(Box::new(BubbleApp::new(
                cc, config, engine, ui_rx, warning, main, licensing, background,
            )))
        }),
    );
    if result.is_err() {
        telemetry::record("app", "renderer_failed");
    }
    // Short sessions may finish before the next five-minute flush. The UI is
    // already closed, and shutdown waits at most three seconds for this attempt.
    let enabled = final_config.lock().unwrap().usage_ping;
    telemetry::enable(enabled);
    if enabled {
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .timeout_global(Some(std::time::Duration::from_secs(3)))
                .http_status_as_error(false)
                .build(),
        );
        let pro = final_license.lock().unwrap().entitlement.is_pro();
        license::ping(&agent, pro);
    }
    result
}

/// `bubbleTranslate --license`: says what this install is entitled to and how
/// much of today's free allowance is left, without opening a window.
///
/// The counterpart to `--check`. That one separates "the app is broken" from
/// "the network is"; this one separates either from "today's allowance is
/// spent", which otherwise looks identical from the outside — no bubble
/// appears.
/// `--status`: one line of JSON for the Omarchy bar widget — whether a copy is
/// running, whether bubbles appear on their own, and what is left of today's
/// free allowance (`null` on Pro, where there is no limit).
#[cfg(target_os = "linux")]
fn print_status() -> i32 {
    let licence = License::load();
    let (config, mut quota) = load_state();
    let remaining = quota
        .remaining(&licence.entitlement)
        .map_or_else(|| "null".to_string(), |n| n.to_string());
    println!(
        "{{\"running\":{},\"auto\":{},\"remaining\":{remaining}}}",
        ipc::is_running(),
        config.auto_translate,
    );
    0
}

fn license_status() -> i32 {
    let licence = License::load();
    let (_config, mut quota) = load_state();

    println!("device    {}", license::device_id());
    println!(
        "plan      {}{}",
        licence.entitlement.plan.label(),
        match licence.entitlement.cycle {
            Some(cycle) => format!(" ({})", cycle.label()),
            None => String::new(),
        },
    );

    // The service may have lowered the free allowance the running app holds
    // to; asked here too, so this says the same number as the bubble.
    remote::refresh(&ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(5)))
            .http_status_as_error(false)
            .build(),
    ));
    match quota.limit(&licence.entitlement) {
        None => {
            println!("allowance unlimited");
            println!("used      {} translated today", quota.used_today());
        }
        Some(limit) => {
            println!("allowance {limit} free translations a day");
            println!(
                "used      {} of {limit} today, {} left until midnight",
                quota.used_today(),
                quota.remaining(&licence.entitlement).unwrap_or(0),
            );
            println!(
                "box       {} of {} screen boxes left today",
                quota
                    .ocr_left(&licence.entitlement, quota::Screen::Box)
                    .unwrap_or(0),
                license::FREE_DAILY_OCR,
            );
            println!(
                "screen    {} of {} whole screens left today",
                quota
                    .ocr_left(&licence.entitlement, quota::Screen::Page)
                    .unwrap_or(0),
                license::FREE_DAILY_OCR,
            );
            println!(
                "pro       {} or {}, VAT excluded",
                license::PRICE_MONTHLY,
                license::PRICE_YEARLY
            );
        }
    }

    match &licence.status {
        license::Status::None => println!("licence   none entered"),
        license::Status::Active { renews } => {
            let days = licence.entitlement.exp.saturating_sub(license::now()) / 86_400;
            println!("licence   active, revalidates in {days} days");
            if let Some(renews) = renews {
                println!("renews    {renews}");
            }
        }
        license::Status::Lapsed => println!("licence   expired"),
        license::Status::Problem(why) => println!("licence   {why}"),
    }

    0
}

/// `bubbleTranslate --dev-reset-quota`: hands today's translations back.
///
/// Waiting for midnight is a poor way to test the free path, and the free
/// tier is the path most users see. Debug builds only: in a release this
/// would be the whole paywall.
#[cfg(debug_assertions)]
fn reset_quota() -> i32 {
    let (_config, mut quota) = load_state();
    quota.reset_today();
    println!(
        "Allowance reset: {} free translations again today.",
        license::FREE_DAILY_TRANSLATIONS,
    );
    println!("  counter     {}", quota::path().display());
    0
}

/// `bubbleTranslate --dev-license [pro|free]`: signs a licence for this machine
/// with a locally generated key and installs it.
///
/// The whole point of P1 being buildable before the licence service is: this
/// exercises the real verification path, the real device binding and the real
/// cache file, against a key that only this machine has. Debug builds only.
#[cfg(debug_assertions)]
fn mint_dev_license(plan: Option<&str>) -> i32 {
    let plan = plan.unwrap_or("pro");
    if plan != "pro" && plan != "free" {
        eprintln!("usage: bubbleTranslate --dev-license [pro|free]");
        return 2;
    }
    let public_key = license::dev::mint(plan, 30);
    println!("Signed a 30-day {plan} licence for this device.");
    println!("  device      {}", license::device_id());
    println!("  licence     {}", license::path().display());
    println!("\nRun the app with the matching key, or it will not verify:\n");
    println!("  BUBBLETRANSLATE_LICENSE_PUBKEY={public_key} cargo run\n");
    0
}

/// `bubbleTranslate --translate <text>`: runs the provider chain once and prints the
/// result, without opening a window or needing any permissions. This is how to
/// tell a backend problem apart from a capture problem.
fn translate_once(text: &str) -> i32 {
    if text.trim().is_empty() {
        eprintln!("usage: bubbleTranslate --translate <text>");
        return 2;
    }
    // The counter is not consulted here, but it has to be created alongside
    // the config; see `load_state`.
    let (cfg, _quota) = load_state();
    println!(
        "chain: {}  →  {}",
        cfg.active_providers()
            .iter()
            .map(|p| p.label())
            .collect::<Vec<_>>()
            .join(", "),
        cfg.target_lang,
    );
    match translate::Translator::new().translate(text, &cfg) {
        Ok(result) => {
            println!(
                "[{}] {} → {}",
                result.provider.label(),
                result.source_lang,
                result.target_lang
            );
            println!("{}", result.text);
            0
        }
        Err(errors) => {
            eprintln!("every provider failed:");
            for (provider, err) in errors {
                eprintln!("  {}: {err}", provider.label());
            }
            1
        }
    }
}

/// `bubbleTranslate --health`: what each backend actually did today.
///
/// Distinct from `--check`, which asks them right now. This is the record of
/// real translations, and it is the one that answers "has the default provider
/// been failing?" — a question a live probe cannot, because it passes the
/// moment the endpoint recovers.
fn show_health() -> i32 {
    let today = health::Health::load().today();
    if today.is_empty() {
        println!("no translations yet today");
        return 0;
    }
    println!("today, per backend:\n");
    for (provider, tally) in today {
        println!(
            "  {:<9} {:>4} answered   {:>4} failed",
            provider.label(),
            tally.ok,
            tally.failed
        );
    }
    0
}

/// `bubbleTranslate --check`: probes each backend independently and reports
/// which ones answer. Exits non-zero if none do.
fn check_providers() -> i32 {
    // Same reason as in `translate_once`: this command writes the config, so
    // it must write the counter too.
    let (cfg, _quota) = load_state();
    let probe = translate::probe_text(&cfg.target_lang);
    let translator = translate::Translator::new();
    let mut healthy = 0;

    // Named before the probes: --check is what a user is asked to run when
    // something is wrong, and the answer is no use without knowing which
    // build produced it.
    println!(concat!("bubbleTranslate ", env!("CARGO_PKG_VERSION")));
    println!("probe: \"{probe}\" → {}\n", cfg.target_lang);
    for provider in config::Provider::ALL.iter().copied() {
        // "FAILED" is reserved for a provider the chain would actually have
        // used; one that is off or unconfigured is merely skipped.
        let in_chain = cfg.active_providers().contains(&provider);
        let position = cfg
            .providers
            .iter()
            .position(|p| *p == provider)
            .map(|i| format!("#{}", i + 1))
            .unwrap_or_else(|| "off".to_string());

        match translator.translate_with(provider, probe, &cfg) {
            Ok(result) => {
                healthy += 1;
                println!(
                    "  {:<9} {:<4} ok      {} → {}",
                    provider.label(),
                    position,
                    result.source_lang,
                    result.text
                );
            }
            Err(err) => println!(
                "  {:<9} {:<4} {}  {err}",
                provider.label(),
                position,
                if in_chain { "FAILED " } else { "skipped" },
            ),
        }
    }

    println!("\n{healthy}/3 providers responding");
    if healthy == 0 { 1 } else { 0 }
}
