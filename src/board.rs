use esp_idf_hal::gpio::*;

/// Coin-acceptor enable (MOSFET gate), LOW = accept / HIGH = reject.
///
/// Every board a given binary can be configured for uses the same pin, which
/// matters: the MOSFET module floats OFF = ACCEPTING, so the slot is open from
/// power-on until firmware drives this line. Because the pin does not depend on
/// the stored board type, `main` can drive it to the safe REJECT state as its
/// very first hardware action — before the BOOT-button dwell, before NVS, and
/// before the (unbounded) config portal. `BoardPins` reuses the constant so the
/// two can never drift apart.
#[cfg(not(feature = "jc3248"))]
pub const MOSFET_GPIO: u8 = 16;
#[cfg(feature = "jc3248")]
pub const MOSFET_GPIO: u8 = 17;

/// Button LED on the `Generic`/`Waveshare` boards. Same "known before the board
/// type is" property as `MOSFET_GPIO`, so the config portal can signal "not in
/// service" on a build that has not initialised its display yet. The JC3248 has
/// no button LED and uses a filler pin below.
pub const BUTTON_LED_GPIO: u8 = 21;

// The JC3248 build hardcodes `BoardType::Jc3248` and only consumes the `coin`/
// `mosfet` pins (touch replaces the button; QSPI/backlight live in the vendor
// driver). The `Generic`/`Waveshare` variants and the SPI/button/e-ink pin
// fields are therefore dead in that build but live in the classic e-paper
// build — allow dead_code so neither build warns.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BoardType {
    Generic,
    Waveshare,
    #[cfg(feature = "jc3248")]
    Jc3248,
}

impl BoardType {
    // Only called by the classic e-paper build; the jc3248 binary hardcodes
    // `BoardType::Jc3248` instead of reading NVS, so the portal's "JC3248W535C"
    // board string (like any unknown string) maps to Generic here — which
    // prevents the classic firmware from ever assigning JC3248 filler pins.
    #[cfg(not(feature = "jc3248"))]
    pub fn from_str(s: &str) -> Self {
        match s {
            "Waveshare" => BoardType::Waveshare,
            _ => BoardType::Generic,
        }
    }
}

#[allow(dead_code)] // SPI/button fields unused on the jc3248 build
pub struct BoardPins<'a> {
    pub coin: AnyIOPin<'a>,
    // No `mosfet` field on purpose: `main` drives `MOSFET_GPIO` before the board
    // type is known and keeps that one driver for the life of the process.
    // Handing out a second `AnyIOPin` for the same line invites a second
    // `PinDriver`, whose `Drop` would release the pin to Hi-Z = ACCEPTING.
    pub button: AnyIOPin<'a>,
    pub button_led: AnyIOPin<'a>,
    // SPI Pins
    pub sclk: AnyIOPin<'a>,
    pub mosi: AnyIOPin<'a>,
    pub cs: AnyIOPin<'a>,
    // E-Ink Control
    pub dc: AnyIOPin<'a>,
    pub rst: AnyIOPin<'a>,
    pub busy: AnyIOPin<'a>,
}

impl BoardPins<'_> {
    pub fn new(board: BoardType) -> Result<Self, String> {
        // Using unsafe to create AnyIOPin from IDs.
        // This avoids moving Peripherals and allows dynamic selection.

        match board {
            BoardType::Generic => Ok(BoardPins {
                coin: unsafe { AnyIOPin::steal(17) },
                button: unsafe { AnyIOPin::steal(32) },
                button_led: unsafe { AnyIOPin::steal(BUTTON_LED_GPIO) },
                sclk: unsafe { AnyIOPin::steal(18) },
                mosi: unsafe { AnyIOPin::steal(23) },
                cs: unsafe { AnyIOPin::steal(26) },
                dc: unsafe { AnyIOPin::steal(25) },
                rst: unsafe { AnyIOPin::steal(33) },
                busy: unsafe { AnyIOPin::steal(27) },
            }),
            BoardType::Waveshare => Ok(BoardPins {
                // Coin/Mosfet/Btn same as Generic for now
                coin: unsafe { AnyIOPin::steal(17) },
                button: unsafe { AnyIOPin::steal(32) },
                button_led: unsafe { AnyIOPin::steal(BUTTON_LED_GPIO) },
                // Waveshare SPI/Control
                sclk: unsafe { AnyIOPin::steal(13) },
                mosi: unsafe { AnyIOPin::steal(14) },
                cs: unsafe { AnyIOPin::steal(15) },
                dc: unsafe { AnyIOPin::steal(27) },
                rst: unsafe { AnyIOPin::steal(26) },
                busy: unsafe { AnyIOPin::steal(25) },
            }),
            #[cfg(feature = "jc3248")]
            BoardType::Jc3248 => Ok(BoardPins {
                // GPIO17/GPIO18 are broken out on BOTH 4-pin side connectors (P3 =
                // 1.25mm pitch, P4 = 1.0mm; per-pin silkscreen reads GND / 3V3 /
                // IO17 / IO18) with no on-board pulls or consumers — verified against
                // the Guition V1.0 schematic, the ZapBox project (same board) and
                // F1ATB's board photos. The 8-pin P2 connector breaks out 8 more
                // (IO5/6/7/9/14/15/16/46), each with a caveat (IO5 battery divider,
                // IO46 strapping, 14/15/16 ADC2-under-WiFi) — not needed here.
                // Wiring caution: P1 (also a 1.25mm 4-pin, near USB-C) carries
                // +5V/TX/RX/GND — a 1.25mm harness physically fits it; don't misplug.
                //   coin   = GPIO18  (open-collector pulse in; ISR uses internal pull-up)
                //   mosfet = GPIO17  (acceptor-enable out; LOW = accept)
                coin: unsafe { AnyIOPin::steal(18) },
                // The fields below are UNUSED on the JC3248 (touch replaces the button;
                // the QSPI/touch/backlight pins live in jc3248.rs). They are never
                // wrapped in a PinDriver — only present so the struct constructs — so
                // their values have no hardware effect and the overlap with on-board
                // functions (e.g. the SD slot on 10-13) is irrelevant. Kept off the
                // display/touch/backlight pins for clarity.
                button: unsafe { AnyIOPin::steal(10) },
                button_led: unsafe { AnyIOPin::steal(11) },
                sclk: unsafe { AnyIOPin::steal(12) },
                mosi: unsafe { AnyIOPin::steal(13) },
                cs: unsafe { AnyIOPin::steal(14) },
                dc: unsafe { AnyIOPin::steal(2) },
                rst: unsafe { AnyIOPin::steal(3) },
                busy: unsafe { AnyIOPin::steal(9) },
            }),
        }
    }
}
