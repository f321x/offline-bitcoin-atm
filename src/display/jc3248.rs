//! JC3248W535C (ESP32-S3 + AXS15231B QSPI display + I2C touch) support.
//!
//! Drives the panel through Espressif's `esp_lcd_axs15231b` C component (pulled
//! from the ESP Component Registry) and renders the UI with Slint's software
//! renderer. See docs/superpowers/specs/2026-05-31-jc3248-touchscreen-slint-design.md.
//!
//! This module is gated behind the `jc3248` feature at its declaration in
//! `super` (`#[cfg(feature = "jc3248")] mod jc3248;`), so no inner `cfg` is
//! needed here.

use esp_idf_svc::sys;
use esp_idf_svc::sys::esp; // `esp!(...)` -> Result<(), EspError> from an esp_err_t

use std::rc::Rc;
use std::time::Duration;

use slint::platform::software_renderer::{
    MinimalSoftwareWindow, RenderingRotation, RepaintBufferType, Rgb565Pixel,
};
use slint::platform::{Platform, WindowAdapter};
use slint::{PlatformError, Rgb8Pixel, SharedPixelBuffer};

use esp_idf_hal::delay::Delay;

use crate::display::{AtmDisplay, NoSpi};
use crate::mempool::{self, DisplayItems, MempoolData, PriceCurrency};
use crate::util::{
    format_fees, format_thousands, generate_qrcode, qr_module_scale, qr_scaled_gray8,
};

slint::include_modules!(); // generated AppWindow + AtmScreen

/// Logical (landscape) UI size. Slint lays the window/UI out at 480x320 and the
/// software renderer rotates that 90° into the panel's native 320x480 portrait
/// framebuffer at flush time (see `PANEL_NATIVE_*` below and `render_and_flush`).
/// Derived from the native panel geometry (transposed) so the rotation math and
/// framebuffer sizing cannot drift apart.
const WIDTH: usize = PANEL_NATIVE_V_RES; // 480
const HEIGHT: usize = PANEL_NATIVE_H_RES; // 320

// JC3248W535C QSPI display + I2C touch pin map. Cross-checked against the
// NorthernMan54/JC3248W535EN BSP (esp_bsp.h), me-processware/JC3248W535-Driver,
// and the Arduino_GFX / openHASP working configs — all agree on these values.
// They are still marked CONFIRM ON HARDWARE because none of this has been run on
// the physical board in this project yet.
const PIN_QSPI_CS: i32 = 45; // CONFIRM ON HARDWARE (matches all known-good BSPs)
const PIN_QSPI_CLK: i32 = 47; // CONFIRM ON HARDWARE
const PIN_QSPI_D0: i32 = 21; // CONFIRM ON HARDWARE
const PIN_QSPI_D1: i32 = 48; // CONFIRM ON HARDWARE
const PIN_QSPI_D2: i32 = 40; // CONFIRM ON HARDWARE
const PIN_QSPI_D3: i32 = 39; // CONFIRM ON HARDWARE
const PIN_RST: i32 = -1; // panel RST not wired on JC3248W535 -> SW reset (CONFIRM)
const PIN_BACKLIGHT: i32 = 1; // active-high backlight enable (CONFIRM ON HARDWARE)
const TOUCH_I2C_SDA: i32 = 4; // CONFIRM ON HARDWARE
const TOUCH_I2C_SCL: i32 = 8; // CONFIRM ON HARDWARE
                              // AXS15231B touch is on the same controller chip; RST/INT are not broken out on
                              // this board, so we poll instead of using an INT line. CONFIRM ON HARDWARE.
const TOUCH_RST: i32 = -1;
const TOUCH_INT: i32 = -1;
const TOUCH_I2C_PORT: u32 = 0; // I2C_NUM_0
const TOUCH_I2C_HZ: u32 = 400_000; // 400 kHz (CONFIRM ON HARDWARE)
const TOUCH_I2C_ADDR: u32 = 0x3B; // AXS15231B 7-bit I2C address (from component header)

// SPI host the QSPI panel hangs off. The reference test app uses SPI2_HOST.
const LCD_SPI_HOST: u32 = sys::spi_host_device_t_SPI2_HOST;

/// Slint platform backend for the ESP32-S3. Provides the single software window
/// and the monotonic clock used by Slint's timers/animations.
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

/// Owns the Slint window/UI, the `esp_lcd` panel + touch handles, and the PSRAM
/// RGB565 framebuffer the software renderer draws into.
pub struct Jc3248Display {
    window: Rc<MinimalSoftwareWindow>,
    // Generated Slint UI; its property setters are driven by `show` and the
    // `AtmDisplay` impl below.
    ui: AppWindow,
    panel: sys::esp_lcd_panel_handle_t,
    framebuffer: Box<[Rgb565Pixel]>,
    // Two internal `MALLOC_CAP_DMA` bounce buffers used to flush the PSRAM
    // framebuffer to the panel one `FLUSH_STRIP_ROWS`-row strip at a time,
    // alternating (ping-pong) between them. SPI DMA cannot queue a transaction
    // whose source is in PSRAM, so each strip is copied into internal SRAM
    // before `esp_lcd_panel_draw_bitmap`; two buffers are needed because the
    // driver queues the color transfer asynchronously and only drains it when
    // the NEXT draw_bitmap starts (see `render_and_flush`). Each holds
    // PANEL_NATIVE_H_RES * FLUSH_STRIP_ROWS `Rgb565Pixel`s. Allocated once in
    // `new`, live for the whole program, never freed (no Drop needed).
    bounce_ptrs: [*mut Rgb565Pixel; 2],
    // Read by main.rs, which hands it to `TouchInput` (see src/input.rs).
    pub(crate) touch: sys::esp_lcd_touch_handle_t,
}

