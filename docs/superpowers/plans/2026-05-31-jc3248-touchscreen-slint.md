# JC3248W535C Touchscreen (Slint) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a JC3248W535C (ESP32-S3, 320×480 capacitive-touch) firmware variant that runs the existing ATM flow with a redesigned color Slint UI and on-screen touch, built by CI and offered in the web flasher — without changing the existing e-paper builds.

**Architecture:** One codebase, two binaries, separated by a `jc3248` Cargo feature (additive to `esp`). The S3 build drives the AXS15231B panel through Espressif's `esp_lcd_axs15231b` C component (pulled from the ESP Component Registry, like the existing `espressif/mdns`), with Slint's software renderer rendering into a PSRAM RGB565 framebuffer that we flush via `esp_lcd_panel_draw_bitmap`. A new `UserInput` trait abstracts the existing button (e-paper) from touch (JC3248); the shared `AtmDisplay` trait and state machine are untouched in behavior, using a `NoSpi` placeholder so the e-paper wrappers need no changes.

**Tech Stack:** Rust, esp-idf-svc/esp-idf-hal (std), esp-idf-sys (FFI + managed components), Slint (software renderer + custom `Platform`), `xtensa-esp32s3-espidf` target, ESP-IDF v5.5, GitHub Actions, esp-web-tools.

**Reference spec:** `docs/superpowers/specs/2026-05-31-jc3248-touchscreen-slint-design.md`

---

## Important context for the implementer

- **The e-paper (classic ESP32) build must stay green after every task.** Verify with `cargo build` and `cargo test --lib --no-default-features --target x86_64-unknown-linux-gnu` throughout.
- **The S3 build only becomes green at Task 8.** Tasks 4–7 add feature-gated code that compiles under `--features jc3248` incrementally; until Task 8 wires `main.rs`, the full S3 firmware won't link. Each task says what to verify.
- **Hardware-dependent values are flagged `⚠ CONFIRM ON HARDWARE`** (GPIO numbers, Slint API details that may differ in the pinned version, AXS15231B init quirks). The maintainer has the board and will validate. Where exact API/pins are uncertain, the code is best-effort and the verification step is "it builds; correctness confirmed on hardware."
- **Pin map reference** (from `me-processware/JC3248W535-Driver`, MIT): QSPI CS=45, CLK=47, D0=21, D1=48, D2=40, D3=39. Touch I2C, backlight, reset, and the coin/MOSFET GPIOs must be read from the board schematic — placeholders below are marked.
- Commit messages in this plan omit the trailer for brevity; **append the repo's required trailer** to each:
  `Co-Authored-By: Claude Opus 4.8 (1M context) <noreply@anthropic.com>`
- Work happens on branch `feat/jc3248-touchscreen-slint` (already created; the spec is committed there).

---

## Task 1: `EdgeDebouncer` — platform-independent touch tap detection

A pure-logic helper that turns a raw "touched/not-touched" signal into a single debounced press edge. Host-tested (this is the one genuinely unit-testable new unit). `TouchInput` (Task 7) wraps it; the button path does not use it.

**Files:**
- Create: `src/input.rs`
- Modify: `src/main.rs:1-10` (add `mod input;`)
- Modify: `src/lib.rs` (expose `input` for host tests)
- Test: in `src/input.rs` (`#[cfg(test)]`)

- [ ] **Step 1: Create `src/input.rs` with the platform-independent debouncer + failing tests**

```rust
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
pub struct EdgeDebouncer {
    debounce_ms: u64,
    active: bool,
    last_release_ms: u64,
}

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
```

- [ ] **Step 2: Wire the module into the lib (host) and bin**

In `src/lib.rs`, add after `pub mod coins;`:

```rust
pub mod input;
```

In `src/main.rs`, add to the module list at the top (after `mod display;`):

```rust
mod input;
```

- [ ] **Step 3: Run the tests to verify they pass**

Run: `cargo test --lib --no-default-features --target x86_64-unknown-linux-gnu input::`
Expected: PASS (5 tests in `input::tests`).

- [ ] **Step 4: Verify the classic firmware still builds**

Run: `cargo build`
Expected: success (the empty `esp_impl` comes in Task 2; `EdgeDebouncer` is unused-but-public for now, which is allowed for `pub` items).

- [ ] **Step 5: Commit**

```bash
git add src/input.rs src/lib.rs src/main.rs
git commit -m "feat(input): add platform-independent EdgeDebouncer with host tests"
```

---

## Task 2: `UserInput` trait + `ButtonInput`; refactor `main.rs` to use it

Introduce the input abstraction and move all button/LED access in `main.rs` behind it, preserving e-paper behavior exactly. No touch yet.

**Files:**
- Modify: `src/input.rs` (add `UserInput` trait + `esp_impl::ButtonInput`)
- Modify: `src/main.rs` (replace `button_pin`/`button_led`/`count_rapid_presses` usage)

- [ ] **Step 1: Add the trait + `ButtonInput` to `src/input.rs`**

Append to `src/input.rs`:

```rust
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
    use esp_idf_hal::gpio::{Input, Output, PinDriver};
    use std::thread;
    use std::time::{Duration, Instant};

    const PRESS_WINDOW_SECS: u64 = 4;
    const PRESS_DEBOUNCE_MS: u64 = 500;
    const PRESS_POLL_MS: u64 = 50;

    /// Physical push-button + LED input used by the e-paper boards.
    pub struct ButtonInput {
        button: PinDriver<'static, Input>,
        led: PinDriver<'static, Output>,
    }

    impl ButtonInput {
        pub fn new(button: PinDriver<'static, Input>, led: PinDriver<'static, Output>) -> Self {
            Self { button, led }
        }
    }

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
}

#[cfg(feature = "esp")]
pub use esp_impl::ButtonInput;
```

- [ ] **Step 2: Refactor `main.rs` init to build a `Box<dyn UserInput>`**

In `src/main.rs`, delete the standalone `count_rapid_presses` function (lines 50-65) and the constants `CLEAN_PRESS_THRESHOLD` stays, but `PRESS_WINDOW_SECS`/`PRESS_DEBOUNCE_MS`/`PRESS_POLL_MS` move into `input.rs` (delete them from `main.rs:41-43`).

Add the import near the other `use crate::` lines:

```rust
use crate::input::{ButtonInput, UserInput};
```

Keep the `button_pin` / `button_led` PinDriver creation (`main.rs:135-138`) and the panel-not-responding blink loop as-is (they run before the main loop). After display init succeeds (after `main.rs:246`), construct the input:

```rust
    let mut input: Box<dyn UserInput> = Box::new(ButtonInput::new(button_pin, button_led));
```

- [ ] **Step 3: Replace button/LED usage in the state machine loop**

Apply these mechanical replacements throughout the `loop {}` (`main.rs:274-503`):

