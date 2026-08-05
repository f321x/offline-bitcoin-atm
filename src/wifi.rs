use esp_idf_hal::modem::Modem;
use esp_idf_hal::peripherals::Peripherals;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::http::server::{Configuration as HttpConfig, EspHttpServer};
use esp_idf_svc::http::Method;
use esp_idf_svc::io::{EspIOError, Write};
use esp_idf_svc::mdns::EspMdns;
use esp_idf_svc::wifi::{
    AccessPointConfiguration, AuthMethod, BlockingWifi, ClientConfiguration, Configuration, EspWifi,
};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use crate::config::Config;
use crate::mempool::{DisplayItems, OrangeClockConfig, PriceCurrency};
use crate::util::{is_checkbox_checked, parse_form_value, LNBitsConnection};

// Also shown on the JC3248 touchscreen's setup screen (via `set_ap_ssid`).
pub(crate) const AP_SSID: &str = "LightningATM";

const CONFIG_HTML: &str = include_str!("templates/config_portal.html");

/// How long a BOOT-triggered portal stays open before restarting into normal
/// operation. Only applies when a usable configuration is already stored.
const PORTAL_SESSION: Duration = Duration::from_secs(15 * 60);

const CONFIG_SAVED_HTML: &[u8] = b"<!DOCTYPE html><html><head><meta charset='UTF-8'><meta name='viewport' content='width=device-width,initial-scale=1'></head><body style='background:#1a1a2e;color:#e0e0e0;text-align:center;margin-top:80px;font-family:-apple-system,BlinkMacSystemFont,sans-serif'><h2 style='color:#f7931a'>Configuration Saved!</h2><p>The ATM will restart now...</p></body></html>";

/// 400 page carrying the specific reason. The old fixed page said only "could
/// not be parsed", which is useless when the cause is an http:// scheme, a
/// `sat` currency or an over-long field.
fn invalid_config_html(reason: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta charset='UTF-8'><meta name='viewport' \
         content='width=device-width,initial-scale=1'></head><body \
         style='background:#1a1a2e;color:#e0e0e0;text-align:center;margin-top:80px;\
         font-family:-apple-system,BlinkMacSystemFont,sans-serif'>\
         <h2 style='color:#e05555'>Configuration rejected</h2><p>{}</p>\
         <p>Nothing was saved.</p>\
         <p><a style='color:#f7931a' href='/'>Back to configuration</a></p></body></html>",
        crate::util::html_escape(reason)
    )
}

/// Display types this binary can actually drive. Rendering the dropdown from
/// this list means the classic firmware never offers JC3248W535C, which it
/// silently substituted with the 1.54" driver — producing clipped, unscannable
/// QRs on a 2.13"/2.7" panel.
#[cfg(not(feature = "jc3248"))]
const DISPLAY_CHOICES: &[(&str, &str)] = &[
    ("GxEPD2_150_BN", "1.54 inch"),
    ("GxEPD2_213_B74", "2.13 inch"),
    ("GxEPD2_270", "2.7 inch V1 (B/W)"),
    ("GxEPD2_270_V2", "2.7 inch V2 (B/W)"),
    ("GxEPD2_270_3C", "2.7 inch (Tri-color)"),
];
#[cfg(feature = "jc3248")]
const DISPLAY_CHOICES: &[(&str, &str)] = &[("JC3248W535C", "JC3248W535C 3.5\" Touch")];

#[cfg(not(feature = "jc3248"))]
const BOARD_CHOICES: &[(&str, &str)] = &[
    ("Generic", "Generic ESP32"),
    ("Waveshare", "Waveshare Driver Board"),
];
#[cfg(feature = "jc3248")]
const BOARD_CHOICES: &[(&str, &str)] = &[("JC3248W535C", "JC3248W535C Touchscreen")];

const ROTATION_CHOICES: &[(&str, &str)] = &[
    ("0", "0&deg;"),
    ("90", "90&deg;"),
    ("180", "180&deg;"),
    ("270", "270&deg;"),
];

const CURRENCY_CHOICES: &[(&str, &str)] = &[("USD", "USD"), ("EUR", "EUR")];

fn options_html(choices: &[(&str, &str)], selected: &str) -> String {
    choices
        .iter()
        .map(|(value, label)| {
            format!(
                "<option value=\"{}\"{}>{}</option>",
                value,
                if *value == selected { " selected" } else { "" },
                label
            )
        })
        .collect()
}

