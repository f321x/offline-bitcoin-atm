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
use crate::input::{UserInput, CLEAN_PRESS_THRESHOLD};
use crate::state::AppState;

#[cfg(not(feature = "jc3248"))]
type DisplaySpi = SpiDeviceDriver<'static, SpiDriver<'static>>;
#[cfg(feature = "jc3248")]
type DisplaySpi = crate::display::NoSpi;

const IDLE_REFRESH_SECS: u64 = 43200; // 12 hours
const COIN_TIMEOUT_SECS: u64 = 360; // 6 minutes
const QR_DISPLAY_TIMEOUT_SECS: u64 = 600; // 10 minutes
const BOOT_BUTTON_GPIO: u8 = 0;
const ATM_SCREEN_TIMEOUT_SECS: u64 = 60; // OrangeClock: show ATM home for 60s after button press

/// Tell the user that the acceptor took a coin the firmware could not identify.
///
/// The acceptor banks a coin before the firmware sees its first pulse, so an
/// unmapped pulse count means the money is already gone and cannot be returned.
/// Saying nothing leaves the customer staring at a total that did not move.
fn report_swallowed_coin(
    display: &mut dyn AtmDisplay<DisplaySpi, Delay>,
    spi: &mut DisplaySpi,
    delay: &mut Delay,
) {
    log::error!("Coin accepted but not credited — unmapped pulse count");
    let shown = display.show_message(
        spi,
        delay,
        "Coin not recognised",
        "The machine could not identify that coin, so nothing was added to \
         your total. Please note the time and contact the operator.",
    );
    if let Err(e) = shown {
        log::error!("Could not draw the unrecognised-coin screen: {e}");
    }
    thread::sleep(Duration::from_secs(5));
}

fn format_amount(cents: u64, currency: &str) -> String {
    format!("{:.2} {}", cents as f64 / 100.0, currency)
}

/// Run a blocking operation with the coin slot physically shut, restoring the
/// previous state (and the LED that advertises it) afterwards.
///
/// The OrangeClock idle loop is the one place that polls `check_for_coin`
/// directly instead of going through `wait_for_event`, so nothing else owns the
/// MOSFET there. Every multi-second e-paper refresh and every `thread::sleep` in
/// that loop otherwise runs with the slot open and nobody counting pulses:
/// coins dropped in those windows all land in ONE pulse train, and `COIN_MAP` is
/// dense and non-monotonic, so two 10c coins (6 pulses) credit 1.00 EUR, two 20c
/// coins (8 pulses) credit 1 cent, and a 1 EUR + 2 EUR pair (13 pulses) maps to
/// nothing and is swallowed outright.
macro_rules! with_slot_shut {
    ($detector:expr, $input:expr, $body:block) => {{
        let reopen = $detector.is_accepting();
        $detector.set_accepting(false);
        $input.set_led(false);
        let result = $body;
        if reopen {
            $detector.set_accepting(true);
        }
        $input.set_led($detector.is_accepting());
        result
    }};
}

