//! OrangeClock: Bitcoin network data display during ATM idle time.
//! Fetches data from mempool.space API and displays on e-paper.

use serde::Deserialize;

// --- Configuration types ---

#[derive(Clone)]
pub struct OrangeClockConfig {
    pub enabled: bool,
    pub wifi_ssid: String,
    pub wifi_password: String,
    pub mempool_endpoint: String,
    pub display_items: DisplayItems,
    pub price_currency: PriceCurrency,
}

#[derive(Clone, Copy, PartialEq, Debug)]
// ISO 4217 currency codes are all-caps by definition.
#[allow(clippy::upper_case_acronyms)]
pub enum PriceCurrency {
    USD,
    EUR,
}

impl PriceCurrency {
    // Not `from_str`: that name shadows `std::str::FromStr::from_str` closely
    // enough that clippy rejects it, and this parser is infallible by design
    // (anything unrecognised is USD), which `FromStr` cannot express cleanly.
    pub fn from_code(s: &str) -> Self {
        match s {
            "EUR" => PriceCurrency::EUR,
            _ => PriceCurrency::USD,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            PriceCurrency::USD => "USD",
            PriceCurrency::EUR => "EUR",
        }
    }

    pub fn price_from(&self, data: &MempoolData) -> Option<u64> {
        match self {
            PriceCurrency::USD => data.price_usd,
            PriceCurrency::EUR => data.price_eur,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DisplayItems {
    pub block_height: bool,
    pub price: bool,
    pub moscow_time: bool,
    pub fees: bool,
    pub halving_countdown: bool,
    pub difficulty_adjustment: bool,
    pub mempool_size: bool,
}

impl DisplayItems {
    /// Serialize to comma-separated string for NVS storage
    pub fn to_items_string(&self) -> String {
        let mut items = Vec::new();
        if self.block_height {
            items.push("height");
        }
        if self.price {
            items.push("price");
        }
        if self.moscow_time {
            items.push("moscow");
        }
        if self.fees {
            items.push("fees");
        }
        if self.halving_countdown {
            items.push("halving");
        }
        if self.difficulty_adjustment {
            items.push("difficulty");
        }
        if self.mempool_size {
            items.push("mempool");
        }
        items.join(",")
    }

    /// Deserialize from comma-separated string (exact token match)
    pub fn from_items_string(s: &str) -> Self {
        let tokens: Vec<&str> = s.split(',').map(|t| t.trim()).collect();
        DisplayItems {
            block_height: tokens.contains(&"height"),
            price: tokens.contains(&"price"),
            moscow_time: tokens.contains(&"moscow"),
            fees: tokens.contains(&"fees"),
            halving_countdown: tokens.contains(&"halving"),
            difficulty_adjustment: tokens.contains(&"difficulty"),
            mempool_size: tokens.contains(&"mempool"),
        }
    }

    pub fn default_items() -> Self {
        DisplayItems {
            block_height: true,
            price: true,
            moscow_time: false,
            fees: true,
            halving_countdown: false,
            difficulty_adjustment: false,
            mempool_size: false,
        }
    }

    pub fn needs_block_height(&self) -> bool {
        self.block_height || self.halving_countdown
    }

    pub fn needs_prices(&self) -> bool {
        self.price || self.moscow_time
    }
}

// --- Fetched data ---

#[derive(Clone, Default, Debug, PartialEq)]
pub struct MempoolData {
    pub block_height: Option<u64>,
    pub price_usd: Option<u64>,
    pub price_eur: Option<u64>,
    pub fee_fastest: Option<u32>,
    pub fee_half_hour: Option<u32>,
    pub fee_hour: Option<u32>,
    pub difficulty_progress: Option<f32>,
    pub difficulty_change: Option<f32>,
    pub mempool_count: Option<u64>,
}

impl MempoolData {
    /// Overwrite only the fields `fresh` actually carries.
    ///
    /// Each fetch cycle starts from `Default` and fills in whatever succeeded,
    /// so wholesale replacement threw away values that were merely un-refreshed
    /// this cycle rather than genuinely gone.
    // Called by the ESP-only fetcher loop and by the host tests below.
    #[allow(dead_code)]
    pub fn merge_fresh(&mut self, fresh: &MempoolData) {
        macro_rules! take_fresh {
            ($($field:ident),+ $(,)?) => {
                $(if fresh.$field.is_some() { self.$field = fresh.$field; })+
            };
        }
        take_fresh!(
            block_height,
            price_usd,
            price_eur,
            fee_fastest,
            fee_half_hour,
            fee_hour,
            difficulty_progress,
            difficulty_change,
            mempool_count,
        );
    }
}

// --- Serde models for API responses ---

#[derive(Deserialize, Debug)]
pub struct PricesResponse {
    #[serde(rename = "USD")]
    pub usd: u64,
    #[serde(rename = "EUR")]
    pub eur: u64,
}

#[derive(Deserialize, Debug)]
pub struct FeesResponse {
    #[serde(rename = "fastestFee")]
    pub fastest_fee: u32,
    #[serde(rename = "halfHourFee")]
    pub half_hour_fee: u32,
    #[serde(rename = "hourFee")]
    pub hour_fee: u32,
}

#[derive(Deserialize, Debug)]
pub struct DifficultyResponse {
    #[serde(rename = "progressPercent")]
    pub progress_percent: f32,
    #[serde(rename = "difficultyChange")]
    pub difficulty_change: f32,
}

#[derive(Deserialize, Debug)]
pub struct MempoolStatsResponse {
    pub count: u64,
}

// --- Pure functions ---

/// Calculate blocks remaining until the next Bitcoin halving.
/// Halvings occur every 210,000 blocks.
// Rendered only by the e-paper OrangeClock layout (gated out on jc3248) and the
// host tests; allow dead_code so the jc3248 binary build stays warning-free.
#[allow(dead_code)]
pub fn blocks_until_halving(height: u64) -> u64 {
    let next_halving = ((height / 210_000) + 1) * 210_000;
    next_halving - height
}

/// Calculate Moscow Time: satoshis per 1 unit of fiat currency.
/// Moscow Time = 100,000,000 / fiat price
pub fn moscow_time(fiat_price: u64) -> u64 {
    if fiat_price == 0 {
        return 0;
    }
    100_000_000 / fiat_price
}

/// Default mempool.space fallback endpoint
pub const FALLBACK_ENDPOINT: &str = "mempool.emzy.de";
pub const DEFAULT_ENDPOINT: &str = "mempool.space";

// --- ESP-only: HTTP fetcher and background task ---

#[cfg(feature = "esp")]
mod fetcher {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::wifi::WifiStation;
    use esp_idf_svc::http::client::{Configuration as HttpConfig, EspHttpConnection};

    /// Data refresh interval (5 minutes)
    const FETCH_INTERVAL_SECS: u64 = 300;
    /// Shorter retry interval when WiFi is disconnected
    const WIFI_RETRY_SECS: u64 = 30;
    /// Max response body size, to bound heap use.
    ///
    /// /api/mempool embeds the full fee_histogram, so its size tracks the
    /// backlog: measured at 4285-4323 bytes on both mempool.space and the
    /// hardcoded fallback, i.e. just over the old 4096 cap. Truncation produced
    /// invalid JSON, so the Mempool Size row vanished whenever the backlog was
    /// normal and reappeared when it dropped — and if it was the only enabled
    /// item, the OrangeClock screen never appeared at all.
    const MAX_RESPONSE_BYTES: usize = 32 * 1024;
    /// Consecutive all-endpoints-failed cycles before the displayed snapshot is
    /// cleared instead of being shown as if it were current.
    const MAX_STALE_CYCLES: u32 = 3;

    /// Shared state between the background fetcher (Core 0) and the state
    /// machine (Core 1, via CONFIG_ESP_MAIN_TASK_AFFINITY_CPU1).
    pub type SharedMempoolData = Arc<Mutex<Option<MempoolData>>>;

    /// Context passed to the FreeRTOS task
    struct FetcherContext {
        wifi: WifiStation,
        config: OrangeClockConfig,
        shared: SharedMempoolData,
    }

    /// Spawn the OrangeClock background fetcher on Core 0.
    /// Returns the shared data handle for the main loop to read.
    pub fn spawn_fetcher(wifi: WifiStation, config: OrangeClockConfig) -> SharedMempoolData {
        let shared: SharedMempoolData = Arc::new(Mutex::new(None));

        let ctx = Box::new(FetcherContext {
            wifi,
            config,
            shared: shared.clone(),
        });

        let ctx_ptr = Box::into_raw(ctx) as *mut core::ffi::c_void;

        unsafe {
            let mut handle: esp_idf_svc::sys::TaskHandle_t = core::ptr::null_mut();
            let ret = esp_idf_svc::sys::xTaskCreatePinnedToCore(
                Some(fetcher_task_entry),
                c"oc_fetch".as_ptr(),
                16384, // 16KB: TLS handshake + HTTP + serde needs headroom
                ctx_ptr,
                // Below the main task's priority is not enough on its own (the
                // WiFi task at 23 also lives on Core 0), but with the state
                // machine moved to Core 1 by CONFIG_ESP_MAIN_TASK_AFFINITY_CPU1
                // this keeps all network work on Core 0 where it belongs.
                5,
                &mut handle,
                0, // Core 0 — alongside WiFi/lwIP, away from the state machine
            );
            if ret != 1 {
                // pdPASS = 1
                log::error!("Failed to create OrangeClock fetcher task");
                // Reclaim the leaked context
                let _ = Box::from_raw(ctx_ptr as *mut FetcherContext);
            }
        }

        shared
    }

    /// FreeRTOS task entry point for the background fetcher
    unsafe extern "C" fn fetcher_task_entry(param: *mut core::ffi::c_void) {
        let mut ctx = Box::from_raw(param as *mut FetcherContext);
        fetcher_loop(&mut ctx);
        // Task should never return, but clean up if it does
        esp_idf_svc::sys::vTaskDelete(core::ptr::null_mut());
    }

    fn fetcher_loop(ctx: &mut FetcherContext) {
        let mut failed_cycles = 0u32;
        loop {
            if !ctx.wifi.is_connected() {
                log::info!("OrangeClock: WiFi disconnected, reconnecting...");
                ctx.wifi
                    .connect(&ctx.config.wifi_ssid, &ctx.config.wifi_password);
            }

            if ctx.wifi.is_connected() {
                let data = fetch_all_data(&ctx.config);
                if data == MempoolData::default() {
                    failed_cycles += 1;
                    log::warn!(
                        "OrangeClock: all API requests failed ({} consecutive cycles)",
                        failed_cycles
                    );
                    if failed_cycles >= MAX_STALE_CYCLES {
                        // `is_connected` is pure 802.11 association, not internet
                        // reachability: with the AP up but the WAN or DHCP dead,
                        // every fetch fails forever while the panel keeps showing
                        // a block height and a price from days ago as if live.
                        // Association loss already clears to None; make an
                        // unreachable internet behave the same instead of
                        // freezing the last good snapshot indefinitely.
                        log::error!(
                            "OrangeClock: no successful fetch for {} cycles — clearing \
                             stale data rather than showing it as current",
                            failed_cycles
                        );
                        if let Ok(mut guard) = ctx.shared.lock() {
                            *guard = None;
                        }
                    }
                } else {
                    failed_cycles = 0;
                    if let Ok(mut guard) = ctx.shared.lock() {
                        // Merge field by field. `fetch_all_data` starts from
                        // Default and only fills what succeeded, so replacing the
                        // whole snapshot destroyed last-known-good values the
                        // guard was meant to preserve: one failed /prices cycle
                        // dropped the price row, re-centred the remaining rows and
                        // triggered a full e-paper refresh — then reversed it five
                        // minutes later, so a flapping endpoint made the panel
                        // oscillate.
                        let mut merged = guard.clone().unwrap_or_default();
                        merged.merge_fresh(&data);
                        *guard = Some(merged);
                    }
                }
                std::thread::sleep(Duration::from_secs(FETCH_INTERVAL_SECS));
            } else {
                log::warn!("OrangeClock: WiFi not available, clearing data");
                failed_cycles = 0;
                if let Ok(mut guard) = ctx.shared.lock() {
                    *guard = None;
                }
                std::thread::sleep(Duration::from_secs(WIFI_RETRY_SECS));
            }
        }
    }

    /// Fetch all enabled data from mempool API with fallback endpoint
    fn fetch_all_data(config: &OrangeClockConfig) -> MempoolData {
        let primary = &config.mempool_endpoint;
        let fallback = FALLBACK_ENDPOINT;

        let mut data = MempoolData::default();

        // Block height (needed for height display and halving countdown)
        if config.display_items.needs_block_height() {
            data.block_height = fetch_block_height(primary).or_else(|| {
                log::warn!(
                    "OrangeClock: primary endpoint failed for block height, trying fallback"
                );
                fetch_block_height(fallback)
            });
        }

        // Prices (needed for price display and moscow time)
        if config.display_items.needs_prices() {
            let prices = fetch_prices(primary).or_else(|| {
                log::warn!("OrangeClock: primary endpoint failed for prices, trying fallback");
                fetch_prices(fallback)
            });
            if let Some(p) = prices {
                data.price_usd = Some(p.usd);
                data.price_eur = Some(p.eur);
            }
        }

        // Fees
        if config.display_items.fees {
            let fees = fetch_fees(primary).or_else(|| {
                log::warn!("OrangeClock: primary endpoint failed for fees, trying fallback");
                fetch_fees(fallback)
            });
            if let Some(f) = fees {
                data.fee_fastest = Some(f.fastest_fee);
                data.fee_half_hour = Some(f.half_hour_fee);
                data.fee_hour = Some(f.hour_fee);
            }
        }

        // Difficulty adjustment
        if config.display_items.difficulty_adjustment {
            let diff = fetch_difficulty(primary).or_else(|| {
                log::warn!("OrangeClock: primary endpoint failed for difficulty, trying fallback");
                fetch_difficulty(fallback)
            });
            if let Some(d) = diff {
                data.difficulty_progress = Some(d.progress_percent);
                data.difficulty_change = Some(d.difficulty_change);
            }
        }

        // Mempool stats
        if config.display_items.mempool_size {
            let stats = fetch_mempool_stats(primary).or_else(|| {
                log::warn!(
                    "OrangeClock: primary endpoint failed for mempool stats, trying fallback"
                );
                fetch_mempool_stats(fallback)
            });
            if let Some(s) = stats {
                data.mempool_count = Some(s.count);
            }
        }

        log::info!("OrangeClock: fetched data: {:?}", data);
        data
    }

    /// Perform an HTTPS GET request and return the response body as a String
    fn http_get(url: &str) -> Option<String> {
        let config = HttpConfig {
            timeout: Some(Duration::from_secs(10)),
            crt_bundle_attach: Some(esp_idf_svc::sys::esp_crt_bundle_attach),
            ..Default::default()
        };

        let mut connection = match EspHttpConnection::new(&config) {
            Ok(c) => c,
            Err(e) => {
                log::error!("OrangeClock: HTTP connection error: {:?}", e);
                return None;
            }
        };

        if let Err(e) = connection.initiate_request(esp_idf_svc::http::Method::Get, url, &[]) {
            log::error!("OrangeClock: HTTP request error for {}: {:?}", url, e);
            return None;
        }

        if let Err(e) = connection.initiate_response() {
            log::error!("OrangeClock: HTTP submit error for {}: {:?}", url, e);
            return None;
        }

        let status = connection.status();
        if status != 200 {
            log::warn!("OrangeClock: HTTP {} for {}", status, url);
            return None;
        }

        let mut buf = [0u8; 1024];
        let mut body = String::with_capacity(512);
        loop {
            match connection.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if body.len() + n > MAX_RESPONSE_BYTES {
                        // Returning the prefix handed serde a truncated document
                        // that could only fail to parse; say so instead of
                        // pretending the request succeeded.
                        log::error!(
                            "OrangeClock: response from {} exceeds {} bytes, discarding",
                            url,
                            MAX_RESPONSE_BYTES
                        );
                        return None;
                    }
                    if let Ok(s) = core::str::from_utf8(&buf[..n]) {
                        body.push_str(s);
                    }
                }
                Err(e) => {
                    log::error!("OrangeClock: HTTP read error: {:?}", e);
                    break;
                }
            }
        }

        Some(body)
    }

    fn fetch_json<T: serde::de::DeserializeOwned>(endpoint: &str, path: &str) -> Option<T> {
        let url = format!("https://{}{}", endpoint, path);
        let body = http_get(&url)?;
        serde_json::from_str(&body).ok()
    }

    fn fetch_block_height(endpoint: &str) -> Option<u64> {
        let url = format!("https://{}/api/blocks/tip/height", endpoint);
        let body = http_get(&url)?;
        body.trim().parse::<u64>().ok()
    }

    fn fetch_prices(endpoint: &str) -> Option<PricesResponse> {
        fetch_json(endpoint, "/api/v1/prices")
    }

    fn fetch_fees(endpoint: &str) -> Option<FeesResponse> {
        fetch_json(endpoint, "/api/v1/fees/recommended")
    }

    fn fetch_difficulty(endpoint: &str) -> Option<DifficultyResponse> {
        fetch_json(endpoint, "/api/v1/difficulty-adjustment")
    }

    fn fetch_mempool_stats(endpoint: &str) -> Option<MempoolStatsResponse> {
        fetch_json(endpoint, "/api/mempool")
    }
}

#[cfg(feature = "esp")]
pub use fetcher::spawn_fetcher;

// --- Tests ---

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_blocks_until_halving() {
        // First halving at 210,000
        assert_eq!(blocks_until_halving(0), 210_000);
        assert_eq!(blocks_until_halving(1), 209_999);
        assert_eq!(blocks_until_halving(209_999), 1);

        // Second halving at 420,000
        assert_eq!(blocks_until_halving(210_000), 210_000);
        assert_eq!(blocks_until_halving(210_001), 209_999);

        // Near current height (~890,000, 5th epoch)
        assert_eq!(blocks_until_halving(890_000), 160_000);
        assert_eq!(blocks_until_halving(840_000), 210_000);
        assert_eq!(blocks_until_halving(840_001), 209_999);
    }