impl Jc3248Display {
    pub fn new() -> Self {
        let (panel, touch) = unsafe { init_panel_and_touch() };

        // Enable the backlight (active-high) so the rendered framebuffer is visible.
        let cfg = sys::gpio_config_t {
            pin_bit_mask: 1u64 << PIN_BACKLIGHT,
            mode: sys::gpio_mode_t_GPIO_MODE_OUTPUT,
            // Zero-default leaves both pulls disabled and the interrupt type at
            // GPIO_INTR_DISABLE — exactly what we want for a push-pull output pin.
            ..Default::default()
        };
        assert_eq!(
            unsafe { sys::gpio_config(&cfg) },
            sys::ESP_OK,
            "backlight gpio_config failed"
        );
        assert_eq!(
            unsafe { sys::gpio_set_level(PIN_BACKLIGHT as sys::gpio_num_t, 1) },
            sys::ESP_OK,
            "backlight gpio_set_level failed"
        );

        // Allocate at the PHYSICAL panel size (320x480 portrait), not the logical
        // landscape size. The renderer is rotated 90° (see below) and writes the
        // landscape UI transposed into this portrait buffer; draw_bitmap then pushes
        // it 1:1 to the native panel scan. 320*480 == 480*320 == 153600 px (307200 B),
        // so PSRAM sizing and the address assertion below are unchanged from before.
        let framebuffer =
            vec![Rgb565Pixel(0); PANEL_NATIVE_H_RES * PANEL_NATIVE_V_RES].into_boxed_slice();
        // The ~300 KB RGB565 framebuffer must live in PSRAM. With CONFIG_SPIRAM_USE_MALLOC=y,
        // esp-idf routes allocations larger than CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL (16 KB) to
        // PSRAM, so this 307 KB allocation lands there automatically. Guard it explicitly: if
        // PSRAM init failed or the threshold changes, catch it here instead of silently
        // corrupting internal SRAM. The ESP32-S3 external-RAM data window is
        // 0x3C00_0000..0x3E00_0000 (SOC_EXTRAM_DATA_LOW/HIGH); internal DRAM
        // (0x3FC8_8000..) lies ABOVE it, so the range must stop at 0x3E00_0000
        // or an internal-SRAM fallback would slip through.
        let fb_addr = framebuffer.as_ptr() as usize;
        assert!(
            (0x3C00_0000..0x3E00_0000).contains(&fb_addr),
            "framebuffer landed outside PSRAM (addr {:#010x}) — PSRAM routing failed; \
             raise CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL handling or use MALLOC_CAP_SPIRAM",
            fb_addr
        );

        let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
        slint::platform::set_platform(Box::new(EspPlatform {
            window: window.clone(),
        }))
        .expect("set_platform");
        // The window size is the LOGICAL landscape size (480x320): Slint lays the UI
        // out in this coordinate space, and `set_rendering_rotation(Rotate90)` (set in
        // `render_and_flush`) rotates the output into the 320x480 physical framebuffer.
        // (Verified against i-slint-renderer-software 1.16.1: `SoftwareRenderer::render`
        // derives the physical size from the window size and the rotation; the buffer
        // stride is the *physical* width = the window height when rotated 90°.)
        window.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));

        let ui = AppWindow::new().expect("AppWindow::new");

        // Allocate the two internal DMA-capable ping-pong bounce buffers once. A
        // plain Vec/Box may land in PSRAM (which SPI DMA cannot queue from), so
        // request internal RAM with DMA capability explicitly. heap_caps_malloc's
        // `caps` arg is u32 and the MALLOC_CAP_* bindings are already u32, so no
        // cast is needed (clippy flags one). The buffers live for the whole
        // program and are never freed.
        let bounce_len = PANEL_NATIVE_H_RES * FLUSH_STRIP_ROWS; // in pixels, per buffer
        let bounce_ptrs: [*mut Rgb565Pixel; 2] = [(); 2].map(|()| {
            let ptr = unsafe {
                sys::heap_caps_malloc(
                    bounce_len * core::mem::size_of::<Rgb565Pixel>(),
                    sys::MALLOC_CAP_DMA | sys::MALLOC_CAP_INTERNAL,
                ) as *mut Rgb565Pixel
            };
            assert!(
                !ptr.is_null(),
                "failed to alloc internal DMA bounce buffer ({} bytes)",
                bounce_len * core::mem::size_of::<Rgb565Pixel>()
            );
            ptr
        });

        let mut me = Self {
            window,
            ui,
            panel,
            framebuffer,
            bounce_ptrs,
            touch,
        };
        me.render_and_flush();
        me
    }

    /// Drive Slint's timers/animations, render the (rotated) landscape UI into the
    /// native-portrait RGB565 framebuffer, and push the frame to the panel.
    ///
    /// Software rotation: the AXS15231B's hardware rotation (swap_xy/MADCTL) is broken
    /// (see `init_panel_and_touch`), so the panel stays in its native 320x480 portrait
    /// scan. We render the 480x320 landscape UI rotated 90° into a 320x480 buffer and
    /// draw it 1:1. `set_rendering_rotation(Rotate90)` makes the software renderer do
    /// the transpose for us; with rotation active the pixel stride is the *physical*
    /// width (`PANEL_NATIVE_H_RES`, == the window height), per the Slint 1.16 render docs.
    ///
    /// Flush path: the framebuffer lives in PSRAM, and SPI DMA cannot queue a
    /// transaction whose source buffer is in PSRAM (`spi_device_queue_trans` rejects
    /// it -> `panel_io_spi_tx_color: spi transmit (queue) color failed`). So we push
    /// the frame in `FLUSH_STRIP_ROWS`-row horizontal strips, copying each strip into
    /// an internal `MALLOC_CAP_DMA` bounce buffer first, like the vendor test app
    /// (`test_draw_bitmap`).
    ///
    /// Strip N's color payload is QUEUED asynchronously: `panel_io_spi_tx_color`
    /// returns with the DMA still reading the bounce buffer, and in-flight color
    /// transactions are only drained at the start of the NEXT command
    /// (`spi_device_get_trans_result(..., portMAX_DELAY)` in the `send_cmd` path,
    /// i.e. inside strip N+1's `esp_lcd_panel_draw_bitmap` CASET). A single buffer
    /// would therefore be overwritten by the CPU while strip N's DMA may still be
    /// reading it. Two ping-pong buffers close that race: strip N+1 is staged in
    /// the OTHER buffer, and by the time strip N+2 reuses buffer (N % 2), strip N
    /// was drained during strip N+1's command phase. The same argument covers
    /// frame boundaries (the next frame's first strips reuse buffers whose last
    /// transactions were drained by the previous frame's later strips). We
    /// register no `on_color_trans_done` callback, so nothing else reads the
    /// buffers asynchronously.
    pub(crate) fn render_and_flush(&mut self) {
        slint::platform::update_timers_and_animations();
        let mut rendered = false;
        let fb = &mut self.framebuffer;
        self.window.draw_if_needed(|renderer| {
            // HARDWARE-TUNABLE: Rotate90 vs Rotate270 depends on the physical panel
            // mounting. If the image comes out upside-down (rotated 180°) on hardware,
            // flip this single line to `RenderingRotation::Rotate270`.
            // `set_rendering_rotation` takes `&self` (interior mutability), so calling
            // it here every frame is a cheap idempotent `Cell` write.
            renderer.set_rendering_rotation(RenderingRotation::Rotate90);
            // Stride = physical width = PANEL_NATIVE_H_RES (== window HEIGHT) because
            // the renderer is rotated 90°. The buffer holds PANEL_NATIVE_H_RES *
            // PANEL_NATIVE_V_RES pixels, which satisfies Slint's size requirement.
            renderer.render(fb, PANEL_NATIVE_H_RES);
            rendered = true;
        });
        if rendered {
            // framebuffer is native-portrait 320(w) x 480(h), row-major, rows contiguous.
            let w = PANEL_NATIVE_H_RES; // 320
            let h = PANEL_NATIVE_V_RES; // 480
            let mut y0 = 0usize;
            let mut strip = 0usize;
            while y0 < h {
                let rows = FLUSH_STRIP_ROWS.min(h - y0);
                let n = rows * w;
                // Ping-pong: alternate bounce buffers so the CPU never overwrites
                // the buffer a still-queued DMA transaction may be reading (see
                // the doc comment above for why one buffer is not enough).
                let bounce_ptr = self.bounce_ptrs[strip % 2];
                // SAFETY: bounce_ptr is a non-null internal DMA allocation of
                // PANEL_NATIVE_H_RES * FLUSH_STRIP_ROWS (>= n) Rgb565Pixels, owned
                // by `self` for the program lifetime. The DMA transaction that
                // last read this buffer (strip `strip - 2`) was drained during the
                // previous strip's draw_bitmap command phase, so the CPU is the
                // only accessor now.
                let bounce = unsafe { core::slice::from_raw_parts_mut(bounce_ptr, n) };
                // Byte-swap each RGB565 pixel into the bounce buffer: the AXS15231B
                // expects big-endian pixels (BSP_LCD_BIGENDIAN=1) but Slint's
                // Rgb565Pixel is native (little-endian) u16. Without this the dark
                // background renders purple and anti-aliased edges show color
                // artifacts. (CONFIRM ON HARDWARE: if colours are still wrong, this is
                // the line to revisit — invert_color/BGR are broken on this part.)
                for (dst, src) in bounce.iter_mut().zip(&self.framebuffer[y0 * w..y0 * w + n]) {
                    *dst = Rgb565Pixel(src.0.swap_bytes());
                }
                if let Err(e) = esp!(unsafe {
                    sys::esp_lcd_panel_draw_bitmap(
                        self.panel,
                        0,
                        y0 as i32,
                        w as i32,
                        (y0 + rows) as i32,
                        bounce_ptr as *const core::ffi::c_void,
                    )
                }) {
                    // The QSPI draw path addresses vertically via the panel's
                    // internal write pointer (CASET + RAMWR/RAMWRC, no RASET), so
                    // a failed strip desyncs the rest of this frame — abort the
                    // flush; the next render pushes a full fresh frame.
                    log::error!("esp_lcd_panel_draw_bitmap failed at row {y0}: {e}");
                    break;
                }
                y0 += rows;
                strip += 1;
            }
        }
    }

    /// Switch the UI to `screen` and push the new frame to the panel.
    fn show(&mut self, screen: AtmScreen) {
        self.ui.set_screen(screen);
        self.render_and_flush();
    }

    /// Show the config-portal setup instructions (AP name + portal URL).
    /// Called before the blocking `wifi::start_config_portal` so the operator
    /// is not left staring at a black screen while the portal runs.
    pub(crate) fn setup_screen(&mut self) {
        // The screen shows the AP name and WPA2 password the portal actually
        // broadcasts — this build has no other way for the operator to learn it.
        self.ui.set_ap_ssid(crate::wifi::AP_SSID.into());
        self.ui
            .set_ap_password(crate::wifi::ap_password().as_str().into());
        self.show(AtmScreen::Setup);
    }
}

