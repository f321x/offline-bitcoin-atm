use qrcode::{EcLevel, QrCode};

#[derive(Debug)]
pub struct LNBitsConnection {
    pub base_url: String,
    pub page_base_url: String,
    pub atm_secret: String,
    pub currency: String,
}

/// Longest value any single field may have.
///
/// `Config::get_lnbits_connection` reads every field into one 256-byte buffer,
/// and esp-idf-svc surfaces `ESP_ERR_NVS_INVALID_LENGTH` as `Err` rather than
/// `Ok(None)` — a stored field at or above that length makes the config
/// unreadable. Bound it here, where a bad value can still be rejected with a
/// message, rather than after it has been written to flash.
pub const MAX_FIELD_LEN: usize = 200;

/// Whether a base URL may be served over plain HTTP.
///
/// LUD-01 requires https for LNURL endpoints, with the usual carve-outs for
/// onion services and loopback — and the LNbits UI emits an `http://` device
/// string verbatim for both. Anything else is rejected by wallets, and the
/// operator would only find out when a customer's coins were already in the box.
fn plain_http_is_allowed(base_url_lower: &str) -> bool {
    let Some(rest) = base_url_lower.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once(':').map_or(authority, |(h, _)| h);
    host == "localhost" || host == "127.0.0.1" || host == "[::1]" || host.ends_with(".onion")
}

impl LNBitsConnection {
    /// split lnbits device string into base_url, secret and currency
    /// e.g. https://XXXX.lnbits.com/fossa/api/v1/lnurl/XXXXX,XXXXXXXXXXXXXXXXXXXXXX,USD
    pub fn from_device_string(device_string: &str) -> Result<Self, &'static str> {
        let parts: Vec<&str> = device_string.splitn(3, ',').collect();

        if parts.len() != 3 {
            return Err("Device string must contain exactly 3 comma-separated parts: base_url,secret,currency");
        }

        let base_url = parts[0].trim();
        let atm_secret = parts[1].trim();
        let currency = parts[2].trim();

        if base_url.is_empty() {
            return Err("Base URL cannot be empty");
        }

        if atm_secret.is_empty() {
            return Err("ATM secret cannot be empty");
        }

        if currency.is_empty() {
            return Err("Currency cannot be empty");
        }

        // `splitn(3, ',')` sweeps every trailing character into `currency`, so
        // without this a pasted blob lands in NVS and bricks the next boot.
        if base_url.len() > MAX_FIELD_LEN
            || atm_secret.len() > MAX_FIELD_LEN
            || currency.len() > MAX_FIELD_LEN
        {
            return Err("Device string field too long (max 200 characters each)");
        }

        let lower = base_url.to_ascii_lowercase();
        if !lower.starts_with("https://") && !plain_http_is_allowed(&lower) {
            return Err(
                "Base URL must start with https:// (http:// is only accepted for \
                 localhost, 127.0.0.1 or a .onion address)",
            );
        }

        // The backend reads a "sat" device as whole satoshis (ceil(amount)) but
        // this firmware always sends fiat cents, so a 2 EUR coin would display
        // "2.00 sat" and transmit 200 sats — a ~100x underpayment, and there is
        // no exchange rate available offline to convert it properly.
        if currency.eq_ignore_ascii_case("sat") || currency.eq_ignore_ascii_case("sats") {
            return Err(
                "Currency 'sat' is not supported: this ATM counts fiat cents and cannot \
                 convert them offline. Configure the Fossa device with a fiat currency.",
            );
        }

        let api_pos = base_url.find("api").ok_or("'api' not found in base URL")?;
        let atm_page_base_url = format!("{}atm?lightning=", &base_url[..api_pos]);

        Ok(Self {
            base_url: base_url.to_string(),
            page_base_url: atm_page_base_url.to_string(),
            atm_secret: atm_secret.to_string(),
            currency: currency.to_string(),
        })
    }
}

