//! The worker that turns "something got selected" into "here is a bubble".
//!
//! Runs on its own thread so neither the network round trip nor the pasteboard
//! polling in [`crate::capture`] can stall the UI or the event tap.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::capture;
use crate::config::{Config, Provider};
use crate::health::Health;
use crate::license::{self, Licensing};
use crate::platform::{CaptureSource, Trigger};
use crate::quota::{Screen, Verdict};
use crate::translate::{TranslateError, Translation, Translator};

/// How long an identical selection is treated as a repeat of the one just
/// handled rather than a fresh request.
const REPEAT_WINDOW: Duration = Duration::from_secs(2);

/// How long [`settle`] will keep deferring to a selection that will not stop
/// changing. Longer than any hand-made gesture, short enough that a client
/// stuck re-asserting its selection still produces a bubble.
const MAX_SETTLE: Duration = Duration::from_secs(5);

/// How often the engine wakes while idle to look at the licence.
///
/// A refresh is wanted once the token is inside its renewal window, and the
/// only trigger used to be a request at startup — an app left running for
/// weeks would sit through the expiry of its token and quietly drop to the
/// free tier mid-session. An hourly wake costs nothing while idle and keeps
/// the check at most an hour behind the moment the window opens.
const LICENCE_TICK: Duration = Duration::from_secs(3600);

/// Whether a whole screen is being translated or shown right now.
///
/// Asked by the key before it sends a request: a screen takes seconds to
/// read and translate, and the key pressed again in the meantime — which is
/// what anyone does when nothing seems to happen — must not queue a second
/// one to run straight after the first is put away.
static PAGE_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn page_busy() -> bool {
    PAGE_BUSY.load(std::sync::atomic::Ordering::Relaxed)
}

pub enum Request {
    /// The monitor saw a selection gesture finish.
    Selection(Trigger),
    /// A key bound in the desktop asked for the current selection to be
    /// translated.
    ///
    /// Separate from [`Request::Selection`] because it means the opposite
    /// thing about intent: a selection is a guess that the user wants a
    /// translation, and this is the user saying so. It therefore ignores the
    /// auto-translate switch — turning that off and binding a key is the way
    /// to get a translator that never interrupts, and a hotkey that went quiet
    /// with it would leave no way to ask at all.
    Hotkey(Trigger),
    /// The user asked to read a rectangle of the screen rather than a
    /// selection.
    ///
    /// Carries no anchor and no clipboard mark, unlike the other two: there
    /// has been no gesture yet. The rectangle is drawn *while* this is being
    /// handled, and where the bubble goes is decided from it afterwards.
    ScreenRegion,
    /// The user asked for everything on the screen to be translated:
    /// Ctrl+Shift+F, Cmd+Shift+F on a Mac. Spends one of the day's screen
    /// readings on the free tier, as a box does; see [`crate::page`].
    ScreenPage,
    /// The user changed the target language; redo the last selection.
    Retranslate,
    /// Text typed into the main window's translate box. Deliberately separate
    /// from the selection path: it must not disturb the bubble or the
    /// last-selection state the language picker retranslates.
    Manual(String),
    /// Probe every backend independently for the main window's status panel.
    TestProviders,
    /// Exchange a licence key for a signed entitlement token.
    ActivateLicense(String),
    /// Renew the token before it expires. Fired at startup when the cached one
    /// is inside its refresh window, and never surfaced to the user.
    RefreshLicense,
    /// Release this device and drop the local licence.
    DeactivateLicense,
}

pub enum UiEvent {
    /// A translation is in flight, so the bubble can anchor itself and spin.
    Working {
        /// `None` where the session will not say where the pointer is; the
        /// bubble then picks a corner instead of the cursor.
        at: Option<(f64, f64)>,
        via: CaptureSource,
    },
    /// The captured text rides along for the main window's Recent list only.
    /// The bubble shows the translation by itself.
    Done {
        source_text: String,
        result: Translation,
    },
    /// Every provider in the chain refused. Carries each one's reason.
    Failed {
        errors: Vec<(Provider, TranslateError)>,
    },
    /// Result of a main-window translate-box request.
    ManualDone(Translation),
    ManualFailed(Vec<(Provider, TranslateError)>),
    /// Per-provider health, in the order they were probed.
    ProviderStatus(Vec<(Provider, Result<String, String>)>),
    /// Today's free allowance is spent. Carries the anchor so the bubble
    /// appears exactly where the translation would have.
    Capped {
        at: Option<(f64, f64)>,
        limit: u32,
    },
    /// Today's free screen readings — boxes and whole screens together —
    /// are spent. Where the pointer is, for the bubble that says so.
    OcrCapped {
        at: Option<(f64, f64)>,
    },
    /// Put the bubble away: the translated screen is about to cover it.
    Dismiss,
    /// The screen was photographed and nothing could be read off it. Said
    /// rather than passed over in silence: a key that appears to do nothing
    /// reads as a broken app, when the usual cause is a recognition language
    /// that was never installed.
    Unreadable {
        at: Option<(f64, f64)>,
    },
    /// The same, for the main window's translate box. The user pressed a
    /// button and is owed an answer every time they press it.
    ManualCapped {
        used: u32,
        limit: u32,
    },
}

