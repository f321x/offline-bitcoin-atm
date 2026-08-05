//! logic for user configuration of the atm, persisted in esp flash

use crate::mempool::{DisplayItems, OrangeClockConfig, PriceCurrency};
use crate::util::LNBitsConnection;

use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};

// NVS key constants
const KEY_BASE_URL: &str = "base_url";
const KEY_PAGE_BASE_URL: &str = "page_base_url";
const KEY_ATM_SECRET: &str = "atm_secret";
const KEY_CURRENCY: &str = "currency";
const KEY_DISPLAY_TYPE: &str = "display_type";
const KEY_BOARD_TYPE: &str = "board_type";
const KEY_ROTATION: &str = "rotation";
const KEY_PENDING_CENTS: &str = "pending_cents";
/// All-or-nothing marker around the four LNBits keys. NVS keys must be ≤15 chars.
const KEY_CFG_VALID: &str = "cfg_valid";

// OrangeClock NVS keys (all ≤15 chars)
const KEY_OC_ENABLED: &str = "oc_enabled";
const KEY_OC_SSID: &str = "oc_ssid";
const KEY_OC_PASS: &str = "oc_pass";
const KEY_OC_MEMPOOL: &str = "oc_mempool";
const KEY_OC_ITEMS: &str = "oc_items";
const KEY_OC_CURRENCY: &str = "oc_currency";

pub const DEFAULT_DISPLAY_TYPE: &str = "GxEPD2_150_BN";
pub const DEFAULT_BOARD_TYPE: &str = "Generic";
pub const DEFAULT_ROTATION: &str = "270";

pub struct Config {
    nvs: EspNvs<NvsDefault>,
}

impl Config {
    pub fn open() -> Result<Self, esp_idf_svc::sys::EspError> {
        let nvs_partition = EspDefaultNvsPartition::take()?;
        let nvs = EspNvs::new(nvs_partition, "config", true)?;
        log::debug!("loaded config from storage");
        Ok(Self { nvs })
    }

    pub fn persist_lnbits_connection(
        &mut self,
        connection: &LNBitsConnection,
    ) -> Result<(), esp_idf_svc::sys::EspError> {
        // Clear the validity marker first, write the fields, set it last.
        //
        // The four set_str calls are each individually durable but not atomic
        // together, and the reader only ever checked that all four keys EXIST —
        // which is always true on a re-configuration, because the old values are
        // still there. A power cut (or an Err) between them therefore booted the
        // ATM with the NEW base_url paired to the OLD secret: it came up looking
        // perfectly healthy, swallowed every customer's coins, and minted LNURLs
        // the new Fossa device cannot decrypt.
        self.nvs.set_u32(KEY_CFG_VALID, 0)?;
        self.nvs.set_str(KEY_BASE_URL, &connection.base_url)?;
        self.nvs
            .set_str(KEY_PAGE_BASE_URL, &connection.page_base_url)?;
        self.nvs.set_str(KEY_ATM_SECRET, &connection.atm_secret)?;
        self.nvs.set_str(KEY_CURRENCY, &connection.currency)?;
        self.nvs.set_u32(KEY_CFG_VALID, 1)?;
        log::debug!("persisted lnbits connection to storage");
        Ok(())
    }