/// Generates a QR code from the given data string.
/// Returns a 2D vector of booleans where true = black pixel, false = white pixel.
///
/// The version is chosen to fit the payload rather than pinned. Pinning Version
/// 6 capped the encodable LNURL at 195 uppercase-alphanumeric characters, i.e.
/// an LNBits `base_url` of at most 61 characters — and nothing validated that.
/// A self-hosted host longer than ~28 characters, a reverse-proxy path prefix,
/// the legacy `/lnurldevice/` path or a .onion address all blew the limit, and
/// because the failure lands at payout time the customer's coins were already
/// in the box. Callers must size their modules from `matrix.len()`, which is no
/// longer a constant 41.
pub fn generate_qrcode(data: &str) -> Result<Vec<Vec<bool>>, qrcode::types::QrError> {
    let code = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::L)?;

    // Get the QR code as a matrix
    let width = code.width();
    let mut matrix = Vec::with_capacity(width);

    for y in 0..width {
        let mut row = Vec::with_capacity(width);
        for x in 0..width {
            // true for dark modules (black), false for light modules (white)
            row.push(code[(x, y)] != qrcode::Color::Light);
        }
        matrix.push(row);
    }

    Ok(matrix)
}

/// Largest whole number of pixels per QR module that fits `budget_px`.
///
/// Always at least 1: a matrix bigger than the budget still has to render
/// (overflowing its box) rather than collapsing to a zero-sized image.
// Used by the jc3248 Slint renderer and the host tests below; the e-paper build
// sizes its own modules in `rendering::draw_qr_fitted`, hence the allow. Do NOT
// cfg-gate this to the jc3248 build — the host tests compile with
// --no-default-features.
#[allow(dead_code)]
pub fn qr_module_scale(modules: usize, budget_px: usize) -> usize {
    if modules == 0 {
        return 1;
    }
    (budget_px / modules).max(1)
}

/// Expand a QR matrix into an 8-bit grayscale buffer at exactly `scale` pixels
/// per module, returning `(side, pixels)` with `side == matrix.len() * scale`.
/// Dark modules become 0, light modules 255.
///
/// Callers must draw the result at its natural size, 1:1. Handing a renderer the
/// raw NxN matrix and asking it to upscale is what broke the JC3248 QR screen:
/// Slint's software renderer derives its source-stepping increment with
/// `Fixed::<i32,8>::from_fraction(source_w, dst_w)`, which is `(source_w << 8) /
/// dst_w` — an integer division, so the step is *truncated* to 1/256. The
/// sampling position then lags a little more with every destination pixel, and
/// the accumulated deficit eats the right-hand (and bottom) module columns: at
/// 33 modules drawn into 198 px the last column lost 3 of its 6 px and 38
/// modules decoded wrong. The error exists for any scale whose reciprocal is not
/// an exact multiple of 1/256 — including exact integer ratios like 29 -> 203 —
/// so pre-scaling here, rather than picking "nicer" numbers, is the fix.
///
/// The e-paper build needs none of this: `rendering::draw_qr` emits one filled
/// rectangle per module at integer coordinates, so nothing ever resamples it.
// Same rule as `qr_module_scale`: allow, do not cfg-gate (host tests build with
// --no-default-features).
#[allow(dead_code)]
pub fn qr_scaled_gray8(matrix: &[Vec<bool>], scale: usize) -> (usize, Vec<u8>) {
    let side = matrix.len() * scale;
    let mut pixels = vec![255u8; side * side];
    for (my, row) in matrix.iter().enumerate() {
        for (mx, &dark) in row.iter().enumerate() {
            if !dark {
                continue; // buffer starts white
            }
            for dy in 0..scale {
                let start = (my * scale + dy) * side + mx * scale;
                pixels[start..start + scale].fill(0);
            }
        }
    }
    (side, pixels)
}

/// Format an integer with `,` thousands separators (e.g. `1234567` → `"1,234,567"`).
/// Shared by the e-paper OrangeClock rows and the JC3248 Slint tiles.
pub fn format_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut result = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(ch);
    }
    result
}

/// Format the three recommended fee tiers as `fastest/half-hour/hour` in sat/vB.
/// Shared so the e-paper and the JC3248 touchscreen render identical text.
pub fn format_fees(fastest: u32, half_hour: u32, hour: u32) -> String {
    format!("{}/{}/{}", fastest, half_hour, hour)
}