fn checked(on: bool) -> &'static str {
    if on {
        " checked"
    } else {
        ""
    }
}

/// Render the config form with the values currently in NVS.
///
/// The form used to be served verbatim, so every control opened on its first
/// option regardless of what was stored — and the POST handler persisted all of
/// them unconditionally. An operator who opened the portal to enable OrangeClock
/// or fix a typo, left the dropdowns alone and saved, rebooted a Waveshare + 2.7"
/// unit as Generic + 1.54": SPI clocked on pins the panel is not attached to, and
/// an ATM that keeps taking coins while "showing" QRs to a frozen screen. The
/// same visit wiped working WiFi credentials, currency and custom endpoint.
///
/// The device string and the WiFi password are deliberately NOT echoed back —
/// they are the AES key for every LNURL this device will mint and the venue's
/// WiFi secret. Leaving those fields blank keeps the stored value instead.
fn render_config_page(config: &Config) -> String {
    let has_lnbits = matches!(config.get_lnbits_connection(), Ok(Some(_)));
    let display_type = config
        .get_display_type()
        .unwrap_or_else(|_| crate::config::DEFAULT_DISPLAY_TYPE.to_string());
    let board_type = config
        .get_board_type()
        .unwrap_or_else(|_| crate::config::DEFAULT_BOARD_TYPE.to_string());
    let rotation = config
        .get_rotation()
        .unwrap_or_else(|_| crate::config::DEFAULT_ROTATION.to_string());
    let oc = config.get_orangeclock_settings().ok().flatten();
    let items = oc
        .as_ref()
        .map(|o| o.display_items.clone())
        .unwrap_or_else(DisplayItems::default_items);
    let ssid = oc.as_ref().map(|o| o.wifi_ssid.as_str()).unwrap_or("");
    let endpoint = oc
        .as_ref()
        .map(|o| o.mempool_endpoint.as_str())
        .unwrap_or("");
    let custom_endpoint = !endpoint.is_empty() && endpoint != crate::mempool::DEFAULT_ENDPOINT;
    let currency = oc
        .as_ref()
        .map(|o| o.price_currency.as_str())
        .unwrap_or("USD");

    let replacements: [(&str, String); 20] = [
        (
            "{{DEVICE_STRING_REQUIRED}}",
            if has_lnbits {
                String::new()
            } else {
                "required".to_string()
            },
        ),
        (
            "{{DEVICE_STRING_HINT}}",
            if has_lnbits {
                "A device string is already stored. Leave this blank to keep it, or paste a \
                 new one to replace it."
                    .to_string()
            } else {
                "Paste the full device string from the LNBits Fossa extension".to_string()
            },
        ),
        (
            "{{DISPLAY_OPTIONS}}",
            options_html(DISPLAY_CHOICES, &display_type),
        ),
        (
            "{{BOARD_OPTIONS}}",
            options_html(BOARD_CHOICES, &board_type),
        ),
        (
            "{{ROTATION_OPTIONS}}",
            options_html(ROTATION_CHOICES, &rotation),
        ),
        (
            "{{OC_CURRENCY_OPTIONS}}",
            options_html(CURRENCY_CHOICES, currency),
        ),
        (
            "{{OC_ENABLED}}",
            checked(oc.as_ref().is_some_and(|o| o.enabled)).to_string(),
        ),
        ("{{OC_SSID}}", crate::util::html_escape(ssid)),
        (
            "{{OC_PASS_HINT}}",
            if ssid.is_empty() {
                "Leave blank for an open network.".to_string()
            } else {
                "Leave blank to keep the stored password.".to_string()
            },
        ),
        (
            "{{OC_ITEM_HEIGHT}}",
            checked(items.block_height).to_string(),
        ),
        ("{{OC_ITEM_PRICE}}", checked(items.price).to_string()),
        ("{{OC_ITEM_MOSCOW}}", checked(items.moscow_time).to_string()),
        ("{{OC_ITEM_FEES}}", checked(items.fees).to_string()),
        (
            "{{OC_ITEM_HALVING}}",
            checked(items.halving_countdown).to_string(),
        ),
        (
            "{{OC_ITEM_DIFF}}",
            checked(items.difficulty_adjustment).to_string(),
        ),
        (
            "{{OC_ITEM_MEMPOOL}}",
            checked(items.mempool_size).to_string(),
        ),
        (
            "{{OC_CUSTOM_CHECKED}}",
            checked(custom_endpoint).to_string(),
        ),
        (
            "{{OC_CUSTOM_DISPLAY}}",
            if custom_endpoint {
                String::new()
            } else {
                "none".to_string()
            },
        ),
        (
            "{{OC_MEMPOOL}}",
            if custom_endpoint {
                crate::util::html_escape(endpoint)
            } else {
                String::new()
            },
        ),
        (
            "{{OC_MEMPOOL_DISABLED}}",
            if custom_endpoint {
                String::new()
            } else {
                "disabled".to_string()
            },
        ),
    ];

    let mut page = CONFIG_HTML.to_string();
    for (token, value) in replacements {
        page = page.replace(token, &value);
    }
    debug_assert!(!page.contains("{{"), "unreplaced config-portal token");
    page
}

