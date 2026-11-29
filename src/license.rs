//! The free daily allowance, and the signed entitlement that lifts it.
//!
//! There are no accounts here and no passwords. A purchase produces a licence
//! key, the key is exchanged once for a short-lived token signed by the
//! licence service, and from then on that token is checked locally against a
//! public key compiled into this binary. The service is not on the path of a
//! translation and never sees one: Pro only lifts a counter, so the text the
//! user selects goes straight to the providers exactly as it does today.
//!
//! The token carries its own expiry, which is also how a licence is revoked —
//! a refund simply stops the next refresh, and the entitlement lapses on its
//! own within [`TOKEN_TTL_HINT`]. There is no revocation list to poll and no
//! moment where a working app has to ask permission to keep working.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Translations of selected or typed text a day before a subscription is
/// needed. The count comes back at the user's local midnight — see
/// [`crate::quota`]. The service can set another figure, from 3 to 10, for
/// as long as it keeps being heard from (see
/// [`crate::remote::free_daily_translations`]); this is what holds otherwise.
pub const FREE_DAILY_TRANSLATIONS: u32 = 3;

/// Screen readings a day on the free tier, of each kind: three boxes drawn
/// with Ctrl+Shift+E and three whole screens with Ctrl+Shift+F, each counted
/// apart from the other and from the translations of selected text.
pub const FREE_DAILY_OCR: u32 = 3;

/// What Pro costs, as the app says it out loud. Kept here rather than in the
/// window so the bubble and the account panel cannot drift apart from each
/// other, or from the checkout page the button opens.
///
/// These are the display prices. The amount actually charged lives in Paddle,
/// which prices the transaction in the buyer's own currency and adds tax, so
/// this is what the app says rather than what the card is debited.
pub const PRICE_MONTHLY: &str = "$2.67/month";
pub const PRICE_YEARLY: &str = "$21.89/year";
/// What the yearly price saves against twelve monthly ones, in months: the
/// bubble says it when the allowance runs out. A test below holds it to the
/// two prices above, so changing one without the other fails rather than
/// promising a saving that is not there.
pub const YEARLY_MONTHS_FREE: u32 = 3;
/// Said beside the prices wherever the app quotes them: they are before tax,
/// which Paddle adds at checkout for the buyer's country.
pub fn vat_excluded() -> &'static str {
    crate::i18n::t("VAT excluded", "KDV hariç", "IVA no incluido")
}

/// Where the app sends someone who wants to subscribe, and where it sends a
/// subscriber who wants to cancel. Both take a `?src=` so the funnel can be
/// measured by the surface the click came from.
///
/// `/buy` is served by the licence service rather than by a separate site: it
/// is the one page that has to know the visitor's country, and the service is
/// already the thing sitting behind Cloudflare that gets told it. Checkout is
/// Paddle everywhere — see `service/src/index.ts`.
pub const BUY_URL: &str = "https://api.bubbletranslate.app/buy";

/// The buy page for a click from `src`, in the language the app is showing,
/// so someone reading the bubble in Spanish does not land on a page in
/// English at the moment they are deciding to pay.
pub fn buy_url(src: &str) -> String {
    format!(
        "{BUY_URL}?src={src}&lang={}",
        crate::i18n::lang().code().to_ascii_lowercase()
    )
}
/// The one free day of Pro. The service makes a day-pass order and sends the
/// visitor to pelamx to claim it with PLX; they come back with a BT key to
/// paste in the box above. Same `src`/`lang` shape as [`buy_url`].
pub const DAY_PASS_URL: &str = "https://api.bubbletranslate.app/day-pass";

pub fn day_pass_url(src: &str) -> String {
    format!(
        "{DAY_PASS_URL}?src={src}&lang={}",
        crate::i18n::lang().code().to_ascii_lowercase()
    )
}

pub const MANAGE_URL: &str = "https://api.bubbletranslate.app/account";

/// The licence service. Overridable in debug builds so the client can be
/// developed against a local server.
const LICENSE_API: &str = "https://api.bubbletranslate.app";

/// Ed25519 public key of the licence service, hex-encoded.
///
/// The production key, generated once with `service/scripts/keygen.mjs` and
/// matching the `SIGNING_KEY_PUBLIC` secret on api.bubbletranslate.app. A
/// build with the all-zero placeholder instead fails every token and stays on
/// the free tier, which [`verify`] reports explicitly rather than as a generic
/// bad signature.
const PUBLIC_KEY_HEX: &str = "f8b0c8b4609a516230d71f019fe4a0e9ad432a5d3ce5b5bce27a10a1c4f46200";