    #[test]
    fn test_moscow_time() {
        assert_eq!(moscow_time(100_000), 1_000); // $100k → 1000 sats/$
        assert_eq!(moscow_time(50_000), 2_000); // $50k → 2000 sats/$
        assert_eq!(moscow_time(1), 100_000_000); // $1 → 1 BTC worth of sats
        assert_eq!(moscow_time(0), 0); // edge case: zero price
    }

    #[test]
    fn test_display_items_roundtrip() {
        let items = DisplayItems {
            block_height: true,
            price: true,
            moscow_time: false,
            fees: true,
            halving_countdown: false,
            difficulty_adjustment: true,
            mempool_size: false,
        };

        let s = items.to_items_string();
        assert!(s.contains("height"));
        assert!(s.contains("price"));
        assert!(!s.contains("moscow"));
        assert!(s.contains("fees"));
        assert!(s.contains("difficulty"));

        let parsed = DisplayItems::from_items_string(&s);
        assert!(parsed.block_height);
        assert!(parsed.price);
        assert!(!parsed.moscow_time);
        assert!(parsed.fees);
        assert!(!parsed.halving_countdown);
        assert!(parsed.difficulty_adjustment);
        assert!(!parsed.mempool_size);
    }

    #[test]
    fn test_price_currency_roundtrip() {
        assert_eq!(PriceCurrency::from_code("USD"), PriceCurrency::USD);
        assert_eq!(PriceCurrency::from_code("EUR"), PriceCurrency::EUR);
        assert_eq!(PriceCurrency::from_code("unknown"), PriceCurrency::USD);
        assert_eq!(PriceCurrency::USD.as_str(), "USD");
        assert_eq!(PriceCurrency::EUR.as_str(), "EUR");
    }

