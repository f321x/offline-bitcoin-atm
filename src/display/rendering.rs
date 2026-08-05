// Drawing helpers (QR, OrangeClock layout) for the e-paper display wrappers.
// The whole module is gated to the classic e-paper build at its declaration in
// `super` (the jc3248 touchscreen renders via Slint and shares only the
// `crate::util::format_*` string helpers).
use embedded_graphics::{
    geometry::Size,
    image::{Image, ImageRaw},
    mono_font::{MonoFont, MonoTextStyle},
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
};
use epd_waveshare::prelude::*;

use crate::mempool::{self, DisplayItems, MempoolData, PriceCurrency};
use crate::orangeclock_icons::{self, IconSize, OrangeClockItem};
use crate::util::{format_fees, format_thousands, wrap_text};

/// Draw a plain-text notice: bold title, then word-wrapped body text.
///
/// Extents come from the buffer's own `bounding_box()` rather than literals, so
/// the layout follows the configured rotation instead of assuming landscape.
/// Both blocks are wrapped to the real canvas width and truncated at the bottom
/// edge: `set_pixel` drops out-of-range coordinates and the `DrawTarget` error
/// is `Infallible`, so an over-long fault message would not fail — it would
/// render as a blank screen, which is the one outcome a fault screen must never
/// produce. Text is positioned by baseline (`Baseline::Alphabetic`), hence the
/// initial `+ font.baseline`.
pub(super) fn draw_message<D: DrawTarget<Color = Color>>(
    display: &mut D,
    title: &str,
    body: &str,
    title_font: &MonoFont<'_>,
    body_font: &MonoFont<'_>,
) -> Result<(), D::Error> {
    let bounds = display.bounding_box();
    let width = bounds.size.width as i32;
    let height = bounds.size.height as i32;

    let title_style = MonoTextStyle::new(title_font, Color::Black);
    let body_style = MonoTextStyle::new(body_font, Color::Black);

    let margin = 4i32;
    let usable = (width - 2 * margin).max(1);
    let title_cols = (usable / title_font.character_size.width.max(1) as i32).max(1) as usize;
    let body_cols = (usable / body_font.character_size.width.max(1) as i32).max(1) as usize;
    let title_step = title_font.character_size.height as i32 + 2;
    let body_step = body_font.character_size.height as i32 + 1;

    let mut y = margin + title_font.baseline as i32;
    for line in wrap_text(title, title_cols) {
        if y > height - margin {
            return Ok(());
        }
        Text::new(&line, Point::new(margin, y), title_style).draw(display)?;
        y += title_step;
    }

    y += body_step;
    for line in wrap_text(body, body_cols) {
        if y > height - margin {
            return Ok(());
        }
        Text::new(&line, Point::new(margin, y), body_style).draw(display)?;
        y += body_step;
    }
    Ok(())
}

fn draw_qr<D: DrawTarget<Color = Color>>(
    display: &mut D,
    matrix: &[Vec<bool>],
    start_x: i32,
    start_y: i32,
    module_size: i32,
) -> Result<(), D::Error> {
    let black_style = PrimitiveStyle::with_fill(Color::Black);
    let white_style = PrimitiveStyle::with_fill(Color::White);
    for (y, row) in matrix.iter().enumerate() {
        for (x, &dark) in row.iter().enumerate() {
            let style = if dark { &black_style } else { &white_style };
            Rectangle::new(
                Point::new(
                    start_x + x as i32 * module_size,
                    start_y + y as i32 * module_size,
                ),
                Size::new(module_size as u32, module_size as u32),
            )
            .into_styled(*style)
            .draw(display)?;
        }
    }
    Ok(())
}

/// Draw a QR code centred in `area`, at the largest whole-pixel module size that
/// fits, and fail loudly when even one pixel per module does not.
///
/// Both halves matter. The module size cannot be a constant because the QR
/// version now follows the payload, so a longer LNBits URL produces a larger
/// matrix; and the failure cannot be silent because `set_pixel` discards
/// out-of-range coordinates while `DrawTarget::Error` is `Infallible` — an
/// oversized or mispositioned code does not error, it simply disappears, and
/// the caller happily reports a successful payout.
fn draw_qr_fitted<D: DrawTarget<Color = Color>>(
    display: &mut D,
    matrix: &[Vec<bool>],
    area: Rectangle,
) -> Result<(), &'static str> {
    let modules = matrix.len() as i32;
    if modules == 0 {
        return Err("empty QR matrix");
    }
    let module_size = (area.size.width as i32 / modules).min(area.size.height as i32 / modules);
    if module_size < 1 {
        return Err("QR code too large for this panel — shorten the LNBits device URL");
    }
    let side = modules * module_size;
    let origin = Point::new(
        area.top_left.x + (area.size.width as i32 - side) / 2,
        area.top_left.y + (area.size.height as i32 - side) / 2,
    );
    draw_qr(display, matrix, origin.x, origin.y, module_size).map_err(|_| "failed to draw QR")
}