/// Salt for the device fingerprint. Its only job is to keep the value from
/// being the machine id itself — see [`device_id`].
const DEVICE_SALT: &str = "bubbleTranslate/device/v1";

/// Salt for the install id sent with the daily usage ping. Different from
/// [`DEVICE_SALT`] so the ping cannot be joined to a licence's seats.
const INSTALL_SALT: &str = "bubbleTranslate/install/v1";

/// How long a freshly issued token lasts, as the client understands it. The
/// service is the authority; this is only used to describe the offline
/// allowance in the settings window.
pub const TOKEN_TTL_HINT: u64 = 30 * 86_400;

/// Refresh once the token has this long left. A month of validity refreshed
/// with ten days to spare means three weeks of failed refreshes before a
/// subscriber notices anything, which is the point.
const REFRESH_WINDOW: u64 = 10 * 86_400;

/// Tolerance for a clock that is ahead of the service's. Rejecting a token
/// whose `iat` is in the future catches a hand-edited cache, but a laptop
/// running a few minutes fast must not lock itself out.
const CLOCK_SKEW: u64 = 24 * 3600;

/// The licence state and the meter, bundled because everything that reads one
/// reads the other: the settings window shows both, and the engine consults
/// both before every selection.
#[derive(Clone)]
pub struct Licensing {
    pub license: Arc<Mutex<License>>,
    pub quota: Arc<Mutex<crate::quota::Quota>>,
}

// -- what the app actually asks -------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    Free,
    Pro,
}

impl Plan {
    pub fn label(self) -> &'static str {
        match self {
            Plan::Free => "Free",
            Plan::Pro => "Pro",
        }
    }
}

/// How a Pro subscription is billed. Carried only so the account panel can
/// say which of the two prices the user is actually on; nothing is enforced
/// from it, and an unrecognised value displays as plain Pro rather than
/// failing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cycle {
    Monthly,
    Yearly,
}

impl Cycle {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "monthly" => Some(Cycle::Monthly),
            "yearly" => Some(Cycle::Yearly),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Cycle::Monthly => "monthly",
            Cycle::Yearly => "yearly",
        }
    }
}

/// What this install is allowed to do. The one thing the rest of the app reads.
#[derive(Debug, Clone)]
pub struct Entitlement {
    pub plan: Plan,
    /// How Pro is billed, when the service said. `None` on the free tier and
    /// on a token minted before this claim existed.
    pub cycle: Option<Cycle>,
    /// Translations a day on the free tier, or `None` for unlimited. See
    /// [`crate::quota`] for what counts against it and when it resets.
    pub limit: Option<u32>,
    /// Unix seconds at which the token stops being valid. 0 on the free tier.
    pub exp: u64,
}

impl Entitlement {
    pub fn free() -> Self {
        Self {
            plan: Plan::Free,
            cycle: None,
            limit: Some(FREE_DAILY_TRANSLATIONS),
            exp: 0,
        }
    }

    pub fn is_pro(&self) -> bool {
        self.plan == Plan::Pro
    }
}

/// How the licence got into its current state, phrased for the settings window.
#[derive(Debug, Clone)]
pub enum Status {
    /// No key has ever been entered.
    None,
    /// A valid token, with the renewal date the service last reported.
    Active { renews: Option<String> },
    /// A token that was valid and is not any more.
    Lapsed,
    /// A key was entered and the service or the network refused it. The string
    /// is shown to the user, so it has to read as an explanation.
    Problem(String),
}

/// The shared licence state, held behind a mutex alongside the config.
pub struct License {
    pub entitlement: Entitlement,
    pub status: Status,
    /// Set while an activation or refresh is in flight, so the settings window
    /// can disable the button and show a spinner.
    pub busy: bool,
    token: Option<String>,
}

impl License {
    fn inactive(status: Status) -> Self {
        Self {
            entitlement: Entitlement::free(),
            status,
            busy: false,
            token: None,
        }
    }