/// Per-device WPA2 password for the setup AP, derived from the factory MAC.
///
/// The portal used to run as an open AP with no authentication, no CSRF check
/// and no rate limiting on POST /config, so anyone in radio range of an
/// unconfigured unit could repoint the payout URL at their own host — every
/// subsequent customer would insert coins for a QR that never pays — and could
/// passively read the Fossa secret (the AES key for every LNURL this device will
/// ever mint) and the venue WiFi password straight out of the operator's own
/// legitimate setup, in plaintext over an unencrypted link.
///
/// Derived rather than random so it survives an NVS erase and can be recovered
/// without a serial console: it is the last four bytes of the SoftAP MAC, which
/// is also the AP's BSSID. That makes it weak against a targeted attacker who
/// scans for the BSSID, but it removes the open-AP and plaintext-sniffing
/// exposure entirely, and it keeps the ATM configurable in the field. It is
/// logged at boot and shown on the touchscreen setup screen.
pub(crate) fn ap_password() -> String {
    let mut mac = [0u8; 6];
    // SAFETY: writes exactly six bytes into a six-byte buffer.
    let ok = unsafe {
        esp_idf_svc::sys::esp_read_mac(
            mac.as_mut_ptr(),
            esp_idf_svc::sys::esp_mac_type_t_ESP_MAC_WIFI_SOFTAP,
        ) == esp_idf_svc::sys::ESP_OK
    };
    if !ok {
        log::error!("Could not read the SoftAP MAC; falling back to a fixed setup password");
        return "lightningatm".to_string();
    }
    // 12 characters: WPA2 requires at least 8.
    format!(
        "atm-{:02x}{:02x}{:02x}{:02x}",
        mac[2], mac[3], mac[4], mac[5]
    )
}

