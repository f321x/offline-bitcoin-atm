use embedded_graphics::{
    image::{Image, ImageRaw},
    mono_font::{ascii::*, MonoTextStyle},
    prelude::*,
    text::Text,
};
use epd_waveshare::{epd2in7b::*, prelude::*};

use super::rendering::{draw_message, draw_orangeclock_layout, draw_qr_screen, orangeclock_rows};
use super::{AtmDisplay, BITCOIN_LOGO_64X64};
use crate::mempool::{DisplayItems, MempoolData, PriceCurrency};
use crate::orangeclock_icons::IconSize;
use crate::util::generate_qrcode;

/// Blank chromatic (red) buffer for Epd2in7b tri-color display (176*264/8 = 5808 bytes).
/// All 0xFF = no red pixels. Stored as a static to avoid repeated 5.7KB stack allocations.
static CHROMATIC_BLANK: [u8; 176 * 264 / 8] = [0xFFu8; 176 * 264 / 8];

pub struct Display2in7Wrapper<SPI, BUSY, DC, RST, DELAY> {
    pub(crate) epd: Epd2in7b<SPI, BUSY, DC, RST, DELAY>,
    pub(crate) rotation: DisplayRotation,
}

impl<SPI, BUSY, DC, RST, DELAY> AtmDisplay<SPI, DELAY>
    for Display2in7Wrapper<SPI, BUSY, DC, RST, DELAY>