/// Native panel geometry. The AXS15231B on the JC3248W535 is a 320(H) x 480(V)
/// portrait panel. `WIDTH`/`HEIGHT` above are the *landscape* logical size Slint
/// lays the UI out in; orientation is handled in software because the panel's
/// hardware `swap_xy`/MADCTL rotation is broken (esp-iot-solution#579,
/// lvgl_micropython#381).
///
/// These two constants are also the dimensions of the physical framebuffer: it is
/// allocated `PANEL_NATIVE_H_RES * PANEL_NATIVE_V_RES` (320x480) pixels and the
/// software renderer, rotated 90°, writes the landscape UI transposed into it (see
/// `render_and_flush`). `PANEL_NATIVE_H_RES` is the render pixel stride when rotated.
const PANEL_NATIVE_H_RES: usize = 320;
const PANEL_NATIVE_V_RES: usize = 480;
const PANEL_BITS_PER_PIXEL: u32 = 16; // RGB565 -> COLMOD 0x55, set by the driver.

/// Number of panel rows flushed per `esp_lcd_panel_draw_bitmap` call. The PSRAM
/// framebuffer cannot be handed to SPI DMA directly (`spi_device_queue_trans`
/// rejects a PSRAM source), so each frame is pushed in horizontal strips copied
/// through two ping-pong internal `MALLOC_CAP_DMA` bounce buffers (see
/// `render_and_flush` for why two). 480 / 30 == 16 even strips (no remainder).
/// Each bounce buffer = PANEL_NATIVE_H_RES * FLUSH_STRIP_ROWS = 320*30 =
/// 9600 px = 19200 B; both together match the 38400 B internal-SRAM footprint
/// the previous single 60-row buffer had.
const FLUSH_STRIP_ROWS: usize = 30;