    #[test]
    fn test_serde_prices_response() {
        let json = r#"{"USD":87000,"EUR":82000,"GBP":70000,"CAD":120000,"CHF":78000,"AUD":135000,"JPY":13000000}"#;
        let resp: PricesResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.usd, 87000);
        assert_eq!(resp.eur, 82000);
    }

    #[test]
    fn test_serde_fees_response() {
        let json = r#"{"fastestFee":5,"halfHourFee":3,"hourFee":2,"economyFee":1,"minimumFee":1}"#;
        let resp: FeesResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.fastest_fee, 5);
        assert_eq!(resp.half_hour_fee, 3);
        assert_eq!(resp.hour_fee, 2);
    }

    #[test]
    fn test_serde_difficulty_response() {
        let json = r#"{"progressPercent":45.23,"difficultyChange":-1.52,"estimatedRetargetDate":1700000000,"remainingBlocks":1050,"remainingTime":630000,"fastestFee":5,"halfHourFee":3,"hourFee":2,"economyFee":1,"nextRetargetHeight":893088,"timeAvg":600000,"timeOffset":0,"expectedBlocks":1008}"#;
        let resp: DifficultyResponse = serde_json::from_str(json).unwrap();
        assert!((resp.progress_percent - 45.23).abs() < 0.01);
        assert!((resp.difficulty_change - (-1.52)).abs() < 0.01);
    }

    #[test]
    fn test_serde_mempool_response() {
        let json = r#"{"count":18900,"vsize":67890000,"total_fee":1234567,"fee_histogram":[]}"#;
        let resp: MempoolStatsResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.count, 18900);
    }

    #[test]
    fn test_serde_mempool_response_with_realistic_histogram() {
        // The real /api/mempool body carries a few hundred fee_histogram pairs
        // and measured 4285-4323 bytes — just over the old 4 KB response cap,
        // which truncated it into invalid JSON and made the Mempool Size row
        // disappear whenever the backlog was normal. An empty histogram in the
        // fixture hid that entirely.
        // Mirrors the real shape: a long non-terminating fee-rate float and a
        // vsize, e.g. [104.16826923076923,2504].
        let histogram: String = (0..225)
            .map(|i| {
                format!(
                    "[{}.{:014},{}]",
                    i + 1,
                    (i as u64 + 7) * 1_357_913,
                    (i + 1) * 137
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{"count":18900,"vsize":67890000,"total_fee":1234567,"fee_histogram":[{histogram}]}}"#
        );
        assert!(
            json.len() > 4096,
            "fixture must exceed the old cap to be meaningful (len {})",
            json.len()
        );
        let resp: MempoolStatsResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(resp.count, 18900);
    }

    #[test]
    fn test_merge_fresh_keeps_last_known_good() {
        // A cycle where /prices fails must not delete a price that was fetched
        // five minutes ago: dropping it removes the row, re-centres the layout
        // and triggers a full e-paper refresh, which reverses when the endpoint
        // recovers — so a flapping endpoint made the panel oscillate.
        let mut current = MempoolData {
            block_height: Some(890_000),
            price_usd: Some(87_000),
            price_eur: Some(82_000),
            fee_fastest: Some(5),
            ..Default::default()
        };
        let partial = MempoolData {
            block_height: Some(890_001),
            fee_fastest: Some(7),
            ..Default::default()
        };
        current.merge_fresh(&partial);
        assert_eq!(current.block_height, Some(890_001));
        assert_eq!(current.fee_fastest, Some(7));
        assert_eq!(current.price_usd, Some(87_000), "price must survive");
        assert_eq!(current.price_eur, Some(82_000), "price must survive");
    }

    #[test]
    fn test_display_items_needs() {
        let items = DisplayItems {
            block_height: true,
            price: false,
            moscow_time: false,
            fees: false,
            halving_countdown: false,
            difficulty_adjustment: false,
            mempool_size: false,
        };
        assert!(items.needs_block_height());
        assert!(!items.needs_prices());

        let items2 = DisplayItems {
            block_height: false,
            price: false,
            moscow_time: true,
            fees: false,
            halving_countdown: true,
            difficulty_adjustment: false,
            mempool_size: false,
        };
        assert!(items2.needs_block_height()); // halving needs block height
        assert!(items2.needs_prices()); // moscow time needs prices
    }
}
