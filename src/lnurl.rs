//! Implement the offline atm lnurl logic from the lnbits fossa project
//! https://github.com/lnbits/fossa/commit/e47cc2d917449d793c29645e748d805fe8e38869

use aes::Aes256;
use base64::{engine::general_purpose::URL_SAFE, Engine as _};
use bech32::{Bech32, Hrp};
use cbc::Encryptor;
use cipher::{BlockEncryptMut, KeyIvInit};
use md5::{Digest, Md5};
use rand::RngExt;

type Aes256CbcEnc = Encryptor<Aes256>;

/// generate the lnurl withdraw string to be encoded in the qr code
pub fn make_lnurl(base_url: &str, atm_secret: &str, amount: u64) -> String {
    // 8-bytes salt
    let salt: [u8; 8] = rand::rng().random();

    // Derive key+iv
    let mut key = [0u8; 32];
    let mut iv = [0u8; 16];
    derive_key_and_iv(atm_secret, &salt, &mut key, &mut iv);

    // Random 4-digit PIN
    let random_pin: u16 = rand::rng().random_range(1000..10000);

    // Create payload "PIN:amount"
    let payload = format!("{}:{}", random_pin, amount);

    let encrypted_payload = aes_encrypt(&key, &iv, payload.as_bytes());

    // Build "Salted__" + salt + encrypted_payload
    const SALTED_HDR: &[u8; 8] = b"Salted__";
    let mut salted = Vec::with_capacity(8 + 8 + encrypted_payload.len());
    salted.extend_from_slice(SALTED_HDR);
    salted.extend_from_slice(&salt);
    salted.extend_from_slice(&encrypted_payload);

    // Encode to URL-safe base64
    let encoded = URL_SAFE.encode(&salted);

    // Build full URL. `?p=` only, matching the cited reference
    // (lnbits/fossa 103_lnurl.ino:105) and the current extension handler, which
    // declares `payload: str = Query(..., alias="p")` and never reads `atm`. The
    // legacy lnurldevice extension does branch on `atm`, but its xor_decrypt
    // cannot read this firmware's "Salted__" AES payload anyway, so the six
    // characters bought no compatibility — they only made the QR bigger.
    let prepared_url = format!("{}?p={}", base_url, encoded);
    // NOTE: deliberately not logged. The runtime log level is Debug, and the
    // full URL is a bearer instrument: anyone reading the serial console (or a
    // captured log) can redeem it before the customer does.

    // Encode as bech32 with "lnurl" HRP
    let hrp = Hrp::parse("lnurl").expect("Valid HRP");
    bech32::encode_upper::<Bech32>(hrp, prepared_url.as_bytes()).expect("Bech32 encoding failed")
}

/// Derive 32-byte key + 16-byte IV from secret + salt (EVP_BytesToKey-like, MD5 rounds)
fn derive_key_and_iv(atm_secret: &str, salt: &[u8; 8], key: &mut [u8; 32], iv: &mut [u8; 16]) {
    let mut out_key_iv = [0u8; 48];
    let mut have = 0;
    let mut md5_buf = [0u8; 16];

    while have < 48 {
        let mut hasher = Md5::new();

        // D_i = MD5( D_{i-1} (if any) + secret + salt )
        if have > 0 {
            hasher.update(md5_buf);
        }
        hasher.update(atm_secret.as_bytes());
        hasher.update(salt);

        md5_buf.copy_from_slice(&hasher.finalize());

        let to_copy = std::cmp::min(48 - have, 16);
        out_key_iv[have..have + to_copy].copy_from_slice(&md5_buf[..to_copy]);
        have += to_copy;
    }

    // Split the 48 bytes into key (32) and IV (16)
    key.copy_from_slice(&out_key_iv[..32]);
    iv.copy_from_slice(&out_key_iv[32..48]);
}