    /// Reads the cached token and verifies it. Never touches the network, so
    /// this is safe to call before the first frame.
    pub fn load() -> Self {
        let Some(cached) = read_cache() else {
            return Self::inactive(Status::None);
        };
        match verify(&cached.token) {
            Ok(claims) => {
                crate::trace!("licence   {} valid until {}", claims.plan, claims.exp);
                Self {
                    entitlement: claims.entitlement(),
                    status: Status::Active {
                        renews: cached.renews,
                    },
                    busy: false,
                    token: Some(cached.token),
                }
            }
            Err(err) => {
                crate::trace!("licence   cached token rejected: {err}");
                // An expired token is an ordinary lapse — but the token itself
                // is still the credential the refresh endpoint accepts, which
                // checks the licence and the seat rather than the token's own
                // expiry. Keeping it means a subscriber who was away a month
                // comes back to a refreshed Pro, not to a demand to re-enter
                // a key they may no longer have. Anything else means the file
                // was edited, the key rotated, or the token belongs to
                // another machine; those land on the free tier with nothing
                // worth refreshing.
                let lapsed = matches!(err, VerifyError::Expired);
                Self {
                    entitlement: Entitlement::free(),
                    status: match &err {
                        VerifyError::Expired => Status::Lapsed,
                        other => Status::Problem(other.to_string()),
                    },
                    busy: false,
                    token: lapsed.then_some(cached.token),
                }
            }
        }
    }

    /// Whether a background refresh is worth making right now.
    ///
    /// An expired token saturates to zero here, so a lapsed licence keeps
    /// asking for a refresh: the server, not the local clock, decides whether
    /// the licence underneath it still lives.
    pub fn wants_refresh(&self) -> bool {
        self.token.is_some() && self.entitlement.exp.saturating_sub(now()) < REFRESH_WINDOW
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// Applies a grant from the service and caches it.
    pub fn accept(&mut self, grant: Grant) -> Result<(), String> {
        let claims = verify(&grant.token).map_err(|e| e.to_string())?;
        self.entitlement = claims.entitlement();
        self.status = Status::Active {
            renews: grant.renews.clone(),
        };
        self.token = Some(grant.token.clone());
        write_cache(&Cached {
            token: grant.token,
            renews: grant.renews,
        });
        Ok(())
    }

    /// Drops the licence from this machine. The service is told separately, so
    /// this succeeding does not depend on the network being up.
    pub fn forget(&mut self) {
        self.entitlement = Entitlement::free();
        self.status = Status::None;
        self.token = None;
        let _ = std::fs::remove_file(path());
    }
}

// -- the token ------------------------------------------------------------

/// The signed payload. Short field names because the whole token travels in a
/// text box the user may have to paste by hand if support ever asks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    /// Licence id — not the key, which never leaves the service in this form.
    pub lic: String,
    pub plan: String,
    /// Billing cycle, for display only. Absent on free tokens and on any token
    /// minted before this claim existed, which is why it is optional rather
    /// than defaulted to one of the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cyc: Option<String>,
    /// Total translation allowance; absent or null means unlimited.
    #[serde(default)]
    pub lim: Option<u32>,
    /// The device fingerprint this token was issued to.
    pub dev: String,
    pub iat: u64,
    pub exp: u64,
}

impl Claims {
    fn entitlement(&self) -> Entitlement {
        let plan = if self.plan == "pro" {
            Plan::Pro
        } else {
            Plan::Free
        };
        Entitlement {
            plan,
            cycle: self.cyc.as_deref().and_then(Cycle::parse),
            // A pro token with no `lim` is unlimited; a free one falls back to
            // the compiled-in allowance rather than to no limit at all, so a
            // malformed payload can never be a free upgrade.
            limit: match (plan, self.lim) {
                (_, Some(n)) => Some(n),
                (Plan::Pro, None) => None,
                (Plan::Free, None) => Some(FREE_DAILY_TRANSLATIONS),
            },
            exp: self.exp,
        }
    }
}

#[derive(Debug)]
pub enum VerifyError {
    /// No real service key has been compiled in yet.
    NoServiceKey,
    Malformed(String),
    BadSignature,
    Expired,
    /// Issued to a different machine.
    WrongDevice,
    /// Issued in the future — the file has been edited, or a clock is wrong.
    NotYetValid,
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::NoServiceKey => {
                write!(f, "this build has no licence service key compiled in")
            }
            VerifyError::Malformed(why) => write!(f, "unreadable licence token ({why})"),
            VerifyError::BadSignature => write!(f, "licence token failed its signature check"),
            VerifyError::Expired => write!(f, "licence token has expired"),
            VerifyError::WrongDevice => write!(f, "licence token belongs to another device"),
            VerifyError::NotYetValid => write!(f, "licence token is dated in the future"),
        }
    }
}

