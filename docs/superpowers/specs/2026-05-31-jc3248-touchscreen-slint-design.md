# Design: JC3248W535C touchscreen support (Slint UI)

**Date:** 2026-05-31
**Status:** Approved design — pending implementation plan
**Author:** brainstormed with Claude

## 1. Goal

Add a new supported hardware variant to the offline Bitcoin Lightning ATM: the
**Guition JC3248W535C** — an ESP32-S3 board with an integrated 3.5″ 320×480
capacitive-touch display. The board runs the same ATM flow as the existing
e-paper builds (`Idle → CountingCoins → WithdrawReady`, plus the optional
OrangeClock screen), but renders a redesigned full-color UI with the **Slint**
GUI framework and uses **on-screen touch in place of the physical button**.

CI must build the new firmware on every PR and on release, and the web flasher
must offer it alongside the existing ESP32 firmware. Documentation is explicitly
out of scope for this change (the maintainer will write it separately).

### Decisions locked during brainstorming

| Decision | Choice |
|---|---|
| UI fidelity | Redesigned richer color UI (not a 1:1 port of the e-ink screens) |
| Visual style | Dark background + Bitcoin-orange accents, **landscape 480×320**, real Bitcoin logo asset |
| Binary scope | The ESP32-S3 build is **JC3248-only**; the existing ESP32 build is untouched and keeps all e-paper variants |
| Input model | Touch **replaces** the button for this board; the button code stays in the tree for the e-paper builds |
| "Clean" gesture | Dropped on the touchscreen (no e-ink ghosting); `clean()` just clears + redraws |
| Hardware validation | Maintainer has the board and will validate end-to-end on real hardware |
| CI | Build the S3 firmware on every PR **and** release |
| Driver strategy | **FFI-wrap the vendor C `esp_lcd_axs15231b` component** (display + touch), pulled from the ESP Component Registry; no Rust driver exists |
| Future extensibility | Slint driven via a custom `Platform` + our own render loop, so an interactive settings view can be added later without re-architecting |

## 2. Background: what the research established

(Full research with citations lives in the conversation; the load-bearing facts:)

- The JC3248W535C is an **ESP32-S3**, which is Xtensa (`xtensa-esp32s3-espidf`),
  using the *same* `esp` toolchain channel and ESP-IDF v5.5 as today's classic-ESP32
  build. No RISC-V toolchain, no IDF bump.
- The panel controller is the **AXS15231B**, a 2-in-1 chip driving **both** the
  320×480 display over a **4-line QSPI** bus **and** the capacitive **touch over
  I2C (address `0x3B`)**. There is no separate touch IC.