    pub fn get_lnbits_connection(
        &self,
    ) -> Result<Option<LNBitsConnection>, esp_idf_svc::sys::EspError> {
        // Absent marker = written by a firmware from before the marker existed;
        // the all-four-keys-present check below still covers a torn FIRST write,
        // so treat it as valid rather than pushing working devices into the
        // portal on upgrade. An explicit 0 means a rewrite was interrupted.
        if self.nvs.get_u32(KEY_CFG_VALID)? == Some(0) {
            log::error!(
                "Stored LNBits configuration is marked incomplete — a previous save was \
                 interrupted. Starting the config portal rather than running with a \
                 half-written config."
            );
            return Ok(None);
        }

        let mut buf = [0u8; 256];

        let base_url = match self.nvs.get_str(KEY_BASE_URL, &mut buf)? {
            Some(s) => s.to_string(),
            None => return Ok(None),
        };

        let page_base_url = match self.nvs.get_str(KEY_PAGE_BASE_URL, &mut buf)? {
            Some(s) => s.to_string(),
            None => return Ok(None),
        };

        let atm_secret = match self.nvs.get_str(KEY_ATM_SECRET, &mut buf)? {
            Some(s) => s.to_string(),
            None => return Ok(None),
        };

        let currency = match self.nvs.get_str(KEY_CURRENCY, &mut buf)? {
            Some(s) => s.to_string(),
            None => return Ok(None),
        };

        log::debug!(
            "Loaded lnbits connection: {:?} | {:?} | {:?} | {:?}",
            base_url,
            page_base_url,
            atm_secret,
            currency
        );

        Ok(Some(LNBitsConnection {
            base_url,
            page_base_url,
            atm_secret,
            currency,
        }))
    }

    pub fn persist_display_type(
        &mut self,
        display_type: &str,
    ) -> Result<(), esp_idf_svc::sys::EspError> {
        self.nvs.set_str(KEY_DISPLAY_TYPE, display_type)?;
        log::debug!("persisted display type: {}", display_type);
        Ok(())
    }

    pub fn persist_board_type(
        &mut self,
        board_type: &str,
    ) -> Result<(), esp_idf_svc::sys::EspError> {
        self.nvs.set_str(KEY_BOARD_TYPE, board_type)?;
        log::debug!("persisted board type: {}", board_type);
        Ok(())
    }

    // The board/display/rotation getters are only read by the classic e-paper init
    // path; the jc3248 binary hardcodes its board and renders via Slint, so they are
    // dead there. They remain part of the stored config the portal still persists.
    #[allow(dead_code)]
    pub fn get_board_type(&self) -> Result<String, esp_idf_svc::sys::EspError> {
        let mut buf = [0u8; 64];
        match self.nvs.get_str(KEY_BOARD_TYPE, &mut buf)? {
            Some(s) => Ok(s.to_string()),
            None => Ok(DEFAULT_BOARD_TYPE.to_string()),
        }
    }

    #[allow(dead_code)]
    pub fn get_display_type(&self) -> Result<String, esp_idf_svc::sys::EspError> {
        let mut buf = [0u8; 64];
        match self.nvs.get_str(KEY_DISPLAY_TYPE, &mut buf)? {
            Some(s) => Ok(s.to_string()),
            None => Ok(DEFAULT_DISPLAY_TYPE.to_string()),
        }
    }

    pub fn persist_rotation(&mut self, rotation: &str) -> Result<(), esp_idf_svc::sys::EspError> {
        self.nvs.set_str(KEY_ROTATION, rotation)?;
        log::debug!("persisted rotation: {}", rotation);
        Ok(())
    }

    #[allow(dead_code)]
    pub fn get_rotation(&self) -> Result<String, esp_idf_svc::sys::EspError> {
        let mut buf = [0u8; 16];
        match self.nvs.get_str(KEY_ROTATION, &mut buf)? {
            Some(s) => Ok(s.to_string()),
            None => Ok(DEFAULT_ROTATION.to_string()),
        }
    }

    // --- In-flight transaction credit ---

    /// Persist money that has been taken from the customer but not yet turned
    /// into a displayed LNURL.
    ///
    /// The running total otherwise lives only in a stack local, and the window
    /// is long by design (the 6-minute idle timer restarts after every coin), so
    /// any reset in the middle of a deposit silently destroyed credit for coins
    /// that were already in the cash box, with nothing but a log line on a serial
    /// port nobody is watching. The realistic trigger is external: the 12V
    /// acceptor step-up browning out the rail during an e-paper refresh, a mains
    /// cut, or an operator power-cycle.
    ///
    /// Written once per accepted coin. NVS wear-levels across its partition and
    /// a busy ATM sees a few hundred coins a day, so this is well inside the
    /// flash's endurance.
    pub fn set_pending_credit(&mut self, cents: u64) -> Result<(), esp_idf_svc::sys::EspError> {
        self.nvs
            .set_u32(KEY_PENDING_CENTS, cents.min(u32::MAX as u64) as u32)
    }