/// Checks a token's signature and its claims against this machine and clock.
pub fn verify(token: &str) -> Result<Claims, VerifyError> {
    let key = service_key()?;

    let (payload_b64, sig_b64) = token
        .split_once('.')
        .ok_or_else(|| VerifyError::Malformed("no signature".into()))?;

    let payload = B64
        .decode(payload_b64)
        .map_err(|e| VerifyError::Malformed(e.to_string()))?;
    let sig_bytes: [u8; 64] = B64
        .decode(sig_b64)
        .map_err(|e| VerifyError::Malformed(e.to_string()))?
        .try_into()
        .map_err(|_| VerifyError::Malformed("signature is the wrong length".into()))?;

    // Verified before the payload is parsed: nothing inside an unsigned blob
    // gets to influence anything, including which parser runs on it.
    key.verify_strict(payload_b64.as_bytes(), &Signature::from_bytes(&sig_bytes))
        .map_err(|_| VerifyError::BadSignature)?;

    let claims: Claims = serde_json::from_slice(&payload)
        .map_err(|e| VerifyError::Malformed(format!("payload is not valid JSON ({e})")))?;

    let now = now();
    if claims.exp <= now {
        return Err(VerifyError::Expired);
    }
    if claims.iat > now + CLOCK_SKEW {
        return Err(VerifyError::NotYetValid);
    }
    if claims.dev != device_id() {
        return Err(VerifyError::WrongDevice);
    }

    Ok(claims)
}

fn service_key() -> Result<VerifyingKey, VerifyError> {
    // A debug build may point at a locally generated keypair, which is what
    // makes the whole client testable before the service exists. Release
    // builds ignore the variable entirely — otherwise it would be a licence
    // bypass anyone could set.
    #[cfg(debug_assertions)]
    let hex = std::env::var("BUBBLETRANSLATE_LICENSE_PUBKEY")
        .unwrap_or_else(|_| PUBLIC_KEY_HEX.to_string());
    #[cfg(not(debug_assertions))]
    let hex = PUBLIC_KEY_HEX.to_string();

    parse_service_key(&hex)
}

/// Turns a hex-encoded service key into a verifier.
///
/// Split out from [`service_key`] so the placeholder rule can be tested on a
/// value rather than on whatever this branch happens to have compiled in —
/// `main` ships the all-zero placeholder on purpose, and the Pro branch ships
/// the real key, so a test that read the constant could only pass on one of
/// them.
fn parse_service_key(hex: &str) -> Result<VerifyingKey, VerifyError> {
    let hex = hex.trim();
    // An all-zero key — and an empty one — is the "no service yet" placeholder,
    // never a key. Reported as its own error so the settings window can say the
    // build is at fault rather than the user's licence.
    if hex.trim_matches('0').is_empty() {
        return Err(VerifyError::NoServiceKey);
    }
    let bytes: [u8; 32] = decode_hex(hex)
        .ok_or_else(|| VerifyError::Malformed("service key is not 32 hex bytes".into()))?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| VerifyError::BadSignature)
}

// -- talking to the service -----------------------------------------------

/// What the service hands back on a successful activation or refresh.
#[derive(Debug, Clone)]
pub struct Grant {
    pub token: String,
    /// Next renewal, as the service formatted it. Displayed, never enforced —
    /// the token's own `exp` is the only thing with authority here.
    pub renews: Option<String>,
}

/// Exchanges a licence key for a token, binding this device to the licence.
pub fn activate(agent: &ureq::Agent, key: &str) -> Result<Grant, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Enter your licence key first.".into());
    }
    post(
        agent,
        "/v1/activate",
        serde_json::json!({
            "key": key,
            "device": device_id(),
            "os": std::env::consts::OS,
            "app": env!("CARGO_PKG_VERSION"),
        }),
    )
}

/// Re-signs an existing token before it expires.
pub fn refresh(agent: &ureq::Agent, token: &str) -> Result<Grant, String> {
    post(
        agent,
        "/v1/refresh",
        serde_json::json!({ "token": token, "device": device_id() }),
    )
}