- **No Rust driver exists** for the AXS15231B (display or touch). Existing Rust
  QSPI/touch crates are either the wrong chip or `no_std`/esp-hal (incompatible
  with this project's esp-idf **std** stack).
- Espressif maintains an official C component, **`esp_lcd_axs15231b`** (Apache-2.0),
  that drives the display + touch via the `esp_lcd` API and already solves two
  hardware quirks: the "avoid tearing" QSPI init config (without which the image
  is blank/garbled on this exact board) and broken `esp_lcd_panel_swap_xy`
  (rotation must be baked into init commands).
- **Slint needs no board-support package** — it is panel-agnostic. Its software
  renderer renders into an RGB565 buffer that we flush to any panel.

### Known hardware gotchas to honor (validate on board)

1. **Tearing/garbled output** unless the panel's special QSPI init config is used — the vendor component handles this.
2. **Rotation** must be set via init commands, not `swap_xy`. Landscape MADCTL values need on-hardware confirmation.
3. **No partial-update windowing** (CASET/RASET are ignored on this panel) → **full-frame flush** is the model. This sets the perf budget: ~200 ms for a full software render of a panel of this class. Acceptable because our screens change rarely (render-on-demand, not animated).
4. **RGB565 byte order** may need `byte_swap`; confirm on hardware.

## 3. Architecture overview

One codebase, two firmware binaries, separated by a new **`jc3248` Cargo feature**:

- **Default build** (`xtensa-esp32-espidf`, existing): unchanged. E-paper displays,
  physical button, current flow. Not touched by this change beyond additive,
  feature-gated code and one small input-abstraction refactor (§3.3) that preserves
  behavior exactly.
- **JC3248 build** (`xtensa-esp32s3-espidf`, `--features jc3248 --no-default-features`):
  Slint UI on the AXS15231B panel, touch input, PSRAM framebuffer.

Everything new is gated behind `#[cfg(feature = "jc3248")]`. The shared ATM state
machine loop (`Idle/CountingCoins/WithdrawReady`) is common to both builds; only
the display, the input source, and the boot-time hardware init differ.

### 3.1 Display: Slint software renderer → vendor C panel driver (FFI)

New module `src/display/jc3248.rs` (feature-gated), holding:

- An `esp_lcd_panel_handle_t` obtained from the vendored `esp_lcd_axs15231b`
  component via FFI (`esp_lcd_new_panel_axs15231b(...)`), plus backlight GPIO.
- A Slint `MinimalSoftwareWindow` and a custom `slint::platform::Platform`
  (see §3.2).
- An **RGB565 framebuffer** sized 480×320 (≈300 KB) allocated in **PSRAM**
  (`heap_caps_malloc(..., MALLOC_CAP_SPIRAM)` via esp-idf-sys), wrapped as a
  slice of `slint::platform::software_renderer::Rgb565Pixel`.
- Instances of the compiled `.slint` UI components (one root component exposing
  per-screen state + properties).

It implements the existing `AtmDisplay` trait (`src/display/mod.rs:62-94`) — all
five methods. Each method:
1. Selects the target screen and sets the relevant Slint properties (amount
   string, QR data, OrangeClock fields, etc.).
2. Calls a private `render_and_flush()` that runs the `SoftwareRenderer` into the
   PSRAM framebuffer and flushes it to the panel via
   `esp_lcd_panel_draw_bitmap(...)` (FFI).

QR rendering: the existing `util.rs` QR matrix generation is reused; the matrix is
drawn into the Slint scene (e.g. as an `Image` built from the matrix, or a Slint
component that paints modules). OrangeClock data is bound to Slint properties and
laid out in `.slint` markup as the redesigned tile dashboard.

The redesigned screens (dark + orange, landscape) are authored as `.slint` files
under `ui/` and compiled by `slint-build` (see §3.6). Five logical screens:
home/idle, counting-coins (running total), withdraw-QR (QR + amount + expiry),
"clean" (momentary clear), and OrangeClock (configurable tile dashboard). A real
Bitcoin logo bitmap asset replaces the 1bpp `BITCOIN_LOGO_64X64`.

### 3.2 Slint integration: our loop, not Slint's event loop

We do **not** call `slint::run_event_loop()`. Instead we provide a custom
`slint::platform::Platform` (software renderer; `duration_since_start()` backed by
`esp_timer_get_time`) and drive Slint from the ATM's own synchronous loop. This is
exactly Slint's documented MCU/ESP-IDF integration model.

For the current (non-interactive) UI, "drive Slint" means: set properties →
`window.draw_if_needed(|r| r.render(framebuffer, stride))` → flush. Slint's timer
and callback machinery is available but unused for now (YAGNI — no animated or
interactive widgets yet).

**Future-extensibility guarantee.** Because we own the loop and use a real Slint
window (not a dumb framebuffer push), adding an interactive **settings view**
later is a localized addition, not a rewrite:
- Touch coordinates are already read (§3.3); dispatching them to Slint is a single
  `window.try_dispatch_event(WindowEvent::PointerPressed/Released/Moved { ... })`
  call added where we currently detect a tap.
- New screens are new `.slint` components with callbacks.
No change to the platform, renderer, framebuffer, or panel plumbing is required.
This is the reason we chose the manual-loop pattern over a one-shot blit layer.

### 3.3 Input abstraction: button and touch coexist

New trait `UserInput` (small; effectively "was the control activated?", with
debounce, plus optional touch coordinates for future use). Two implementations:

- **`ButtonInput`** — wraps the existing GPIO button logic from `coins.rs` /
  `main.rs` (`count_rapid_presses`, `button_pin.is_low()`), behavior **unchanged**.
  Used by the default e-paper build.
- **`TouchInput`** (feature-gated) — reads the AXS15231B touch through the vendor
  component (esp_lcd touch read / I2C `0x3B`), reports pressed-state + coordinates,
  with debounce. Used by the JC3248 build.

`main.rs` and `coins.rs::wait_for_event` are refactored to poll
`&mut dyn UserInput` instead of the raw button pin. The concrete type is chosen by
`cfg(feature = "jc3248")` at boot. This is the one change that touches the shared
path; it is behavior-preserving for the button (verified by the existing flow +
host tests for the debounce logic).

The button-LED blink in `WithdrawReady` stays for the e-paper build; the JC3248
`UserInput` impl exposes a no-op LED (the board has no button LED). The 3-rapid-press
"clean" gesture is **dropped** for the touchscreen; on the e-paper build it stays.

### 3.4 Trait left intact via a `NoSpi` placeholder

`AtmDisplay` keeps its `<SPI, DELAY>` generics and 5 signatures, so the **five
e-paper wrappers are not modified**. The QSPI panel does not use a single-line
`SpiDeviceDriver`, so to avoid constructing a useless SPI device the JC3248 build
aliases the `SPI` type parameter to a zero-cost **`NoSpi`** type implementing
`embedded_hal::spi::SpiDevice` with `unreachable!()` bodies:

```rust
#[cfg(not(feature = "jc3248"))] type DisplaySpi = SpiDeviceDriver<'static, SpiDriver>;
#[cfg(feature = "jc3248")]      type DisplaySpi = NoSpi;
```

The state-machine loop passes `&mut display_spi, &mut delay` uniformly; the JC3248
wrapper ignores both and uses its own panel handle. All change is isolated to the
new feature path.

### 3.5 Boot-time hardware init (`main.rs`)

A `cfg(feature = "jc3248")` branch in the init block (`main.rs:140-246`):
- **Skips** the e-paper SPI setup and the BUSY-pin panel-detect (`main.rs:187-219`),
  which are e-paper-specific (the AXS15231B has no BUSY line).
- Configures QSPI + backlight, initializes the vendor panel via FFI, sets up
  PSRAM framebuffer + Slint, and constructs `TouchInput`.

The shared loop, OrangeClock Core-0 fetcher (`mempool.rs`, untouched — never
touches the display/SPI), and coin ISR (`coins.rs`, untouched — atomics + FFI)
all remain common.

### 3.6 Build system

- **`.cargo/config.toml`**: add a `[target.xtensa-esp32s3-espidf]` section (linker
  = ldproxy, espflash runner, `espidf_time64`) alongside the existing one; keep
  `xtensa-esp32-espidf` as the local default `[build] target`. The S3 build is
  invoked with an explicit `--target xtensa-esp32s3-espidf --no-default-features
  --features jc3248`. Per-target env (`MCU`, `CC_*`) handled as needed; esp-idf-sys
  derives the chip from the target triple.
- **`sdkconfig.defaults.esp32s3`** (new, per-target): enable PSRAM
  (`CONFIG_SPIRAM=y` + the appropriate mode/speed for this board) for the ~300 KB
  framebuffer. The base `sdkconfig.defaults` (classic ESP32) is unchanged — PSRAM
  stays off there.
- **`Cargo.toml`**: new `jc3248` feature gating `slint` (runtime) + `slint-build`
  (build-dep) + the FFI plumbing. The `esp` deps remain default. Slint feature set
  for an esp-idf-std MCU target (software renderer, no default backend) to be
  pinned during implementation.
- **`build.rs`**: add `slint-build` codegen for the `.slint` files (compiles only
  when the `jc3248` feature is set), coexisting with the existing embuild one-liner.

#### C component integration (pulled from the registry, not vendored)

Pull the Apache-2.0 `esp_lcd_axs15231b` component **from the ESP Component
Registry** (pinned version) rather than vendoring its source — declared through
esp-idf-sys's managed-component support (a `remote_component` entry under
`[[package.metadata.esp-idf-sys.extra_components]]` in `Cargo.toml`, or an
equivalent `idf_component.yml`). Provide a `bindings_header` that includes the
panel + touch headers so esp-idf-sys generates the Rust FFI bindings. **Keep the
classic build's behavior unchanged:** all Rust FFI calls are gated behind
`cfg(feature = "jc3248")`, so the classic ESP32 firmware never references the
driver. The exact mechanism for keeping the registry component out of the classic
build entirely (vs. it compiling unused) is an implementation detail to confirm on
the first S3 build — flagged as a risk in §6.