/// Lay out the withdraw screen — QR code plus short instructions — for whatever
/// canvas the configured panel and rotation actually produce.
///
/// Every wrapper used to hardcode landscape extents while `parse_rotation`
/// accepts all four rotations, so at rotation 0/180 the 2.13" placed its QR at
/// x = 158 on a 122-wide canvas: the entire code was discarded, only the labels
/// rendered, and `show_qr` still returned Ok.
pub(super) fn draw_qr_screen<D: DrawTarget<Color = Color>>(
    display: &mut D,
    matrix: &[Vec<bool>],
    title: &str,
    hint: &str,
    title_font: &MonoFont<'_>,
    hint_font: &MonoFont<'_>,
) -> Result<(), &'static str> {
    let bounds = display.bounding_box();
    let width = bounds.size.width as i32;
    let height = bounds.size.height as i32;
    let margin = 4i32;

    let title_style = MonoTextStyle::new(title_font, Color::Black);
    let hint_style = MonoTextStyle::new(hint_font, Color::Black);
    let title_cw = title_font.character_size.width.max(1) as i32;
    let hint_cw = hint_font.character_size.width.max(1) as i32;
    let title_step = title_font.character_size.height as i32 + 2;
    let hint_step = hint_font.character_size.height as i32 + 1;

    // A distinctly wide panel puts the text in a column beside the code;
    // anything squarer stacks it above and below. Either way the QR gets the
    // largest square the canvas can spare.
    if width >= height + height / 2 {
        let side = (height - 2 * margin).max(1);
        let qr_x = width - margin - side;
        let text_width = (qr_x - 2 * margin).max(1);
        draw_qr_fitted(
            display,
            matrix,
            Rectangle::new(
                Point::new(qr_x, margin),
                Size::new(side as u32, side as u32),
            ),
        )?;

        let mut y = margin + title_font.baseline as i32;
        for line in wrap_text(title, (text_width / title_cw).max(1) as usize) {
            if y > height - margin {
                break;
            }
            let _ = Text::new(&line, Point::new(margin, y), title_style).draw(display);
            y += title_step;
        }
        y += hint_step;
        for line in wrap_text(hint, (text_width / hint_cw).max(1) as usize) {
            if y > height - margin {
                break;
            }
            let _ = Text::new(&line, Point::new(margin, y), hint_style).draw(display);
            y += hint_step;
        }
    } else {
        let title_lines = wrap_text(title, ((width - 2 * margin) / title_cw).max(1) as usize);
        let hint_lines = wrap_text(hint, ((width - 2 * margin) / hint_cw).max(1) as usize);
        let top = margin + title_lines.len() as i32 * title_step;
        let bottom = margin + hint_lines.len() as i32 * hint_step;

        let mut y = margin + title_font.baseline as i32;
        for line in &title_lines {
            let _ = Text::new(line, Point::new(margin, y), title_style).draw(display);
            y += title_step;
        }

        draw_qr_fitted(
            display,
            matrix,
            Rectangle::new(
                Point::new(margin, top),
                Size::new(
                    (width - 2 * margin).max(1) as u32,
                    (height - top - bottom).max(1) as u32,
                ),
            ),
        )?;

        let mut y = height - bottom + hint_font.baseline as i32;
        for line in &hint_lines {
            if y > height {
                break;
            }
            let _ = Text::new(line, Point::new(margin, y), hint_style).draw(display);
            y += hint_step;
        }
    }
    Ok(())
}

pub(super) struct OrangeClockRow {
    pub(super) item: OrangeClockItem,
    pub(super) text: String,
}

