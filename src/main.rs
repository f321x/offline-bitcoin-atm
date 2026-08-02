mod board;
mod coins;
mod config;
mod display;
mod input;
mod lnurl;
mod mempool;
// TEMPORARY screen test (feature `screen_test`); remove before release.
#[cfg(feature = "screen_test")]
mod screen_test;
// OrangeClock icon bitmaps are only rendered by the e-paper display drivers; the
// jc3248 touchscreen uses Slint assets instead, so the module is dead there.
#[cfg(not(feature = "jc3248"))]
mod orangeclock_icons;
mod state;
mod util;
mod wifi;

#[cfg(not(feature = "jc3248"))]
use epd_waveshare::epd1in54_v2::Epd1in54;
#[cfg(not(feature = "jc3248"))]
use epd_waveshare::epd2in13_v2::Epd2in13;
#[cfg(not(feature = "jc3248"))]
use epd_waveshare::epd2in7::Epd2in7;
#[cfg(not(feature = "jc3248"))]
use epd_waveshare::epd2in7_v2::Epd2in7 as Epd2in7V2;
#[cfg(not(feature = "jc3248"))]
use epd_waveshare::epd2in7b::Epd2in7b;
#[cfg(not(feature = "jc3248"))]
use epd_waveshare::prelude::*;
use esp_idf_hal::gpio::AnyIOPin;
#[cfg(not(feature = "jc3248"))]
use esp_idf_hal::spi::config::MODE_0;
#[cfg(not(feature = "jc3248"))]
use esp_idf_hal::spi::{SpiConfig, SpiDeviceDriver, SpiDriver, SpiDriverConfig};
#[cfg(not(feature = "jc3248"))]
use esp_idf_hal::units::FromValueType;
use esp_idf_hal::{
    delay::Delay,
    gpio::{PinDriver, Pull},
    peripherals::Peripherals,
};
use esp_idf_svc::eventloop::EspSystemEventLoop;

use std::thread;
use std::time::{Duration, Instant};

use crate::board::{BoardPins, BoardType};
use crate::display::AtmDisplay;
#[cfg(not(feature = "jc3248"))]
use crate::input::ButtonInput;
use crate::input::UserInput;
use crate::state::AppState;

#[cfg(not(feature = "jc3248"))]
type DisplaySpi = SpiDeviceDriver<'static, SpiDriver<'static>>;
#[cfg(feature = "jc3248")]
type DisplaySpi = crate::display::NoSpi;

const IDLE_REFRESH_SECS: u64 = 43200; // 12 hours
const COIN_TIMEOUT_SECS: u64 = 360; // 6 minutes
const QR_DISPLAY_TIMEOUT_SECS: u64 = 600; // 10 minutes
const CLEAN_PRESS_THRESHOLD: u32 = 3;
const BOOT_BUTTON_GPIO: u8 = 0;
const ATM_SCREEN_TIMEOUT_SECS: u64 = 60; // OrangeClock: show ATM home for 60s after button press

fn format_amount(cents: u64, currency: &str) -> String {
    format!("{:.2} {}", cents as f64 / 100.0, currency)
}

/// Enter the blocking config portal (never returns; the device restarts after
/// saving). On the touchscreen build, first bring the display up and show the
/// setup instructions (AP name + portal URL) — otherwise the operator faces a
/// black screen with no hint that the device is waiting for configuration; the
/// display local lives until the restart, keeping the panel driven.
fn enter_config_portal(config: &mut config::Config) -> ! {
    #[cfg(feature = "jc3248")]
    let _setup_display = {
        let mut display = display::Jc3248Display::new();
        display.setup_screen();
        display
    };
    wifi::start_config_portal(config)
}