/// Start WiFi AP and serve a configuration portal.
/// Blocks until the user submits config, then saves to NVS and restarts.
/// Never returns.
pub fn start_config_portal(config: &mut Config) -> ! {
    log::info!("Starting WiFi AP configuration portal...");

    let peripherals = Peripherals::take().unwrap();
    let sysloop = EspSystemEventLoop::take().unwrap();

    let mut wifi = BlockingWifi::wrap(
        EspWifi::new(peripherals.modem, sysloop.clone(), None).unwrap(),
        sysloop,
    )
    .unwrap();

    let password = ap_password();
    let ap_config = AccessPointConfiguration {
        ssid: AP_SSID.try_into().unwrap(),
        password: password.as_str().try_into().unwrap_or_default(),
        auth_method: AuthMethod::WPA2Personal,
        channel: 1,
        ..Default::default()
    };
    wifi.set_configuration(&Configuration::AccessPoint(ap_config))
        .unwrap();
    wifi.start().unwrap();
    wifi.wait_netif_up().unwrap();

    let ip_info = wifi.wifi().ap_netif().get_ip_info().unwrap();

    let mut mdns = EspMdns::take().unwrap();
    mdns.set_hostname("atm").unwrap();
    mdns.add_service(Some("Lightning ATM"), "_http", "_tcp", 80, &[])
        .unwrap();

    log::warn!(
        "Setup AP '{AP_SSID}' started (WPA2, password '{password}'). \
         Connect and open http://{} — or http://atm.local if your client resolves mDNS.",
        ip_info.ip
    );

    let stored_conn = config.get_lnbits_connection().ok().flatten();
    let stored_oc = config.get_orangeclock_settings().ok().flatten();
    let has_stored_conn = stored_conn.is_some();
    let page = render_config_page(config);

    let (tx, rx) = mpsc::sync_channel::<String>(1);

    let http_config = HttpConfig {
        stack_size: 10240,
        ..Default::default()
    };
    let mut server = EspHttpServer::new(&http_config).unwrap();

    server
        .fn_handler::<EspIOError, _>("/", Method::Get, move |req| {
            let mut resp = req.into_ok_response()?;
            resp.write_all(page.as_bytes())?;
            Ok(())
        })
        .unwrap();

    // A valid submission wins the sync_channel(1) and the device restarts ~2s
    // later; a second POST in that window used to be answered "Configuration
    // Saved!" and then silently discarded.
    static SAVE_ACCEPTED: AtomicBool = AtomicBool::new(false);

    server
        .fn_handler::<EspIOError, _>("/config", Method::Post, move |mut req| {
            // Trust Content-Length over "read until 0": a peer FIN mid-body is
            // otherwise indistinguishable from a complete form, and a truncated
            // body parses into a *valid-looking* partial configuration.
            let declared = req
                .header("Content-Length")
                .and_then(|v| v.trim().parse::<usize>().ok());

            let mut buf = [0u8; 2048];
            let mut total = 0;
            loop {
                let n = req.read(&mut buf[total..])?;
                if n == 0 {
                    break;
                }
                total += n;
                if total >= buf.len() {
                    break;
                }
            }

            if let Some(len) = declared {
                if len > buf.len() {
                    return respond_error(
                        req,
                        413,
                        "Payload Too Large",
                        "The submitted form is larger than this device can accept.",
                    );
                }
                if total != len {
                    log::warn!("Config portal: body truncated ({total} of {len} bytes)");
                    return respond_error(
                        req,
                        400,
                        "Bad Request",
                        "The form was cut short in transit. Nothing was saved — please try again.",
                    );
                }
            }

            let body = String::from_utf8_lossy(&buf[..total]).to_string();

            if SAVE_ACCEPTED.load(Ordering::Relaxed) {
                return respond_error(
                    req,
                    409,
                    "Conflict",
                    "A configuration was already accepted; the device is restarting.",
                );
            }

            // Validate BEFORE acknowledging: an unparseable device string must
            // not produce a "saved" page and a restart straight back into the
            // portal — the operator would see success yet the ATM stays
            // unconfigured (invisibly so on the touchscreen build).
            if let Err(e) = validate_submission(&body, has_stored_conn) {
                log::warn!("Config portal: rejecting submission: {e}");
                return respond_error(req, 400, "Bad Request", e);
            }

            SAVE_ACCEPTED.store(true, Ordering::Relaxed);
            let _ = tx.send(body);

            let mut resp = req.into_ok_response()?;
            resp.write_all(CONFIG_SAVED_HTML)?;
            Ok(())
        })
        .unwrap();

    // Block until a VALID form is submitted. The handler already rejects bad
    // bodies (error page, nothing sent on the channel); re-validate defensively
    // here, but keep the portal serving on failure instead of restarting into an
    // unconfigured boot.
    // An already-configured unit must not sit writable forever because an
    // operator forgot to finish: reboot back into normal operation instead. A
    // never-configured unit has nothing to go back to, so it keeps waiting.
    let session_deadline = has_stored_conn.then(|| std::time::Instant::now() + PORTAL_SESSION);

    let form_body = loop {
        let body = match session_deadline {
            Some(deadline) => match rx
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            {
                Ok(body) => body,
                Err(_) => {
                    log::warn!(
                        "Config portal: no submission within {} minutes — restarting into \
                         normal operation with the stored configuration.",
                        PORTAL_SESSION.as_secs() / 60
                    );
                    unsafe { esp_idf_svc::sys::esp_restart() };
                }
            },
            None => rx.recv().expect("Config portal channel closed"),
        };
        log::info!("Received config form submission");
        match validate_submission(&body, has_stored_conn) {
            Ok(()) => break body,
            Err(e) => {
                log::error!("Invalid submission: {e}. Portal stays up.");
                SAVE_ACCEPTED.store(false, Ordering::Relaxed);
            }
        }
    };

    // A blank device string means "keep what is stored" — the field is never
    // pre-filled, because echoing the Fossa secret back into a plaintext page
    // would hand the AES key for every future LNURL to anyone in radio range.
    let device_string = parse_form_value(&form_body, "device_string").unwrap_or_default();
    let conn = if device_string.trim().is_empty() {
        stored_conn.expect("validate_submission guarantees a stored config here")
    } else {
        LNBitsConnection::from_device_string(&device_string)
            .expect("validate_submission already parsed this")
    };

    // Parse remaining URL-encoded form data and save to NVS
    let display_type = allowed_choice(
        parse_form_value(&form_body, "display_type"),
        DISPLAY_CHOICES,
        crate::config::DEFAULT_DISPLAY_TYPE,
        "display type",
    );
    let board_type = allowed_choice(
        parse_form_value(&form_body, "board_type"),
        BOARD_CHOICES,
        crate::config::DEFAULT_BOARD_TYPE,
        "board type",
    );
    let rotation = allowed_choice(
        parse_form_value(&form_body, "rotation"),
        ROTATION_CHOICES,
        crate::config::DEFAULT_ROTATION,
        "rotation",
    );

    config
        .persist_lnbits_connection(&conn)
        .expect("Failed to save LNBits connection");
    config
        .persist_display_type(&display_type)
        .expect("Failed to save display type");
    config
        .persist_board_type(&board_type)
        .expect("Failed to save board type");
    config
        .persist_rotation(&rotation)
        .expect("Failed to save rotation");
    log::info!("ATM configuration saved successfully.");

    // Parse and save OrangeClock config (independent of LNBits config)
    let oc_config = parse_orangeclock_config(&form_body, stored_oc.as_ref());
    config
        .persist_orangeclock(&oc_config)
        .expect("Failed to save OrangeClock config");
    log::info!(
        "OrangeClock config saved (enabled={}). Restarting...",
        oc_config.enabled
    );

    std::thread::sleep(Duration::from_secs(2));
    unsafe { esp_idf_svc::sys::esp_restart() };
    #[allow(unreachable_code)]
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn respond_error(
    req: esp_idf_svc::http::server::Request<&mut esp_idf_svc::http::server::EspHttpConnection<'_>>,
    status: u16,
    status_text: &str,
    reason: &str,
) -> Result<(), EspIOError> {
    let mut resp =
        req.into_response(status, Some(status_text), &[("Content-Type", "text/html")])?;
    resp.write_all(invalid_config_html(reason).as_bytes())?;
    Ok(())
}

/// Reject anything this binary cannot actually drive rather than writing it to
/// NVS verbatim and substituting a default at boot with no warning.
fn allowed_choice(
    submitted: Option<String>,
    choices: &[(&str, &str)],
    default: &str,
    what: &str,
) -> String {
    match submitted {
        Some(v) if choices.iter().any(|(value, _)| *value == v) => v,
        Some(v) => {
            log::warn!("Config portal: unknown {what} {v:?}; storing default {default:?}");
            default.to_string()
        }
        None => default.to_string(),
    }
}

/// Everything that has to hold before a submission is acknowledged as saved.
fn validate_submission(body: &str, has_stored_conn: bool) -> Result<(), &'static str> {
    let device_string = parse_form_value(body, "device_string").unwrap_or_default();
    if device_string.trim().is_empty() {
        return if has_stored_conn {
            Ok(())
        } else {
            Err("An LNBits device string is required for the first configuration.")
        };
    }

    let conn = LNBitsConnection::from_device_string(&device_string)?;

    // Mint a code from the submitted values and encode it, here, where the
    // operator can still be told. An LNBits URL that produces an unencodable QR
    // used to fail for the first time at payout, with the customer's coins
    // already in the cash box.
    let probe = crate::lnurl::make_lnurl(&conn.base_url, &conn.atm_secret, 250);
    crate::util::generate_qrcode(&probe).map_err(|_| {
        "That LNBits URL produces a QR code too large to display. Use a shorter host or path."
    })?;

    if let Some(endpoint) = parse_form_value(body, "oc_mempool") {
        if !endpoint.trim().is_empty() && crate::util::normalize_endpoint(&endpoint).is_none() {
            return Err("The custom mempool endpoint is not a usable host name.");
        }
    }
    Ok(())
}