/// Known-good 320x480 QSPI init command sequence for the AXS15231B, copied
/// verbatim from the vendor component's `test_apps` QSPI test case
/// (`test_esp_lcd_axs15231b.c`). The driver auto-sends SLPOUT/MADCTL/COLMOD
/// before running this list, so those are intentionally absent here.
///
/// CONFIRM ON HARDWARE: this is the manufacturer reference table for a generic
/// 320x480 AXS15231B; the exact JC3248W535 panel may want a slightly different
/// table. If the image is wrong (colours/gamma/scan), this is the first thing to
/// tune. Passing `init_cmds = null` instead would use the driver's built-in
/// default table, but that default ends with an "ALL PIXELS OFF" (0x22) command,
/// so a custom table is preferred.
///
/// Each `data` slice is a `&'static [u8]`; we take `.as_ptr()`/`.len()` at runtime
/// to build the `axs15231b_lcd_init_cmd_t` array. We cannot build that array as a
/// `static` directly because its `data: *const c_void` field is not `Send`/`Sync`
/// and raw pointers can't be formed in const context here, so we materialise it on
/// the stack inside the init fn. The driver does NOT copy the entries: it stores
/// the `init_cmds` pointer in `esp_lcd_new_panel_axs15231b` and dereferences it
/// later during `esp_lcd_panel_init`. Both calls happen inside `init_panel_and_touch`
/// while this array (and the `'static` data slices) are still alive, so the pointer
/// is valid for every read. (Do not split panel creation and `panel_init` across
/// functions without keeping this array alive until after `panel_init`.)
#[rustfmt::skip]
const INIT_CMDS: &[(i32, &[u8], u32)] = &[
    (0xBB, &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x5A, 0xA5], 0),
    (0xA0, &[0xC0, 0x10, 0x00, 0x02, 0x00, 0x00, 0x04, 0x3F, 0x20, 0x05, 0x3F, 0x3F, 0x00, 0x00, 0x00, 0x00, 0x00], 0),
    (0xA2, &[0x30, 0x3C, 0x24, 0x14, 0xD0, 0x20, 0xFF, 0xE0, 0x40, 0x19, 0x80, 0x80, 0x80, 0x20, 0xf9, 0x10, 0x02, 0xff, 0xff, 0xF0, 0x90, 0x01, 0x32, 0xA0, 0x91, 0xE0, 0x20, 0x7F, 0xFF, 0x00, 0x5A], 0),
    (0xD0, &[0xE0, 0x40, 0x51, 0x24, 0x08, 0x05, 0x10, 0x01, 0x20, 0x15, 0x42, 0xC2, 0x22, 0x22, 0xAA, 0x03, 0x10, 0x12, 0x60, 0x14, 0x1E, 0x51, 0x15, 0x00, 0x8A, 0x20, 0x00, 0x03, 0x3A, 0x12], 0),
    (0xA3, &[0xA0, 0x06, 0xAA, 0x00, 0x08, 0x02, 0x0A, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x55, 0x55], 0),
    (0xC1, &[0x31, 0x04, 0x02, 0x02, 0x71, 0x05, 0x24, 0x55, 0x02, 0x00, 0x41, 0x00, 0x53, 0xFF, 0xFF, 0xFF, 0x4F, 0x52, 0x00, 0x4F, 0x52, 0x00, 0x45, 0x3B, 0x0B, 0x02, 0x0d, 0x00, 0xFF, 0x40], 0),
    (0xC3, &[0x00, 0x00, 0x00, 0x50, 0x03, 0x00, 0x00, 0x00, 0x01, 0x80, 0x01], 0),
    (0xC4, &[0x00, 0x24, 0x33, 0x80, 0x00, 0xea, 0x64, 0x32, 0xC8, 0x64, 0xC8, 0x32, 0x90, 0x90, 0x11, 0x06, 0xDC, 0xFA, 0x00, 0x00, 0x80, 0xFE, 0x10, 0x10, 0x00, 0x0A, 0x0A, 0x44, 0x50], 0),
    (0xC5, &[0x18, 0x00, 0x00, 0x03, 0xFE, 0x3A, 0x4A, 0x20, 0x30, 0x10, 0x88, 0xDE, 0x0D, 0x08, 0x0F, 0x0F, 0x01, 0x3A, 0x4A, 0x20, 0x10, 0x10, 0x00], 0),
    (0xC6, &[0x05, 0x0A, 0x05, 0x0A, 0x00, 0xE0, 0x2E, 0x0B, 0x12, 0x22, 0x12, 0x22, 0x01, 0x03, 0x00, 0x3F, 0x6A, 0x18, 0xC8, 0x22], 0),
    (0xC7, &[0x50, 0x32, 0x28, 0x00, 0xa2, 0x80, 0x8f, 0x00, 0x80, 0xff, 0x07, 0x11, 0x9c, 0x67, 0xff, 0x24, 0x0c, 0x0d, 0x0e, 0x0f], 0),
    (0xC9, &[0x33, 0x44, 0x44, 0x01], 0),
    (0xCF, &[0x2C, 0x1E, 0x88, 0x58, 0x13, 0x18, 0x56, 0x18, 0x1E, 0x68, 0x88, 0x00, 0x65, 0x09, 0x22, 0xC4, 0x0C, 0x77, 0x22, 0x44, 0xAA, 0x55, 0x08, 0x08, 0x12, 0xA0, 0x08], 0),
    (0xD5, &[0x40, 0x8E, 0x8D, 0x01, 0x35, 0x04, 0x92, 0x74, 0x04, 0x92, 0x74, 0x04, 0x08, 0x6A, 0x04, 0x46, 0x03, 0x03, 0x03, 0x03, 0x82, 0x01, 0x03, 0x00, 0xE0, 0x51, 0xA1, 0x00, 0x00, 0x00], 0),
    (0xD6, &[0x10, 0x32, 0x54, 0x76, 0x98, 0xBA, 0xDC, 0xFE, 0x93, 0x00, 0x01, 0x83, 0x07, 0x07, 0x00, 0x07, 0x07, 0x00, 0x03, 0x03, 0x03, 0x03, 0x03, 0x03, 0x00, 0x84, 0x00, 0x20, 0x01, 0x00], 0),
    (0xD7, &[0x03, 0x01, 0x0b, 0x09, 0x0f, 0x0d, 0x1E, 0x1F, 0x18, 0x1d, 0x1f, 0x19, 0x40, 0x8E, 0x04, 0x00, 0x20, 0xA0, 0x1F], 0),
    (0xD8, &[0x02, 0x00, 0x0a, 0x08, 0x0e, 0x0c, 0x1E, 0x1F, 0x18, 0x1d, 0x1f, 0x19], 0),
    (0xD9, &[0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F], 0),
    (0xDD, &[0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F, 0x1F], 0),
    (0xDF, &[0x44, 0x73, 0x4B, 0x69, 0x00, 0x0A, 0x02, 0x90], 0),
    (0xE0, &[0x3B, 0x28, 0x10, 0x16, 0x0c, 0x06, 0x11, 0x28, 0x5c, 0x21, 0x0D, 0x35, 0x13, 0x2C, 0x33, 0x28, 0x0D], 0),
    (0xE1, &[0x37, 0x28, 0x10, 0x16, 0x0b, 0x06, 0x11, 0x28, 0x5C, 0x21, 0x0D, 0x35, 0x14, 0x2C, 0x33, 0x28, 0x0F], 0),
    (0xE2, &[0x3B, 0x07, 0x12, 0x18, 0x0E, 0x0D, 0x17, 0x35, 0x44, 0x32, 0x0C, 0x14, 0x14, 0x36, 0x3A, 0x2F, 0x0D], 0),
    (0xE3, &[0x37, 0x07, 0x12, 0x18, 0x0E, 0x0D, 0x17, 0x35, 0x44, 0x32, 0x0C, 0x14, 0x14, 0x36, 0x32, 0x2F, 0x0F], 0),
    (0xE4, &[0x3B, 0x07, 0x12, 0x18, 0x0E, 0x0D, 0x17, 0x39, 0x44, 0x2E, 0x0C, 0x14, 0x14, 0x36, 0x3A, 0x2F, 0x0D], 0),
    (0xE5, &[0x37, 0x07, 0x12, 0x18, 0x0E, 0x0D, 0x17, 0x39, 0x44, 0x2E, 0x0C, 0x14, 0x14, 0x36, 0x3A, 0x2F, 0x0F], 0),
    (0xA4, &[0x85, 0x85, 0x95, 0x82, 0xAF, 0xAA, 0xAA, 0x80, 0x10, 0x30, 0x40, 0x40, 0x20, 0xFF, 0x60, 0x30], 0),
    (0xA4, &[0x85, 0x85, 0x95, 0x85], 0),
    (0xBB, &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], 0),
    (0x13, &[], 0),
    (0x11, &[], 120),
    // DISPON — deliberate addition over the vendor test-app table, which never
    // turns the display on: SLPOUT alone leaves a cold-booted panel showing
    // black behind a lit backlight (observed on hardware 2026-08-02; the panel's
    // reset is tied to the board's EN net, so only a cold power-up reproduces
    // it). The component's own default table and Arduino_GFX's known-good
    // AXS15231B table both send 0x29 (+delay) at this position. Do NOT rely on
    // esp_lcd_panel_disp_on_off for this — see init step (d) below.
    (0x29, &[], 100),
    (0x2C, &[0x00, 0x00, 0x00, 0x00], 0),
];

