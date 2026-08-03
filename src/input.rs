//! User-input abstraction: physical button (e-paper boards) and capacitive
//! touch (JC3248). The `EdgeDebouncer` here is platform-independent and unit-tested
//! on the host; the device-specific `UserInput` implementations live in `esp_impl`.

/// Distinct presses inside the press window that trigger the operator-only
/// e-paper screen-clean gesture. Lives here (not in `main`) because
/// `count_rapid_activations` returns as soon as the threshold is reached.
pub const CLEAN_PRESS_THRESHOLD: u32 = 3;

/// Debounced rising-edge detector for a touch/press signal.
///
/// `update` is fed the raw "active now" reading plus a monotonic millisecond
/// timestamp and returns `true` exactly once per distinct press: on the first
/// reading that is active after having been released for at least `debounce_ms`.
/// This prevents one physical tap from triggering multiple state transitions as
/// the main loop polls repeatedly while the finger is down.
#[derive(Debug)]
// Used by TouchInput (jc3248 build) and by the host unit tests below. It is dead
// only in the CLASSIC e-paper binary (which uses ButtonInput), hence the allow.
// Do NOT cfg-gate this to jc3248: the host tests build with --no-default-features.
#[allow(dead_code)]
pub struct EdgeDebouncer {
    debounce_ms: u64,
    active: bool,
    last_release_ms: u64,
}

// Methods are exercised by the host unit tests and by TouchInput (jc3248 build);
// allow dead_code so the classic e-paper binary (which never references
// EdgeDebouncer) stays warning-free.
#[allow(dead_code)]
impl EdgeDebouncer {
    pub fn new(debounce_ms: u64) -> Self {
        Self {
            debounce_ms,
            active: false,
            last_release_ms: 0,
        }
    }

    /// Treat the control as "already actuated and accounted for".
    ///
    /// Used when a state transition has just consumed a press: the next edge
    /// then requires a genuine release followed by a fresh press that clears the
    /// debounce window, so a finger still resting on the glass — or a single
    /// dropped read while it is — cannot immediately cancel the screen that was
    /// only just drawn.
    pub fn suppress_until_release(&mut self, now_ms: u64) {
        self.active = true;
        self.last_release_ms = now_ms;
    }

    pub fn update(&mut self, raw_active: bool, now_ms: u64) -> bool {
        if raw_active {
            if !self.active {
                self.active = true;
                // Rising edge — accept only if we were released long enough.
                return now_ms.saturating_sub(self.last_release_ms) >= self.debounce_ms;
            }
            false
        } else {
            if self.active {
                self.active = false;
                self.last_release_ms = now_ms;
            }
            false
        }
    }
}