pub struct Engine {
    tx: Sender<Request>,
}

impl Engine {
    pub fn start(
        config: Arc<Mutex<Config>>,
        licensing: Licensing,
        ui: Sender<UiEvent>,
        wake_ui: impl Fn() + Send + 'static,
    ) -> Self {
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("translate-engine".into())
            .spawn(move || run(rx, config, licensing, ui, wake_ui))
            .expect("failed to spawn translation engine");
        Self { tx }
    }

    pub fn sender(&self) -> Sender<Request> {
        self.tx.clone()
    }

    pub fn request(&self, request: Request) {
        let _ = self.tx.send(request);
    }
}

fn run(
    rx: Receiver<Request>,
    config: Arc<Mutex<Config>>,
    licensing: Licensing,
    ui: Sender<UiEvent>,
    wake_ui: impl Fn(),
) {
    let mut translator = Translator::new();
    let mut translation_timeout = Duration::from_secs(10);
    // Rolled over by the day like the counter, and written beside it. Loaded
    // once here rather than per translation: this thread is the only writer.
    let mut health = Health::load();
    // Separate from the translator's agent: licence calls are rare, want a
    // longer timeout, and have no business sharing a connection pool or a
    // browser user-agent with the scraped Google endpoint.
    let licence_agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .user_agent(concat!("bubbleTranslate/", env!("CARGO_PKG_VERSION")))
            .build(),
    );
    // The local day the "ran out of the allowance" report last went out, so
    // it goes at most once a day however many refusals follow.
    let mut capped_reported: Option<i64> = None;
    let mut report_capped = |config: &Arc<Mutex<Config>>| {
        let day = crate::quota::local_day();
        if capped_reported == Some(day) || !config.lock().unwrap().usage_ping {
            return;
        }
        capped_reported = Some(day);
        let agent = licence_agent.clone();
        // Off this thread: the refusal has to reach the bubble now, not after
        // a round trip whose answer nobody reads.
        std::thread::spawn(move || license::ping_capped(&agent));
    };
    let mut last_text = String::new();
    let mut last_at = None;
    let mut last_via = CaptureSource::PrimarySelection;
    // The sentence the last selection was taken from, so a change of
    // language translates the word in it again rather than on its own.
    let mut last_context: Option<String> = None;
    let mut last_started = Instant::now() - REPEAT_WINDOW;

    // Holds a request that arrived mid-debounce and superseded the gesture
    // being settled; it is processed on the next turn of the loop.
    let mut pending: Option<Request> = None;

    // When a translated screen was last put away; see [`PAGE_REPEAT`].
    let mut page_closed: Option<Instant> = None;

    loop {
        let mut request = match pending.take() {
            Some(request) => request,
            None => match rx.recv_timeout(LICENCE_TICK) {
                Ok(request) => request,
                // An hour with nothing to do: the one piece of background
                // work worth waking for is a licence token nearing its
                // expiry. Everything else can wait for a request.
                Err(RecvTimeoutError::Timeout) => {
                    if licensing.license.lock().unwrap().wants_refresh() {
                        refresh_license(&licensing, &licence_agent);
                        wake_ui();
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            },
        };

        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        let (mut cfg, debounce) = {
            let guard = config.lock().unwrap();
            let mut effective = guard.clone();
            crate::telemetry::enable(effective.usage_ping);
            crate::remote::apply(&mut effective);
            let delay = Duration::from_millis(effective.debounce_ms);
            (effective, delay)
        };
        #[cfg(debug_assertions)]
        crate::translate::use_development_key(&mut cfg);
        let next_timeout = crate::remote::translation_timeout();
        if next_timeout != translation_timeout {
            translator = Translator::with_timeout(next_timeout);
            translation_timeout = next_timeout;
        }
        // Whoever reads the screen for this request reads it with Google
        // Vision if a key is set now, and on this computer if not.
        crate::vision::set_key(&cfg.google_vision_api_key);
        // And reads it expecting the language it is about to translate from.
        // A recogniser asked for the wrong language does not say so; it
        // answers with the wrong letters.
        crate::platform::set_reading_language(&cfg.source_lang);
        // And hands the picture up for Claude to read, when it is set up to.
        crate::picture::set_wanted(cfg.screen_goes_to_claude());

        // Requests that need no capture are handled here; the rest fall
        // through to the selection pipeline below.
        request = match request {
            Request::Manual(text) => {
                crate::telemetry::record("manual", "attempt");
                let entitlement = licensing.license.lock().unwrap().entitlement.clone();
                let verdict = licensing.quota.lock().unwrap().verdict(&text, &entitlement);
                let event = if let Verdict::Capped { used, limit } = verdict {
                    report_capped(&config);
                    crate::telemetry::record("manual", "capped");
                    count_use(&entitlement, &[("capped", 1)]);
                    UiEvent::ManualCapped { used, limit }
                } else {
                    match translator.translate(&text, &cfg) {
                        Ok(result) => {
                            // Only a first reading is charged; a repeat of
                            // something already translated today is not.
                            if verdict == Verdict::Allow {
                                licensing.quota.lock().unwrap().record(&text);
                            }
                            count_use(
                                &entitlement,
                                &[("done", 1), ("charged", u64::from(verdict == Verdict::Allow))],
                            );
                            crate::telemetry::record(
                                "manual",
                                if result.echoed { "echoed" } else { "ok" },
                            );
                            UiEvent::ManualDone(result)
                        }
                        Err(errors) => {
                            crate::telemetry::failed("manual", &errors);
                            UiEvent::ManualFailed(errors)
                        }
                    }
                };
                let _ = ui.send(event);
                wake_ui();
                continue;
            }
            Request::ActivateLicense(key) => {
                licensing.license.lock().unwrap().busy = true;
                wake_ui();

                // The lock is deliberately not held across the round trip —
                // the settings window redraws while this is in flight.
                let outcome = license::activate(&licence_agent, &key)
                    .and_then(|grant| licensing.license.lock().unwrap().accept(grant));

                let mut licence = licensing.license.lock().unwrap();
                licence.busy = false;
                match outcome {
                    Ok(()) => crate::trace!("licence   activated"),
                    Err(err) => {
                        crate::trace!("licence   refused: {err}");
                        licence.status = license::Status::Problem(err);
                    }
                }
                drop(licence);
                wake_ui();
                continue;
            }
            Request::RefreshLicense => {
                if refresh_license(&licensing, &licence_agent) {
                    wake_ui();
                }
                continue;
            }
            Request::DeactivateLicense => {
                let token = licensing
                    .license
                    .lock()
                    .unwrap()
                    .token()
                    .map(str::to_string);
                if let Some(token) = token {
                    license::deactivate(&licence_agent, &token);
                }
                licensing.license.lock().unwrap().forget();
                wake_ui();
                continue;
            }
            Request::ScreenPage => {
                // Released along with the key that asked: the queue may hold
                // the press that put the last page away.
                if page_closed.is_some_and(|at: Instant| at.elapsed() < PAGE_REPEAT) {
                    continue;
                }
                crate::telemetry::record("ocr_page", "attempt");
                let entitlement = licensing.license.lock().unwrap().entitlement.clone();
                let left = licensing
                    .quota
                    .lock()
                    .unwrap()
                    .ocr_left(&entitlement, Screen::Page);
                let at = crate::platform::cursor_position();
                crate::trace!("page      screen readings left {left:?}");
                if left == Some(0) {
                    crate::telemetry::record("ocr_page", "capped");
                    crate::outbox::add("screen", "page", &[("capped", 1)]);
                    report_capped(&config);
                    let _ = ui.send(UiEvent::OcrCapped { at });
                    wake_ui();
                    continue;
                }
                PAGE_BUSY.store(true, std::sync::atomic::Ordering::Relaxed);
                if translate_page(&translator, &cfg, &ui, &wake_ui, at, left) {
                    crate::telemetry::record("ocr_page", "ok");
                    crate::outbox::add("screen", "page", &[("done", 1)]);
                    licensing.quota.lock().unwrap().record_ocr(Screen::Page);
                    page_closed = Some(Instant::now());
                }
                PAGE_BUSY.store(false, std::sync::atomic::Ordering::Relaxed);
                continue;
            }
            Request::TestProviders => {
                let statuses = Provider::ALL
                    .iter()
                    .copied()
                    .map(|provider| {
                        let outcome = translator
                            .translate_with(
                                provider,
                                crate::translate::probe_text(&cfg.target_lang),
                                &cfg,
                            )
                            .map(|t| t.text)
                            .map_err(|e| e.to_string());
                        (provider, outcome)
                    })
                    .collect();
                let _ = ui.send(UiEvent::ProviderStatus(statuses));
                wake_ui();
                continue;
            }
            other => other,
        };

        // Anything that arrives mid-debounce supersedes the gesture and is
        // requeued rather than dropped.
        if let Request::Selection(trigger) = request {
            match settle(&rx, trigger, debounce) {
                Settled::Trigger(settled) => request = Request::Selection(settled),
                Settled::Superseded(other) => {
                    pending = Some(other);
                    continue;
                }
            }
        }

        // Whether the user asked for this translation outright, which changes
        // two decisions below: the auto-translate switch does not apply to a
        // request, and neither does the repeat window — pressing the key twice
        // on the same words means "again", not "the same gesture twice".
        let asked_for = matches!(request, Request::Hotkey(_) | Request::ScreenRegion);
        let screen_read = matches!(request, Request::ScreenRegion);
        let retranslating = matches!(request, Request::Retranslate);

        // The last element is whether the allowance applies. Re-reading the
        // same selection in another language is the same translation, so
        // switching target language must never cost anything. The repeat
        // window in [`crate::quota`] is what delivers that, rather than an
        // exemption from the meter here.
        let (mut text, at, via, metered, picture, context) = match request {
            // Already handled above; the compiler cannot see that.
            Request::Manual(_)
            | Request::ScreenPage
            | Request::TestProviders
            | Request::ActivateLicense(_)
            | Request::RefreshLicense
            | Request::DeactivateLicense => continue,
            Request::Retranslate => {
                if last_text.is_empty() {
                    continue;
                }
                // Metered, even though switching language is free: the meter
                // is what makes it free. The text is still in today's repeat
                // window, so the verdict is `Repeat` and nothing is charged —
                // while there is an allowance left. Skipping the meter
                // entirely instead made the language picker an unmetered
                // translator: a spent install could go on pressing it.
                (
                    last_text.clone(),
                    last_at,
                    last_via,
                    true,
                    None,
                    last_context.clone(),
                )
            }
            Request::Selection(trigger) | Request::Hotkey(trigger) => {
                // Applied here rather than in the tap callback, which must not
                // touch the config mutex. A hotkey is exempt: it is a request,
                // not a guess.
                if !cfg.auto_translate && !asked_for {
                    crate::trace!("skip      auto-translate is off");
                    continue;
                }
                // A gesture that began on an arrow, a hand or a resize pointer
                // moved a window, a file or a scroll bar. UI Automation is
                // still asked, which touches nothing, but no Ctrl+C is pressed
                // into it, and finding nothing is not a selection that failed:
                // counted as one, it buried the real failures.
                let capture = capture::selected_text(
                    cfg.clipboard_fallback && trigger.on_text,
                    trigger.clipboard_before,
                );
                if capture.is_none() && !trigger.on_text {
                    crate::trace!("skip      began off text and nothing is selected");
                    continue;
                }
                crate::telemetry::record("selection", "attempt");
                let Some(capture) = capture else {
                    crate::telemetry::record("selection", "capture_empty");
                    crate::trace!("capture   nothing (AX empty, clipboard produced nothing)");
                    continue;
                };
                if capture.via == CaptureSource::Clipboard {
                    crate::telemetry::record("clipboard", "attempt");
                }
                let text = capture.text;
                let chars = text.chars().count();
                crate::trace!(
                    "capture   via={:?} chars={chars} text={:?}",
                    capture.via,
                    truncate_for_log(&text),
                );
                if chars < cfg.min_chars || chars > cfg.max_chars {
                    crate::telemetry::record(crate::telemetry::source(capture.via), "filtered");
                    crate::trace!(
                        "skip      {chars} chars outside [{}, {}]",
                        cfg.min_chars,
                        cfg.max_chars,
                    );
                    continue;
                }
                // Guards against the same selection being read twice in quick
                // succession (a click that lands inside an existing selection
                // re-reads it). Selecting the same words again later is a
                // deliberate act and does go through.
                if !asked_for && text == last_text && last_started.elapsed() < REPEAT_WINDOW {
                    crate::trace!("skip      same text within repeat window");
                    continue;
                }
                // A system whose selection came without the text around it
                // reads that off the screen instead — only for a word Claude
                // will read in its sentence, and here, before the bubble that
                // says "working" can be in the picture.
                let context = capture.context.or_else(|| {
                    let at = trigger.at?;
                    (cfg.word_goes_to_claude() && crate::translate::is_single_word(&text))
                        .then(|| crate::platform::sentence_on_screen(&text, at))
                        .flatten()
                });
                (text, trigger.at, capture.via, true, None, context)
            }
            Request::ScreenRegion => {
                crate::telemetry::record("ocr_box", "attempt");
                // Asked before the overlay goes up: someone with no readings
                // left today should not be made to draw a box first.
                let entitlement = licensing.license.lock().unwrap().entitlement.clone();
                if licensing
                    .quota
                    .lock()
                    .unwrap()
                    .ocr_left(&entitlement, Screen::Box)
                    == Some(0)
                {
                    crate::telemetry::record("ocr_box", "capped");
                    crate::outbox::add("screen", "box", &[("capped", 1)]);
                    report_capped(&config);
                    let _ = ui.send(UiEvent::OcrCapped {
                        at: crate::platform::cursor_position(),
                    });
                    wake_ui();
                    continue;
                }
                // The overlay is modal and blocks here until the user has
                // drawn a rectangle or given up. That is the right thread for
                // it — this one already waits on captures and providers, and
                // the UI thread must stay free to keep drawing the bubble.
                let Some(read) = crate::platform::read_screen_region() else {
                    crate::telemetry::record("ocr_box", "cancelled_or_unavailable");
                    continue;
                };
                let text = read.capture.text;
                let chars = text.chars().count();
                crate::trace!(
                    "capture   via={:?} chars={chars} text={:?}",
                    read.capture.via,
                    truncate_for_log(&text),
                );
                // The same bounds a selection gets. A rectangle dragged over
                // a whole page of text is as much a mistake as selecting one,
                // and costs more to translate. With a picture for Claude to
                // read, finding too little here is no reason to stop.
                let too_short = chars < cfg.min_chars && read.picture.is_none();
                if too_short || chars > cfg.max_chars {
                    crate::telemetry::record("ocr_box", "filtered");
                    crate::trace!(
                        "skip      {chars} chars outside [{}, {}]",
                        cfg.min_chars,
                        cfg.max_chars,
                    );
                    continue;
                }
                // Not metered as a translation: a box spends one of the
                // day's screen readings instead, counted when it comes back.
                (text, read.at, read.capture.via, false, read.picture, None)
            }
        };

        // The meter, and the only place a translation is refused for a reason
        // that is not technical. It sits after the capture so a selection too
        // short to translate never costs anything, and before the request so
        // nothing is spent on a provider that may fail anyway.
        let mut chargeable = false;
        let entitlement = licensing.license.lock().unwrap().entitlement.clone();
        if metered {
            let verdict = licensing.quota.lock().unwrap().verdict(&text, &entitlement);
            crate::trace!("quota     {verdict}");
            match gate(verdict, at) {
                Gate::Translate { charge } => chargeable = charge,
                Gate::Refuse(event) => {
                    crate::telemetry::record(crate::telemetry::source(via), "capped");
                    report_capped(&config);
                    count_use(&entitlement, &[("capped", 1)]);
                    let _ = ui.send(event);
                    wake_ui();
                    continue;
                }
            }
        }

        last_started = Instant::now();

        last_text = text.clone();
        last_at = at;
        last_via = via;
        last_context.clone_from(&context);

        let _ = ui.send(UiEvent::Working { at, via });
        wake_ui();

        // Text read off the screen has a translator of its own when Claude is
        // set up for it — a box, read again off its picture, and the same box
        // again in another language, from what was read there.
        let outcome = if let Some(picture) = picture {
            let outcome = translator.translate_picture(&picture, &text, &cfg);
            // The picture goes now: it has no reason to outlive the words.
            drop(picture);
            outcome.map(|(read, result)| {
                text = read;
                last_text = text.clone();
                result
            })
        } else if via == CaptureSource::Ocr {
            translator.translate_read(&text, &cfg)
        } else {
            // A single word with its sentence is translated in it.
            translator.translate_selection(&text, context.as_deref(), &cfg)
        };
        let feature = if retranslating {
            "retranslate"
        } else {
            crate::telemetry::source(via)
        };
        let event = match outcome {
            Ok(result) => {
                crate::telemetry::record(feature, if result.echoed { "echoed" } else { "ok" });
                // Counted here rather than above: a translation nobody
                // received is not one the user should have paid for.
                let charged = charges(chargeable, &result);
                if charged {
                    licensing.quota.lock().unwrap().record(&text);
                }
                if metered && !result.echoed {
                    count_use(&entitlement, &[("done", 1), ("charged", u64::from(charged))]);
                }
                if screen_read && !result.echoed {
                    crate::outbox::add("screen", "box", &[("done", 1)]);
                    licensing.quota.lock().unwrap().record_ocr(Screen::Box);
                }
                health.answered(result.provider);
                crate::trace!(
                    "translate [{}] {} -> {:?}",
                    result.provider.label(),
                    result.source_lang,
                    truncate_for_log(&result.text),
                );
                UiEvent::Done {
                    source_text: text,
                    result,
                }
            }
            Err(errors) => {
                crate::telemetry::failed(feature, &errors);
                for (provider, err) in &errors {
                    crate::trace!("translate {} FAILED: {err}", provider.label());
                }
                health.refused(errors.iter().map(|(provider, _)| *provider));
                UiEvent::Failed { errors }
            }
        };
        let _ = ui.send(event);
        wake_ui();
    }
}

/// How soon after a translated screen is put away another request for one is
/// taken as the same key pressed to close it.
const PAGE_REPEAT: Duration = Duration::from_secs(1);

/// Translates the whole screen and shows it, until it is put away. Whether a
/// translation was shown — which is what spends a screen reading.
///
/// `left` is how many of today's free screen readings are left, `None` on
/// Pro; with one, the picture says so along the bottom.
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn translate_page(
    translator: &Translator,
    cfg: &Config,
    ui: &Sender<UiEvent>,
    wake_ui: &impl Fn(),
    at: Option<(f64, f64)>,
    left: Option<u32>,
) -> bool {
    // Photographed before the bubble comes up, so it is not in the picture.
    let Some(shot) = crate::platform::capture_page() else {
        crate::telemetry::record("ocr_page", "capture_failed");
        // Nothing to photograph, or nothing to read it with. Either way the
        // key did something, and the user is owed that much.
        let _ = ui.send(UiEvent::Unreadable { at });
        wake_ui();
        return false;
    };
    let _ = ui.send(UiEvent::Working {
        at,
        via: CaptureSource::Ocr,
    });
    wake_ui();

    let started = Instant::now();
    let blocks = crate::platform::read_page(&shot);
    crate::trace!(
        "page      {} paragraphs read in {:?}",
        blocks.len(),
        started.elapsed()
    );
    if blocks.is_empty() {
        crate::telemetry::record("ocr_page", "ocr_empty");
        // The picture was taken and held no words this could replace. The
        // commonest reason by far is a reader with no pack for the language
        // on the screen: it says nothing, it simply reads nothing.
        crate::trace!("page      nothing on the screen could be read");
        let _ = ui.send(UiEvent::Unreadable { at });
        wake_ui();
        return false;
    }
    let texts: Vec<String> = blocks.iter().map(|block| block.text.clone()).collect();
    // The screen itself, for Claude to read each paragraph off again.
    let picture = if cfg.screen_goes_to_claude() {
        crate::platform::page_picture(&shot)
    } else {
        None
    };

    // The screen goes up now, still in its own language, and each request's
    // translations are painted onto it as they come back: the first are in
    // after a couple of seconds, where waiting for the slowest took five or
    // more with nothing to look at.
    let (updates, received) = std::sync::mpsc::channel();
    let _ = updates.send(crate::platform::PageUpdate::Paint(Vec::new(), page_working_note()));
    let _ = ui.send(UiEvent::Dismiss);
    wake_ui();
    // Long enough for the bubble's window to be gone before the picture
    // covers the screen, so it does not stay on top of it.
    std::thread::sleep(Duration::from_millis(150));
    let screen = std::thread::spawn(move || crate::platform::show_page(shot, received));

    let painted = std::sync::Mutex::new(Vec::new());
    let found = |batch: Vec<(usize, String)>| {
        let mut painted = painted.lock().unwrap();
        painted.extend(batch.into_iter().filter_map(|(index, text)| {
            let block = &blocks[index];
            let text = crate::page::match_case(&block.text, &text, &cfg.target_lang);
            if crate::page::wrong_script(&block.text, &text, &cfg.target_lang) {
                crate::trace!("page      left as it is, came back in another script: {text:?}");
                return None;
            }
            Some((block.clone(), text))
        }));
        let _ = updates.send(crate::platform::PageUpdate::Paint(painted.clone(), page_working_note()));
    };
    let outcome = translator.translate_many(&texts, picture.as_deref(), cfg, &found);
    let pairs = painted.into_inner().unwrap();
    crate::trace!(
        "page      {} of {} paragraphs translated in {:?}",
        pairs.len(),
        texts.len(),
        started.elapsed()
    );

    let shown = !pairs.is_empty();
    if shown {
        if pairs.len() < texts.len() {
            crate::telemetry::record("ocr_page", "partial");
        }
        let note = page_note(left.map(|left| left.saturating_sub(1)));
        let _ = updates.send(crate::platform::PageUpdate::Paint(pairs, note));
    } else {
        let _ = updates.send(crate::platform::PageUpdate::Close);
        match outcome {
            Err(errors) => {
                crate::telemetry::failed("ocr_page", &errors);
                for (provider, err) in &errors {
                    crate::trace!("translate {} FAILED: {err}", provider.label());
                }
                let _ = ui.send(UiEvent::Failed { errors });
            }
            Ok(_) => {
                crate::telemetry::record("ocr_page", "no_translated_blocks");
                let _ = ui.send(UiEvent::Unreadable { at });
            }
        }
        wake_ui();
    }
    // The screen stays up until it is put away; the painter behind it stops
    // once there is nothing left to send.
    drop(updates);
    let _ = screen.join();
    shown
}

/// The line along the bottom of a screen still being translated.
fn page_working_note() -> String {
    format!(
        "{}  ·  {}",
        crate::i18n::t("Translating…", "Çevriliyor…", "Traduciendo…"),
        close_hint()
    )
}

fn close_hint() -> &'static str {
    crate::i18n::t(
        "Press any key or click to close",
        "Kapatmak için bir tuşa bas ya da tıkla",
        "Pulsa una tecla o haz clic para cerrar",
    )
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn translate_page(
    _translator: &Translator,
    _cfg: &Config,
    _ui: &Sender<UiEvent>,
    _wake_ui: &impl Fn(),
    _at: Option<(f64, f64)>,
    _left: Option<u32>,
) -> bool {
    false
}

/// The line along the bottom of a translated screen: how to put it away, and
/// on the free tier how many of today's screen readings are left after this
/// one.
fn page_note(left: Option<u32>) -> String {
    use crate::i18n::{UiLang, lang};
    let close = close_hint();
    let Some(left) = left else {
        return close.to_string();
    };
    let trial = match lang() {
        UiLang::En => format!(
            "{left} of today's {} free whole-screen translations left — unlimited with Pro",
            license::FREE_DAILY_OCR
        ),
        UiLang::Tr => format!(
            "Bugünkü {} ücretsiz tüm ekran çevirisinden {left} kaldı — Pro ile sınırsız",
            license::FREE_DAILY_OCR
        ),
        UiLang::Es => format!(
            "Quedan {left} de las {} traducciones de pantalla completa gratis de hoy — ilimitadas con Pro",
            license::FREE_DAILY_OCR
        ),
    };
    format!("{trial}  ·  {close}")
}

fn truncate_for_log(text: &str) -> String {
    text.chars().take(48).collect()
}

/// One licence refresh, shared by the startup request and the hourly tick.
/// Returns whether a round trip happened — and so whether the panel, which
/// may now show a renewed date or a new refusal, is owed a redraw.
///
/// The reply is applied only after the round trip — the lock is never held
/// across the network, because the settings window redraws throughout.
///
/// A failure is silent while the token still has weeks to run: a service
/// outage is our problem, not the subscriber's. When the user is actually
/// looking at "Your licence has expired" — a lapsed token that could not
/// refresh — the same silence would read as the app being broken, so there
/// the refusal is surfaced in its place.
fn refresh_license(licensing: &Licensing, agent: &ureq::Agent) -> bool {
    let (token, lapsed) = {
        let licence = licensing.license.lock().unwrap();
        (
            licence.token().map(str::to_string),
            matches!(licence.status, license::Status::Lapsed),
        )
    };
    let Some(token) = token else {
        return false;
    };
    match license::refresh(agent, &token) {
        Ok(grant) => {
            let _ = licensing.license.lock().unwrap().accept(grant);
            crate::trace!("licence   refreshed");
            true
        }
        Err(err) => {
            if lapsed {
                let mut licence = licensing.license.lock().unwrap();
                // Only while the panel still says "expired": a status set by
                // an activation attempt since then is the newer story.
                if matches!(licence.status, license::Status::Lapsed) {
                    licence.status = license::Status::Problem(err);
                }
            } else {
                crate::trace!("licence   refresh failed: {err}");
            }
            true
        }
    }
}

enum Settled {
    /// The debounce window closed; this was the last gesture in it.
    Trigger(Trigger),
    /// A non-gesture request arrived mid-window and takes priority.
    Superseded(Request),
}

/// Waits for the selection to stop changing, returning the last trigger seen.
///
/// The window slides: every trigger that arrives restarts it, so what is
/// waited for is a moment of quiet *after* the gesture rather than a fixed
/// delay after its first sign. That is the difference between a bubble that
/// waits for the sentence and one that pops up over the second word of it.
///
/// It matters because a trigger does not mean the same thing on every system.
/// On macOS the tap already only fires on a completed gesture, so the window
/// closes on the first timeout and nothing here changes. On Linux a trigger is
/// "the selection changed", and dragging a sentence out emits one per word as
/// it grows — there, the quiet is the only sign the user has let go.
///
/// Capped, because sliding forever would let a client that re-asserts its
/// selection on a timer hold the bubble off for good. Past the cap the newest
/// trigger is taken as the answer.
fn settle(rx: &Receiver<Request>, mut latest: Trigger, window: Duration) -> Settled {
    let started = Instant::now();
    let mut deadline = started + window;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Settled::Trigger(latest);
        }
        match rx.recv_timeout(remaining) {
            Ok(Request::Selection(next)) => {
                latest = next;
                if started.elapsed() >= MAX_SETTLE {
                    crate::trace!("settle    still changing after {MAX_SETTLE:?}; taking it");
                    return Settled::Trigger(latest);
                }
                deadline = Instant::now() + window;
            }
            Ok(other) => return Settled::Superseded(other),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                return Settled::Trigger(latest);
            }
        }
    }
}