/// Bring up the AXS15231B QSPI panel and its I2C touch controller and return both
/// `esp_lcd` handles. All FFI is against the real `esp-idf-sys` bindings for the
/// `espressif/esp_lcd_axs15231b` component.
///
/// The C config-builder macros (`AXS15231B_PANEL_BUS_QSPI_CONFIG`,
/// `AXS15231B_PANEL_IO_QSPI_CONFIG`, `ESP_LCD_TOUCH_IO_I2C_AXS15231B_CONFIG`) are
/// not emitted by bindgen, so the struct literals below inline their expansions.
///
/// # Safety
/// Calls ESP-IDF C FFI; must run once during startup before any draw, on a core
/// where the SPI/I2C peripherals are free. Panics (via `esp!`-style asserts) if any
/// driver call fails — there is no meaningful recovery during bring-up.
unsafe fn init_panel_and_touch() -> (sys::esp_lcd_panel_handle_t, sys::esp_lcd_touch_handle_t) {
    // --- (a) QSPI bus -----------------------------------------------------
    // AXS15231B_PANEL_BUS_QSPI_CONFIG(sclk, d0, d1, d2, d3, max_trans_sz).
    // data0..3 live in anonymous unions aliasing mosi/miso/quadwp/quadhd.
    let mut bus_config = sys::spi_bus_config_t {
        sclk_io_num: PIN_QSPI_CLK,
        // Max transfer = one flush strip in RGB565 (320*30*2 = 19200 B). We flush the
        // frame to draw_bitmap one FLUSH_STRIP_ROWS-row strip at a time (see
        // `render_and_flush`), so the bus only ever needs to carry a single strip; this
        // bounds the DMA-descriptor allocation to the strip size (esp_lcd chunks within
        // it). It also matches the internal DMA bounce buffer size.
        max_transfer_sz: (PANEL_NATIVE_H_RES
            * FLUSH_STRIP_ROWS
            * (PANEL_BITS_PER_PIXEL as usize / 8)) as core::ffi::c_int,
        ..Default::default()
    };
    bus_config.__bindgen_anon_1.data0_io_num = PIN_QSPI_D0;
    bus_config.__bindgen_anon_2.data1_io_num = PIN_QSPI_D1;
    bus_config.__bindgen_anon_3.data2_io_num = PIN_QSPI_D2;
    bus_config.__bindgen_anon_4.data3_io_num = PIN_QSPI_D3;
    esp!(sys::spi_bus_initialize(
        LCD_SPI_HOST,
        &bus_config,
        sys::spi_common_dma_t_SPI_DMA_CH_AUTO,
    ))
    .expect("spi_bus_initialize (QSPI panel bus)");

    // --- (b) panel IO (QSPI) ----------------------------------------------
    // AXS15231B_PANEL_IO_QSPI_CONFIG(cs, cb, cb_ctx) expansion: dc=-1, mode 3,
    // 40 MHz, cmd_bits=32, param_bits=8, flags.quad_mode=true.
    let mut io_config = sys::esp_lcd_panel_io_spi_config_t {
        cs_gpio_num: PIN_QSPI_CS,
        dc_gpio_num: -1,
        spi_mode: 3,
        pclk_hz: 40 * 1000 * 1000,
        trans_queue_depth: 10,
        on_color_trans_done: None,
        user_ctx: core::ptr::null_mut(),
        lcd_cmd_bits: 32,
        lcd_param_bits: 8,
        cs_ena_pretrans: 0,
        cs_ena_posttrans: 0,
        flags: Default::default(),
    };
    io_config.flags.set_quad_mode(1);

    let mut io_handle: sys::esp_lcd_panel_io_handle_t = core::ptr::null_mut();
    esp!(sys::esp_lcd_new_panel_io_spi(
        LCD_SPI_HOST as sys::esp_lcd_spi_bus_handle_t,
        &io_config,
        &mut io_handle,
    ))
    .expect("esp_lcd_new_panel_io_spi (QSPI panel IO)");

    // --- (c) AXS15231B panel ----------------------------------------------
    // Materialise the init-command array on the stack. `esp_lcd_new_panel_axs15231b`
    // only STORES this `init_cmds` pointer; the driver actually reads it later, in
    // `esp_lcd_panel_init` (called below at step (d)). Both calls are in this fn, so
    // this array and the `'static` `INIT_CMDS` data slices stay alive across every read.
    let init_cmds: Vec<sys::axs15231b_lcd_init_cmd_t> = INIT_CMDS
        .iter()
        .map(|&(cmd, data, delay_ms)| sys::axs15231b_lcd_init_cmd_t {
            cmd,
            data: data.as_ptr() as *const core::ffi::c_void,
            data_bytes: data.len(),
            delay_ms,
        })
        .collect();

    let mut vendor_config = sys::axs15231b_vendor_config_t {
        init_cmds: init_cmds.as_ptr(),
        init_cmds_size: init_cmds.len() as u16,
        ..Default::default()
    };
    vendor_config.flags.set_use_qspi_interface(1);

    let mut panel_config = sys::esp_lcd_panel_dev_config_t {
        reset_gpio_num: PIN_RST,
        bits_per_pixel: PANEL_BITS_PER_PIXEL,
        vendor_config: &mut vendor_config as *mut _ as *mut core::ffi::c_void,
        ..Default::default()
    };
    // RGB element order (not BGR). The JC3248W535 BSPs report RGB + big-endian;
    // byte order is handled at flush time, not here. CONFIRM ON HARDWARE.
    panel_config.__bindgen_anon_1.rgb_ele_order =
        sys::lcd_rgb_element_order_t_LCD_RGB_ELEMENT_ORDER_RGB;
    // Reset is active-low on this panel (and unused since PIN_RST = -1).
    panel_config.flags.set_reset_active_high(0);

    let mut panel_handle: sys::esp_lcd_panel_handle_t = core::ptr::null_mut();
    esp!(sys::esp_lcd_new_panel_axs15231b(
        io_handle,
        &panel_config,
        &mut panel_handle,
    ))
    .expect("esp_lcd_new_panel_axs15231b");

    // --- (d) reset / init / display on ------------------------------------
    // No HW reset pin -> esp_lcd_panel_reset issues a SW reset + 120 ms wait.
    esp!(sys::esp_lcd_panel_reset(panel_handle)).expect("esp_lcd_panel_reset");
    esp!(sys::esp_lcd_panel_init(panel_handle)).expect("esp_lcd_panel_init");
    // Display-on comes from the 0x29 entry in INIT_CMDS, NOT from
    // esp_lcd_panel_disp_on_off: the component's QSPI/SPI panel (v2.1.0)
    // registers its deprecated `disp_off(bool off)` callback as `disp_on_off`,
    // so `disp_on_off(panel, true)` actually transmits DISPOFF (0x28) — calling
    // it here would turn the panel right back off after init. (The component's
    // MIPI sibling implements the callback with correct polarity; the QSPI one
    // is inverted. This left the panel black-with-backlight on cold boot.)

    // ORIENTATION: deliberately NOT calling esp_lcd_panel_swap_xy/mirror — they are
    // documented broken on the AXS15231B (esp-iot-solution#579, lvgl_micropython#381):
    // the MADCTL MV/MX/MY bits do not rotate the framebuffer scan, so landscape must
    // be produced in software. The panel stays in its native 320x480 portrait scan.
    //
    // Software rotation is now implemented in `render_and_flush`: Slint's software
    // renderer is set to `RenderingRotation::Rotate90`, which transposes the 480x320
    // landscape UI into the 320x480 native-portrait framebuffer. (Flip to `Rotate270`
    // there if it's upside-down.)
    //
    // FLUSH PATH: the framebuffer lives in PSRAM, which SPI DMA cannot queue from
    // (`spi_device_queue_trans` rejects a PSRAM source -> "spi transmit (queue) color
    // failed"). So `render_and_flush` pushes the frame in FLUSH_STRIP_ROWS-row strips,
    // each copied through one of two ping-pong internal `MALLOC_CAP_DMA` bounce
    // buffers first (the color transfer is queued asynchronously — see
    // `render_and_flush`). `max_transfer_sz` above is sized to one strip accordingly.
    //
    // CONFIRM ON HARDWARE — byte order / tearing:
    //  * Byte order: pixels ARE byte-swapped to big-endian RGB565
    //    (BSP_LCD_BIGENDIAN=1) at flush time in `render_and_flush` (without the
    //    swap the dark background renders purple); if colours still look wrong,
    //    that swap is the place to revisit rather than toggling BGR/inversion
    //    (invert_color is also broken on this part).
    //  * Tearing: drawing the whole frame each flush avoids the *garbled* output. To
    //    also avoid *tearing*, gate each flush on the panel TE line (GPIO38, neg-edge);
    //    this driver does not manage TE. Not wired up here — see PIN note below.

    // --- (e) I2C touch (AXS15231B, same chip, separate I2C bus) ------------
    // Bring up the legacy I2C master driver on I2C_NUM_0, matching the vendor
    // test app (it casts the port number to esp_lcd_i2c_bus_handle_t and uses
    // esp_lcd_new_panel_io_i2c_v1, scl_speed_hz left 0 for the legacy path).
    let i2c_conf = sys::i2c_config_t {
        mode: sys::i2c_mode_t_I2C_MODE_MASTER,
        sda_io_num: TOUCH_I2C_SDA,
        scl_io_num: TOUCH_I2C_SCL,
        sda_pullup_en: true,
        scl_pullup_en: true,
        __bindgen_anon_1: sys::i2c_config_t__bindgen_ty_1 {
            master: sys::i2c_config_t__bindgen_ty_1__bindgen_ty_1 {
                clk_speed: TOUCH_I2C_HZ,
            },
        },
        ..Default::default()
    };
    esp!(sys::i2c_param_config(
        TOUCH_I2C_PORT as sys::i2c_port_t,
        &i2c_conf
    ))
    .expect("i2c_param_config (touch)");
    esp!(sys::i2c_driver_install(
        TOUCH_I2C_PORT as sys::i2c_port_t,
        sys::i2c_mode_t_I2C_MODE_MASTER,
        0,
        0,
        0,
    ))
    .expect("i2c_driver_install (touch)");

    // ESP_LCD_TOUCH_IO_I2C_AXS15231B_CONFIG() expansion: addr 0x3B,
    // control_phase_bytes=1, dc_bit_offset=0, lcd_cmd_bits=8,
    // flags.disable_control_phase=1. scl_speed_hz=0 -> legacy v1 driver.
    let mut tp_io_config = sys::esp_lcd_panel_io_i2c_config_t {
        dev_addr: TOUCH_I2C_ADDR,
        on_color_trans_done: None,
        user_ctx: core::ptr::null_mut(),
        control_phase_bytes: 1,
        dc_bit_offset: 0,
        lcd_cmd_bits: 8,
        lcd_param_bits: 0,
        flags: Default::default(),
        scl_speed_hz: 0,
    };
    tp_io_config.flags.set_disable_control_phase(1);

    let mut tp_io_handle: sys::esp_lcd_panel_io_handle_t = core::ptr::null_mut();
    esp!(sys::esp_lcd_new_panel_io_i2c_v1(
        TOUCH_I2C_PORT as sys::esp_lcd_i2c_bus_handle_t,
        &tp_io_config,
        &mut tp_io_handle,
    ))
    .expect("esp_lcd_new_panel_io_i2c_v1 (touch IO)");

    // Touch coordinate space is left in the panel's NATIVE portrait resolution
    // (x_max=320, y_max=480) with swap/mirror = 0; the esp_lcd_touch read path
    // reports coordinates in this portrait frame. The display is software-rotated
    // 90° (landscape UI -> portrait buffer), so once an interactive, pointer-event
    // UI is added, touch coordinates will need the SAME 90° rotation to map portrait
    // touch points into the logical 480x320 landscape UI space. That is NOT needed
    // now: the current UI is tap-only (any touch advances the state machine), so the
    // raw portrait coordinates are never interpreted.
    // CONFIRM ON HARDWARE: x_max/y_max and any swap/mirror needed for the
    // physical mounting of this specific board.
    let mut tp_config = sys::esp_lcd_touch_config_t {
        x_max: PANEL_NATIVE_H_RES as u16,
        y_max: PANEL_NATIVE_V_RES as u16,
        rst_gpio_num: TOUCH_RST,
        int_gpio_num: TOUCH_INT,
        ..Default::default()
    };
    tp_config.levels.set_reset(0);
    tp_config.levels.set_interrupt(0);
    tp_config.flags.set_swap_xy(0);
    tp_config.flags.set_mirror_x(0);
    tp_config.flags.set_mirror_y(0);

    let mut touch_handle: sys::esp_lcd_touch_handle_t = core::ptr::null_mut();
    esp!(sys::esp_lcd_touch_new_i2c_axs15231b(
        tp_io_handle,
        &tp_config,
        &mut touch_handle,
    ))
    .expect("esp_lcd_touch_new_i2c_axs15231b");

    (panel_handle, touch_handle)
}