### 3.7 Board + config (`board.rs`, config portal)

- `board.rs`: new `BoardType::Jc3248` variant + `from_str` arm. Its `BoardPins`
  carries the **S3-valid** GPIOs: coin-pulse input + MOSFET enable retained; the
  QSPI data/clock/CS + backlight pins; the touch I2C pins. The physical
  button/button-LED pins are **omitted for this board** (touch replaces them); the
  struct fields/other-board variants are unchanged. All GPIO numbers verified
  against the JC3248W535C schematic and ESP32-S3 pin constraints on hardware.
- `config_portal.html` (~lines 247-263): add the board `<option>` and a display
  `<option>` (e.g. value `JC3248W535C`). `wifi.rs` form parsing and `config.rs` NVS
  persistence are string-based and need **no change** (NVS keys remain ≤15 chars).
- `main.rs` display factory (`main.rs:222-245`): add a `jc3248`-gated arm
  constructing the Slint display.

### 3.8 CI, release, web flasher

- **`ci.yml`**: add a parallel S3 build job (`esp-rs/xtensa-toolchain` with
  `buildtargets: esp32s3`, then `cargo build --target xtensa-esp32s3-espidf
  --no-default-features --features jc3248`), alongside the existing x86 tests and
  ESP32 build. Both firmware builds run on every PR.