/// Counts a translation for the panel's daily usage, under the plan it ran
/// on: one that came back, one charged to the free allowance, one refused
/// because it was spent. Counts only, delivered with the ping.
fn count_use(entitlement: &crate::license::Entitlement, fields: &[(&str, u64)]) {
    let plan = if entitlement.limit.is_some() { "free" } else { "pro" };
    crate::outbox::add("translate", plan, fields);
}

/// What a meter verdict means for the selection that produced it.
///
/// Pulled out of the loop for one reason: it is the only decision in there
/// that can be tested. Everything around it needs a screen to capture from.
enum Gate {
    /// Translate it. `charge` is false for a repeat of text already read,
    /// which is free.
    Translate { charge: bool },
    /// Do not translate it, and show this instead. Deliberately not an
    /// `Option`: a gesture that produces nothing at all is what a broken app
    /// looks like from the outside, so a refusal always says so.
    Refuse(UiEvent),
}

fn gate(verdict: Verdict, at: Option<(f64, f64)>) -> Gate {
    match verdict {
        Verdict::Allow => Gate::Translate { charge: true },
        Verdict::Repeat => Gate::Translate { charge: false },
        Verdict::Capped { limit, .. } => Gate::Refuse(UiEvent::Capped { at, limit }),
    }
}