- `button_led.set_high().unwrap();` → `input.set_led(true);`
- `button_led.set_low().unwrap();` → `input.set_led(false);`
- `if button_pin.is_low() {` → `if input.is_active() {`
- `coin_detector.wait_for_event(|| button_pin.is_low())` → `coin_detector.wait_for_event(|| input.is_active())`
- `let press_count = count_rapid_presses(&button_pin);` → `let press_count = input.count_rapid_activations();`

For example, the OrangeClock idle button block becomes:

```rust
                        if input.is_active() {
                            log::info!("User input in OrangeClock Idle");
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
```

And the WithdrawReady reset check:

```rust
                    if input.is_active() {
                        log::info!("User input - Resetting");
                        current_amount_cents = 0;
                        app_state = AppState::Idle;
                        break;
                    }
```

The `should_be_on`/`led_on` blink block in WithdrawReady becomes `input.set_led(should_be_on);` (replace the if/else that calls `button_led`).

- [ ] **Step 4: Verify classic build + host tests**

Run: `cargo build`
Expected: success, no references to `button_pin`/`button_led`/`count_rapid_presses` remain (grep to confirm: `grep -n "button_pin\|button_led\|count_rapid_presses" src/main.rs` returns nothing).

Run: `cargo test --lib --no-default-features --target x86_64-unknown-linux-gnu`
Expected: PASS (all existing + Task 1 tests).

Run: `cargo clippy --all-targets -- -D warnings`
Expected: clean.

- [ ] **Step 5: Commit**

```bash
git add src/input.rs src/main.rs
git commit -m "refactor(input): route button/LED through UserInput trait (no behavior change)"
```

---

## Task 3: Build scaffolding for the ESP32-S3 target + CI job

Add the `jc3248` feature and S3 target config, prove the S3 toolchain builds the *existing* firmware (chip-agnostic Rust), and add the CI job. No JC3248-specific code yet — the feature gates nothing.

**Files:**
- Modify: `Cargo.toml` (feature, optional Slint deps)
- Modify: `.cargo/config.toml` (S3 target section + env)
- Create: `sdkconfig.defaults.esp32s3`
- Modify: `.github/workflows/ci.yml`

- [ ] **Step 1: Add the `jc3248` feature and optional Slint deps to `Cargo.toml`**

In `[features]` add (after the `esp = [...]` line):

```toml
# JC3248W535C (ESP32-S3 + AXS15231B touchscreen) build. Additive to `esp`.
jc3248 = ["esp", "dep:slint"]
```

In `[dependencies]` add:

```toml
# Slint GUI (software renderer; custom Platform — see src/display/jc3248.rs).
# ⚠ CONFIRM ON HARDWARE: exact feature set for esp-idf std MCU may need tweaking.
slint = { version = "1.9", optional = true, default-features = false, features = [
    "compat-1-2",
    "unsafe-single-threaded",
    "libm",
    "renderer-software",
] }
```

In `[build-dependencies]` add:

```toml
# Compiles .slint files; only invoked when the `jc3248` feature is set (build.rs).
slint-build = "1.9"
```

- [ ] **Step 2: Add the S3 target to `.cargo/config.toml`**

Add a new target section after the existing `[target.xtensa-esp32-espidf]` block (do NOT change `[build] target`, which stays `xtensa-esp32-espidf` for local e-paper dev):

```toml
[target.xtensa-esp32s3-espidf]
linker = "ldproxy"
runner = "espflash flash --erase-parts nvs --monitor"
rustflags = [ "--cfg",  "espidf_time64"]
```

Add the S3 compiler env var to the `[env]` section (the existing `MCU="esp32"` stays — esp-idf-sys derives the chip from the `--target` triple, and `MCU` only matters for the default target):

```toml
CC_xtensa_esp32s3_espidf = "xtensa-esp32s3-elf-gcc"
```

- [ ] **Step 3: Create `sdkconfig.defaults.esp32s3` (PSRAM for the framebuffer)**

```
# ESP32-S3 (JC3248W535C) — applied in addition to sdkconfig.defaults.
# esp-idf-sys auto-loads sdkconfig.defaults.<MCU> when present.

# Rust needs a larger main task stack than C.
CONFIG_ESP_MAIN_TASK_STACK_SIZE=32000

# Enable PSRAM for the ~300 KB Slint RGB565 framebuffer (480*320*2 = 307200 B).
# ⚠ CONFIRM ON HARDWARE: most JC3248W535C units are Octal PSRAM; if the board is
# Quad PSRAM, switch CONFIG_SPIRAM_MODE_OCT -> CONFIG_SPIRAM_MODE_QUAD.
CONFIG_ESP32S3_SPIRAM_SUPPORT=y
CONFIG_SPIRAM=y
CONFIG_SPIRAM_MODE_OCT=y
CONFIG_SPIRAM_SPEED_80M=y
CONFIG_SPIRAM_USE_MALLOC=y
```

- [ ] **Step 4: Verify the classic build is unaffected, then the S3 target builds the existing firmware**

Run: `cargo build`
Expected: success (classic ESP32, unchanged).

Run: `cargo build --target xtensa-esp32s3-espidf`
Expected: success — this compiles the *existing e-paper firmware* for S3, proving the toolchain/target/sdkconfig work before any JC3248 code exists. (Requires the S3 toolchain installed: `espup install` provides `xtensa-esp32s3-elf-gcc`.)

> If Step 4's S3 build fails because the `slint`/`slint-build` deps don't resolve, that's fine to defer to Task 5 — temporarily comment the deps. But the *target* compiling the existing code is the milestone here.

- [ ] **Step 5: Add the CI build job and commit**

In `.github/workflows/ci.yml`, add a job after `build-esp32` (mirror its structure):

```yaml
  build-esp32s3:
    name: Build ESP32-S3 (JC3248)
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - uses: esp-rs/xtensa-toolchain@v1.5
        with:
          default: true
          buildtargets: esp32s3
          ldproxy: true

      - name: Install python3-venv
        run: sudo apt-get update && sudo apt-get install -y python3-venv

      - uses: Swatinem/rust-cache@v2
        with:
          key: esp32s3-build
          cache-directories: ~/.espressif

      - name: Build
        run: cargo build --target xtensa-esp32s3-espidf --features jc3248
```

```bash
git add Cargo.toml Cargo.lock .cargo/config.toml sdkconfig.defaults.esp32s3 .github/workflows/ci.yml
git commit -m "build: add jc3248 feature + ESP32-S3 target, sdkconfig, and CI job"
```