    /// Credit left over from a session that was interrupted before its QR was
    /// drawn. Zero when there is nothing outstanding.
    pub fn get_pending_credit(&self) -> u64 {
        match self.nvs.get_u32(KEY_PENDING_CENTS) {
            Ok(Some(v)) => u64::from(v),
            Ok(None) => 0,
            Err(e) => {
                log::error!("Failed to read pending credit: {e:?}");
                0
            }
        }
    }

    // --- OrangeClock configuration ---

    pub fn persist_orangeclock(
        &mut self,
        oc: &OrangeClockConfig,
    ) -> Result<(), esp_idf_svc::sys::EspError> {
        self.nvs
            .set_str(KEY_OC_ENABLED, if oc.enabled { "1" } else { "0" })?;
        self.nvs.set_str(KEY_OC_SSID, &oc.wifi_ssid)?;
        self.nvs.set_str(KEY_OC_PASS, &oc.wifi_password)?;
        self.nvs.set_str(KEY_OC_MEMPOOL, &oc.mempool_endpoint)?;
        self.nvs
            .set_str(KEY_OC_ITEMS, &oc.display_items.to_items_string())?;
        self.nvs
            .set_str(KEY_OC_CURRENCY, oc.price_currency.as_str())?;
        log::debug!("persisted OrangeClock config (enabled={})", oc.enabled);
        Ok(())
    }

    /// The active OrangeClock configuration, or `None` when the feature is off.
    pub fn get_orangeclock(&self) -> Result<Option<OrangeClockConfig>, esp_idf_svc::sys::EspError> {
        Ok(self.get_orangeclock_settings()?.filter(|oc| oc.enabled))
    }

    /// The stored OrangeClock settings regardless of the enable flag, so the
    /// config portal can round-trip them: turning the feature off and back on
    /// must not silently discard the operator's SSID, currency and item choices.
    pub fn get_orangeclock_settings(
        &self,
    ) -> Result<Option<OrangeClockConfig>, esp_idf_svc::sys::EspError> {
        let mut buf = [0u8; 64];

        let enabled = match self.nvs.get_str(KEY_OC_ENABLED, &mut buf)? {
            Some(s) => s == "1",
            None => return Ok(None),
        };

        let mut buf_large = [0u8; 256];

        let wifi_ssid = match self.nvs.get_str(KEY_OC_SSID, &mut buf_large)? {
            Some(s) => s.to_string(),
            None => return Ok(None),
        };

        let wifi_password = match self.nvs.get_str(KEY_OC_PASS, &mut buf_large)? {
            Some(s) => s.to_string(),
            None => String::new(),
        };

        let mempool_endpoint = match self.nvs.get_str(KEY_OC_MEMPOOL, &mut buf_large)? {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => crate::mempool::DEFAULT_ENDPOINT.to_string(),
        };

        let display_items = match self.nvs.get_str(KEY_OC_ITEMS, &mut buf_large)? {
            Some(s) => DisplayItems::from_items_string(s),
            None => DisplayItems::default_items(),
        };

        let price_currency = match self.nvs.get_str(KEY_OC_CURRENCY, &mut buf)? {
            Some(s) => PriceCurrency::from_code(s),
            None => PriceCurrency::USD,
        };

        log::debug!(
            "Loaded OrangeClock config: ssid={}, endpoint={}, currency={:?}",
            wifi_ssid,
            mempool_endpoint,
            price_currency
        );

        Ok(Some(OrangeClockConfig {
            enabled,
            wifi_ssid,
            wifi_password,
            mempool_endpoint,
            display_items,
            price_currency,
        }))
    }
}