/// Parse OrangeClock configuration from form submission.
///
/// `stored` supplies the values the form deliberately does not echo back (the
/// WiFi password), so a routine visit cannot wipe working credentials.
fn parse_orangeclock_config(body: &str, stored: Option<&OrangeClockConfig>) -> OrangeClockConfig {
    let enabled = is_checkbox_checked(body, "oc_enabled");
    let wifi_ssid = parse_form_value(body, "oc_ssid").unwrap_or_default();
    let wifi_password = match parse_form_value(body, "oc_pass") {
        Some(p) if !p.is_empty() => p,
        // Blank means "unchanged", but only for the same network — a new SSID
        // with no password is an open network, not the old one's key.
        _ => stored
            .filter(|s| s.wifi_ssid == wifi_ssid)
            .map(|s| s.wifi_password.clone())
            .unwrap_or_default(),
    };
    let mempool_endpoint = parse_form_value(body, "oc_mempool")
        .and_then(|s| crate::util::normalize_endpoint(&s))
        .unwrap_or_else(|| crate::mempool::DEFAULT_ENDPOINT.to_string());
    let price_currency = parse_form_value(body, "oc_currency")
        .map(|s| PriceCurrency::from_code(&s))
        .unwrap_or(PriceCurrency::USD);

    let display_items = DisplayItems {
        block_height: is_checkbox_checked(body, "oc_item_height"),
        price: is_checkbox_checked(body, "oc_item_price"),
        moscow_time: is_checkbox_checked(body, "oc_item_moscow"),
        fees: is_checkbox_checked(body, "oc_item_fees"),
        halving_countdown: is_checkbox_checked(body, "oc_item_halving"),
        difficulty_adjustment: is_checkbox_checked(body, "oc_item_diff"),
        mempool_size: is_checkbox_checked(body, "oc_item_mempool"),
    };

    OrangeClockConfig {
        enabled,
        wifi_ssid,
        wifi_password,
        mempool_endpoint,
        display_items,
        price_currency,
    }
}