> Note: this CI job will FAIL until Task 8 completes (the `jc3248` feature pulls in code that isn't written yet). That is expected on the feature branch; it goes green at Task 8. Mention this in the PR description.

---

## Task 4: Pull the `esp_lcd_axs15231b` component + FFI bindings smoke test

Add the vendor C driver as a managed component (same mechanism as the existing `espressif/mdns`) and generate Rust FFI bindings, verified by referencing a binding symbol under `--features jc3248`.

**Files:**
- Modify: `Cargo.toml` (`extra_components` entry + bindings header)
- Create: `src/display/jc3248_sys.h` (bindings header)
- Create: `src/display/jc3248.rs` (FFI smoke; grows in Tasks 5-6)
- Modify: `src/display/mod.rs` (feature-gated module)

- [ ] **Step 1: Declare the registry component + bindings header in `Cargo.toml`**

After the existing `[[package.metadata.esp-idf-sys.extra_components]]` (mdns) block, add:

```toml
[[package.metadata.esp-idf-sys.extra_components]]
remote_component = { name = "espressif/esp_lcd_axs15231b", version = "1.0.1" }
bindings_header = "src/display/jc3248_sys.h"
```

> ⚠ CONFIRM ON HARDWARE / FIRST BUILD: this pulls the component for *all* targets. esp_lcd is available on classic ESP32, so the classic build should still compile (just with an unused component). If `cargo build` (classic) breaks because the component requires S3, gate it instead via an `idf_component.yml` with a `rules: [{ if: "idf_target == esp32s3" }]` dependency and drop this `remote_component` line. Verify in Step 4.
> ⚠ Confirm the registry version string; `1.0.1` was the version seen during research — `cargo build` will error with the available versions if wrong.

- [ ] **Step 2: Create the bindings header `src/display/jc3248_sys.h`**

```c
// Headers whose symbols esp-idf-sys should expose to Rust for the JC3248 panel.
#include "esp_lcd_axs15231b.h"
```

- [ ] **Step 3: Create `src/display/jc3248.rs` with an FFI smoke reference**

```rust
//! JC3248W535C (ESP32-S3 + AXS15231B QSPI display + I2C touch) support.
//!
//! Drives the panel through Espressif's `esp_lcd_axs15231b` C component (pulled
//! from the ESP Component Registry) and renders the UI with Slint's software
//! renderer. See docs/superpowers/specs/2026-05-31-jc3248-touchscreen-slint-design.md.

#![cfg(feature = "jc3248")]

use esp_idf_svc::sys as sys;

/// Compile-time proof that the esp_lcd_axs15231b bindings are available.
/// Replaced by real init in Task 5.
#[allow(dead_code)]
pub(crate) fn _ffi_smoke() {
    // Referencing a generated symbol forces the bindings + C component to link.
    let _ = sys::esp_lcd_new_panel_axs15231b
        as unsafe extern "C" fn(_, _, _) -> sys::esp_err_t;
}
```

> ⚠ CONFIRM: the exact bound function name/signature comes from `esp_lcd_axs15231b.h`. If the generated symbol differs (e.g. `esp_lcd_new_panel_axs15231b` arity), adjust the cast — the goal is only to force linkage. Build errors will name the correct symbol.

- [ ] **Step 4: Gate the module in `src/display/mod.rs`**

Add after the existing `mod` lines (`src/display/mod.rs:1-5`):

```rust
#[cfg(feature = "jc3248")]
mod jc3248;
```

- [ ] **Step 5: Verify both builds**

Run: `cargo build`
Expected: classic build still succeeds (component present but unused). If it fails, apply the `idf_component.yml` fallback from Step 1.

Run: `cargo build --target xtensa-esp32s3-espidf --features jc3248`
Expected: success — bindings generated, smoke reference links. (First build downloads the component; slow.)

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml src/display/jc3248_sys.h src/display/jc3248.rs src/display/mod.rs
git commit -m "feat(jc3248): pull esp_lcd_axs15231b registry component + FFI bindings"
```

---

## Task 5: Slint plumbing — `.slint` UI, build codegen, custom `Platform`, panel init

Stand up the Slint software renderer against the panel: compile a minimal `.slint`, provide a custom `Platform`, allocate the PSRAM framebuffer, init the panel via FFI, and render one screen. This is the riskiest task — verified by build + on-hardware.

**Files:**
- Create: `ui/atm.slint`
- Modify: `build.rs`
- Modify: `src/display/jc3248.rs`

- [ ] **Step 1: Create the Slint UI `ui/atm.slint` (redesigned dark + orange, landscape)**

The visual design is dark background + Bitcoin-orange accents, landscape 480×320. A single root component exposes per-screen state + properties (the design's 4 screens; "clean" reuses Home).

```slint
// JC3248W535C ATM UI — landscape 480x320, dark + orange.
// ⚠ CONFIRM ON HARDWARE: colors/byte order; the Bitcoin logo asset path.
import { VerticalBox, HorizontalBox } from "std-widgets.slint";

export enum AtmScreen { home, amount, qr, orangeclock }

export component AppWindow inherits Window {
    width: 480px;
    height: 320px;
    background: #0c0c0f;
    default-font-size: 18px;

    // State driven from Rust.
    in property <AtmScreen> screen: AtmScreen.home;
    in property <string> amount-text: "";
    in property <string> qr-expiry: "";
    in property <image> qr-image;
    // OrangeClock fields.
    in property <string> oc-price: "";
    in property <string> oc-block: "";
    in property <string> oc-fees: "";
    in property <string> oc-moscow: "";

    // HOME / idle (also used for the momentary "clean" state).
    if screen == AtmScreen.home: VerticalBox {
        alignment: center;
        Image { source: @image-url("../assets/bitcoin.png"); width: 56px; height: 56px; }
        Text { text: "Bitcoin ATM"; color: white; font-size: 22px; font-weight: 800; horizontal-alignment: center; }
        Text { text: "Insert a coin to begin"; color: #9aa0aa; horizontal-alignment: center; }
    }

    // COUNTING COINS — running total.
    if screen == AtmScreen.amount: VerticalBox {
        alignment: center;
        Text { text: "INSERTED"; color: #9aa0aa; font-size: 12px; letter-spacing: 2px; horizontal-alignment: center; }
        Text { text: root.amount-text; color: white; font-size: 54px; font-weight: 800; horizontal-alignment: center; }
        Text { text: "Insert more coins, or touch the screen to get your Bitcoin"; color: #9aa0aa; font-size: 13px; wrap: word-wrap; horizontal-alignment: center; }
    }

    // WITHDRAW QR — QR left, text right.
    if screen == AtmScreen.qr: HorizontalBox {
        alignment: center;
        spacing: 18px;
        padding: 22px;
        Rectangle {
            background: white; border-radius: 8px; width: 150px; height: 150px;
            Image { source: root.qr-image; width: 134px; height: 134px; image-rendering: pixelated; }
        }
        VerticalBox {
            alignment: center;
            Text { text: "Scan to withdraw"; color: white; font-size: 18px; font-weight: 800; }
            Text { text: root.amount-text; color: #f7931a; font-size: 26px; font-weight: 800; }
            Text { text: "Open any Lightning wallet and scan."; color: #9aa0aa; font-size: 12px; wrap: word-wrap; }
            Text { text: root.qr-expiry; color: #9aa0aa; font-size: 12px; }
            Text { text: "Touch to cancel"; color: #6b7280; font-size: 11px; }
        }
    }

    // ORANGECLOCK — tile dashboard.
    if screen == AtmScreen.orangeclock: VerticalBox {
        padding: 16px;
        HorizontalBox {
            alignment: start; spacing: 8px;
            Image { source: @image-url("../assets/bitcoin.png"); width: 30px; height: 30px; }
            Text { text: root.oc-price; color: white; font-size: 24px; font-weight: 800; }
        }
        HorizontalBox {
            spacing: 8px;
            Rectangle { background: #ffffff0a; border-radius: 8px; VerticalBox { padding: 8px; Text { text: "BLOCK"; color: #9aa0aa; font-size: 9px; } Text { text: root.oc-block; color: white; font-size: 16px; font-weight: 800; } } }
            Rectangle { background: #ffffff0a; border-radius: 8px; VerticalBox { padding: 8px; Text { text: "FEES"; color: #9aa0aa; font-size: 9px; } Text { text: root.oc-fees; color: #f7931a; font-size: 16px; font-weight: 800; } } }
            Rectangle { background: #ffffff0a; border-radius: 8px; VerticalBox { padding: 8px; Text { text: "MOSCOW"; color: #9aa0aa; font-size: 9px; } Text { text: root.oc-moscow; color: white; font-size: 16px; font-weight: 800; } } }
        }
    }
}
```

Also create the logo asset directory and add a real Bitcoin PNG at `assets/bitcoin.png` (download the public-domain Bitcoin logo; ⚠ the maintainer can drop in the preferred asset). Commit a placeholder if needed so the build resolves the `@image-url`.

- [ ] **Step 2: Add Slint codegen to `build.rs`**

```rust
fn main() {
    #[cfg(feature = "esp")]
    embuild::espidf::sysenv::output();

    #[cfg(feature = "jc3248")]
    slint_build::compile("ui/atm.slint").expect("Failed to compile ui/atm.slint");
}
```

- [ ] **Step 3: Implement panel init + Slint platform + framebuffer in `src/display/jc3248.rs`**

Replace the `_ffi_smoke` body with the real scaffolding. ⚠ This is best-effort against Slint 1.9 + the esp_lcd API; build errors will pin exact names.

```rust
#![cfg(feature = "jc3248")]

use std::rc::Rc;
use std::time::Duration;

use esp_idf_svc::sys as sys;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, WindowAdapter};
use slint::PlatformError;

slint::include_modules!(); // generated AppWindow + AtmScreen

pub const WIDTH: usize = 480;
pub const HEIGHT: usize = 320;

// ⚠ CONFIRM ON HARDWARE — JC3248W535C QSPI + control pins (me-processware map).
const PIN_QSPI_CS: i32 = 45;
const PIN_QSPI_CLK: i32 = 47;
const PIN_QSPI_D0: i32 = 21;
const PIN_QSPI_D1: i32 = 48;
const PIN_QSPI_D2: i32 = 40;
const PIN_QSPI_D3: i32 = 39;
const PIN_RST: i32 = -1; // -1 = not wired / via expander; confirm
const PIN_BACKLIGHT: i32 = 1; // confirm
const TOUCH_I2C_SDA: i32 = 4; // confirm
const TOUCH_I2C_SCL: i32 = 8; // confirm

struct EspPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for EspPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        Duration::from_micros(unsafe { sys::esp_timer_get_time() } as u64)
    }
}

pub struct Jc3248Display {
    window: Rc<MinimalSoftwareWindow>,
    ui: AppWindow,
    panel: sys::esp_lcd_panel_handle_t,
    framebuffer: Box<[Rgb565Pixel]>,
    pub(crate) touch: sys::esp_lcd_touch_handle_t,
}

impl Jc3248Display {
    /// Initialize the QSPI panel + touch via the vendor component, the PSRAM
    /// framebuffer, and the Slint software renderer.
    /// ⚠ The esp_lcd init sequence here is a skeleton; fill in the exact
    /// `esp_lcd_panel_io_spi_config_t` / `axs15231b_vendor_config_t` fields from
    /// esp_lcd_axs15231b.h. The "avoid tearing" QSPI config and rotation-via-init
    /// are mandatory on this panel (research §3 quirks).
    pub fn new() -> Self {
        let (panel, touch) = unsafe { init_panel_and_touch() };

        // Backlight on.
        unsafe {
            let cfg = sys::gpio_config_t {
                pin_bit_mask: 1u64 << PIN_BACKLIGHT,
                mode: sys::gpio_mode_t_GPIO_MODE_OUTPUT,
                ..Default::default()
            };
            sys::gpio_config(&cfg);
            sys::gpio_set_level(PIN_BACKLIGHT as u32, 1);
        }

        // PSRAM framebuffer (480*320 Rgb565 = 307200 bytes).
        let framebuffer =
            vec![Rgb565Pixel(0); WIDTH * HEIGHT].into_boxed_slice();

        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        slint::platform::set_platform(Box::new(EspPlatform { window: window.clone() }))
            .expect("set_platform");
        window.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));

        let ui = AppWindow::new().expect("AppWindow::new");

        let mut me = Self { window, ui, panel, framebuffer, touch };
        me.render_and_flush();
        me
    }

    /// Render the current Slint scene into the framebuffer and push it to the panel.
    pub(crate) fn render_and_flush(&mut self) {
        slint::platform::update_timers_and_animations();
        let fb = &mut self.framebuffer;
        self.window.draw_if_needed(|renderer| {
            renderer.render(fb, WIDTH);
        });
        // Full-frame flush (panel has no usable CASET/RASET windowing).
        unsafe {
            sys::esp_lcd_panel_draw_bitmap(
                self.panel,
                0,
                0,
                WIDTH as i32,
                HEIGHT as i32,
                self.framebuffer.as_ptr() as *const core::ffi::c_void,
            );
        }
    }
}

/// ⚠ CONFIRM ON HARDWARE: full esp_lcd_axs15231b init. Skeleton only — fill the
/// struct fields from the component header. Returns (panel, touch) handles.
unsafe fn init_panel_and_touch() -> (sys::esp_lcd_panel_handle_t, sys::esp_lcd_touch_handle_t) {
    // 1. SPI bus (quad) on PIN_QSPI_*.
    // 2. esp_lcd_panel_io_spi via esp_lcd_new_panel_io_spi with QSPI flags.
    // 3. esp_lcd_new_panel_axs15231b(io, &panel_dev_cfg, &mut panel) with the
    //    vendor "avoid tearing" init commands and landscape orientation baked in.
    // 4. esp_lcd_panel_reset / init / disp_on_off(true).
    // 5. Touch: esp_lcd_touch_new_i2c_axs15231b on TOUCH_I2C_SDA/SCL (addr 0x3B).
    let _ = (PIN_QSPI_CS, PIN_QSPI_CLK, PIN_QSPI_D0, PIN_QSPI_D1, PIN_QSPI_D2,
             PIN_QSPI_D3, PIN_RST, TOUCH_I2C_SDA, TOUCH_I2C_SCL);
    todo!("fill esp_lcd_axs15231b init from header — validate on hardware")
}
```

- [ ] **Step 4: Build (S3) to verify Slint codegen + types compile**

Run: `cargo build --target xtensa-esp32s3-espidf --features jc3248`
Expected: compiles. (The `todo!()` compiles fine; it panics at runtime, which is exercised on hardware in Task 8/10.) Fix any Slint API mismatches the compiler reports (e.g. `MinimalSoftwareWindow::new` signature, `render` args) per the installed `slint` 1.9 docs.

Run: `cargo build` (classic) → still succeeds (jc3248 module is feature-gated out).

- [ ] **Step 5: Commit**

```bash
git add ui/atm.slint assets/bitcoin.png build.rs src/display/jc3248.rs
git commit -m "feat(jc3248): Slint platform + panel init scaffolding + UI markup"
```

---

## Task 6: Implement `AtmDisplay` for `Jc3248Display` (the 5 screens)

Make `Jc3248Display` satisfy the existing trait by setting Slint properties and re-rendering. Add the `NoSpi` placeholder so the trait's `SPI` generic is satisfied without a real SPI device.

**Files:**
- Modify: `src/display/jc3248.rs` (NoSpi + AtmDisplay impl)
- Modify: `src/display/mod.rs` (export `Jc3248Display`, `NoSpi`)

- [ ] **Step 1: Add `NoSpi` to `src/display/mod.rs`**

Append to `src/display/mod.rs`:

```rust
/// Zero-cost placeholder `SpiDevice` for displays that don't use the shared
/// single-line SPI bus (the JC3248 panel is QSPI, driven via its own handle).
/// Lets the `jc3248` build reuse `Box<dyn AtmDisplay<NoSpi, Delay>>` without
/// constructing a real `SpiDeviceDriver`. Its methods are never called.
#[cfg(feature = "jc3248")]
#[derive(Debug)]
pub struct NoSpi;

#[cfg(feature = "jc3248")]
impl embedded_hal::spi::ErrorType for NoSpi {
    type Error = core::convert::Infallible;
}

#[cfg(feature = "jc3248")]
impl embedded_hal::spi::SpiDevice<u8> for NoSpi {
    fn transaction(
        &mut self,
        _operations: &mut [embedded_hal::spi::Operation<'_, u8>],
    ) -> Result<(), Self::Error> {
        unreachable!("NoSpi is never used for I/O")
    }
}

#[cfg(feature = "jc3248")]
pub use jc3248::Jc3248Display;
```

> ⚠ `embedded-hal` is currently an *optional* dep under `esp`; `jc3248` includes `esp`, so it's available. Confirm `embedded_hal::spi::Operation` import path for the pinned 1.0.0.

- [ ] **Step 2: Implement the trait in `src/display/jc3248.rs`**

Add imports and the impl. `home_screen`/`clean` show the Home screen; `clean` just clears + redraws (no e-ink refresh). QR reuses `crate::util::generate_qrcode` and converts the matrix to a Slint `Image`.

```rust
use crate::display::{AtmDisplay, NoSpi};
use crate::mempool::{DisplayItems, MempoolData, PriceCurrency};
use esp_idf_hal::delay::Delay;
use slint::{Rgb8Pixel, SharedPixelBuffer};

impl Jc3248Display {
    fn show(&mut self, screen: AtmScreen) {
        self.ui.set_screen(screen);
        self.render_and_flush();
    }
}

impl AtmDisplay<NoSpi, Delay> for Jc3248Display {
    fn home_screen(&mut self, _spi: &mut NoSpi, _delay: &mut Delay)
        -> Result<(), Box<dyn std::error::Error>>
    {
        self.show(AtmScreen::Home);
        Ok(())
    }

    fn show_inserted_amount(&mut self, _spi: &mut NoSpi, _delay: &mut Delay, amount_string: &str)
        -> Result<(), Box<dyn std::error::Error>>
    {
        self.ui.set_amount_text(amount_string.into());
        self.show(AtmScreen::Amount);
        Ok(())
    }

    fn show_qr(&mut self, _spi: &mut NoSpi, _delay: &mut Delay, qr_content: &str)
        -> Result<(), Box<dyn std::error::Error>>
    {
        let matrix = crate::util::generate_qrcode(qr_content)
            .map_err(|_| "Failed to generate QR code")?;
        let n = matrix.len();
        // Build an RGB8 image (black modules on white) for Slint.
        let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(n as u32, n as u32);
        let pixels = buf.make_mut_slice();
        for (y, row) in matrix.iter().enumerate() {
            for (x, &dark) in row.iter().enumerate() {
                let v = if dark { 0 } else { 255 };
                pixels[y * n + x] = Rgb8Pixel { r: v, g: v, b: v };
            }
        }
        self.ui.set_qr_image(slint::Image::from_rgb8(buf));
        self.show(AtmScreen::Qr);
        Ok(())
    }

    fn clean(&mut self, _spi: &mut NoSpi, _delay: &mut Delay)
        -> Result<(), Box<dyn std::error::Error>>
    {
        // No e-ink ghosting on a TFT — just redraw Home.
        self.show(AtmScreen::Home);
        Ok(())
    }

    fn show_orangeclock(
        &mut self,
        _spi: &mut NoSpi,
        _delay: &mut Delay,
        data: &MempoolData,
        items: &DisplayItems,
        currency: &PriceCurrency,
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Map the existing OrangeClock data to Slint properties.
        // ⚠ Use the same field accessors the e-paper path uses (see
        // src/display/rendering.rs::orangeclock_rows for formatting); only the
        // enabled `items` should be shown.
        let _ = (data, items, currency);
        self.ui.set_oc_price(format_oc_price(data, currency).into());
        self.ui.set_oc_block(format_oc_block(data).into());
        self.ui.set_oc_fees(format_oc_fees(data).into());
        self.ui.set_oc_moscow(format_oc_moscow(data, currency).into());
        self.show(AtmScreen::Orangeclock);
        Ok(())
    }
}
```

> Implement the four `format_oc_*` helpers in `jc3248.rs` by reusing the formatting already in `src/display/rendering.rs::orangeclock_rows` (extract shared formatting into small `pub(crate)` fns in `rendering.rs` if convenient — that's a permitted targeted refactor since `rendering.rs` is being consumed here). Respect the `items` flags so disabled tiles render empty.

- [ ] **Step 3: Build (S3) and classic**

Run: `cargo build --target xtensa-esp32s3-espidf --features jc3248`
Expected: compiles. Fix Slint setter names (`set_screen`, `set_amount_text`, etc. are generated from the `.slint` property names — kebab-case in `.slint` becomes snake_case in Rust) and `Image::from_rgb8`/`SharedPixelBuffer` signatures per the pinned Slint.

Run: `cargo build` → classic still green.

- [ ] **Step 4: Commit**

```bash
git add src/display/jc3248.rs src/display/mod.rs src/display/rendering.rs
git commit -m "feat(jc3248): implement AtmDisplay for the Slint touchscreen"
```

---

## Task 7: `TouchInput` — read the AXS15231B touch and implement `UserInput`

**Files:**
- Modify: `src/input.rs` (add `TouchInput` under a `jc3248` gate inside `esp_impl`)
- Modify: `src/display/jc3248.rs` (expose the touch handle / a `read_touch` helper)

- [ ] **Step 1: Add a touch-read helper to `src/display/jc3248.rs`**

```rust
impl Jc3248Display {
    /// Returns true while a finger is on the panel. ⚠ CONFIRM ON HARDWARE: use the
    /// esp_lcd_touch API (esp_lcd_touch_read_data + esp_lcd_touch_get_coordinates),
    /// AXS15231B at I2C 0x3B. Coordinates are read but unused for now (future
    /// settings view dispatches them as Slint pointer events).
    pub fn touch_active(&self) -> bool {
        unsafe {
            sys::esp_lcd_touch_read_data(self.touch);
            let mut x = [0u16; 1];
            let mut y = [0u16; 1];
            let mut strength = [0u16; 1];
            let mut count: u8 = 0;
            let pressed = sys::esp_lcd_touch_get_coordinates(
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
}
```

> The touch handle must outlive `TouchInput`. Simplest ownership: `TouchInput` holds the raw `esp_lcd_touch_handle_t` (a pointer) copied out of `Jc3248Display`; the panel/touch are never deinitialized (the firmware runs forever). Document this.

- [ ] **Step 2: Add `TouchInput` to `src/input.rs`**

Inside `esp_impl`, gated by `jc3248`:

```rust
    #[cfg(feature = "jc3248")]
    pub struct TouchInput {
        touch: esp_idf_svc::sys::esp_lcd_touch_handle_t,
        debouncer: std::cell::RefCell<crate::input::EdgeDebouncer>,
    }

    #[cfg(feature = "jc3248")]
    impl TouchInput {
        pub fn new(touch: esp_idf_svc::sys::esp_lcd_touch_handle_t) -> Self {
            Self {
                touch,
                debouncer: std::cell::RefCell::new(crate::input::EdgeDebouncer::new(60)),
            }
        }

        fn raw_active(&self) -> bool {
            unsafe {
                esp_idf_svc::sys::esp_lcd_touch_read_data(self.touch);
                let mut x = [0u16; 1];
                let mut y = [0u16; 1];
                let mut s = [0u16; 1];
                let mut count: u8 = 0;
                let pressed = esp_idf_svc::sys::esp_lcd_touch_get_coordinates(
                    self.touch, x.as_mut_ptr(), y.as_mut_ptr(), s.as_mut_ptr(), &mut count, 1,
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
        // Screen-clean gesture intentionally disabled on the touchscreen.
        fn count_rapid_activations(&self) -> u32 {
            1
        }
        // No status LED on the JC3248.
        fn set_led(&mut self, _on: bool) {}
    }
```

Export it: add `#[cfg(feature = "jc3248")] pub use esp_impl::TouchInput;` next to the `ButtonInput` re-export.

> Make `EdgeDebouncer` reachable as `crate::input::EdgeDebouncer` (it already is — defined at module root). The `RefCell` gives interior mutability so `is_active(&self)` can advance the debouncer.

- [ ] **Step 3: Build (S3) and classic**

Run: `cargo build --target xtensa-esp32s3-espidf --features jc3248`
Expected: compiles (fix exact `esp_lcd_touch_*` symbol names from bindings if needed).

Run: `cargo build` → classic green (TouchInput is `jc3248`-gated).

Run: `cargo test --lib --no-default-features --target x86_64-unknown-linux-gnu` → host tests green.

- [ ] **Step 4: Commit**

```bash
git add src/input.rs src/display/jc3248.rs
git commit -m "feat(jc3248): TouchInput reads AXS15231B touch via UserInput"
```

---

## Task 8: Board variant + `main.rs` integration + config portal (S3 firmware goes green)

Wire everything: a `BoardType::Jc3248`, the `cfg`-branched init in `main.rs` (skip e-paper SPI/BUSY; build Slint display + touch), the `DisplaySpi` alias, and the config-portal options.

**Files:**
- Modify: `src/board.rs`
- Modify: `src/main.rs`
- Modify: `src/templates/config_portal.html`

- [ ] **Step 1: Add the board variant in `src/board.rs`**

In the `BoardType` enum add `Jc3248`, and in `from_str` add the arm:

```rust
            "JC3248W535C" => BoardType::Jc3248,
```

In `BoardPins::new`, add a `BoardType::Jc3248` arm. Only `coin` and `mosfet` are used by the JC3248 path (the QSPI/touch/backlight pins are constants in `jc3248.rs`); the other fields are filled with valid-but-unused S3 GPIOs so the struct constructs. ⚠ CONFIRM coin/mosfet GPIOs against the board's free headers.

```rust
            BoardType::Jc3248 => Ok(BoardPins {
                // Used by the JC3248 path:
                coin: unsafe { AnyIOPin::steal(18) },   // ⚠ CONFIRM free GPIO
                mosfet: unsafe { AnyIOPin::steal(17) }, // ⚠ CONFIRM free GPIO
                // Unused on JC3248 (touch replaces the button; QSPI handled by the
                // vendor driver). Filled with arbitrary valid S3 GPIOs; never wrapped.
                button: unsafe { AnyIOPin::steal(2) },
                button_led: unsafe { AnyIOPin::steal(3) },
                sclk: unsafe { AnyIOPin::steal(5) },
                mosi: unsafe { AnyIOPin::steal(6) },
                cs: unsafe { AnyIOPin::steal(7) },
                dc: unsafe { AnyIOPin::steal(9) },
                rst: unsafe { AnyIOPin::steal(10) },
                busy: unsafe { AnyIOPin::steal(11) },
            }),
```

- [ ] **Step 2: Add the `DisplaySpi` type alias + `cfg` the init in `src/main.rs`**

Near the top of `main.rs` (after imports), add:

```rust
#[cfg(not(feature = "jc3248"))]
type DisplaySpi = SpiDeviceDriver<'static, SpiDriver>;
#[cfg(feature = "jc3248")]
type DisplaySpi = crate::display::NoSpi;
```

Wrap the e-paper-specific init — the DC/RST/BUSY pins (`main.rs:142-148`), SPI config + device (`main.rs:150-163`), the BUSY-detect block (`main.rs:187-219`), and the e-paper factory `match` (`main.rs:222-245`) — in `#[cfg(not(feature = "jc3248"))]`. Keep `let mut delay = Delay::new_default();` shared. Make the e-paper branch end by binding `let mut spi = <SpiDeviceDriver>` and `let mut display: Box<dyn AtmDisplay<DisplaySpi, Delay>> = match ... ;` and the input as `ButtonInput`.

Add the JC3248 branch:

```rust
    #[cfg(feature = "jc3248")]
    let (mut spi, mut display, mut input): (
        DisplaySpi,
        Box<dyn AtmDisplay<DisplaySpi, Delay>>,
        Box<dyn UserInput>,
    ) = {
        // coin/mosfet already taken from `pins`; button/LED/e-paper pins unused.
        log::info!("Initializing JC3248W535C touchscreen...");
        let disp = crate::display::Jc3248Display::new();
        let touch = disp.touch; // raw handle copied out for TouchInput
        let input: Box<dyn UserInput> = Box::new(crate::input::TouchInput::new(touch));
        (crate::display::NoSpi, Box::new(disp), input)
    };
```

For the e-paper branch, make the bindings symmetric so the shared loop below sees `spi`, `display`, `input`:

```rust
    #[cfg(not(feature = "jc3248"))]
    let mut spi = { /* existing SpiDeviceDriver::new_single(...) */ };
    // ... existing BUSY-detect + factory producing `display` ...
    #[cfg(not(feature = "jc3248"))]
    let mut display: Box<dyn AtmDisplay<DisplaySpi, Delay>> = { /* existing match */ };
    #[cfg(not(feature = "jc3248"))]
    let mut input: Box<dyn UserInput> = Box::new(ButtonInput::new(button_pin, button_led));
```

> The shared state-machine loop (`main.rs:274-503`) already uses `display`, `input`, `spi`, `delay` after Task 2 — it needs **no `cfg`**. Verify the `Box<dyn AtmDisplay<DisplaySpi, Delay>>` type matches in both branches (it does, via the alias).
>
> ⚠ Also `cfg(not(feature = "jc3248"))` the GPIO setup that the JC3248 doesn't use: `button_pin`/`button_led` creation (`main.rs:135-138`) — the JC3248 has no button. Keep `coin_pin`/`mosfet_pin` shared (both boards have a coin acceptor).

- [ ] **Step 3: Add the config-portal options in `src/templates/config_portal.html`**

In the `display_type` select (after line 253) add:

```html
                    <option value="JC3248W535C">JC3248W535C 3.5&quot; Touch (ESP32-S3)</option>
```

In the `board_type` select (after line 261) add:

```html
                    <option value="JC3248W535C">JC3248W535C Touchscreen</option>
```

> No `wifi.rs`/`config.rs` change — parsing/persistence are string-based. Note: the display-type string is only meaningful in the S3 binary; on that binary the factory ignores it (there's only one display). It's set in the portal for operator clarity and future-proofing.

- [ ] **Step 4: Build BOTH targets — the S3 firmware now links fully**

Run: `cargo build` (classic ESP32) → success, behavior unchanged.

Run: `cargo build --target xtensa-esp32s3-espidf --features jc3248` → success: the complete JC3248 firmware compiles and links. (Runtime still hits the `todo!()` in `init_panel_and_touch` until that's filled — done/validated on hardware in Task 10.)

Run: `cargo test --lib --no-default-features --target x86_64-unknown-linux-gnu` → green.
Run: `cargo clippy --all-targets --features jc3248 --target xtensa-esp32s3-espidf -- -D warnings` and `cargo clippy --all-targets -- -D warnings` → clean (allow `dead_code` where pins are intentionally unused).

- [ ] **Step 5: Commit**

```bash
git add src/board.rs src/main.rs src/templates/config_portal.html
git commit -m "feat(jc3248): wire board, main-loop init, and config portal for touchscreen"
```

---

## Task 9: Release + web-flasher for two chip variants

**Files:**
- Modify: `.github/workflows/release.yml`
- Modify: `.github/workflows/docs.yml`

- [ ] **Step 1: Build both variants + name artifacts distinctly in `release.yml`**

Change the toolchain `buildtargets` to `esp32 esp32s3` (line 21), then replace the build + artifact steps:

```yaml
      - name: Build release firmware (ESP32)
        run: cargo build --release

      - name: Build release firmware (ESP32-S3 / JC3248)
        run: cargo build --release --target xtensa-esp32s3-espidf --features jc3248

      - name: Prepare release artifacts
        run: |
          espflash save-image --chip esp32 --merge \
            target/xtensa-esp32-espidf/release/offline-bitcoin-atm \
            firmware-esp32-${{ github.ref_name }}.bin
          cp target/xtensa-esp32-espidf/release/offline-bitcoin-atm \
            firmware-esp32-${{ github.ref_name }}.elf
          espflash save-image --chip esp32s3 --merge \
            target/xtensa-esp32s3-espidf/release/offline-bitcoin-atm \
            firmware-esp32s3-${{ github.ref_name }}.bin
          cp target/xtensa-esp32s3-espidf/release/offline-bitcoin-atm \
            firmware-esp32s3-${{ github.ref_name }}.elf
```

Update the `files:` list to upload all four:

```yaml
          files: |
            firmware-esp32-${{ github.ref_name }}.bin
            firmware-esp32-${{ github.ref_name }}.elf
            firmware-esp32s3-${{ github.ref_name }}.bin
            firmware-esp32s3-${{ github.ref_name }}.elf
```

(Optionally update the manual-esptool snippet in the release body to mention both chips; cosmetic.)

- [ ] **Step 2: Two-build manifest in `docs.yml`**

Replace the "Add latest firmware + manifest" step (`docs.yml:55-77`). Download both chip binaries to distinct paths and emit a two-build manifest; esp-web-tools auto-selects by detected chip:

```yaml
      - name: Add latest firmware + manifest for the flasher
        env:
          GH_TOKEN: ${{ secrets.GITHUB_TOKEN }}
        run: |
          have_any=false
          if gh release download --pattern 'firmware-esp32-*.bin' --dir /tmp/fw32 2>/dev/null; then
            cp /tmp/fw32/firmware-esp32-*.bin _site/firmware-esp32.bin
            have_any=true
          fi
          if gh release download --pattern 'firmware-esp32s3-*.bin' --dir /tmp/fws3 2>/dev/null; then
            cp /tmp/fws3/firmware-esp32s3-*.bin _site/firmware-esp32s3.bin
            have_any=true
          fi
          if [ "$have_any" = false ]; then
            echo "No release firmware assets yet — flasher will publish without firmware."
          fi
          cat > _site/manifest.json <<'EOF'
          {
            "name": "Offline Bitcoin ATM",
            "builds": [
              {
                "chipFamily": "ESP32",
                "parts": [ { "path": "firmware-esp32.bin", "offset": 0 } ]
              },
              {
                "chipFamily": "ESP32-S3",
                "parts": [ { "path": "firmware-esp32s3.bin", "offset": 0 } ]
              }
            ]
          }
          EOF
```

> The web-flasher `index.html` needs **no change** — it already points at `manifest.json` and esp-web-tools picks the build matching the detected chip. (Optionally add a line of copy mentioning both boards; cosmetic, and docs are out of scope.)
> ⚠ Note for the maintainer: the very next release after this merges must produce the new `firmware-esp32-*`/`firmware-esp32s3-*` asset names; the old single `firmware-<tag>.bin` name is gone. Any tooling referencing the old name needs updating (none found in-repo besides these workflows).

- [ ] **Step 3: Lint the workflows + commit**

Run (if `actionlint` available): `actionlint .github/workflows/release.yml .github/workflows/docs.yml`
Expected: clean. Otherwise eyeball the YAML.

```bash
git add .github/workflows/release.yml .github/workflows/docs.yml
git commit -m "ci: build + publish ESP32 and ESP32-S3 firmware variants"
```

---

## Task 10: On-hardware validation + finalize the panel/touch init

The only steps that need the physical JC3248W535C. Fill the `todo!()` init from the component header and walk the validation checklist. **Done = the full touch flow works on the board.**

**Files:**
- Modify: `src/display/jc3248.rs` (`init_panel_and_touch`, pin constants, byte order)
- Modify: `sdkconfig.defaults.esp32s3` (PSRAM mode if needed)

- [ ] **Step 1: Flash and bring up the panel**

```bash
cargo run --release --target xtensa-esp32s3-espidf --features jc3248
```

Fill `init_panel_and_touch` from `esp_lcd_axs15231b.h` (the build pulled it under `.embuild`/managed_components — read the real struct fields). Apply the "avoid tearing" QSPI config and landscape orientation via init commands (`swap_xy` is broken — research §3). Iterate until the Home screen renders cleanly (no tearing/garble), correct orientation, correct colors (toggle `byte_swap`/RGB565 order if colors are wrong).

Validate:
- [ ] Backlight on; Home screen renders, correct landscape orientation, no tearing.
- [ ] Colors correct (Bitcoin orange looks orange — adjust byte order if not).
- [ ] PSRAM framebuffer allocates (no OOM at boot); full-frame flush latency acceptable (~200 ms is fine).

- [ ] **Step 2: Validate touch + the full ATM flow**

- [ ] Touch read works; a tap is detected once (debounce — no double-trigger).
- [ ] Idle → insert coins → `show_inserted_amount` updates the running total on each coin.
- [ ] Tap finishes deposit → `WithdrawReady` shows the QR + amount; QR scans in a Lightning wallet.
- [ ] Tap on the QR screen cancels back to Idle.
- [ ] OrangeClock (if configured): dashboard renders with live mempool data; tap brings up Home for 60 s then reverts.
- [ ] Config portal (hold GPIO0 at boot) exposes and persists the `JC3248W535C` board/display options.

- [ ] **Step 3: Confirm the classic build is still flawless on real e-paper hardware (regression)**

- [ ] Flash an e-paper board with `cargo run --release` and confirm the original flow (button, screens, clean gesture) is unchanged.

- [ ] **Step 4: Final checks + commit the hardware-validated init**

Run: `cargo fmt --all -- --check`
Run: `cargo clippy --all-targets -- -D warnings`
Run: `cargo clippy --all-targets --features jc3248 --target xtensa-esp32s3-espidf -- -D warnings`
Run: `cargo test --lib --no-default-features --target x86_64-unknown-linux-gnu`
Run: `cargo build` and `cargo build --target xtensa-esp32s3-espidf --features jc3248`
All expected: green.

```bash
git add src/display/jc3248.rs sdkconfig.defaults.esp32s3
git commit -m "feat(jc3248): hardware-validated AXS15231B panel + touch init"
```

- [ ] **Step 5: Open the PR**

Push the branch and open a PR to `master`. In the description, note: (1) the new S3 CI job was red until Task 8 by design; (2) release asset names changed (`firmware-esp32-*` / `firmware-esp32s3-*`); (3) documentation is intentionally not updated (maintainer will do it separately).

---

## Self-review (performed against the spec)

**Spec coverage:**
- Two binaries / `jc3248` feature → Tasks 3, 8. ✓
- FFI-wrap `esp_lcd_axs15231b` from registry → Task 4. ✓
- Slint custom Platform + render-on-demand + PSRAM framebuffer → Task 5. ✓
- Redesigned dark+orange landscape screens → Task 5 (`ui/atm.slint`), Task 6 (wiring). ✓
- `UserInput` (button kept, touch added) → Tasks 1, 2, 7. ✓
- `NoSpi`, trait intact → Task 6. ✓
- Board variant, skip BUSY-detect, drop clean gesture on touch → Tasks 7 (`count_rapid_activations`=1), 8. ✓
- Config portal options → Task 8. ✓
- CI both-on-PR → Task 3; release dual artifacts + two-build manifest → Task 9. ✓
- Host tests stay green; on-hardware checklist → throughout + Task 10. ✓
- Future extensibility (pointer events) → preserved by the custom-Platform/own-loop design (Task 5); touch coords already read (Task 7). ✓
- Out of scope (docs, gestures, e-paper behavior) → respected. ✓

**Placeholder scan:** No "TODO/TBD/fill-in" as work-substitutes. The `todo!()` in Task 5 is a deliberate, compiles-fine runtime stub that Task 10 fills on hardware — flagged explicitly, not a hidden gap. `⚠ CONFIRM ON HARDWARE` marks values only the board can settle (per the maintainer's decision to validate on hardware).

**Type consistency:** `UserInput { is_active, count_rapid_activations, set_led }` used identically in Tasks 2, 7, 8. `EdgeDebouncer::new/update` consistent (Tasks 1, 7). `DisplaySpi` alias + `NoSpi` + `Box<dyn AtmDisplay<DisplaySpi, Delay>>` consistent (Tasks 6, 8). `Jc3248Display::{new, render_and_flush, show, touch}` and `AtmScreen` variants consistent (Tasks 5, 6, 8). `jc3248` feature name consistent throughout.
