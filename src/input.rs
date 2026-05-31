//! User-input abstraction: physical button (e-paper boards) and capacitive
//! touch (JC3248). The `EdgeDebouncer` here is platform-independent and unit-tested
//! on the host; the device-specific `UserInput` implementations live in `esp_impl`.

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
}

/// Abstraction over the ATM's single confirm/cancel control plus its status LED.
///
/// `is_active` reports "the user is actuating the control now". For the physical
/// button this is the live pin level (matching the original behavior); for touch
/// it is a debounced rising edge (true once per tap) so repeated polling doesn't
/// re-trigger state transitions. `count_rapid_activations` powers the e-paper
/// screen-clean gesture; touch returns 1 (gesture intentionally disabled — a TFT
/// has no ghosting to clear). `set_led` drives the button LED where present.
pub trait UserInput {
    fn is_active(&self) -> bool;
    fn count_rapid_activations(&self) -> u32;
    fn set_led(&mut self, on: bool);
}

#[cfg(feature = "esp")]
mod esp_impl {
    use super::UserInput;
    #[cfg(not(feature = "jc3248"))]
    use esp_idf_hal::gpio::{Input, Output, PinDriver};
    #[cfg(not(feature = "jc3248"))]
    use std::thread;
    #[cfg(not(feature = "jc3248"))]
    use std::time::{Duration, Instant};

    // ButtonInput (and its press-window timing) is only used by the e-paper boards;
    // the jc3248 build uses TouchInput instead, so gate it out there.
    #[cfg(not(feature = "jc3248"))]
    const PRESS_WINDOW_SECS: u64 = 4;
    #[cfg(not(feature = "jc3248"))]
    const PRESS_DEBOUNCE_MS: u64 = 500;
    #[cfg(not(feature = "jc3248"))]
    const PRESS_POLL_MS: u64 = 50;

    /// Physical push-button + LED input used by the e-paper boards.
    #[cfg(not(feature = "jc3248"))]
    pub struct ButtonInput {
        button: PinDriver<'static, Input>,
        led: PinDriver<'static, Output>,
    }

    #[cfg(not(feature = "jc3248"))]
    impl ButtonInput {
        pub fn new(button: PinDriver<'static, Input>, led: PinDriver<'static, Output>) -> Self {
            Self { button, led }
        }
    }

    #[cfg(not(feature = "jc3248"))]
    impl UserInput for ButtonInput {
        fn is_active(&self) -> bool {
            self.button.is_low()
        }

        /// Count rapid presses within a time window (screen-clean trigger).
        /// Mirrors the original `count_rapid_presses` exactly.
        fn count_rapid_activations(&self) -> u32 {
            let mut press_count = 1u32;
            let press_start = Instant::now();
            thread::sleep(Duration::from_millis(PRESS_DEBOUNCE_MS));
            while press_start.elapsed() < Duration::from_secs(PRESS_WINDOW_SECS) {
                if self.button.is_low() {
                    press_count += 1;
                    thread::sleep(Duration::from_millis(PRESS_DEBOUNCE_MS));
                }
                thread::sleep(Duration::from_millis(PRESS_POLL_MS));
            }
            press_count
        }

        fn set_led(&mut self, on: bool) {
            if on {
                let _ = self.led.set_high();
            } else {
                let _ = self.led.set_low();
            }
        }
    }

    /// Capacitive-touch input for the JC3248W535C board (AXS15231B controller).
    ///
    /// Reads touch coordinates via the `esp_lcd_touch` component and feeds them
    /// through an `EdgeDebouncer` so each physical tap fires `is_active()` exactly
    /// once, regardless of how many times the main loop polls while the finger is
    /// down.
    ///
    /// Interior mutability (`RefCell`) is required because `UserInput::is_active`
    /// takes `&self` — the main loop passes it as an `Fn` closure to
    /// `wait_for_event`, which cannot accept `FnMut`.
    #[cfg(feature = "jc3248")]
    pub struct TouchInput {
        touch: esp_idf_svc::sys::esp_lcd_touch_handle_t,
        debouncer: std::cell::RefCell<crate::input::EdgeDebouncer>,
    }

    #[cfg(feature = "jc3248")]
    impl TouchInput {
        /// Debounce window for taps (ms).
        const TOUCH_DEBOUNCE_MS: u64 = 60;

        pub fn new(touch: esp_idf_svc::sys::esp_lcd_touch_handle_t) -> Self {
            Self {
                touch,
                debouncer: std::cell::RefCell::new(crate::input::EdgeDebouncer::new(
                    Self::TOUCH_DEBOUNCE_MS,
                )),
            }
        }

        /// Raw "finger currently down?" read from the AXS15231B via esp_lcd_touch.
        fn raw_active(&self) -> bool {
            unsafe {
                esp_idf_svc::sys::esp_lcd_touch_read_data(self.touch);
                let mut x = [0u16; 1];
                let mut y = [0u16; 1];
                let mut strength = [0u16; 1];
                let mut count: u8 = 0;
                let pressed = esp_idf_svc::sys::esp_lcd_touch_get_coordinates(
                    self.touch,
                    x.as_mut_ptr(),
                    y.as_mut_ptr(),
                    strength.as_mut_ptr(),
                    &mut count,
                    1,
                );
                pressed && count > 0
            }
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

        /// No status LED on the JC3248.
        fn set_led(&mut self, _on: bool) {}
    }
}

#[cfg(all(feature = "esp", not(feature = "jc3248")))]
pub use esp_impl::ButtonInput;

#[cfg(feature = "jc3248")]
pub use esp_impl::TouchInput;
