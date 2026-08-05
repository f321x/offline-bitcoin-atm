/// HX-616 coin acceptor pulse mapping: pulse count → cent value. Indices 0-1
/// are never-credit sentinels (0 or 1 pulses is noise, not a coin).
pub const COIN_MAP: [u64; 10] = [0, 0, 5, 10, 20, 50, 100, 200, 1, 2];

/// Convert pulse count to cent value. Returns None for invalid pulse counts.
pub fn pulses_to_cents(pulses: u32) -> Option<u64> {
    if pulses >= 2 && (pulses as usize) < COIN_MAP.len() {
        let val = COIN_MAP[pulses as usize];
        if val > 0 {
            Some(val)
        } else {
            None
        }
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CoinInteraction {
    /// The user actuated the confirm control. `trailing_cents` is the value of a
    /// coin that was still falling through the acceptor when the press landed —
    /// it belongs to this session, not the next one.
    Button {
        trailing_cents: u64,
    },
    Coin(u64),
    /// The acceptor took a coin whose pulse count maps to no denomination. The
    /// money is already in the cash box and cannot be handed back, so the caller
    /// must say so on screen instead of letting the total silently not move.
    /// Carries a trailing coin for the same reason as `Button`.
    Unrecognised {
        trailing_cents: u64,
    },
    /// The wait elapsed with no interaction. Carries a trailing coin for the same
    /// reason as `Button`.
    Timeout {
        trailing_cents: u64,
    },
}

#[cfg(feature = "esp")]
mod esp_impl {
    use super::*;
    use esp_idf_hal::gpio::{Input, InterruptType, Output, PinDriver};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const PULSE_TIMEOUT_MS: u64 = 200;
    const DEBOUNCE_MS: u32 = 35; // 35ms debounce, matches C++ reference

    /// How long to keep watching for a pulse train that was still arriving when
    /// the caller stopped waiting. The acceptor emits a whole train in well under
    /// a second and a train is only closed after `PULSE_TIMEOUT_MS` of silence,
    /// so 2s covers the worst case without noticeably delaying the QR.
    const DRAIN_TIMEOUT_MS: u64 = 2000;

    /// ISR-private debounce timestamp, in **milliseconds**.
    ///
    /// `wrapping_sub` is correct across a wrap, but the reference only advances
    /// on an accepted pulse, so a reference older than one full wrap period makes
    /// a genuine gap look like a bounce and swallows the coin's leading pulse —
    /// which `COIN_MAP` turns into the wrong denomination (a 6-pulse 1 EUR reads
    /// as 5 = 50 cents; an 8-pulse 1 cent reads as 7 = 2.00 EUR). Microseconds
    /// truncated to u32 wrap every ~71 minutes, which a quiet ATM reaches
    /// routinely; milliseconds push the wrap out to ~49.7 days of *zero* coins.
    static LAST_PULSE_MS: AtomicU32 = AtomicU32::new(0);

    pub struct CoinDetector<'a> {
        coin_pin: PinDriver<'a, Input>,
        mosfet_pin: PinDriver<'a, Output>,
        pulse_count: Arc<AtomicU32>,
        last_pulse_snapshot: u32,
        last_change_time: Instant,
        accepting: bool,
        /// Coins the acceptor took whose pulse count mapped to no denomination.
        /// The money is already in the box, so this counter is the only record
        /// that exists; the state machine drains it to warn the user.
        unrecognised: u32,
    }

    impl<'a> CoinDetector<'a> {
        pub fn new(mut coin_pin: PinDriver<'a, Input>, mosfet_pin: PinDriver<'a, Output>) -> Self {
            let pulse_count = Arc::new(AtomicU32::new(0));

            // Set up falling-edge interrupt on coin pin
            coin_pin.set_interrupt_type(InterruptType::NegEdge).unwrap();
            let counter = pulse_count.clone();
            let pin_num = coin_pin.pin() as i32;
            // SAFETY: The closure is Send and lives as long as the PinDriver (owned by Self).
            // Only one ISR subscriber per pin; the atomic counter is the sole shared state.
            // esp_timer_get_time(), LAST_PULSE_MS, and gpio_intr_enable() are ISR-safe.
            unsafe {
                coin_pin
                    .subscribe(move || {
                        let now = (esp_idf_svc::sys::esp_timer_get_time() / 1000) as u32;
                        let prev = LAST_PULSE_MS.load(Ordering::Relaxed);
                        if now.wrapping_sub(prev) >= DEBOUNCE_MS {
                            LAST_PULSE_MS.store(now, Ordering::Relaxed);
                            counter.fetch_add(1, Ordering::Relaxed);
                        }
                        // Re-enable GPIO interrupt — handle_isr() disables it before calling us
                        esp_idf_svc::sys::gpio_intr_enable(pin_num);
                    })
                    .unwrap();
            }
            coin_pin.enable_interrupt().unwrap();

            let mut detector = Self {
                coin_pin,
                mosfet_pin,
                pulse_count,
                last_pulse_snapshot: 0,
                last_change_time: Instant::now(),
                accepting: true,
                unrecognised: 0,
            };
            // The MOSFET module floats OFF = ACCEPTING, so "reject" is the only
            // state we may assume nothing about. Drive it explicitly here rather
            // than inheriting whatever the caller left behind.
            detector.set_accepting(false);
            detector
        }

        pub fn set_accepting(&mut self, accepting: bool) {
            self.accepting = accepting;
            if accepting {
                let _ = self.mosfet_pin.set_low();
            } else {
                let _ = self.mosfet_pin.set_high();
            }
        }

        /// Whether the acceptor is currently taking coins. The status LED is
        /// derived from this so the light and the slot can never disagree.
        pub fn is_accepting(&self) -> bool {
            self.accepting
        }

        /// Discard any counted-but-uncommitted pulses so they cannot be credited
        /// to a later session.
        pub fn reset(&mut self) {
            self.pulse_count.store(0, Ordering::Relaxed);
            self.last_pulse_snapshot = 0;
            self.last_change_time = Instant::now();
        }

        /// Coins swallowed without being credited since the last call.
        pub fn take_unrecognised(&mut self) -> u32 {
            std::mem::take(&mut self.unrecognised)
        }

        /// Poll for a completed pulse train and return its raw pulse count.
        ///
        /// Touches the MOSFET only for the first-pulse inhibit; mapping the count
        /// to money and deciding whether to re-open the slot is the caller's job,
        /// so the drain path can absorb a train without re-enabling the acceptor.
        fn poll_train(&mut self) -> Option<u32> {
            let current = self.pulse_count.load(Ordering::Relaxed);

            if current == 0 {
                return None;
            }

            // New pulses arrived since last check
            if current != self.last_pulse_snapshot {
                log::debug!(
                    "Pulse count changed: {} -> {}",
                    self.last_pulse_snapshot,
                    current
                );
                // Inhibit the acceptor on the first pulse so a second coin cannot
                // be taken while this train is still arriving. Note this fires one
                // poll (~10ms) after the edge, not from the ISR: it narrows the
                // overlap window, it does not close it.
                if self.last_pulse_snapshot == 0 {
                    self.set_accepting(false);
                }
                self.last_pulse_snapshot = current;
                self.last_change_time = Instant::now();
                return None;
            }

            // Same count as last check — check if timeout has passed
            if self.last_change_time.elapsed() >= std::time::Duration::from_millis(PULSE_TIMEOUT_MS)
            {
                // Commit exactly the count the timeout was evaluated against.
                // `swap(0)` would also consume an edge that arrived between the
                // load above and here, folding a stray bounce into the finished
                // coin — a 6-pulse 1 EUR would commit as 7 = COIN_MAP[7] = 2.00
                // EUR. With `fetch_sub` the late edge survives as its own
                // 1-pulse train, which maps to nothing and is rejected.
                self.pulse_count.fetch_sub(current, Ordering::Relaxed);
                self.last_pulse_snapshot = 0;
                self.last_change_time = Instant::now();
                log::info!("Pulse train complete: {} raw pulses", current);

                // Re-enable interrupt for next coin
                let _ = self.coin_pin.enable_interrupt();
                return Some(current);
            }

            None
        }

        /// Non-blocking check for completed coin insertion.
        /// Call this periodically from the main loop (~10ms interval).
        /// Returns Some(cents) when a complete pulse train has been received
        /// (no new pulses for PULSE_TIMEOUT_MS).
        pub fn check_for_coin(&mut self) -> Option<u64> {
            let pulses = self.poll_train()?;
            match pulses_to_cents(pulses) {
                Some(cents) => Some(cents),
                None => {
                    // The acceptor already took the coin — it is in the cash box
                    // before the firmware sees a single pulse. Nothing can hand it
                    // back, so record it for the operator and let the state machine
                    // tell the user instead of silently pocketing it.
                    log::warn!(
                        "Invalid pulse count {} — coin accepted but NOT credited",
                        pulses
                    );
                    self.unrecognised = self.unrecognised.saturating_add(1);
                    self.set_accepting(true); // Re-enable — no deadlock
                    None
                }
            }
        }

        /// Absorb a pulse train that was still arriving when the caller stopped
        /// waiting, returning its value in cents (0 if nothing was in flight).
        ///
        /// The acceptor is already inhibited by the time this runs, but the coin
        /// it took a moment ago keeps clocking out pulses. Leaving them in the
        /// counter pays the current user short and then credits the residue to
        /// whoever turns up next — or merges it with their first coin into a
        /// count that maps to the wrong denomination, or to nothing at all.
        fn drain_trailing(&mut self) -> u64 {
            if self.pulse_count.load(Ordering::Relaxed) == 0 && self.last_pulse_snapshot == 0 {
                return 0;
            }

            log::info!("Draining in-flight pulse train before leaving the wait");
            let mut cents = 0u64;
            let deadline = Instant::now() + Duration::from_millis(DRAIN_TIMEOUT_MS);
            while Instant::now() < deadline {
                if let Some(pulses) = self.poll_train() {
                    match pulses_to_cents(pulses) {
                        Some(v) => {
                            log::info!("Trailing coin worth {} cents folded into this session", v);
                            cents = v;
                        }
                        None => {
                            // Log only: the caller is already on its way to the
                            // withdraw QR, and interrupting that with a notice
                            // screen would be more confusing than the log line
                            // the operator reconciles against.
                            log::error!(
                                "Trailing pulse count {} maps to no coin — accepted, not credited",
                                pulses
                            );
                        }
                    }
                    // The train closed, so the coin has landed. Anything arriving
                    // after this is a fresh insertion nobody asked for.
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }

            // Whatever is left is either a stray edge or a coin that started after
            // the slot was inhibited; either way it must not survive into the next
            // session.
            self.reset();
            cents
        }

        /// Blocking wait for either a coin insertion or button press, bounded by
        /// `timeout`. `Timeout` is returned when the deadline elapses without an
        /// event — an unbounded wait would silently disable the callers' periodic
        /// work (idle display refresh, coin auto-timeout).
        ///
        /// The acceptor is enabled only while waiting: it is disabled again by
        /// the time the call returns — mid-pulse-train for a detected coin, and
        /// explicitly on button press, on timeout and on an unrecognised coin —
        /// so a coin inserted outside a wait is physically rejected instead of
        /// silently counted. **Every** exit arm must hold that invariant, because
        /// each of them hands control to a caller that blocks on a multi-second
        /// panel refresh. The three explicit arms first drain a train that is
        /// still arriving and hand its value back to the caller, so a coin that
        /// was mid-fall when the user pressed the button belongs to that user's
        /// session.
        ///
        /// `on_accepting` is invoked whenever the slot opens or closes, including
        /// the mid-wait inhibit on the first pulse of a coin. The caller wires it
        /// to the button LED so a lit button always means "the slot will take
        /// your coin" — otherwise the customer keeps feeding a lit machine whose
        /// acceptor is busy returning every coin to the chute.
        pub fn wait_for_event<F, G>(
            &mut self,
            timeout: Duration,
            check_button: F,
            on_accepting: G,
        ) -> CoinInteraction
        where
            F: Fn() -> bool,
            G: Fn(bool),
        {
            self.set_accepting(true);
            on_accepting(true);
            let mut signalled = true;
            let deadline = Instant::now() + timeout;

            loop {
                if check_button() {
                    log::debug!("Button press detected (pin LOW)");
                    self.set_accepting(false);
                    on_accepting(false);
                    let trailing_cents = self.drain_trailing();
                    return CoinInteraction::Button { trailing_cents };
                }

                let coin = self.check_for_coin();
                if self.accepting != signalled {
                    signalled = self.accepting;
                    on_accepting(signalled);
                }
                if let Some(cents) = coin {
                    log::debug!("Coin detected: {} cents", cents);
                    return CoinInteraction::Coin(cents);
                }
                if self.take_unrecognised() > 0 {
                    // `check_for_coin` re-opened the slot on its way out, which
                    // the OrangeClock loop (the one caller that polls it
                    // directly) depends on. This caller is about to block on a
                    // full-panel notice with nothing polling, so shut it again
                    // exactly like the Button and Timeout arms: otherwise the
                    // notice is drawn with the slot open and a lit button, and
                    // every coin dropped into it accumulates into ONE train
                    // that COIN_MAP turns into the wrong denomination — two 10c
                    // coins credit 1.00 EUR, two 20c coins credit 1 cent.
                    self.set_accepting(false);
                    on_accepting(false);
                    let trailing_cents = self.drain_trailing();
                    return CoinInteraction::Unrecognised { trailing_cents };
                }

                if Instant::now() >= deadline {
                    on_accepting(false);
                    self.set_accepting(false);
                    let trailing_cents = self.drain_trailing();
                    return CoinInteraction::Timeout { trailing_cents };
                }

                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[cfg(feature = "esp")]
pub use esp_impl::CoinDetector;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pulses_to_cents_valid_range() {
        assert_eq!(pulses_to_cents(2), Some(5)); // 5 cent
        assert_eq!(pulses_to_cents(3), Some(10)); // 10 cent
        assert_eq!(pulses_to_cents(4), Some(20)); // 20 cent
        assert_eq!(pulses_to_cents(5), Some(50)); // 50 cent
        assert_eq!(pulses_to_cents(6), Some(100)); // 1 euro
        assert_eq!(pulses_to_cents(7), Some(200)); // 2 euro
        assert_eq!(pulses_to_cents(8), Some(1)); // 1 cent
        assert_eq!(pulses_to_cents(9), Some(2)); // 2 cent
    }

    #[test]
    fn test_pulses_to_cents_below_minimum() {
        // 0 or 1 pulses is noise, never a coin.
        assert_eq!(pulses_to_cents(0), None);
        assert_eq!(pulses_to_cents(1), None);
    }

    #[test]
    fn test_pulses_to_cents_out_of_range() {
        assert_eq!(pulses_to_cents(10), None);
        assert_eq!(pulses_to_cents(100), None);
        assert_eq!(pulses_to_cents(u32::MAX), None);
    }
}