/// Whether a finished translation moves the day's counter.
///
/// Two things have to hold. The request has to be a metered one — switching
/// the target language on a selection already translated is the same
/// translation, not another. And something has to have actually been
/// translated: a provider asked for tr→tr answers with the input, and
/// charging for that spends someone's day on their own words. See
/// [`Translation::echoed`].
fn charges(chargeable: bool, result: &Translation) -> bool {
    chargeable && !result.echoed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selection(x: f64) -> Request {
        Request::Selection(Trigger {
            at: Some((x, 0.0)),
            clipboard_before: None,
            on_text: true,
        })
    }

    /// The regression this seam exists for: a spent allowance still answers.
    ///
    /// This decision once read a throttled upgrade prompt as permission to
    /// send nothing at all, so for 59 minutes out of every 60, selecting text
    /// did visibly nothing. That is indistinguishable from a broken app and is
    /// reported as one. The throttle is gone, but the seam stays: a refusal
    /// has to reach the screen, at the place the translation would have been.
    #[test]
    fn a_spent_allowance_still_answers_the_gesture() {
        let spent = Verdict::Capped {
            used: 10,
            limit: 10,
        };
        match gate(spent, Some((120.0, 340.0))) {
            Gate::Refuse(UiEvent::Capped { at, limit }) => {
                // Where the translation would have appeared, not wherever the
                // bubble last happened to sit.
                assert_eq!(at, Some((120.0, 340.0)));
                assert_eq!(limit, 10);
            }
            _ => panic!("a spent allowance produced no bubble at all"),
        }
    }

    /// A first reading is charged, a re-reading is not, and both translate.
    #[test]
    fn only_a_first_reading_is_charged() {
        assert!(matches!(
            gate(Verdict::Allow, None),
            Gate::Translate { charge: true },
        ));
        assert!(matches!(
            gate(Verdict::Repeat, None),
            Gate::Translate { charge: false },
        ));
    }

    /// A selection that keeps growing must not settle while it is growing.
    ///
    /// This is the bubble appearing mid-sweep, expressed as a test: five
    /// changes 40ms apart, against a 100ms window that a fixed deadline would
    /// have let expire after the first two.
    #[test]
    fn a_growing_selection_settles_only_once_it_stops() {
        let (tx, rx) = channel();
        let started = Instant::now();
        std::thread::spawn(move || {
            for step in 1..=5 {
                std::thread::sleep(Duration::from_millis(40));
                let _ = tx.send(selection(f64::from(step)));
            }
            // Held so the channel does not disconnect and end the wait early.
            std::thread::sleep(Duration::from_millis(500));
        });

        let settled = settle(
            &rx,
            Trigger {
                at: Some((0.0, 0.0)),
                clipboard_before: None,
                on_text: true,
            },
            Duration::from_millis(100),
        );
        let elapsed = started.elapsed();

        match settled {
            // The last change, not the first: what the user ended up selecting.
            Settled::Trigger(trigger) => assert_eq!(trigger.at, Some((5.0, 0.0))),
            Settled::Superseded(_) => panic!("nothing should have superseded the gesture"),
        }
        assert!(
            elapsed >= Duration::from_millis(300),
            "settled after {elapsed:?}, i.e. while the selection was still changing",
        );
    }

    /// The window still closes when nothing more arrives.
    #[test]
    fn a_finished_selection_settles_after_the_window() {
        let (tx, rx) = channel();
        let started = Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(tx);
        });

        let settled = settle(
            &rx,
            Trigger {
                at: Some((7.0, 0.0)),
                clipboard_before: None,
                on_text: true,
            },
            Duration::from_millis(50),
        );
        assert!(started.elapsed() < Duration::from_millis(250));
        assert!(matches!(settled, Settled::Trigger(t) if t.at == Some((7.0, 0.0))));
    }

    /// Another kind of request mid-window takes over rather than being lost.
    #[test]
    fn another_request_supersedes_the_gesture() {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            let _ = tx.send(Request::Retranslate);
            std::thread::sleep(Duration::from_millis(200));
        });

        let settled = settle(
            &rx,
            Trigger {
                at: None,
                clipboard_before: None,
                on_text: true,
            },
            Duration::from_millis(100),
        );
        assert!(matches!(settled, Settled::Superseded(Request::Retranslate)));
    }
    fn came_back(echoed: bool) -> Translation {
        Translation {
            text: "sonuç".into(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
            provider: Provider::Google,
            echoed,
            dictionary: Vec::new(),
        }
    }

    /// The whole charging matrix, which had no test of its own: the quota
    /// module was well covered, but *when the engine calls it* was not, and
    /// that is the half that decides whether someone's day gets spent.
    #[test]
    fn only_a_real_translation_on_a_metered_request_is_charged() {
        // The ordinary paid case.
        assert!(charges(true, &came_back(false)));

        // Already in the target language and no second language to try: the
        // user got their own words back, so the day must not move.
        assert!(!charges(true, &came_back(true)));

        // Re-reading the same selection in another language is the same
        // translation, and never costs a second one.
        assert!(!charges(false, &came_back(false)));
        assert!(!charges(false, &came_back(true)));
    }
}