where
    SPI: embedded_hal::spi::SpiDevice,
    DELAY: embedded_hal::delay::DelayNs,
    BUSY: embedded_hal::digital::InputPin,
    DC: embedded_hal::digital::OutputPin,
    RST: embedded_hal::digital::OutputPin,
{
    fn home_screen(
        &mut self,
        spi: &mut SPI,
        delay: &mut DELAY,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.epd
            .wake_up(spi, delay)
            .map_err(|_| "Failed to wake up display")?;
        // Epd2in7b resolution 176 x 264
        let mut display_buffer = Display2in7b::default();
        display_buffer.set_rotation(self.rotation);
        display_buffer
            .clear(Color::White)
            .map_err(|_| "Failed to clear buffer")?;

        let large_style = MonoTextStyle::new(&FONT_10X20, Color::Black);
        let small_style = MonoTextStyle::new(&FONT_6X10, Color::Black);

        Text::new(
            "Insert Euro coins\n on the right ->\n to start ATM",
            Point::new(11, 20),
            large_style,
        )
        .draw(&mut display_buffer)?;

        // Anchor the logo to the real canvas: at rotation 0/180 the panel is
        // 176px wide and the old hardcoded x = 195 put it entirely off-screen,
        // where set_pixel discards it silently.
        let logo_raw: ImageRaw<Color> = ImageRaw::new(&BITCOIN_LOGO_64X64, 64);
        let logo_x = (display_buffer.bounding_box().size.width as i32 - 64 - 5).max(0);
        Image::new(&logo_raw, Point::new(logo_x, 56)).draw(&mut display_buffer)?;

        Text::new("Prepare Lightning enabled Bitcoin\n  wallet before starting!\n  Accepted coins: whichever the coin\n  acceptor has been programmed for", Point::new(12, 140), small_style)
            .draw(&mut display_buffer)?;

        self.epd
            .update_color_frame(spi, delay, display_buffer.buffer(), &CHROMATIC_BLANK)
            .map_err(|_| "Failed to update color frame")?;
        self.epd
            .display_frame(spi, delay)
            .map_err(|_| "Failed to display frame")?;
        self.epd
            .sleep(spi, delay)
            .map_err(|_| "Failed to sleep display")?;
        Ok(())
    }

    fn show_inserted_amount(
        &mut self,
        spi: &mut SPI,
        delay: &mut DELAY,
        amount_string: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.epd
            .wake_up(spi, delay)
            .map_err(|_| "Failed to wake up display")?;
        let mut display_buffer = Display2in7b::default();
        display_buffer.set_rotation(self.rotation);
        display_buffer
            .clear(Color::White)
            .map_err(|_| "Failed to clear buffer")?;

        let large_style = MonoTextStyle::new(&FONT_10X20, Color::Black);

        // y is the BASELINE: FONT_10X20's ascent is 15.
        Text::new("Inserted amount:", Point::new(11, 16), large_style).draw(&mut display_buffer)?;
        Text::new(amount_string, Point::new(20, 75), large_style).draw(&mut display_buffer)?;
        Text::new(
            "Press button\n once finished.",
            Point::new(11, 135),
            large_style,
        )
        .draw(&mut display_buffer)?;

        self.epd
            .update_color_frame(spi, delay, display_buffer.buffer(), &CHROMATIC_BLANK)
            .map_err(|_| "Failed to update color frame")?;
        self.epd
            .display_frame(spi, delay)
            .map_err(|_| "Failed to display frame")?;
        self.epd
            .sleep(spi, delay)
            .map_err(|_| "Failed to sleep display")?;
        Ok(())
    }

    fn show_qr(
        &mut self,
        spi: &mut SPI,
        delay: &mut DELAY,
        qr_content: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.epd
            .wake_up(spi, delay)
            .map_err(|_| "Failed to wake up display")?;
        // Epd2in7b resolution 176x264, rotated to 264x176
        let mut display_buffer = Display2in7b::default();
        display_buffer.set_rotation(self.rotation);
        display_buffer
            .clear(Color::White)
            .map_err(|_| "Failed to clear buffer")?;

        let matrix = generate_qrcode(qr_content).map_err(|_| "Failed to generate QR code")?;
        draw_qr_screen(
            &mut display_buffer,
            &matrix,
            "Scan QR code",
            "Reset - press button",
            &FONT_6X10,
            &FONT_6X10,
        )?;

        self.epd
            .update_color_frame(spi, delay, display_buffer.buffer(), &CHROMATIC_BLANK)
            .map_err(|_| "Failed to update color frame")?;
        self.epd
            .display_frame(spi, delay)
            .map_err(|_| "Failed to display frame")?;
        self.epd
            .sleep(spi, delay)
            .map_err(|_| "Failed to sleep display")?;
        Ok(())
    }

    fn show_message(
        &mut self,
        spi: &mut SPI,
        delay: &mut DELAY,
        title: &str,
        body: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.epd
            .wake_up(spi, delay)
            .map_err(|_| "Failed to wake up display")?;
        let mut display_buffer = Display2in7b::default();
        display_buffer.set_rotation(self.rotation);
        display_buffer
            .clear(Color::White)
            .map_err(|_| "Failed to clear buffer")?;

        draw_message(&mut display_buffer, title, body, &FONT_10X20, &FONT_6X10)?;

        self.epd
            .update_color_frame(spi, delay, display_buffer.buffer(), &CHROMATIC_BLANK)
            .map_err(|_| "Failed to update color frame")?;
        self.epd
            .display_frame(spi, delay)
            .map_err(|_| "Failed to display frame")?;
        self.epd
            .sleep(spi, delay)
            .map_err(|_| "Failed to sleep display")?;
        Ok(())
    }

    fn clean(
        &mut self,
        spi: &mut SPI,
        delay: &mut DELAY,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.epd
            .wake_up(spi, delay)
            .map_err(|_| "Failed to wake up display")?;
        // Push an all-white frame through update_color_frame rather than calling
        // clear_frame. Epd2in7b inverts every byte in send_buffer_helper (which
        // update_frame/update_color_frame use) while clear_frame writes the raw
        // 0xFF straight out — it is a copy of the B/W driver's version and the
        // only path in this driver that skips the inversion. The two therefore
        // put exact bit-complements on the wire for the same nominal image, so
        // the anti-ghosting "clean" flashed the panel solid black+red for 10s
        // every 12h (and 30s on the operator gesture) instead of white.
        let mut blank = Display2in7b::default();
        blank.set_rotation(self.rotation);
        blank
            .clear(Color::White)
            .map_err(|_| "Failed to clear buffer")?;
        self.epd
            .update_color_frame(spi, delay, blank.buffer(), &CHROMATIC_BLANK)
            .map_err(|_| "Failed to update color frame")?;
        self.epd
            .display_frame(spi, delay)
            .map_err(|_| "Failed to display frame")?;
        self.epd
            .sleep(spi, delay)
            .map_err(|_| "Failed to sleep display")?;
        Ok(())
    }

    fn show_orangeclock(
        &mut self,
        spi: &mut SPI,
        delay: &mut DELAY,
        data: &MempoolData,
        items: &DisplayItems,
        currency: &PriceCurrency,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.epd
            .wake_up(spi, delay)
            .map_err(|_| "Failed to wake up display")?;
        let mut display_buffer = Display2in7b::default();
        display_buffer.set_rotation(self.rotation);
        display_buffer
            .clear(Color::White)
            .map_err(|_| "Failed to clear buffer")?;

        let rows = orangeclock_rows(data, items, currency);
        draw_orangeclock_layout(&mut display_buffer, &rows, IconSize::Large, &FONT_10X20, 4)?;

        self.epd
            .update_color_frame(spi, delay, display_buffer.buffer(), &CHROMATIC_BLANK)
            .map_err(|_| "Failed to update color frame")?;
        self.epd
            .display_frame(spi, delay)
            .map_err(|_| "Failed to display frame")?;
        self.epd
            .sleep(spi, delay)
            .map_err(|_| "Failed to sleep display")?;
        Ok(())
    }
}