impl AtmDisplay<NoSpi, Delay> for Jc3248Display {
    fn home_screen(
        &mut self,
        _spi: &mut NoSpi,
        _delay: &mut Delay,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.show(AtmScreen::Home);
        Ok(())
    }

    fn show_inserted_amount(
        &mut self,
        _spi: &mut NoSpi,
        _delay: &mut Delay,
        amount_string: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.ui.set_amount_text(amount_string.into());
        self.show(AtmScreen::Amount);
        Ok(())
    }

    fn show_qr(
        &mut self,
        _spi: &mut NoSpi,
        _delay: &mut Delay,
        qr_content: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let matrix =
            generate_qrcode(qr_content).map_err(|e| format!("Failed to generate QR code: {e}"))?;

        // Expand the matrix to its final on-screen size HERE, then draw it 1:1.
        // Slint's software renderer must never be asked to upscale the code: it
        // steps through the source with a 1/256 fixed-point increment that is
        // truncated, not rounded, so the sampling position lags further with
        // every pixel and the right-hand module columns get eaten. See
        // `util::qr_scaled_gray8` for the full mechanism and measurements.
        const QR_BUDGET_PX: usize = 205;
        let scale = qr_module_scale(matrix.len(), QR_BUDGET_PX);
        let (side, gray) = qr_scaled_gray8(&matrix, scale);

        let mut buf = SharedPixelBuffer::<Rgb8Pixel>::new(side as u32, side as u32);
        for (px, &v) in buf.make_mut_slice().iter_mut().zip(gray.iter()) {
            *px = Rgb8Pixel { r: v, g: v, b: v };
        }
        self.ui.set_qr_image(slint::Image::from_rgb8(buf));
        // Must equal the image's pixel size exactly — any mismatch puts Slint's
        // scaler back in the path and brings the truncation back with it.
        self.ui.set_qr_px(side as f32);

        self.show(AtmScreen::Qr);
        Ok(())
    }