/// Releases this device so its slot can be used elsewhere. Best effort: the
/// local licence is dropped whether or not the service agrees.
pub fn deactivate(agent: &ureq::Agent, token: &str) {
    let _ = post(
        agent,
        "/v1/deactivate",
        serde_json::json!({ "token": token, "device": device_id() }),
    );
}

fn post(agent: &ureq::Agent, route: &str, body: serde_json::Value) -> Result<Grant, String> {
    let base = api_base();
    let response = agent
        .post(format!("{base}{route}"))
        .header("Content-Type", "application/json")
        .send(body.to_string().as_str())
        .map_err(|e| format!("Could not reach the licence service ({e})."))?;

    let status = response.status().as_u16();
    let text = response
        .into_body()
        .read_to_string()
        .map_err(|e| format!("Could not read the licence service's reply ({e})."))?;

    if status != 200 {
        // The service explains refusals in the body; a bare status code is
        // the fallback, not the message.
        let detail = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            });
        return Err(match detail {
            Some(msg) => msg,
            None => format!("The licence service refused this (HTTP {status})."),
        });
    }

    let json: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("Unreadable reply ({e})."))?;
    let token = json
        .get("token")
        .and_then(serde_json::Value::as_str)
        .ok_or("The licence service sent no token.")?
        .to_string();

    Ok(Grant {
        token,
        renews: json
            .get("renews")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
    })
}

/// Tells the service this install is in use today: an opaque install id, the
/// OS, the app version, which channel it came from, whether it is on Pro, and
/// the day-by-day counts in [`crate::outbox`] — how each backend fared, how
/// many Claude requests and tokens went out on this copy's own key, and how
/// many screen readings were made or refused. Nothing else — no text, no
/// language, no licence. Best effort and silent; the answer is only read to
/// know the counts arrived.
///
/// The backend tallies are here because the leading provider is an undocumented
/// endpoint that can start refusing at any time (see [`crate::health`]). Without
/// them, a day when it breaks for everyone looks exactly like a quiet day. The
/// Claude counts are here because nothing else can say what reading the screen
/// through Claude costs the people who do it (see [`crate::claude_usage`]).
pub fn ping(agent: &ureq::Agent, pro: bool) {
    #[cfg(debug_assertions)]
    if std::env::var_os("BUBBLETRANSLATE_LICENSE_API").is_none() {
        // A development build counts nowhere unless pointed at a service on
        // purpose, so running the tests does not inflate the numbers.
        return;
    }
    let daily = crate::outbox::unsent();
    let sent = agent
        .post(format!("{}/v1/ping", api_base()))
        .header("Content-Type", "application/json")
        .send(
            serde_json::json!({
                "install": install_id(),
                "os": std::env::consts::OS,
                "app": env!("CARGO_PKG_VERSION"),
                // A store copy is updated by its store and was never a
                // website download, so it is counted apart.
                "channel": if cfg!(feature = "store") { "store" } else { "download" },
                "plan": if pro { "pro" } else { "free" },
                // Counts only, per local day: every day not yet delivered.
                "daily": crate::outbox::to_json(&daily),
                "metrics": crate::telemetry::snapshot(),
            })
            .to_string()
            .as_str(),
        );
    // Kept for the next ping unless the service took this one.
    if !daily.is_empty() && sent.is_ok_and(|r| r.status().is_success()) {
        crate::outbox::delivered(&daily);
    }
}

/// Tells the service this copy is still open: the install id and nothing else.
/// Legacy presence-only route, retained for old clients. New clients flush
/// cumulative diagnostics through `ping` every five minutes.
/// Sent every few minutes while the app runs, under the same `usage_ping`
/// switch as the daily ping, so the service can count how many copies are open
/// right now rather than only how many were opened today. Best effort and
/// silent; the answer is ignored.
#[allow(dead_code)]
pub fn alive(agent: &ureq::Agent) {
    #[cfg(debug_assertions)]
    if std::env::var_os("BUBBLETRANSLATE_LICENSE_API").is_none() {
        return;
    }
    let _ = agent
        .post(format!("{}/v1/alive", api_base()))
        .header("Content-Type", "application/json")
        .send(
            serde_json::json!({ "install": install_id() })
                .to_string()
                .as_str(),
        );
}