/// Greedy word-wrap for the fixed-width fonts the e-paper screens use.
///
/// Honours existing newlines, then packs words into lines of at most
/// `max_chars`. A single word longer than the line is hard-split rather than
/// allowed to overflow: `embedded-graphics` silently discards out-of-range
/// pixels and its `DrawTarget` error is `Infallible`, so an over-long line does
/// not fail — it just disappears, which is the worst possible outcome for a
/// screen whose whole job is to explain that something went wrong.
// Used by the e-paper message renderer and the host tests below; the jc3248
// build lets Slint wrap its own text, hence the allow. Do NOT cfg-gate this to
// the classic build — the host tests compile with --no-default-features.
#[allow(dead_code)]
pub fn wrap_text(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(1);
    let mut lines = Vec::new();

    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let mut word = word;
            // Hard-split anything that cannot fit on a line of its own.
            while word.chars().count() > max_chars {
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                let split_at = word
                    .char_indices()
                    .nth(max_chars)
                    .map(|(i, _)| i)
                    .unwrap_or(word.len());
                let (head, tail) = word.split_at(split_at);
                lines.push(head.to_string());
                word = tail;
            }
            if word.is_empty() {
                continue;
            }
            let fits =
                line.is_empty() || line.chars().count() + 1 + word.chars().count() <= max_chars;
            if fits {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
            } else {
                lines.push(std::mem::take(&mut line));
                line.push_str(word);
            }
        }
        lines.push(line);
    }

    lines
}

/// Parse a value from URL-encoded form data (`key=value&key2=value2`), as
/// submitted by the WiFi config portal. `'+'` must be decoded to a space
/// BEFORE percent-decoding so an encoded literal plus (`%2B`) survives —
/// LNBits secrets and WiFi passwords routinely contain such characters.
pub fn parse_form_value(body: &str, key: &str) -> Option<String> {
    let prefix = format!("{}=", key);
    for pair in body.split('&') {
        if let Some(value) = pair.strip_prefix(&prefix) {
            // application/x-www-form-urlencoded encodes spaces as '+',
            // but percent-encoding only handles %XX sequences.
            let plus_decoded = value.replace('+', " ");
            return Some(
                percent_encoding::percent_decode_str(&plus_decoded)
                    .decode_utf8_lossy()
                    .into_owned(),
            );
        }
    }
    None
}

/// Check if a checkbox form field is present (checked)
pub fn is_checkbox_checked(body: &str, key: &str) -> bool {
    parse_form_value(body, key).is_some()
}

