//! TEMPORARY: touch-driven screen test for the JC3248 touchscreen.
//!
//! Enabled only with the `screen_test` feature (which implies `jc3248`). Flash with:
//!     cargo run --release --target xtensa-esp32s3-espidf --features screen_test
//! then tap the screen to cycle through every screen, so the rendering + QR code can
//! be checked WITHOUT the coin acceptor / MOSFET wired:
//!     home -> inserted amount -> withdraw QR -> OrangeClock -> home -> ...
//!
//! REMOVE BEFORE RELEASE — this module and its `screen_test` feature exist only for
//! hardware bring-up and live in their own git commit so the whole thing can be
//! dropped wholesale.

use std::thread;
use std::time::Duration;

use crate::display::AtmDisplay;
use crate::input::UserInput;
use crate::mempool::{DisplayItems, MempoolData, PriceCurrency};

/// Render each ATM screen in turn, advancing on every touch tap. Never returns.
pub fn run<SPI, DELAY>(
    display: &mut dyn AtmDisplay<SPI, DELAY>,
    input: &dyn UserInput,
    spi: &mut SPI,
    delay: &mut DELAY,
    currency: &str,
) -> !
where
    SPI: embedded_hal::spi::SpiDevice,
    DELAY: embedded_hal::delay::DelayNs,
{
    let amount = format!("{:.2} {}", 2.50, currency); // e.g. "2.50 EUR"
                                                      // Uppercase + digits only so the QR encoder uses alphanumeric mode (fits version 6).
    let mock_lnurl =
        "LNURL1DP68GURN8GHJ7MRWW4EXCTNXD9SHG6NPVCHXXMMD9AKXUATJDSKHW6T5DPJ8YCTSV9UXGET99E";

    let data = MempoolData {
        block_height: Some(894_312),
        price_usd: Some(66_000),
        price_eur: Some(61_240),
        fee_fastest: Some(8),
        fee_half_hour: Some(6),
        fee_hour: Some(4),
        difficulty_progress: Some(42.0),
        difficulty_change: Some(2.1),
        mempool_count: Some(42_000),
    };
    let items = DisplayItems {
        block_height: true,
        price: true,
        moscow_time: true,
        fees: true,
        halving_countdown: false,
        difficulty_adjustment: false,
        mempool_size: false,
    };
    let oc_currency = PriceCurrency::EUR;

    log::warn!("SCREEN TEST ACTIVE — tap the screen to cycle home/amount/QR/OrangeClock");

    let labels = ["home", "inserted amount", "withdraw QR", "OrangeClock"];
    let mut screen: usize = 0;
    loop {
        log::info!("screen_test: showing '{}'", labels[screen]);
        let result = match screen {
            0 => display.home_screen(spi, delay),
            1 => display.show_inserted_amount(spi, delay, &amount),
            2 => display.show_qr(spi, delay, mock_lnurl),
            _ => display.show_orangeclock(spi, delay, &data, &items, &oc_currency),
        };
        if let Err(e) = result {
            log::error!("screen_test: render error on '{}': {e}", labels[screen]);
        }

        // Wait for the next tap. `UserInput::is_active` is a debounced rising edge
        // (true once per distinct tap), so this advances exactly one screen per tap.
        while !input.is_active() {
            thread::sleep(Duration::from_millis(20));
        }
        screen = (screen + 1) % labels.len();
    }
}