/// AES-256-CBC encrypt
fn aes_encrypt(key: &[u8; 32], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    // Create cipher instance
    // Note: This takes ownership of a copy of the IV, so original IV is not mutated
    let cipher = Aes256CbcEnc::new(key.into(), iv.into());

    // Encrypt the padded plaintext
    cipher.encrypt_padded_vec_mut::<cipher::block_padding::Pkcs7>(plaintext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_lnurl_to_url(lnurl: &str) -> String {
        let (_, data) = bech32::decode(lnurl).expect("Valid bech32");
        let url_bytes: Vec<u8> = data.iter().map(|fe| u8::from(*fe)).collect();
        String::from_utf8(url_bytes).expect("Valid UTF-8")
    }

    #[test]
    fn test_derive_key_and_iv_known_vector() {
        // Verified against: echo -n "MySecret" | openssl enc -aes-256-cbc -S 0102030405060708 -P -md md5
        let secret = "MySecret";
        let salt: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        let mut key = [0u8; 32];
        let mut iv = [0u8; 16];

        derive_key_and_iv(secret, &salt, &mut key, &mut iv);

        let expected_key: [u8; 32] = [
            0x7F, 0x8A, 0x47, 0x62, 0x59, 0x34, 0x48, 0x68, 0x04, 0xA8, 0x6C, 0xF6, 0xF9, 0xE2,
            0x22, 0xB2, 0x25, 0xCA, 0xCC, 0xB8, 0xCC, 0x51, 0x83, 0x20, 0xAD, 0xB6, 0x23, 0xCB,
            0xF1, 0x94, 0x19, 0x48,
        ];
        let expected_iv: [u8; 16] = [
            0x7B, 0xD4, 0x28, 0x0E, 0x1A, 0x92, 0xFC, 0x49, 0xD0, 0x60, 0x43, 0x9C, 0xC1, 0xF8,
            0x08, 0x1C,
        ];

        assert_eq!(
            key, expected_key,
            "Key must match OpenSSL EVP_BytesToKey output"
        );
        assert_eq!(
            iv, expected_iv,
            "IV must match OpenSSL EVP_BytesToKey output"
        );
    }

    #[test]
    fn test_make_lnurl_uniqueness() {
        // Test that multiple calls produce different LNURLs (due to random salt and PIN)
        let base_url = "https://example.com/withdraw";
        let secret = "my_atm_secret";
        let amount = 1000u64;

        let lnurl1 = make_lnurl(base_url, secret, amount);
        let lnurl2 = make_lnurl(base_url, secret, amount);
        let lnurl3 = make_lnurl(base_url, secret, amount);

        // All should be different due to randomness
        assert_ne!(lnurl1, lnurl2, "Sequential LNURLs should differ");
        assert_ne!(lnurl2, lnurl3, "Sequential LNURLs should differ");
        assert_ne!(lnurl1, lnurl3, "Sequential LNURLs should differ");
    }

    #[test]
    fn test_payload_length_divisible_by_22() {
        // LNBits Fossa backend requires: len(payload) % 22 == 0
        let base_url = "https://example.com/withdraw";
        let secret = "test_secret";

        for amount in [1u64, 100, 1000, 10000, 100000, 1000000, 9999999999] {
            let lnurl = make_lnurl(base_url, secret, amount);

            let url = decode_lnurl_to_url(&lnurl);
            let encoded_payload = url.split("?p=").nth(1).expect("Should have p parameter");

            assert_eq!(
                encoded_payload.len() % 22,
                0,
                "Base64 payload length must be divisible by 22 for LNBits Fossa \
                 compatibility (amount={}, len={})",
                amount,
                encoded_payload.len()
            );
        }
    }

    #[test]
    fn test_lnurl_is_uppercase_for_alphanumeric_qr_mode() {
        // bech32's UPPERCASE output lets the encoder use QR alphanumeric mode,
        // which holds ~40% more characters than byte mode at the same version.
        // A lowercase change here would silently push every payout to a larger,
        // denser QR — on the 2.13" panel that means fewer pixels per module on
        // the screen with the least room to spare.
        let base_url = "https://demo.lnbits.com/fossa/api/v1/lnurl/AbCdE";
        let lnurl = make_lnurl(base_url, "atm_secret_key_1234567890", 9999);
        assert!(
            lnurl.chars().all(|c| !c.is_lowercase()),
            "LNURL must be uppercase to stay in QR alphanumeric mode: {lnurl}"
        );
        assert!(crate::util::generate_qrcode(&lnurl).is_ok());
    }

    #[test]
    fn test_long_self_hosted_url_still_encodes() {
        // A self-hosted host plus a reverse-proxy prefix used to exceed the
        // pinned Version 6 capacity and fail at payout time — after the coins
        // were already in the cash box.
        let base_url = "https://lnbits.my-coffee-shop.example.com/lnbits/fossa/api/v1/lnurl/Uybq2";
        assert!(base_url.len() > 61);
        let lnurl = make_lnurl(base_url, "atm_secret_key_1234567890", 250);
        assert!(
            crate::util::generate_qrcode(&lnurl).is_ok(),
            "LNURL of len {} must still encode",
            lnurl.len()
        );
    }

    #[test]
    fn test_full_roundtrip_decrypt() {
        use cbc::Decryptor;
        use cipher::BlockDecryptMut;
        type Aes256CbcDec = Decryptor<Aes256>;

        let base_url = "https://example.com/withdraw";
        let secret = "roundtrip_secret";
        let amount = 5000u64;

        let lnurl = make_lnurl(base_url, secret, amount);

        let url = decode_lnurl_to_url(&lnurl);
        assert!(url.starts_with(base_url));
        // `?p=` only: the Fossa handler reads no other query parameter, and every
        // extra character costs QR capacity on the smallest panels.
        assert!(url.contains("?p="));
        assert!(!url.contains("atm=1"), "dead atm=1 flag must not come back");

        // Extract and decode base64 payload
        let encoded_payload = url.split("?p=").nth(1).expect("Should have p parameter");
        let decoded = URL_SAFE.decode(encoded_payload).expect("Valid base64");

        // Verify Salted__ header and extract salt + ciphertext
        assert_eq!(&decoded[0..8], b"Salted__");
        let salt: [u8; 8] = decoded[8..16].try_into().expect("8-byte salt");
        let ciphertext = &decoded[16..];

        // Derive key and IV from the same secret + extracted salt
        let mut key = [0u8; 32];
        let mut iv = [0u8; 16];
        derive_key_and_iv(secret, &salt, &mut key, &mut iv);

        // Decrypt
        let decryptor = Aes256CbcDec::new(key.as_ref().into(), iv.as_ref().into());
        let plaintext = decryptor
            .decrypt_padded_vec_mut::<cipher::block_padding::Pkcs7>(ciphertext)
            .expect("Decryption failed");
        let plaintext_str = String::from_utf8(plaintext).expect("Valid UTF-8");

        // Verify "PIN:amount" format
        let parts: Vec<&str> = plaintext_str.split(':').collect();
        assert_eq!(parts.len(), 2, "Plaintext should be PIN:amount");

        let pin: u16 = parts[0].parse().expect("PIN should be numeric");
        assert!((1000..10000).contains(&pin), "PIN should be 4 digits");

        let decoded_amount: u64 = parts[1].parse().expect("Amount should be numeric");
        assert_eq!(decoded_amount, amount, "Decoded amount must match input");
    }
}