/// Escape a stored value for interpolation into the config portal's HTML.
///
/// Stored values are operator-supplied and are now rendered back into the form,
/// so an SSID containing `"` or `<` would otherwise break out of its attribute.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Normalise an operator-typed mempool API endpoint to a bare `host[:port]`.
///
/// The value is concatenated straight into `format!("https://{}{}")`, so a
/// pasted scheme produced `https://https://…`, which ESP-IDF's URL parser
/// rejects outright: every primary request failed instantly and the hardcoded
/// fallback silently served 100% of the traffic. The display kept working, so a
/// privacy-motivated self-hosted node was simply never contacted, permanently.
/// Returns `None` when nothing usable is left.
pub fn normalize_endpoint(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    // Keep only the authority: a pasted full URL would otherwise duplicate the
    // API path that fetch_json appends.
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if authority.is_empty() || authority.chars().any(|c| c.is_whitespace() || c == '\0') {
        return None;
    }
    Some(authority.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- QR code generation tests ---

    #[test]
    fn test_generate_qrcode_returns_square_matrix() {
        let matrix = generate_qrcode("LNURL1TEST").unwrap();
        assert!(!matrix.is_empty());
        for row in &matrix {
            assert_eq!(row.len(), matrix.len());
        }
    }

    #[test]
    fn test_generate_qrcode_grows_with_payload() {
        // The version is chosen to fit, so a long URL must encode instead of
        // failing. A 90-character base_url used to be a hard error at payout
        // time (Version 6 caps the LNURL at 195 uppercase-alphanumeric chars,
        // i.e. base_url <= 61) — with the coins already in the cash box.
        let short = generate_qrcode(&"A".repeat(100)).expect("short payload must encode");
        let long = generate_qrcode(&"A".repeat(600)).expect("long payload must encode");
        assert!(
            long.len() > short.len(),
            "a longer payload must pick a larger QR version ({} vs {})",
            long.len(),
            short.len()
        );
    }

    #[test]
    fn test_generate_qrcode_module_polarity() {
        // Spec-fixed modules pin the Color -> bool mapping: the finder-pattern
        // corner (0,0) is dark in every QR code and the separator row below it
        // (7,0) is light. An inverted mapping (true = light) would still pass
        // any "contains both colors" style check but produces unscannable QRs.
        let matrix = generate_qrcode("LNURL1TEST").unwrap();
        assert!(matrix[0][0], "finder-pattern corner must be dark (true)");
        assert!(
            !matrix[7][0],
            "separator below the finder must be light (false)"
        );
    }

    #[test]
    fn test_generate_qrcode_different_input_different_output() {
        let m1 = generate_qrcode("LNURL1AAA").unwrap();
        let m2 = generate_qrcode("LNURL1BBB").unwrap();
        assert_ne!(m1, m2);
    }

    // --- QR pre-scaling tests ---

    #[test]
    fn test_qr_module_scale_picks_largest_whole_multiple() {
        // 41 * 5 == 205 exactly; 33 only fits 6 (33 * 6 == 198, 33 * 7 == 231 > 205).
        assert_eq!(qr_module_scale(41, 205), 5);
        assert_eq!(qr_module_scale(33, 205), 6);
        assert_eq!(qr_module_scale(29, 205), 7);
    }

    #[test]
    fn test_qr_module_scale_never_zero() {
        // A matrix larger than the budget must still render (1 px per module)
        // rather than collapsing to a zero-sized image.
        assert_eq!(qr_module_scale(177, 100), 1);
        assert_eq!(qr_module_scale(1, 0), 1);
    }

    #[test]
    fn test_qr_scaled_gray8_side_is_exact_multiple() {
        let matrix = generate_qrcode("LNURL1TEST").unwrap();
        let (side, pixels) = qr_scaled_gray8(&matrix, 6);
        assert_eq!(side, matrix.len() * 6);
        assert_eq!(pixels.len(), side * side);
    }

    #[test]
    fn test_qr_scaled_gray8_expands_every_module_to_a_full_block() {
        // The regression test for the truncated-QR bug: handing Slint a raw
        // NxN image and asking it to upscale made its fixed-point sampler
        // (`Fixed<i32,8>::from_fraction` truncates) drift across the width, so
        // the right-hand module columns were squeezed out and the code was cut
        // off. Pre-scaling here must give every module — including the last
        // column and row — a full, uniform `scale` x `scale` block.
        for scale in [1, 3, 6, 7] {
            let matrix = generate_qrcode("LNURL1TESTPAYLOAD").unwrap();
            let (side, pixels) = qr_scaled_gray8(&matrix, scale);
            for (my, row) in matrix.iter().enumerate() {
                for (mx, &dark) in row.iter().enumerate() {
                    let want = if dark { 0u8 } else { 255u8 };
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let x = mx * scale + dx;
                            let y = my * scale + dy;
                            assert_eq!(
                                pixels[y * side + x],
                                want,
                                "module ({mx},{my}) pixel (+{dx},+{dy}) at scale {scale}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn test_qr_scaled_gray8_preserves_module_polarity() {
        let matrix = generate_qrcode("LNURL1TEST").unwrap();
        let (side, pixels) = qr_scaled_gray8(&matrix, 4);
        // (0,0) is the dark finder corner, (0,7) is the light separator.
        assert_eq!(pixels[0], 0, "dark module must render black");
        assert_eq!(pixels[7 * 4 * side], 255, "light module must render white");
    }

    // --- LNBitsConnection parsing tests ---

    #[test]
    fn test_from_device_string_valid() {
        let conn = LNBitsConnection::from_device_string(
            "https://example.com/fossa/api/v1/lnurl/abc123,mysecretkey,EUR",
        )
        .unwrap();
        assert_eq!(
            conn.base_url,
            "https://example.com/fossa/api/v1/lnurl/abc123"
        );
        assert_eq!(conn.atm_secret, "mysecretkey");
        assert_eq!(conn.currency, "EUR");
        assert_eq!(
            conn.page_base_url,
            "https://example.com/fossa/atm?lightning="
        );
    }

    #[test]
    fn test_from_device_string_missing_parts() {
        assert!(LNBitsConnection::from_device_string("onlyonepart").is_err());
        assert!(LNBitsConnection::from_device_string("two,parts").is_err());
    }

    #[test]
    fn test_from_device_string_empty_url() {
        assert!(LNBitsConnection::from_device_string(",secret,EUR").is_err());
    }

    #[test]
    fn test_from_device_string_empty_secret() {
        assert!(LNBitsConnection::from_device_string("https://example.com/api/v1,,EUR").is_err());
    }

    #[test]
    fn test_from_device_string_empty_currency() {
        assert!(
            LNBitsConnection::from_device_string("https://example.com/api/v1,secret,").is_err()
        );
    }

    #[test]
    fn test_from_device_string_no_api_in_url() {
        assert!(
            LNBitsConnection::from_device_string("https://example.com/v1/lnurl,secret,EUR")
                .is_err()
        );
    }

    #[test]
    fn test_from_device_string_requires_a_usable_scheme() {
        // A scheme-less URL bech32-encodes into something no wallet can resolve,
        // and plain http is rejected by LUD-01-conformant wallets. Both failed
        // silently at configuration time and surfaced only once a customer's
        // coins were already in the cash box.
        assert!(LNBitsConnection::from_device_string("example.com/api/v1,s,EUR").is_err());
        assert!(LNBitsConnection::from_device_string("http://example.com/api/v1,s,EUR").is_err());
        // LUD-01's carve-outs, both of which the LNbits UI emits verbatim.
        assert!(LNBitsConnection::from_device_string("http://localhost:5000/api/v1,s,EUR").is_ok());
        assert!(LNBitsConnection::from_device_string("http://127.0.0.1/api/v1,s,EUR").is_ok());
        assert!(LNBitsConnection::from_device_string("http://abc.onion/api/v1,s,EUR").is_ok());
        // Not a carve-out: a host that merely *contains* one of those words.
        assert!(
            LNBitsConnection::from_device_string("http://localhost.evil.com/api/v1,s,EUR").is_err()
        );
    }

    #[test]
    fn test_from_device_string_rejects_satoshi_currency() {
        // The backend reads a "sat" device as whole satoshis while this firmware
        // always sends fiat cents: a 2 EUR coin would show "2.00 sat" and pay out
        // 200 sats. There is no exchange rate offline, so rejection is the only
        // correct answer.
        assert!(LNBitsConnection::from_device_string("https://x.com/api/v1,s,sat").is_err());
        assert!(LNBitsConnection::from_device_string("https://x.com/api/v1,s,SAT").is_err());
        assert!(LNBitsConnection::from_device_string("https://x.com/api/v1,s,EUR").is_ok());
    }

    #[test]
    fn test_from_device_string_rejects_overlong_fields() {
        // splitn(3, ',') sweeps all trailing text into `currency`. Stored, it
        // exceeds the 256-byte NVS read buffer, and esp-idf-svc reports that as
        // Err — which used to panic the boot path into an unbreakable loop.
        let long = "x".repeat(MAX_FIELD_LEN + 1);
        assert!(
            LNBitsConnection::from_device_string(&format!("https://x.com/api/v1,s,{long}"))
                .is_err()
        );
        assert!(
            LNBitsConnection::from_device_string(&format!("https://x.com/api/v1,{long},EUR"))
                .is_err()
        );
    }

    // --- endpoint normalisation / HTML escaping ---

    #[test]
    fn test_normalize_endpoint() {
        assert_eq!(
            normalize_endpoint("https://mempool.example.com/").as_deref(),
            Some("mempool.example.com")
        );
        assert_eq!(
            normalize_endpoint("  http://node.local:3006/api/  ").as_deref(),
            Some("node.local:3006")
        );
        assert_eq!(
            normalize_endpoint("mempool.space").as_deref(),
            Some("mempool.space")
        );
        assert_eq!(normalize_endpoint("   "), None);
        assert_eq!(normalize_endpoint("https://"), None);
        assert_eq!(normalize_endpoint("bad host"), None);
    }

    #[test]
    fn test_html_escape_closes_attributes() {
        assert_eq!(html_escape("a\"b<c>&d'e"), "a&quot;b&lt;c&gt;&amp;d&#39;e");
    }

    #[test]
    fn test_from_device_string_trims_whitespace() {
        let conn = LNBitsConnection::from_device_string(
            " https://example.com/api/v1/lnurl , secret , USD ",
        )
        .unwrap();
        assert_eq!(conn.base_url, "https://example.com/api/v1/lnurl");
        assert_eq!(conn.atm_secret, "secret");
        assert_eq!(conn.currency, "USD");
    }

    // --- format_thousands ---

    #[test]
    fn test_format_thousands() {
        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(1000), "1,000");
        assert_eq!(format_thousands(100_000), "100,000");
        assert_eq!(format_thousands(1_234_567), "1,234,567");
        assert_eq!(format_thousands(u64::MAX), "18,446,744,073,709,551,615");
    }

    // --- wrap_text (fault/message screens) ---

    #[test]
    fn test_wrap_text_greedy_packing() {
        assert_eq!(
            wrap_text("the coin was not recognised", 12),
            vec![
                "the coin was".to_string(),
                "not".to_string(),
                "recognised".to_string()
            ]
        );
        // Exact fit must not spill onto a second line.
        assert_eq!(wrap_text("abcd efg", 8), vec!["abcd efg".to_string()]);
        assert_eq!(
            wrap_text("abcd efgh", 8),
            vec!["abcd".to_string(), "efgh".to_string()]
        );
    }

    #[test]
    fn test_wrap_text_preserves_paragraphs() {
        assert_eq!(
            wrap_text("one\n\ntwo", 10),
            vec!["one".to_string(), String::new(), "two".to_string()]
        );
    }

    #[test]
    fn test_wrap_text_hard_splits_overlong_words() {
        // An un-splittable token must never be emitted longer than the line:
        // the e-paper draw silently discards out-of-range pixels, so the text
        // would vanish rather than overflow visibly.
        let lines = wrap_text("short AAAAAAAAAAAAAAA", 6);
        assert!(
            lines.iter().all(|l| l.chars().count() <= 6),
            "over-long word not hard-split: {lines:?}"
        );
        assert_eq!(lines.concat().matches('A').count(), 15);
    }

    // --- config-portal form parsing ---

    #[test]
    fn test_parse_form_value_decoding_order() {
        // '+' must become a space BEFORE percent-decoding, so an encoded
        // literal '+' (%2B) survives; reversed order would corrupt it to ' '.
        assert_eq!(parse_form_value("k=a%2Bb", "k").as_deref(), Some("a+b"));
        assert_eq!(parse_form_value("k=a+b", "k").as_deref(), Some("a b"));
        assert_eq!(parse_form_value("k=%C3%A9", "k").as_deref(), Some("é"));
    }

    #[test]
    fn test_parse_form_value_key_anchoring() {
        // 'ssid' must not match the longer 'oc_ssid' key — the portal form
        // contains both. Each '&'-pair must match on its full key prefix.
        assert_eq!(
            parse_form_value("oc_ssid=x&ssid=y", "ssid").as_deref(),
            Some("y")
        );
        assert_eq!(parse_form_value("a=1&b=2", "c"), None);
        // Only the first '=' separates key and value; later ones are data.
        assert_eq!(parse_form_value("k=a=b", "k").as_deref(), Some("a=b"));
    }

    #[test]
    fn test_checkbox_semantics() {
        // A checked box posts its key (with any value, even empty); an
        // unchecked box is absent from the body entirely.
        assert!(is_checkbox_checked("oc_enabled=on&x=1", "oc_enabled"));
        assert!(is_checkbox_checked("oc_enabled=", "oc_enabled"));
        assert!(!is_checkbox_checked("x=1", "oc_enabled"));
    }
}