/// Build structured rows for OrangeClock display.
pub(super) fn orangeclock_rows(
    data: &MempoolData,
    items: &DisplayItems,
    currency: &PriceCurrency,
) -> Vec<OrangeClockRow> {
    let mut rows = Vec::with_capacity(7);

    if items.block_height {
        if let Some(h) = data.block_height {
            rows.push(OrangeClockRow {
                item: OrangeClockItem::BlockHeight,
                text: format_thousands(h),
            });
        }
    }

    let price = currency.price_from(data);

    if items.price {
        let item = match currency {
            PriceCurrency::USD => OrangeClockItem::PriceUsd,
            PriceCurrency::EUR => OrangeClockItem::PriceEur,
        };
        if let Some(p) = price {
            rows.push(OrangeClockRow {
                item,
                text: format_thousands(p),
            });
        }
    }

    if items.moscow_time {
        if let Some(p) = price {
            rows.push(OrangeClockRow {
                item: OrangeClockItem::MoscowTime,
                text: format_thousands(mempool::moscow_time(p)),
            });
        }
    }

    if items.fees {
        if let (Some(h), Some(m), Some(l)) = (data.fee_fastest, data.fee_half_hour, data.fee_hour) {
            rows.push(OrangeClockRow {
                item: OrangeClockItem::Fees,
                text: format_fees(h, m, l),
            });
        }
    }

    if items.halving_countdown {
        if let Some(h) = data.block_height {
            rows.push(OrangeClockRow {
                item: OrangeClockItem::HalvingCountdown,
                text: format!("~{}", format_thousands(mempool::blocks_until_halving(h))),
            });
        }
    }

    if items.difficulty_adjustment {
        if let (Some(progress), Some(change)) = (data.difficulty_progress, data.difficulty_change) {
            rows.push(OrangeClockRow {
                item: OrangeClockItem::DifficultyAdjustment,
                text: format!("Diff {:.1}% ({:+.1}%)", progress, change),
            });
        }
    }

    if items.mempool_size {
        if let Some(count) = data.mempool_count {
            rows.push(OrangeClockRow {
                item: OrangeClockItem::MempoolSize,
                text: format!("Mempool {} txs", format_thousands(count)),
            });
        }
    }

    rows
}

/// Draw OrangeClock rows centered on screen with icons and text.
pub(super) fn draw_orangeclock_layout<D: DrawTarget<Color = Color>>(
    display: &mut D,
    rows: &[OrangeClockRow],
    icon_size: IconSize,
    font: &MonoFont<'_>,
    max_rows: usize,
) -> Result<(), D::Error> {
    // Extents from the buffer, not literals: the wrappers passed landscape
    // constants regardless of the configured rotation, so a portrait panel had
    // its rows centred against the wrong axis.
    let bounds = display.bounding_box();
    let screen_width = bounds.size.width as i32;
    let screen_height = bounds.size.height as i32;

    if rows.len() > max_rows {
        // The portal offers all seven items but a panel can only show so many,
        // and the truncation happens after the availability filter — so which
        // items survive also shifts when an endpoint fails for one cycle. Say
        // which ones were dropped instead of leaving the operator to guess.
        log::warn!(
            "OrangeClock: panel fits {} of {} rows; dropping {}",
            max_rows,
            rows.len(),
            rows[max_rows..]
                .iter()
                .map(|r| r.text.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let rows = &rows[..rows.len().min(max_rows)];
    if rows.is_empty() {
        return Ok(());
    }

    let text_style = MonoTextStyle::new(font, Color::Black);
    let char_width = font.character_size.width as i32;
    let char_height = font.character_size.height as i32;
    let icon_gap = 6i32;
    let icon_h = icon_size.height();
    let row_height = icon_h.max(char_height) + 10;

    let total_height = rows.len() as i32 * row_height;
    let start_y = (screen_height - total_height) / 2;

    for (i, row) in rows.iter().enumerate() {
        let row_y = start_y + i as i32 * row_height;
        let text_width = row.text.chars().count() as i32 * char_width;

        if let Some(icon) = orangeclock_icons::get_icon(row.item, icon_size) {
            let total_width = icon.width as i32 + icon_gap + text_width;
            let x = (screen_width - total_width) / 2;

            let icon_raw: ImageRaw<Color> = ImageRaw::new(icon.data, icon.width);
            Image::new(&icon_raw, Point::new(x, row_y)).draw(display)?;

            let text_y = row_y + (icon.height as i32 + char_height) / 2;
            Text::new(
                &row.text,
                Point::new(x + icon.width as i32 + icon_gap, text_y),
                text_style,
            )
            .draw(display)?;
        } else {
            let x = (screen_width - text_width) / 2;
            let text_y = row_y + (icon_h + char_height) / 2;
            Text::new(&row.text, Point::new(x, text_y), text_style).draw(display)?;
        }
    }
    Ok(())
}