/// Tells the service this install ran out of today's free allowance. Sent at
/// most once a day, by the engine, the moment it first refuses; the same
/// install id, OS, version and plan as the daily ping and nothing more. It
/// leaves out the backends' tallies, which the daily ping already carries and
/// which the service adds up, so sending them here would count them twice.
pub fn ping_capped(agent: &ureq::Agent) {
    #[cfg(debug_assertions)]
    if std::env::var_os("BUBBLETRANSLATE_LICENSE_API").is_none() {
        return;
    }
    let _ = agent
        .post(format!("{}/v1/ping", api_base()))
        .header("Content-Type", "application/json")
        .send(
            serde_json::json!({
                "install": install_id(),
                "os": std::env::consts::OS,
                "app": env!("CARGO_PKG_VERSION"),
                "plan": "free",
                "capped": true,
            })
            .to_string()
            .as_str(),
        );
}

pub(crate) fn api_base() -> String {
    #[cfg(debug_assertions)]
    {
        std::env::var("BUBBLETRANSLATE_LICENSE_API").unwrap_or_else(|_| LICENSE_API.to_string())
    }
    #[cfg(not(debug_assertions))]
    {
        LICENSE_API.to_string()
    }
}

// -- device identity -------------------------------------------------------

/// A stable, opaque name for this installation.
///
/// Derived rather than raw: the machine id is hashed with a salt and
/// truncated, so what reaches the service identifies an install without being
/// a hardware identifier anyone now holds. Falling back to the hostname, and
/// then to a constant, keeps a machine with no readable id usable — a licence
/// that refuses to activate is worse than a device slot that is shared.
pub fn device_id() -> String {
    let raw = machine_id().unwrap_or_else(|| "unknown-machine".to_string());
    let mut hasher = Sha256::new();
    hasher.update(DEVICE_SALT.as_bytes());
    hasher.update(raw.as_bytes());
    hasher
        .finalize()
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Like [`device_id`], but under its own salt: see [`INSTALL_SALT`].
pub(crate) fn install_id() -> String {
    let mut hasher = Sha256::new();
    hasher.update(INSTALL_SALT.as_bytes());
    hasher.update(device_id().as_bytes());
    hasher
        .finalize()
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(target_os = "linux")]
fn machine_id() -> Option<String> {
    for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
        if let Ok(id) = std::fs::read_to_string(path) {
            let id = id.trim().to_string();
            if !id.is_empty() {
                return Some(id);
            }
        }
    }
    hostname()
}

#[cfg(target_os = "macos")]
fn machine_id() -> Option<String> {
    // IOPlatformUUID, read through ioreg rather than linking IOKit for one
    // string. The line looks like:
    //     "IOPlatformUUID" = "5D5C6E3A-..."
    let out = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let id = text
        .lines()
        .find(|line| line.contains("IOPlatformUUID"))
        .and_then(|line| line.split('=').nth(1))
        .map(|value| value.trim().trim_matches('"').to_string())
        .filter(|value| !value.is_empty());
    id.or_else(hostname)
}

/// The machine GUID, which Windows writes once when it is installed and never
/// changes afterwards.
///
/// It is the closest thing Windows has to `/etc/machine-id`, and it is read
/// rather than derived from hardware on purpose: a disk swap or a new network
/// card must not cost the user a device slot.
#[cfg(target_os = "windows")]
fn machine_id() -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };
    use windows::core::w;

    // Asked for as sixteen-bit characters, which is what the registry holds;
    // a GUID is 36 of them plus a terminator.
    let mut buffer = [0u16; 64];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Cryptography"),
            w!("MachineGuid"),
            // The 64-bit view explicitly: a 32-bit build of this binary would
            // otherwise be redirected to a different key, and the same machine
            // would introduce itself under two names.
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            None,
            Some(buffer.as_mut_ptr() as *mut std::ffi::c_void),
            Some(&mut size),
        )
    };
    if read.is_err() {
        return hostname();
    }
    let chars = (size as usize / 2).saturating_sub(1).min(buffer.len());
    let id = String::from_utf16_lossy(&buffer[..chars])
        .trim()
        .to_string();
    if id.is_empty() { hostname() } else { Some(id) }
}

fn hostname() -> Option<String> {
    std::process::Command::new("hostname")
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|name| !name.is_empty())
}