/// Enter the blocking config portal (never returns; the device restarts after
/// saving). On the touchscreen build, first bring the display up and show the
/// setup instructions (AP name + portal URL) — otherwise the operator faces a
/// black screen with no hint that the device is waiting for configuration; the
/// display local lives until the restart, keeping the panel driven.
///
/// Takes ownership of the MOSFET driver: the portal session is unbounded (it
/// blocks until someone submits a valid form) and the bistable e-paper panel
/// still shows a perfectly normal "insert coins" screen throughout, so the
/// acceptor has to stay physically shut the whole time. Dropping the driver
/// would release the pin to Hi-Z, which the MOSFET module reads as ACCEPT.
fn enter_config_portal(
    config: &mut config::Config,
    mosfet_pin: PinDriver<'static, esp_idf_hal::gpio::Output>,
) -> ! {
    let _mosfet_pin = mosfet_pin;

    // The classic build deliberately does NOT bring the e-paper panel up here.
    // The panel type lives in the very NVS that may be empty, and its boot BUSY
    // gate can legitimately refuse to run — neither may ever stop an operator
    // from configuring the device. Blink the button LED in the same "not in
    // service" cadence the panel-fault loop uses instead, so a deployed unit
    // that came back up unconfigured is not mistaken for a working one.
    #[cfg(not(feature = "jc3248"))]
    thread::spawn(|| {
        let Ok(mut led) = PinDriver::output(unsafe { AnyIOPin::steal(board::BUTTON_LED_GPIO) })
        else {
            return;
        };
        loop {
            let _ = led.set_high();
            thread::sleep(Duration::from_millis(150));
            let _ = led.set_low();
            thread::sleep(Duration::from_millis(1850));
        }
    });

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

    // FIRST hardware action, ahead of the BOOT-button dwell, the NVS reads and
    // the (unbounded) config portal: shut the coin slot. The MOSFET module
    // floats OFF = ACCEPTING, so every instruction executed before this line is
    // one the ATM spends taking coins it has no ISR to count. `MOSFET_GPIO` does
    // not depend on the stored board type, which is what makes this possible.
    // This single driver stays alive for the life of the process — nothing else
    // may create a second one, because its `Drop` would float the pin.
    let mut mosfet_pin = PinDriver::output(unsafe { AnyIOPin::steal(board::MOSFET_GPIO) })
        .expect("failed to claim the coin-acceptor enable pin");
    mosfet_pin
        .set_high()
        .expect("failed to inhibit the coin acceptor");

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
                enter_config_portal(&mut config, mosfet_pin);
            }
        }
        // boot_pin dropped here, releasing GPIO0 before Peripherals::take()
    }

    // Get LNBits connection details from NVS
    let lnbits_connection = match config.get_lnbits_connection() {
        Ok(Some(conn)) => conn,
        Ok(None) => {
            log::warn!("No LNBits configuration found. Starting config portal...");
            enter_config_portal(&mut config, mosfet_pin);
        }
        Err(e) => {
            // Never panic here. A stored value too long for the read buffer
            // surfaces as Err, and panicking turns that into a reboot loop that
            // no operator can break out of without opening the sealed case —
            // while the bistable panel keeps showing a working ATM. Treat an
            // unreadable config exactly like a missing one.
            log::error!("Failed to read LNBits config ({e:?}) — starting config portal");
            enter_config_portal(&mut config, mosfet_pin);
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
    // Shared: coin acceptor (the MOSFET is already claimed and driven to REJECT
    // at the top of main; it stays that way until the state machine opens it).
    let coin_pin = PinDriver::input(pins.coin, Pull::Up).unwrap();

    let mut delay = Delay::new_default();

    // ===== display + input (cfg-branched), yielding the same tuple type =====
    #[cfg(not(feature = "jc3248"))]
    let (mut spi, mut display, input): (
        DisplaySpi,
        Box<dyn AtmDisplay<DisplaySpi, Delay>>,
        Box<dyn UserInput>,
    ) = {
        let button_pin = PinDriver::input(pins.button, Pull::Up).unwrap();

        let mut button_led = PinDriver::output(pins.button_led).unwrap();
        // LED OFF until the state machine actually opens the slot. A lit button
        // means "your coin will be taken"; boot, display init and the WiFi
        // connect all run with the acceptor inhibited.
        button_led.set_low().unwrap();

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
            // Already HIGH since the top of main; re-assert it so the invariant
            // is local to the failure path too.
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
    let (mut spi, mut display, input): (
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
    // The bring-up build never runs the state machine, so nothing would ever
    // consume a pulse: leave the slot shut (CoinDetector::new already did) so a
    // coin dropped into an assembled unit is returned rather than banked.
    #[cfg(feature = "screen_test")]
    log::warn!("screen_test build: coin acceptor stays INHIBITED for the whole run");
    #[cfg(feature = "screen_test")]
    screen_test::run(
        &mut *display,
        &*input,
        &mut spi,
        &mut delay,
        &lnbits_connection.currency,
    );

    loop {
        match app_state {
            AppState::Idle => {
                log::info!("State: Idle");
                // Slot stays shut until a wait actually opens it; the LED must
                // never promise otherwise.
                input.set_led(false);
                // Nothing polls the pulse counter during WithdrawReady, and the
                // acceptor is inhibited throughout, so anything sitting in it now
                // is noise — never a paid-for coin. Start the next customer's
                // session from zero rather than gifting them the residue.
                coin_detector.reset();

                if let (Some(ref shared_data), Some(ref oc)) = (&shared_mempool_data, &oc_config) {
                    // === OrangeClock idle loop ===
                    // Unlike the plain idle path this loop polls check_for_coin
                    // itself instead of delegating to wait_for_event, so it — not
                    // CoinDetector — owns the MOSFET. Every blocking operation
                    // below therefore runs inside `with_slot_shut!`, and the slot
                    // is open only while the loop is actually watching for pulses.
                    coin_detector.set_accepting(false);
                    input.set_led(false);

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

                    // The screen is up and the poll loop is about to start: this
                    // is the first moment a coin can actually be counted.
                    coin_detector.set_accepting(true);
                    input.set_led(true);

                    let mut atm_screen_until: Option<Instant> = None;
                    let mut needs_redraw = false;
                    let mut last_clean = Instant::now();

                    loop {
                        if let Some(cents) = coin_detector.check_for_coin() {
                            current_amount_cents = cents;
                            app_state = AppState::CountingCoins(current_amount_cents);
                            break;
                        }
                        // check_for_coin inhibits the slot on the first pulse of a
                        // train; keep the LED honest about it.
                        input.set_led(coin_detector.is_accepting());

                        if coin_detector.take_unrecognised() > 0 {
                            with_slot_shut!(coin_detector, input, {
                                report_swallowed_coin(&mut *display, &mut spi, &mut delay);
                            });
                            needs_redraw = true;
                            continue;
                        }

                        if input.is_active() {
                            log::info!("Button pressed in OrangeClock Idle");
                            with_slot_shut!(coin_detector, input, {
                                let press_count = input.count_rapid_activations();
                                if press_count >= CLEAN_PRESS_THRESHOLD {
                                    log::info!("Screen clean triggered ({} presses)", press_count);
                                    let _ = display.clean(&mut spi, &mut delay);
                                    thread::sleep(Duration::from_secs(30));
                                    last_clean = Instant::now();
                                }
                                let _ = display.home_screen(&mut spi, &mut delay);
                            });
                            atm_screen_until =
                                Some(Instant::now() + Duration::from_secs(ATM_SCREEN_TIMEOUT_SECS));
                            needs_redraw = false;
                            continue;
                        }

                        // Periodic e-paper full refresh to prevent ghosting.
                        // Deferred while the user is looking at the ATM screen:
                        // the follow-up redraw below is gated on that window being
                        // closed, so cleaning now would blank the panel for the
                        // rest of the window and then jump straight to the data
                        // screen — the user never sees what they asked for.
                        if atm_screen_until.is_none()
                            && last_clean.elapsed().as_secs() > IDLE_REFRESH_SECS
                        {
                            log::info!("OrangeClock: 12h e-paper refresh");
                            with_slot_shut!(coin_detector, input, {
                                let _ = display.clean(&mut spi, &mut delay);
                                thread::sleep(Duration::from_secs(10));
                            });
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
                            let drawn = with_slot_shut!(coin_detector, input, {
                                if let Some(ref data) = last_data {
                                    display.show_orangeclock(
                                        &mut spi,
                                        &mut delay,
                                        data,
                                        &oc.display_items,
                                        &oc.price_currency,
                                    )
                                } else {
                                    display.home_screen(&mut spi, &mut delay)
                                }
                            });
                            match drawn {
                                Ok(()) => needs_redraw = false,
                                // Leave needs_redraw set so the frame is retried;
                                // clearing it would convince the change detector
                                // that a screen nobody drew is on the glass.
                                Err(e) => log::error!("Display orangeclock error: {}", e),
                            }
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
                    match coin_detector.wait_for_event(
                        Duration::from_secs(IDLE_REFRESH_SECS),
                        || input.is_active(),
                        |on| input.set_led(on),
                    ) {
                        // A coin that was still falling when the wait ended starts
                        // a session rather than being credited to the next user.
                        coins::CoinInteraction::Timeout { trailing_cents }
                            if trailing_cents > 0 =>
                        {
                            current_amount_cents = trailing_cents;
                            app_state = AppState::CountingCoins(current_amount_cents);
                        }
                        coins::CoinInteraction::Button { trailing_cents } if trailing_cents > 0 => {
                            current_amount_cents = trailing_cents;
                            app_state = AppState::CountingCoins(current_amount_cents);
                        }
                        coins::CoinInteraction::Timeout { .. } => {
                            log::info!("12h idle refresh");
                            let _ = display.clean(&mut spi, &mut delay);
                            thread::sleep(Duration::from_secs(10));
                        }
                        coins::CoinInteraction::Button { .. } => {
                            log::info!("Button pressed in Idle");
                            // wait_for_event already shut the slot and cleared
                            // the LED on the way out.
                            let press_count = input.count_rapid_activations();
                            if press_count >= CLEAN_PRESS_THRESHOLD {
                                log::info!("Screen clean triggered ({} presses)", press_count);
                                let _ = display.clean(&mut spi, &mut delay);
                                thread::sleep(Duration::from_secs(30));
                                let _ = display.home_screen(&mut spi, &mut delay);
                            }
                        }
                        coins::CoinInteraction::Unrecognised => {
                            report_swallowed_coin(&mut *display, &mut spi, &mut delay);
                        }
                        coins::CoinInteraction::Coin(val) => {
                            current_amount_cents = val;
                            app_state = AppState::CountingCoins(current_amount_cents);
                        }
                    }
                }
            }
            AppState::CountingCoins(amount) => {
                log::info!("State: CountingCoins - {}", amount);
                // The acceptor is inhibited for the whole redraw (check_for_coin
                // shut it on the first pulse), so the button must be dark: a lit
                // button on a slow panel has the customer feeding coins straight
                // into the return chute while the total silently lags behind.
                input.set_led(false);

                if let Err(e) = display.show_inserted_amount(
                    &mut spi,
                    &mut delay,
                    &format_amount(amount, &lnbits_connection.currency),
                ) {
                    log::error!("Display amount error: {}", e);
                }

                loop {
                    // The timeout window restarts after every accepted coin.
                    // wait_for_event lights the LED when it opens the slot and
                    // clears it the moment the slot shuts again.
                    match coin_detector.wait_for_event(
                        Duration::from_secs(COIN_TIMEOUT_SECS),
                        || input.is_active(),
                        |on| input.set_led(on),
                    ) {
                        // `trailing_cents` is a coin that was mid-fall when the
                        // session ended. It was paid for by THIS user, so it must
                        // be added before the LNURL amount is fixed.
                        coins::CoinInteraction::Timeout { trailing_cents } => {
                            current_amount_cents += trailing_cents;
                            log::info!("Coin timeout, auto-proceeding to withdrawal");
                            app_state = AppState::WithdrawReady(current_amount_cents);
                            break;
                        }
                        coins::CoinInteraction::Button { trailing_cents } => {
                            current_amount_cents += trailing_cents;
                            log::info!("Button pressed - Finishing deposit");
                            app_state = AppState::WithdrawReady(current_amount_cents);
                            break;
                        }
                        coins::CoinInteraction::Unrecognised => {
                            report_swallowed_coin(&mut *display, &mut spi, &mut delay);
                            // Put the running total back on screen: the notice
                            // replaced it, and the session continues.
                            if let Err(e) = display.show_inserted_amount(
                                &mut spi,
                                &mut delay,
                                &format_amount(current_amount_cents, &lnbits_connection.currency),
                            ) {
                                log::error!("Display amount error: {}", e);
                            }
                        }
                        coins::CoinInteraction::Coin(val) => {
                            current_amount_cents += val;
                            log::info!("Added {}, Total: {}", val, current_amount_cents);
                            if let Err(e) = display.show_inserted_amount(
                                &mut spi,
                                &mut delay,
                                &format_amount(current_amount_cents, &lnbits_connection.currency),
                            ) {
                                log::error!("Display amount error: {}", e);
                            }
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