// `screen_test` diverges into a touch-driven screen loop, making the real state
// machine (and its locals) below unreachable/unused in that build only.
#[cfg_attr(
    feature = "screen_test",
    allow(unreachable_code, unused_variables, unused_mut)
)]
fn main() {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    log::set_max_level(log::LevelFilter::Debug);

    let mut config = config::Config::open().expect("failed to get non-volatile storage");

    // Check if BOOT button (GPIO0) is held during startup — operator-only config portal trigger.
    // GPIO0 is physically inside the enclosed case, not accessible to ATM users.
    {
        let boot_pin =
            PinDriver::input(unsafe { AnyIOPin::steal(BOOT_BUTTON_GPIO) }, Pull::Up).unwrap();
        thread::sleep(Duration::from_millis(100));
        if boot_pin.is_low() {
            thread::sleep(Duration::from_millis(500));
            if boot_pin.is_low() {
                log::info!("BOOT button held during startup — entering config portal");
                enter_config_portal(&mut config);
            }
        }
        // boot_pin dropped here, releasing GPIO0 before Peripherals::take()
    }

    // Get LNBits connection details from NVS
    let lnbits_connection = match config.get_lnbits_connection() {
        Ok(Some(conn)) => conn,
        Ok(None) => {
            log::warn!("No LNBits configuration found. Starting config portal...");
            enter_config_portal(&mut config);
        }
        Err(e) => {
            log::error!("Failed to read LNBits config: {:?}", e);
            panic!("Config read error");
        }
    };

    // Load OrangeClock config (optional)
    let oc_config = config.get_orangeclock().ok().flatten();
    if let Some(ref oc) = oc_config {
        log::info!(
            "OrangeClock enabled: endpoint={}, currency={:?}",
            oc.mempool_endpoint,
            oc.price_currency
        );
    }

    let peripherals = Peripherals::take().unwrap();

    // Extract modem for OrangeClock WiFi STA before using other peripherals.
    // BoardPins::new() uses unsafe steal() and doesn't need the modem.
    let modem = peripherals.modem;
    #[cfg(not(feature = "jc3248"))]
    let spi2 = peripherals.spi2; // e-paper only

    // Board type: the S3 binary is JC3248-only; the e-paper binary reads NVS.
    #[cfg(not(feature = "jc3248"))]
    let board_type = BoardType::from_str(
        &config
            .get_board_type()
            .unwrap_or_else(|_| config::DEFAULT_BOARD_TYPE.to_string()),
    );
    #[cfg(feature = "jc3248")]
    let board_type = BoardType::Jc3248;
    log::info!("Selected Board: {:?}", board_type);

    let pins = BoardPins::new(board_type).expect("Failed to initialize board pins");

    // --- GPIO Setup ---
    // Shared: coin acceptor + mosfet (both boards have these).
    let coin_pin = PinDriver::input(pins.coin, Pull::Up).unwrap();

    let mut mosfet_pin = PinDriver::output(pins.mosfet).unwrap();
    mosfet_pin.set_low().unwrap(); // Start enabled (LOW = Accept)

    let mut delay = Delay::new_default();

    // ===== display + input (cfg-branched), yielding the same tuple type =====
    #[cfg(not(feature = "jc3248"))]
    let (mut spi, mut display, mut input): (
        DisplaySpi,
        Box<dyn AtmDisplay<DisplaySpi, Delay>>,
        Box<dyn UserInput>,
    ) = {
        let button_pin = PinDriver::input(pins.button, Pull::Up).unwrap();

        let mut button_led = PinDriver::output(pins.button_led).unwrap();
        button_led.set_high().unwrap(); // LED ON

        // --- Display Setup ---
        // E-paper specific pins
        let dc = PinDriver::output(pins.dc).unwrap();
        let mut rst = PinDriver::output(pins.rst).unwrap();
        // Pull::Down (not Floating): BUSY is active-HIGH, so an undriven line (panel
        // unplugged/undriven) reads LOW here instead of an indeterminate HIGH that
        // would hang the driver's busy-wait. A real panel actively drives BUSY, so the
        // pull-down doesn't fight it.
        let busy = PinDriver::input(pins.busy, Pull::Down).unwrap();

        let spi_config = SpiConfig::new()
            .baudrate(4_u32.MHz().into())
            .data_mode(MODE_0);

        let mut spi = SpiDeviceDriver::new_single(
            spi2,
            pins.sclk,
            pins.mosi,
            None::<AnyIOPin<'_>>,
            Some(pins.cs),
            &SpiDriverConfig::new(),
            &spi_config,
        )
        .unwrap();

        let display_type = config
            .get_display_type()
            .unwrap_or_else(|_| config::DEFAULT_DISPLAY_TYPE.to_string());
        let rotation_str = config
            .get_rotation()
            .unwrap_or_else(|_| config::DEFAULT_ROTATION.to_string());
        let rotation = display::parse_rotation(&rotation_str);
        log::info!(
            "Selected Display: {}, Rotation: {}°",
            display_type,
            rotation_str
        );

        // Guard against a missing/faulty panel hanging the ATM forever in the driver's
        // (timeout-less) busy-wait. A healthy SSD16xx panel drives its active-HIGH BUSY
        // line LOW shortly after a hardware reset; Epd2in13::new() waits on BUSY
        // immediately after reset, so a stuck-HIGH BUSY (panel missing/unseated/faulty)
        // would block the constructor forever and silently freeze the ATM. Reset the
        // panel ourselves (waking it from any prior deep sleep) and wait, bounded, for
        // BUSY to settle LOW.
        let display_ready = {
            let _ = rst.set_high();
            thread::sleep(Duration::from_millis(10));
            let _ = rst.set_low();
            thread::sleep(Duration::from_millis(10));
            let _ = rst.set_high();
            thread::sleep(Duration::from_millis(200));
            // A healthy panel releases BUSY within tens of ms; 5s is a generous ceiling.
            let deadline = Instant::now() + Duration::from_secs(5);
            while busy.is_high() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            busy.is_low()
        };
        if !display_ready {
            log::error!(
                "E-paper panel not responding: BUSY (GPIO of selected board) stuck HIGH \
                 after reset. Check the display is seated/connected and powered, and that \
                 the configured display type matches the hardware. Skipping display init \
                 to avoid a silent hang."
            );
            // The ATM is useless without a display — reject coins (HIGH = disabled).
            mosfet_pin.set_high().ok();
            // Stay responsive and loggable instead of frozen; operator power-cycles
            // after fixing the panel.
            loop {
                button_led.set_high().ok();
                thread::sleep(Duration::from_millis(150));
                button_led.set_low().ok();
                thread::sleep(Duration::from_millis(1850));
                log::error!(
                    "E-paper panel not responding — check display/wiring, then power-cycle."
                );
            }
        }

        log::info!("Initializing e-paper display...");
        let display: Box<dyn AtmDisplay<DisplaySpi, Delay>> = match display_type.as_str() {
            "GxEPD2_270" => {
                let epd = Epd2in7::new(&mut spi, busy, dc, rst, &mut delay, None).unwrap();
                Box::new(display::Display2in7BwWrapper { epd, rotation })
            }
            "GxEPD2_270_V2" => {
                let epd = Epd2in7V2::new(&mut spi, busy, dc, rst, &mut delay, None).unwrap();
                Box::new(display::Display2in7V2Wrapper { epd, rotation })
            }
            "GxEPD2_270_3C" => {
                let epd = Epd2in7b::new(&mut spi, busy, dc, rst, &mut delay, None).unwrap();
                Box::new(display::Display2in7Wrapper { epd, rotation })
            }
            "GxEPD2_213_B74" => {
                let epd = Epd2in13::new(&mut spi, busy, dc, rst, &mut delay, None).unwrap();
                Box::new(display::Display2in13Wrapper { epd, rotation })
            }
            _ => {
                // Default to 1.54
                let epd = Epd1in54::new(&mut spi, busy, dc, rst, &mut delay, None).unwrap();
                Box::new(display::Display1in54Wrapper { epd, rotation })
            }
        };
        log::info!("E-paper display initialized successfully");

        let input: Box<dyn UserInput> = Box::new(ButtonInput::new(button_pin, button_led));
        (spi, display, input)
    };

    #[cfg(feature = "jc3248")]
    let (mut spi, mut display, mut input): (
        DisplaySpi,
        Box<dyn AtmDisplay<DisplaySpi, Delay>>,
        Box<dyn UserInput>,
    ) = {
        log::info!("Initializing JC3248W535C touchscreen...");
        let disp = display::Jc3248Display::new();
        let touch = disp.touch;
        let display: Box<dyn AtmDisplay<DisplaySpi, Delay>> = Box::new(disp);
        let input: Box<dyn UserInput> = Box::new(crate::input::TouchInput::new(touch));
        log::info!("JC3248 touchscreen initialized");
        (crate::display::NoSpi, display, input)
    };

    // --- OrangeClock: spawn background fetcher on Core 0 ---
    let shared_mempool_data = if let Some(ref oc) = oc_config {
        let sysloop = EspSystemEventLoop::take().unwrap();
        match wifi::WifiStation::new(modem, sysloop) {
            Ok(mut wifi_station) => {
                log::info!("OrangeClock: connecting to WiFi '{}'...", oc.wifi_ssid);
                wifi_station.connect(&oc.wifi_ssid, &oc.wifi_password);
                Some(mempool::spawn_fetcher(wifi_station, oc.clone()))
            }
            Err(e) => {
                log::error!("OrangeClock: WiFi init failed: {:?}", e);
                None
            }
        }
    } else {
        None
    };

    log::debug!("Initializing coin detector...");
    let mut coin_detector = coins::CoinDetector::new(coin_pin, mosfet_pin);
    log::debug!("Coin detector initialized");
    let mut app_state = AppState::Idle;

    // Track accumulated amount
    let mut current_amount_cents: u64 = 0;

    // TEMPORARY: with the `screen_test` feature, tap the screen to cycle through all
    // screens instead of running the coin/withdraw state machine. Remove before release.
    #[cfg(feature = "screen_test")]
    screen_test::run(
        &mut *display,
        &mut *input,
        &mut spi,
        &mut delay,
        &lnbits_connection.currency,
    );

    loop {
        match app_state {
            AppState::Idle => {
                log::info!("State: Idle");
                input.set_led(true);

                if let (Some(ref shared_data), Some(ref oc)) = (&shared_mempool_data, &oc_config) {
                    // === OrangeClock idle loop ===
                    // Re-enable the acceptor: wait_for_event/check_for_coin leave it
                    // disabled once a transaction completes, and this loop polls
                    // check_for_coin directly (which never re-enables it) — without
                    // this the OrangeClock ATM physically rejects every coin after
                    // its first completed withdrawal until reboot.
                    coin_detector.set_accepting(true);

                    // Show initial screen: OrangeClock data if available, else home screen
                    let mut last_data: Option<mempool::MempoolData> = None;
                    if let Ok(guard) = shared_data.lock() {
                        last_data = guard.clone();
                    }

                    if let Some(ref data) = last_data {
                        if let Err(e) = display.show_orangeclock(
                            &mut spi,
                            &mut delay,
                            data,
                            &oc.display_items,
                            &oc.price_currency,
                        ) {
                            log::error!("Display orangeclock error: {}", e);
                        }
                    } else if let Err(e) = display.home_screen(&mut spi, &mut delay) {
                        log::error!("Display home_screen error: {}", e);
                    }

                    let mut atm_screen_until: Option<Instant> = None;
                    let mut needs_redraw = false;
                    let mut last_clean = Instant::now();

                    loop {
                        if let Some(cents) = coin_detector.check_for_coin() {
                            current_amount_cents = cents;
                            app_state = AppState::CountingCoins(current_amount_cents);
                            break;
                        }

                        if input.is_active() {
                            log::info!("Button pressed in OrangeClock Idle");
                            let press_count = input.count_rapid_activations();
                            if press_count >= CLEAN_PRESS_THRESHOLD {
                                log::info!("Screen clean triggered ({} presses)", press_count);
                                input.set_led(false);
                                let _ = display.clean(&mut spi, &mut delay);
                                thread::sleep(Duration::from_secs(30));
                                input.set_led(true);
                                last_clean = Instant::now();
                            }
                            let _ = display.home_screen(&mut spi, &mut delay);
                            atm_screen_until =
                                Some(Instant::now() + Duration::from_secs(ATM_SCREEN_TIMEOUT_SECS));
                            needs_redraw = false;
                            continue;
                        }

                        // Periodic e-paper full refresh to prevent ghosting
                        if last_clean.elapsed().as_secs() > IDLE_REFRESH_SECS {
                            log::info!("OrangeClock: 12h e-paper refresh");
                            let _ = display.clean(&mut spi, &mut delay);
                            thread::sleep(Duration::from_secs(10));
                            last_clean = Instant::now();
                            needs_redraw = true;
                        }

                        if let Some(until) = atm_screen_until {
                            if Instant::now() >= until {
                                atm_screen_until = None;
                                needs_redraw = true;
                            }
                        }

                        if atm_screen_until.is_none() {
                            if let Ok(guard) = shared_data.try_lock() {
                                if *guard != last_data {
                                    last_data = guard.clone();
                                    needs_redraw = true;
                                }
                            }
                        }

                        if needs_redraw && atm_screen_until.is_none() {
                            if let Some(ref data) = last_data {
                                if let Err(e) = display.show_orangeclock(
                                    &mut spi,
                                    &mut delay,
                                    data,
                                    &oc.display_items,
                                    &oc.price_currency,
                                ) {
                                    log::error!("Display orangeclock error: {}", e);
                                }
                            } else {
                                let _ = display.home_screen(&mut spi, &mut delay);
                            }
                            needs_redraw = false;
                        }

                        thread::sleep(Duration::from_millis(50));
                    }
                } else {
                    // === Original idle loop (no OrangeClock) ===
                    if let Err(e) = display.home_screen(&mut spi, &mut delay) {
                        log::error!("Display home_screen error: {}", e);
                    }

                    // Bounded wait so the periodic anti-ghosting refresh fires
                    // on a quiet ATM; every arm falls through to the outer loop,
                    // which re-enters Idle and redraws the home screen.
                    match coin_detector
                        .wait_for_event(Duration::from_secs(IDLE_REFRESH_SECS), || {
                            input.is_active()
                        }) {
                        None => {
                            log::info!("12h idle refresh");
                            let _ = display.clean(&mut spi, &mut delay);
                            thread::sleep(Duration::from_secs(10));
                        }
                        Some(coins::CoinInteraction::Button) => {
                            log::info!("Button pressed in Idle");
                            let press_count = input.count_rapid_activations();
                            if press_count >= CLEAN_PRESS_THRESHOLD {
                                log::info!("Screen clean triggered ({} presses)", press_count);
                                input.set_led(false);
                                let _ = display.clean(&mut spi, &mut delay);
                                thread::sleep(Duration::from_secs(30));
                                let _ = display.home_screen(&mut spi, &mut delay);
                            }
                        }
                        Some(coins::CoinInteraction::Coin(val)) => {
                            current_amount_cents = val;
                            app_state = AppState::CountingCoins(current_amount_cents);
                        }
                    }
                }
            }
            AppState::CountingCoins(amount) => {
                log::info!("State: CountingCoins - {}", amount);
                input.set_led(false);

                if let Err(e) = display.show_inserted_amount(
                    &mut spi,
                    &mut delay,
                    &format_amount(amount, &lnbits_connection.currency),
                ) {
                    log::error!("Display amount error: {}", e);
                }

                input.set_led(true); // LED ON — ready for next coin (wait_for_event re-enables the acceptor)

                loop {
                    // The timeout window restarts after every accepted coin.
                    match coin_detector
                        .wait_for_event(Duration::from_secs(COIN_TIMEOUT_SECS), || {
                            input.is_active()
                        }) {
                        None => {
                            log::info!("Coin timeout, auto-proceeding to withdrawal");
                            app_state = AppState::WithdrawReady(current_amount_cents);
                            break;
                        }
                        Some(coins::CoinInteraction::Button) => {
                            log::info!("Button pressed - Finishing deposit");
                            app_state = AppState::WithdrawReady(current_amount_cents);
                            break;
                        }
                        Some(coins::CoinInteraction::Coin(val)) => {
                            current_amount_cents += val;
                            log::info!("Added {}, Total: {}", val, current_amount_cents);
                            if let Err(e) = display.show_inserted_amount(
                                &mut spi,
                                &mut delay,
                                &format_amount(current_amount_cents, &lnbits_connection.currency),
                            ) {
                                log::error!("Display amount error: {}", e);
                            }
                            input.set_led(true); // LED ON — ready for next coin
                        }
                    }
                }
            }
            AppState::WithdrawReady(amount) => {
                log::info!("State: WithdrawReady - {}", amount);
                let lnurl_str = lnurl::make_lnurl(
                    &lnbits_connection.base_url,
                    &lnbits_connection.atm_secret,
                    amount,
                );

                if let Err(e) = display.show_qr(&mut spi, &mut delay, &lnurl_str) {
                    log::error!("Display QR error: {}", e);
                }

                let start_time = Instant::now();
                let mut led_on = false;
                loop {
                    if input.is_active() {
                        log::info!("Button pressed - Resetting");
                        current_amount_cents = 0;
                        app_state = AppState::Idle;
                        break;
                    }

                    let elapsed = start_time.elapsed();
                    if elapsed.as_secs() > QR_DISPLAY_TIMEOUT_SECS {
                        log::info!("QR display timeout (10 min)");
                        current_amount_cents = 0;
                        app_state = AppState::Idle;
                        break;
                    }

                    let should_be_on = elapsed.as_millis() % 1000 < 500;
                    if should_be_on != led_on {
                        led_on = should_be_on;
                        input.set_led(should_be_on);
                    }

                    thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
}