// -- the cache file --------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
struct Cached {
    token: String,
    #[serde(default)]
    renews: Option<String>,
}

/// The token lives in the data directory, not next to `config.toml`.
///
/// The config file is one users are invited to edit by hand — the README says
/// so. Machine state that happens to be security-relevant should not sit in
/// the same file as their choice of target language.
pub fn path() -> PathBuf {
    if let Some(home) = crate::config::state_home() {
        return home.join("license.json");
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("bubbleTranslate")
        .join("license.json")
}

fn read_cache() -> Option<Cached> {
    let raw = std::fs::read_to_string(path()).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_cache(cached: &Cached) {
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match serde_json::to_string_pretty(cached) {
        Ok(json) => {
            // Not fatal: the entitlement is live in memory for this session,
            // and the next launch simply asks again.
            if let Err(err) = write_private(&path, json.as_bytes()) {
                eprintln!("bubbleTranslate: could not save {}: {err}", path.display());
            }
        }
        Err(err) => eprintln!("bubbleTranslate: could not encode the licence ({err})"),
    }
}

/// Writes a file that only its owner can read.
///
/// The token is a month-long bearer credential for this machine, so the file
/// is the user's alone. On Unix the file is *created* 0600 rather than created
/// 0644 and narrowed afterwards: `fs::write` would leave a window in which any
/// other local account could read a fresh token. `set_permissions` still runs
/// too, to narrow a file an older build already left at 0644.
#[cfg(unix)]
pub(crate) fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    file.write_all(bytes)
}

#[cfg(not(unix))]
pub(crate) fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

// -- odds and ends ---------------------------------------------------------

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn decode_hex(hex: &str) -> Option<[u8; 32]> {
    let hex = hex.trim();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Minting licences locally, so the client can be built and lived with before
/// the licence service exists.
///
/// Compiled only into debug builds, alongside the environment override in
/// [`service_key`] that makes the token it produces verifiable. A release
/// build contains neither, so neither is a way past the real key.
#[cfg(debug_assertions)]
pub mod dev {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    /// The dev signing key, kept between runs so the public key printed by one
    /// invocation still verifies the token minted by the next.
    fn seed_path() -> PathBuf {
        path().with_file_name("dev-signing-key")
    }

    fn signing_key() -> SigningKey {
        if let Ok(hex) = std::fs::read_to_string(seed_path())
            && let Some(seed) = decode_hex(hex.trim())
        {
            return SigningKey::from_bytes(&seed);
        }
        // /dev/urandom rather than a rand crate: this is a development tool on
        // two Unixes, and it is not worth a dependency the app never ships.
        let mut seed = [0u8; 32];
        let random = std::fs::read("/dev/urandom").expect("no /dev/urandom");
        seed.copy_from_slice(&random[..32]);

        let path = seed_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let hex: String = seed.iter().map(|b| format!("{b:02x}")).collect();
        let _ = std::fs::write(&path, hex);
        SigningKey::from_bytes(&seed)
    }

    /// Signs a token for *this* device and installs it, the way a successful
    /// activation would. Returns the public key to run the app with.
    pub fn mint(plan: &str, days: u64) -> String {
        let key = signing_key();
        let issued = now();
        let claims = Claims {
            lic: "lc_dev".into(),
            plan: plan.to_string(),
            cyc: (plan == "pro").then(|| "yearly".to_string()),
            lim: None,
            dev: device_id(),
            iat: issued,
            exp: issued + days * 86_400,
        };

        let payload = B64.encode(serde_json::to_vec(&claims).expect("claims are serialisable"));
        let signature = key.sign(payload.as_bytes());
        let token = format!("{payload}.{}", B64.encode(signature.to_bytes()));

        write_cache(&Cached {
            token,
            renews: Some("(development licence)".into()),
        });

        key.verifying_key()
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The saving the bubble promises is the one the prices give.
    #[test]
    fn yearly_saving_matches_the_prices() {
        let dollars = |p: &str| -> f64 {
            p.trim_start_matches('$')
                .split('/')
                .next()
                .unwrap()
                .parse()
                .unwrap()
        };
        let monthly = dollars(PRICE_MONTHLY);
        let yearly = dollars(PRICE_YEARLY);
        assert_eq!(((12.0 * monthly - yearly) / monthly).floor() as u32, YEARLY_MONTHS_FREE);
    }

    /// The placeholder must never verify anything. If this ever passes by
    /// accident, every build ships an entitlement anyone can mint.
    #[test]
    fn the_placeholder_key_is_not_a_key() {
        for placeholder in ["0".repeat(64), "0".repeat(32), String::new()] {
            assert!(
                matches!(
                    parse_service_key(&placeholder),
                    Err(VerifyError::NoServiceKey)
                ),
                "{placeholder:?} was treated as a key",
            );
        }
    }

    /// Whatever this branch compiles in has to be either the placeholder or a
    /// usable key — never a typo. The constant is pasted in by hand from
    /// `service/scripts/keygen.mjs`, and a mangled paste would otherwise only
    /// surface as a failed activation on a user's machine.
    #[test]
    fn the_compiled_in_key_is_never_malformed() {
        match parse_service_key(PUBLIC_KEY_HEX) {
            Ok(_) | Err(VerifyError::NoServiceKey) => {}
            Err(err) => panic!("PUBLIC_KEY_HEX is not a usable key: {err}"),
        }
    }

    #[test]
    fn a_malformed_token_is_rejected_not_panicked_on() {
        for token in ["", "no-dot", "a.b", "....", "!!!.???"] {
            assert!(verify(token).is_err(), "{token:?} was accepted");
        }
    }

    /// The device id has to be stable across calls, or every launch would burn
    /// a device slot.
    #[test]
    fn the_device_id_is_stable_and_opaque() {
        let first = device_id();
        assert_eq!(first, device_id());
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!first.contains(&machine_id().unwrap_or_default()));
    }

    /// A payload claiming Pro with no limit is unlimited; a free one with no
    /// limit falls back to the allowance rather than to no limit at all.
    #[test]
    fn a_missing_limit_never_becomes_a_free_upgrade() {
        let claims = |plan: &str| Claims {
            lic: "lc_1".into(),
            plan: plan.into(),
            cyc: None,
            lim: None,
            dev: "d".into(),
            iat: 0,
            exp: 0,
        };
        assert_eq!(claims("pro").entitlement().limit, None);
        assert_eq!(
            claims("free").entitlement().limit,
            Some(FREE_DAILY_TRANSLATIONS),
        );
        assert_eq!(
            claims("nonsense").entitlement().limit,
            Some(FREE_DAILY_TRANSLATIONS),
        );
    }

    /// The billing cycle is display-only, so an unrecognised one must degrade
    /// to plain Pro rather than costing the user their entitlement.
    #[test]
    fn an_unknown_billing_cycle_is_ignored_not_fatal() {
        let with = |cyc: Option<&str>| Claims {
            lic: "lc_1".into(),
            plan: "pro".into(),
            cyc: cyc.map(str::to_owned),
            lim: None,
            dev: "d".into(),
            iat: 0,
            exp: 0,
        };
        assert_eq!(
            with(Some("monthly")).entitlement().cycle,
            Some(Cycle::Monthly)
        );
        assert_eq!(
            with(Some("yearly")).entitlement().cycle,
            Some(Cycle::Yearly)
        );

        for odd in [None, Some(""), Some("Quarterly"), Some("weekly")] {
            let entitlement = with(odd).entitlement();
            assert_eq!(entitlement.cycle, None, "{odd:?} should not parse");
            assert!(entitlement.is_pro(), "{odd:?} cost the user their Pro");
            assert_eq!(entitlement.limit, None);
        }
    }

    /// A token minted before `cyc` existed has no such field, and one minted
    /// with it round-trips. Both matter: the claim rides inside a signature,
    /// so a serialisation that changed shape would invalidate live licences.
    #[test]
    fn the_cycle_claim_is_omitted_rather_than_written_as_null() {
        let mut claims = Claims {
            lic: "lc_1".into(),
            plan: "pro".into(),
            cyc: None,
            lim: None,
            dev: "d".into(),
            iat: 0,
            exp: 0,
        };
        let json = serde_json::to_string(&claims).unwrap();
        assert!(!json.contains("cyc"), "an absent cycle must not be written");

        claims.cyc = Some("yearly".into());
        let json = serde_json::to_string(&claims).unwrap();
        let back: Claims = serde_json::from_str(&json).unwrap();
        assert_eq!(back.cyc.as_deref(), Some("yearly"));
    }
}