/// Interpret an AXS15231B 8-byte touch report. Returns the first touch point's
/// 12-bit coordinates, or `None` when the frame does not describe a touch.
///
/// Layout (verified against the me-processware and ZapBox reference drivers):
/// byte 0 is a gesture/status byte (0 for a plain point report), byte 1 the
/// point count, bytes 2..6 the first point's X/Y with event flags in the high
/// nibble of the coordinate high bytes (masked off here). A frame is a touch
/// only when status == 0 AND the count is non-zero: the frozen `[0x02; 8]`
/// frame a wedged touch MCU emits on the JC3248W535C decodes to a
/// plausible-looking count and coordinates, and only the non-zero status byte
/// rejects it (observed field failure; accepting on count alone — as the
/// vendor driver does — would read as a permanently held touch).
// Used by TouchInput::raw_active (jc3248 build) and by the host unit tests
// below; dead only in the classic e-paper binary. Do NOT cfg-gate this to
// jc3248: the host tests build with --no-default-features.
#[allow(dead_code)]
pub fn parse_touch_point(frame: &[u8; 8]) -> Option<(u16, u16)> {
    if frame[0] != 0 || frame[1] == 0 {
        return None;
    }
    let x = (((frame[2] & 0x0F) as u16) << 8) | frame[3] as u16;
    let y = (((frame[4] & 0x0F) as u16) << 8) | frame[5] as u16;
    Some((x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_press_is_an_edge() {
        let mut d = EdgeDebouncer::new(50);
        assert!(d.update(true, 100));
    }

    #[test]
    fn held_press_is_edge_only_once() {
        let mut d = EdgeDebouncer::new(50);
        assert!(d.update(true, 100));
        assert!(!d.update(true, 110));
        assert!(!d.update(true, 200));
    }

    #[test]
    fn release_then_press_after_debounce_is_new_edge() {
        let mut d = EdgeDebouncer::new(50);
        assert!(d.update(true, 100));
        assert!(!d.update(false, 120)); // release
        assert!(d.update(true, 200)); // 80ms after release >= 50ms
    }

    #[test]
    fn bounce_within_debounce_window_is_ignored() {
        let mut d = EdgeDebouncer::new(50);
        assert!(d.update(true, 100));
        assert!(!d.update(false, 110)); // release at 110
        assert!(!d.update(true, 140)); // 30ms after release < 50ms -> ignored
    }

    #[test]
    fn release_alone_never_edges() {
        let mut d = EdgeDebouncer::new(50);
        assert!(!d.update(false, 100));
        assert!(!d.update(false, 200));
    }

    #[test]
    fn suppressed_press_needs_a_real_release_first() {
        // The tap that confirmed the deposit must not also cancel the withdraw
        // QR it produced. After suppression a still-held finger yields nothing,
        // and a lone dropped read inside the debounce window yields nothing
        // either — only a genuine release plus a fresh press counts.
        let mut d = EdgeDebouncer::new(200);
        d.suppress_until_release(1000);
        assert!(!d.update(true, 1050), "held finger must not re-trigger");
        assert!(!d.update(false, 1100), "release is never an edge");
        assert!(
            !d.update(true, 1150),
            "re-press inside the debounce window must be ignored"
        );
        assert!(!d.update(false, 1200));
        assert!(d.update(true, 1450), "a real later press must be accepted");
    }

    // --- parse_touch_point (AXS15231B report interpretation) ---

    #[test]
    fn frozen_wedged_frame_is_not_a_touch() {
        // The exact frame a wedged touch MCU emits on the JC3248W535C
        // (observed on hardware): decodes as count=2, x=y=514 — plausible
        // enough that the vendor driver's count-only acceptance would report
        // a permanently held touch. The non-zero status byte must reject it.
        assert_eq!(parse_touch_point(&[0x02; 8]), None);
    }

    #[test]
    fn idle_frames_are_not_touches() {
        // status 0 but zero points (plain idle poll)
        assert_eq!(parse_touch_point(&[0u8; 8]), None);
        // non-zero status (gesture report) even with a non-zero count
        assert_eq!(
            parse_touch_point(&[0x01, 0x01, 0x00, 0x40, 0x00, 0x40, 0, 0]),
            None
        );
    }

    #[test]
    fn valid_point_frame_extracts_masked_12bit_coords() {
        // status 0, one point, x = 0x12C = 300, y = 0x1E0 = 480. The high
        // nibble of the coordinate high bytes carries event flags (0xF here)
        // and must not leak into the coordinates.
        let frame = [0x00, 0x01, 0xF1, 0x2C, 0xF1, 0xE0, 0x00, 0x00];
        assert_eq!(parse_touch_point(&frame), Some((300, 480)));
    }
}

/// Abstraction over the ATM's single confirm/cancel control plus its status LED.
///
/// `is_active` reports "the user actuated the control", exactly once per
/// distinct actuation, and consumes it. The physical button latches a debounced
/// falling edge in an ISR (so a tap during a multi-second e-paper refresh is not
/// lost, and a held button does not read as a second press); touch uses a
/// debounced rising edge. `count_rapid_activations` powers the e-paper
/// screen-clean gesture; touch returns 1 (gesture intentionally disabled — a TFT
/// has no ghosting to clear). `set_led` drives the button LED where present.
///
/// `set_led` takes `&self` (interior mutability) so the LED can be driven from
/// inside a blocking `CoinDetector::wait_for_event`, which already holds an
/// immutable borrow for the button poll. That is what keeps the lit button and
/// the physically open coin slot in agreement.
pub trait UserInput {
    fn is_active(&self) -> bool;
    fn count_rapid_activations(&self) -> u32;
    fn set_led(&self, on: bool);
    /// Discard any actuation that is already pending, so a press consumed by the
    /// transition into a screen cannot immediately act on that screen too.
    fn clear_activation(&self);
}

#[cfg(feature = "esp")]
mod esp_impl {
    use super::UserInput;
    #[cfg(not(feature = "jc3248"))]
    use esp_idf_hal::gpio::{Input, InterruptType, Output, PinDriver};
    #[cfg(not(feature = "jc3248"))]
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    #[cfg(not(feature = "jc3248"))]
    use std::thread;
    #[cfg(not(feature = "jc3248"))]
    use std::time::{Duration, Instant};

    // ButtonInput (and its press-window timing) is only used by the e-paper boards;
    // the jc3248 build uses TouchInput instead, so gate it out there.
    #[cfg(not(feature = "jc3248"))]
    use super::CLEAN_PRESS_THRESHOLD;
    #[cfg(not(feature = "jc3248"))]
    const PRESS_WINDOW_SECS: u64 = 4;
    #[cfg(not(feature = "jc3248"))]
    const PRESS_POLL_MS: u64 = 50;

    /// Latched by the button ISR, consumed by `is_active`.
    #[cfg(not(feature = "jc3248"))]
    static BUTTON_PRESSED: AtomicBool = AtomicBool::new(false);
    /// ISR-private debounce reference (ms; wraps every ~49 days).
    #[cfg(not(feature = "jc3248"))]
    static LAST_BUTTON_MS: AtomicU32 = AtomicU32::new(0);
    #[cfg(not(feature = "jc3248"))]
    const BUTTON_DEBOUNCE_MS: u32 = 50;

    /// Physical push-button + LED input used by the e-paper boards.
    #[cfg(not(feature = "jc3248"))]
    pub struct ButtonInput {
        button: PinDriver<'static, Input>,
        // RefCell so `UserInput::set_led` can take `&self` — see the trait docs.
        led: std::cell::RefCell<PinDriver<'static, Output>>,
    }

    #[cfg(not(feature = "jc3248"))]
    impl ButtonInput {
        /// Latch presses in an ISR rather than sampling the pin level.
        ///
        /// The level read had two failure modes. A tap that started and ended
        /// during a blocking e-paper refresh — and `show_inserted_amount` runs
        /// after every single coin — never happened as far as the firmware was
        /// concerned, so the customer pressed "done", saw nothing change, and
        /// walked away from a machine that had their money. And a press *held*
        /// through the refresh was counted twice: once to finish the deposit and
        /// again by the very next read, which cancelled the withdraw QR
        /// milliseconds after it appeared and zeroed the credit.
        ///
        /// A latched falling edge fixes both: it survives a blocking redraw, and
        /// holding the button produces no further edge.
        pub fn new(mut button: PinDriver<'static, Input>, led: PinDriver<'static, Output>) -> Self {
            let pin_num = button.pin() as i32;
            button.set_interrupt_type(InterruptType::NegEdge).unwrap();
            // SAFETY: same contract as the coin ISR — the closure is Send, lives
            // as long as the PinDriver owned by Self, touches only atomics, and
            // calls ISR-safe esp_timer_get_time()/gpio_intr_enable().
            unsafe {
                button
                    .subscribe(move || {
                        let now = (esp_idf_svc::sys::esp_timer_get_time() / 1000) as u32;
                        let prev = LAST_BUTTON_MS.load(Ordering::Relaxed);
                        if now.wrapping_sub(prev) >= BUTTON_DEBOUNCE_MS {
                            LAST_BUTTON_MS.store(now, Ordering::Relaxed);
                            BUTTON_PRESSED.store(true, Ordering::Relaxed);
                        }
                        esp_idf_svc::sys::gpio_intr_enable(pin_num);
                    })
                    .unwrap();
            }
            button.enable_interrupt().unwrap();

            Self {
                button,
                led: std::cell::RefCell::new(led),
            }
        }
    }

    #[cfg(not(feature = "jc3248"))]
    impl UserInput for ButtonInput {
        fn is_active(&self) -> bool {
            BUTTON_PRESSED.swap(false, Ordering::Relaxed)
        }

        /// Count distinct presses within a time window (screen-clean trigger).
        ///
        /// Counts latched EDGES, not LOW samples: the previous version
        /// incremented on every poll the pin read LOW, so a hold of about a
        /// second already reached the 3-press threshold and a continuous hold
        /// scored ~8 — handing an impatient customer the operator-only clean
        /// gesture and ~40s of a blank, dead-looking machine. Deciding early also
        /// keeps the acceptor closed for a fraction of the time.
        fn count_rapid_activations(&self) -> u32 {
            // The caller only gets here because a press was consumed, so the
            // window opens with one already counted.
            let mut press_count = 1u32;
            let mut ever_released = false;
            let press_start = Instant::now();
            while press_start.elapsed() < Duration::from_secs(PRESS_WINDOW_SECS) {
                if self.is_active() {
                    press_count += 1;
                    // Enough evidence — stop holding the machine hostage for the
                    // rest of the window.
                    if press_count >= CLEAN_PRESS_THRESHOLD {
                        return press_count;
                    }
                }
                if self.button.is_high() {
                    ever_released = true;
                }
                thread::sleep(Duration::from_millis(PRESS_POLL_MS));
            }
            if !ever_released {
                // Held for the whole window: a stuck button, a jammed enclosure,
                // or someone leaning on it. Either way it is not a triple-press.
                log::warn!(
                    "Button read active for the entire {PRESS_WINDOW_SECS}s window — \
                     treating as one press (check for a stuck button)"
                );
                return 1;
            }
            press_count
        }

        fn clear_activation(&self) {
            BUTTON_PRESSED.store(false, Ordering::Relaxed);
        }

        fn set_led(&self, on: bool) {
            if let Ok(mut led) = self.led.try_borrow_mut() {
                if on {
                    let _ = led.set_high();
                } else {
                    let _ = led.set_low();
                }
            }
        }
    }

    /// Capacitive-touch input for the JC3248W535C board (AXS15231B controller).
    ///
    /// Reads the touch report directly over raw I2C in `raw_active` (the vendor
    /// `esp_lcd_touch` driver reads back-to-back without the delay this chip
    /// needs and always reports 0 points on this board; the driver handle is
    /// kept only for ownership) and feeds it through an `EdgeDebouncer` so each
    /// physical tap fires `is_active()` exactly once, regardless of how many
    /// times the main loop polls while the finger is down.
    ///
    /// Interior mutability (`RefCell`) is required because `UserInput::is_active`
    /// takes `&self` — the main loop passes it as an `Fn` closure to
    /// `wait_for_event`, which cannot accept `FnMut`.
    #[cfg(feature = "jc3248")]
    pub struct TouchInput {
        // Kept for plumbing/ownership; the touch report is read over raw I2C in
        // `raw_active` instead of through this handle (the esp_lcd_touch driver reads
        // the report back-to-back with no delay, which returns 0 points on this board).
        #[allow(dead_code)]
        touch: esp_idf_svc::sys::esp_lcd_touch_handle_t,
        debouncer: std::cell::RefCell<crate::input::EdgeDebouncer>,
    }

    #[cfg(feature = "jc3248")]
    impl TouchInput {
        /// Debounce window for taps (ms).
        ///
        /// Must exceed the slowest interval at which `is_active` is polled
        /// (100ms in the withdraw-QR loop). At the old 60ms a single dropped
        /// read between two 100ms polls looked like a release followed by a
        /// fresh press, which cancelled the QR and zeroed the credit.
        const TOUCH_DEBOUNCE_MS: u64 = 200;

        pub fn new(touch: esp_idf_svc::sys::esp_lcd_touch_handle_t) -> Self {
            Self {
                touch,
                debouncer: std::cell::RefCell::new(crate::input::EdgeDebouncer::new(
                    Self::TOUCH_DEBOUNCE_MS,
                )),
            }
        }

        /// Read "finger currently down?" directly from the AXS15231B over I2C.
        ///
        /// The vendor esp_lcd_touch_axs15231b driver issues the read command and the
        /// follow-up read back-to-back; on this board that always reports 0 points.
        /// The working reference drivers (e.g. me-processware) insert a short delay
        /// between the command and the read so the controller can assemble the report,
        /// so we do the transaction ourselves: write the 11-byte read command, wait,
        /// then read 8 bytes. data[1] = number of touch points; data[2..6] hold the
        /// first point's 12-bit X/Y. (The I2C bus is set up in jc3248.rs init.)
        fn raw_active(&self) -> bool {
            const ADDR: u8 = 0x3B; // AXS15231B touch I2C address
            const PORT: esp_idf_svc::sys::i2c_port_t = 0; // I2C_NUM_0
                                                          // Generous (~200ms at the default 100Hz tick); the transactions return in
                                                          // well under 1ms on success — this only bounds the error/timeout case.
            const TIMEOUT_TICKS: esp_idf_svc::sys::TickType_t = 20;
            const READ_CMD: [u8; 11] = [
                0xb5, 0xab, 0xa5, 0x5a, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00,
            ];

            let mut data = [0u8; 8];
            let (w, r) = unsafe {
                let w = esp_idf_svc::sys::i2c_master_write_to_device(
                    PORT,
                    ADDR,
                    READ_CMD.as_ptr(),
                    READ_CMD.len(),
                    TIMEOUT_TICKS,
                );
                esp_idf_svc::sys::esp_rom_delay_us(500);
                let r = esp_idf_svc::sys::i2c_master_read_from_device(
                    PORT,
                    ADDR,
                    data.as_mut_ptr(),
                    data.len(),
                    TIMEOUT_TICKS,
                );
                (w, r)
            };

            // me-processware's working acceptance condition (status byte 0 and a
            // non-zero point count) lives in the host-tested parser.
            let point = crate::input::parse_touch_point(&data);

            // TEMP touch diagnostic (screen_test only): dump the full 8-byte frame
            // ~twice a second so we can see exactly what the chip returns idle vs
            // pressed (whether the frame changes on touch at all).
            #[cfg(feature = "screen_test")]
            {
                use std::sync::atomic::{AtomicU32, Ordering};
                static LAST_MS: AtomicU32 = AtomicU32::new(0);
                let now = (unsafe { esp_idf_svc::sys::esp_timer_get_time() } / 1000) as u32;
                if now.wrapping_sub(LAST_MS.load(Ordering::Relaxed)) >= 500 {
                    LAST_MS.store(now, Ordering::Relaxed);
                    log::info!(
                        "touch diag: w={w} r={r} data=[{:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x} {:02x}] point={point:?}",
                        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7]
                    );
                }
            }

            w == 0 && r == 0 && point.is_some()
        }

        fn now_ms() -> u64 {
            (unsafe { esp_idf_svc::sys::esp_timer_get_time() } as u64) / 1000
        }
    }

    #[cfg(feature = "jc3248")]
    impl UserInput for TouchInput {
        fn is_active(&self) -> bool {
            let raw = self.raw_active();
            self.debouncer.borrow_mut().update(raw, Self::now_ms())
        }

        /// Screen-clean gesture intentionally disabled on the touchscreen.
        fn count_rapid_activations(&self) -> u32 {
            1
        }

        fn clear_activation(&self) {
            self.debouncer
                .borrow_mut()
                .suppress_until_release(Self::now_ms());
        }

        /// No status LED on the JC3248.
        fn set_led(&self, _on: bool) {}
    }
}

#[cfg(all(feature = "esp", not(feature = "jc3248")))]
pub use esp_impl::ButtonInput;

#[cfg(feature = "jc3248")]
pub use esp_impl::TouchInput;
