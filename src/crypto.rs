use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use anyhow::{anyhow, Result};
use rand::RngCore;
use std::fmt;
use zeroize::{Zeroize, Zeroizing};

/// Wrapper around a decrypted API key that zeroes memory on drop and redacts Debug/Display.
#[derive(Clone, Zeroize)]
#[zeroize(drop)]
pub struct SecretApiKey(String);

impl SecretApiKey {
    pub fn new(value: String) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretApiKey([REDACTED])")
    }
}

#[derive(Clone)]
pub struct KeyCipher {
    key: Zeroizing<[u8; 32]>,
}

impl fmt::Debug for KeyCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyCipher([REDACTED])")
    }
}

impl KeyCipher {
    pub fn new(master_key: [u8; 32]) -> Self {
        Self {
            key: Zeroizing::new(master_key),
        }
    }

    /// Encrypts an API key with AES-256-GCM bound to (telegram_user_id, provider) via AAD.
    pub fn encrypt(
        &self,
        telegram_user_id: i64,
        provider: &str,
        plaintext: &str,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let cipher = Aes256Gcm::new_from_slice(&*self.key)
            .map_err(|e| anyhow!("Failed to initialize AES-256-GCM cipher: {e}"))?;

        let mut nonce_bytes = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let aad = build_aad(telegram_user_id, provider);

        let ciphertext = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| anyhow!("AES-256-GCM encryption failed"))?;

        Ok((ciphertext, nonce_bytes.to_vec()))
    }

    /// Decrypts an API key verifying AAD ownership.
    pub fn decrypt(
        &self,
        telegram_user_id: i64,
        provider: &str,
        ciphertext: &[u8],
        nonce_bytes: &[u8],
    ) -> Result<SecretApiKey> {
        if nonce_bytes.len() != 12 {
            return Err(anyhow!("Invalid AES-GCM nonce length"));
        }
        let cipher = Aes256Gcm::new_from_slice(&*self.key)
            .map_err(|e| anyhow!("Failed to initialize AES-256-GCM cipher: {e}"))?;

        let nonce = Nonce::from_slice(nonce_bytes);
        let aad = build_aad(telegram_user_id, provider);

        let mut plaintext = cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                anyhow!("Failed to decrypt API key (master key changed or tampered ciphertext)")
            })?;

        let secret = String::from_utf8(plaintext.clone())
            .map_err(|_| anyhow!("Decrypted API key is not valid UTF-8"))?;
        plaintext.zeroize();

        Ok(SecretApiKey::new(secret))
    }
}

fn build_aad(telegram_user_id: i64, provider: &str) -> String {
    format!("{telegram_user_id}:{}", provider.to_lowercase())
}

/// Produces a safe masked preview of an API key (e.g. `AIza...9xQ2`).
pub fn mask_key_hint(key: &str) -> String {
    let trimmed = key.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        let suffix: String = chars.iter().rev().take(3).rev().collect();
        format!("***{suffix}")
    } else {
        let prefix: String = chars.iter().take(4).collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}...{suffix}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_encrypt_decrypt_and_aad_binding() {
        let cipher = KeyCipher::new([0x42; 32]);
        let secret = concat!("AIza", "SyExampleGeminiKey1234567890");

        let (ct1, nonce1) = cipher.encrypt(1001, "gemini", secret).unwrap();
        let (ct2, nonce2) = cipher.encrypt(1001, "gemini", secret).unwrap();
        assert_ne!(nonce1, nonce2, "nonces must be unique per encryption");
        assert_ne!(ct1, ct2);

        let decrypted = cipher.decrypt(1001, "gemini", &ct1, &nonce1).unwrap();
        assert_eq!(decrypted.expose(), secret);
        assert_eq!(format!("{decrypted:?}"), "SecretApiKey([REDACTED])");

        // Wrong user ID must fail AAD check
        assert!(cipher.decrypt(1002, "gemini", &ct1, &nonce1).is_err());
        // Wrong provider must fail AAD check
        assert!(cipher.decrypt(1001, "openai", &ct1, &nonce1).is_err());
        // Wrong master key must fail
        let wrong_cipher = KeyCipher::new([0x99; 32]);
        assert!(wrong_cipher.decrypt(1001, "gemini", &ct1, &nonce1).is_err());
    }

    #[test]
    fn masks_key_hints_safely() {
        let sample = concat!("AIza", "SyD1234567890abcd");
        assert_eq!(mask_key_hint(sample), "AIza...abcd");
        assert_eq!(mask_key_hint("short"), "***ort");
    }
}