    fn show_message(
        &mut self,
        _spi: &mut NoSpi,
        _delay: &mut Delay,
        title: &str,
        body: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.ui.set_msg_title(title.into());
        self.ui.set_msg_body(body.into());
        self.show(AtmScreen::Message);
        Ok(())
    }

    fn clean(
        &mut self,
        _spi: &mut NoSpi,
        _delay: &mut Delay,
    ) -> Result<(), Box<dyn std::error::Error>> {
        // No e-ink refresh on this panel: just return to the Home screen.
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
        // Note: items.halving_countdown, items.difficulty_adjustment, and
        // items.mempool_size have no widget in atm.slint and are intentionally not
        // shown on the touchscreen (no screen space); add tiles + properties to wire them.

        // Mirror `rendering.rs::orangeclock_rows` formatting so the touchscreen
        // text matches the e-paper. Disabled or unavailable items render blank.
        let price = currency.price_from(data);

        let oc_price = if items.price {
            price.map(format_thousands).unwrap_or_default()
        } else {
            String::new()
        };

        let oc_block = if items.block_height {
            data.block_height.map(format_thousands).unwrap_or_default()
        } else {
            String::new()
        };

        let oc_fees = if items.fees {
            match (data.fee_fastest, data.fee_half_hour, data.fee_hour) {
                (Some(h), Some(m), Some(l)) => format_fees(h, m, l),
                _ => String::new(),
            }
        } else {
            String::new()
        };

        let oc_moscow = if items.moscow_time {
            price
                .map(|p| format_thousands(mempool::moscow_time(p)))
                .unwrap_or_default()
        } else {
            String::new()
        };

        // Nothing renderable: the panel only has widgets for price, block, fees
        // and Moscow Time, so an operator who enabled only halving/difficulty/
        // mempool would otherwise stare at a Bitcoin logo above three empty
        // cards. Show the ATM home screen instead of a broken-looking clock.
        if oc_price.is_empty() && oc_block.is_empty() && oc_fees.is_empty() && oc_moscow.is_empty()
        {
            log::warn!(
                "OrangeClock: none of the configured items can be shown on this panel \
                 (halving countdown, difficulty adjustment and mempool size have no \
                 touchscreen widget); showing the home screen"
            );
            self.show(AtmScreen::Home);
            return Ok(());
        }

        self.ui.set_oc_price(oc_price.as_str().into());
        self.ui.set_oc_block(oc_block.as_str().into());
        self.ui.set_oc_fees(oc_fees.as_str().into());
        self.ui.set_oc_moscow(oc_moscow.as_str().into());
        self.show(AtmScreen::Orangeclock);
        Ok(())
    }
}