// --- WiFi Station Mode (for OrangeClock) ---

pub struct WifiStation {
    wifi: BlockingWifi<EspWifi<'static>>,
}

impl WifiStation {
    /// Create a new WiFi station from the modem peripheral.
    pub fn new(
        modem: Modem<'static>,
        sysloop: EspSystemEventLoop,
    ) -> Result<Self, esp_idf_svc::sys::EspError> {
        let wifi = BlockingWifi::wrap(EspWifi::new(modem, sysloop.clone(), None)?, sysloop)?;
        Ok(Self { wifi })
    }

    /// Attempt to connect to a WiFi network. Returns true on success.
    pub fn connect(&mut self, ssid: &str, password: &str) -> bool {
        let auth = if password.is_empty() {
            AuthMethod::None
        } else {
            AuthMethod::WPA2Personal
        };

        let client_config = ClientConfiguration {
            ssid: ssid.try_into().unwrap_or_default(),
            password: password.try_into().unwrap_or_default(),
            auth_method: auth,
            ..Default::default()
        };

        if let Err(e) = self
            .wifi
            .set_configuration(&Configuration::Client(client_config))
        {
            log::error!("OrangeClock WiFi: config error: {:?}", e);
            return false;
        }

        if let Err(e) = self.wifi.start() {
            log::error!("OrangeClock WiFi: start error: {:?}", e);
            return false;
        }

        match self.wifi.connect() {
            Ok(()) => {}
            Err(e) => {
                log::warn!("OrangeClock WiFi: connect error: {:?}", e);
                return false;
            }
        }

        match self.wifi.wait_netif_up() {
            Ok(()) => {
                let ip_info = self.wifi.wifi().sta_netif().get_ip_info().unwrap();
                log::info!("OrangeClock WiFi: connected, IP: {}", ip_info.ip);
                true
            }
            Err(e) => {
                log::warn!("OrangeClock WiFi: netif up timeout: {:?}", e);
                false
            }
        }
    }

    /// Check if WiFi is currently connected.
    pub fn is_connected(&self) -> bool {
        self.wifi.is_connected().unwrap_or(false)
    }
}