- **`release.yml`**: build both variants; emit **distinctly named** artifacts —
  `firmware-esp32-<tag>.bin` and `firmware-esp32s3-<tag>.bin` — via
  `espflash save-image --chip {esp32,esp32s3} --merge …`; upload both `.bin`/`.elf`.
- **`docs.yml`**: download both binaries; emit one `manifest.json` with **two
  builds** (`"chipFamily": "ESP32"` and `"ESP32-S3"`), each pointing at its own
  `.bin`. esp-web-tools auto-selects by detected chip.
- **`web-flasher/index.html`**: no change — the single install button reads the
  two-build manifest and the library picks the matching build by detected chip.

## 4. Affected files (map)

| Area | Files |
|---|---|
| New display | `src/display/jc3248.rs` (new), `src/display/mod.rs` (export, `NoSpi`) |
| UI markup/assets | `ui/*.slint` (new), Bitcoin logo asset (new) |
| Input | `src/input.rs` (new `UserInput` + `ButtonInput`/`TouchInput`), `src/coins.rs` + `src/main.rs` (poll via trait) |
| Boot/init | `src/main.rs:140-246` (jc3248 branch, factory arm), display-SPI type alias |
| Board/config | `src/board.rs`, `src/templates/config_portal.html` |
| Build | `Cargo.toml` (incl. esp-idf-sys `extra_components` registry pull of `esp_lcd_axs15231b`), `.cargo/config.toml`, `build.rs`, `sdkconfig.defaults.esp32s3` (new) |
| CI/flasher | `.github/workflows/{ci,release,docs}.yml`, web-flasher manifest |
| Tests | host unit tests for `UserInput` debounce + any new platform-independent logic; `lib.rs` re-exports as needed |

## 5. Testing strategy

- **Host (x86) unit tests** stay green
  (`cargo test --lib --no-default-features --target x86_64-unknown-linux-gnu`).
  New platform-independent logic (touch debounce timing, `UserInput` state, any
  QR/layout helpers) gets host tests behind the existing `lib` target.
- **Compile gates in CI**: both the classic ESP32 build and the S3 `jc3248` build
  must compile; `cargo fmt` + `clippy -D warnings` clean.
- **On-hardware validation checklist** (maintainer, on the JC3248W535C):
  1. Panel init + backlight; no tearing/garble (vendor "avoid tearing" config).
  2. Correct landscape orientation (init-command MADCTL) and RGB565 byte order.
  3. PSRAM framebuffer allocation + full-frame flush; render latency acceptable.
  4. Touch read + debounce; tap reliably triggers confirm/cancel.
  5. Full flow over touch: Idle → insert coins (CountingCoins total updates) →
     tap to finish → WithdrawReady QR → tap to cancel → Idle.
  6. OrangeClock dashboard renders with live mempool data; touch wakes home.
  7. Config portal exposes and persists the new board/display selection.

## 6. Risks & unknowns (honest)

1. **FFI build viability** — pulling the `esp_lcd_axs15231b` registry component
   through esp-idf-sys's `extra_components`, generating bindings, and keeping it
   out of (or harmlessly unused in) the classic build, is plausible (the mechanism
   exists) but unproven for this repo. First S3 build will settle the exact
   approach. *Highest integration risk.*
2. **Slint render-on-demand on esp-idf-std** — the custom-`Platform` + manual-render
   pattern is documented for C++; mirroring it in Rust on esp-idf std is
   established but not exercised here. Memory footprint of Slint + framebuffer +
   WiFi/TLS on the S3 needs to fit (PSRAM helps).
3. **Panel quirks** — tearing config, rotation-via-init-commands, byte order, and
   full-frame-only flush are documented as real on this exact board; values need
   on-hardware confirmation.
4. **Perf** — ~200 ms full-frame software render (panel of this class). Fine for
   our infrequent screen changes; would matter only for a future animated UI.
5. Like the prior 2.13″ e-paper work, items 1-4 are only fully de-risked on real
   hardware — which the maintainer has and will use.

## 7. Out of scope

- Documentation (maintainer will write it).
- Any interactive touch UI beyond a single tap (e.g. the future settings view) —
  the architecture is prepared for it but no such screens are built now.
- Any behavior change to the existing e-paper builds.
- Runtime e-paper support on the S3 binary (it is JC3248-only by decision).
