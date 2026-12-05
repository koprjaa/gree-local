// Project: gree-local
// File: src/wire.rs
// Description: Packet encryption (AES-ECB and AES-GCM) as greeclimate does it.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::py::dumps;
use aes::cipher::{
    block_padding::NoPadding, block_padding::Pkcs7, BlockModeDecrypt, BlockModeEncrypt, KeyInit,
};
use aes::Aes128;
use aes_gcm::{AeadInOut, Aes128Gcm};
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::{engine::general_purpose::STANDARD, Engine};

/// Units send base64 with non-zero trailing bits now and then; Python accepts that, so do we.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);
use serde_json::Value;

const ECB_KEY: &[u8] = b"a3K8Bx%2r8Y7#xDh";
const GCM_KEY: &[u8] = b"{yxAHAY_Lm6pbC/<";
const GCM_NONCE: [u8; 12] = [
    0x54, 0x40, 0x78, 0x44, 0x49, 0x67, 0x5a, 0x51, 0x6c, 0x5e, 0x63, 0x13,
];
const GCM_AAD: &[u8] = b"qualcomm-test";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Ecb,
    Gcm,
}

#[derive(Clone, Debug)]
pub struct Cipher {
    pub kind: Kind,
    pub key: Vec<u8>,
}

impl Cipher {
    /// Cipher with the well-known key used for scanning and the first bind.
    pub fn generic(kind: Kind) -> Self {
        let key = if kind == Kind::Ecb { ECB_KEY } else { GCM_KEY };
        Cipher {
            kind,
            key: key.to_vec(),
        }
    }

    pub fn with_key(kind: Kind, key: &str) -> Self {
        Cipher {
            kind,
            key: key.as_bytes().to_vec(),
        }
    }

    fn aes_key(&self) -> Result<[u8; 16], String> {
        <[u8; 16]>::try_from(self.key.as_slice())
            .map_err(|_| "the device key must be 16 bytes".to_string())
    }

    /// Returns the base64 ciphertext and, for GCM, the base64 tag.
    pub fn encrypt(&self, data: &Value) -> Result<(String, Option<String>), String> {
        let key = self.aes_key()?;
        let text = dumps(data);
        match self.kind {
            Kind::Ecb => {
                let enc = ecb::Encryptor::<Aes128>::new(&key.into())
                    .encrypt_padded_vec::<Pkcs7>(text.as_bytes());
                Ok((STANDARD.encode(enc), None))
            }
            Kind::Gcm => {
                let mut buf = text.into_bytes();
                let tag = gcm(&key)
                    .encrypt_inout_detached(&GCM_NONCE.into(), GCM_AAD, buf.as_mut_slice().into())
                    .map_err(|e| e.to_string())?;
                Ok((STANDARD.encode(buf), Some(STANDARD.encode(tag))))
            }
        }
    }

    /// Decrypts like greeclimate: the GCM tag is not checked, and everything
    /// after the last '}' (padding) is dropped.
    pub fn decrypt(&self, b64: &str) -> Result<Value, String> {
        let key = self.aes_key()?;
        let mut data = STANDARD.decode(b64).map_err(|e| e.to_string())?;
        match self.kind {
            Kind::Ecb => {
                data = ecb::Decryptor::<Aes128>::new(&key.into())
                    .decrypt_padded_vec::<NoPadding>(&data)
                    .map_err(|e| e.to_string())?;
            }
            Kind::Gcm => {
                // GCM encryption is CTR keystream XOR, so "encrypting" the
                // ciphertext yields the plaintext; the tag it computes is unused.
                gcm(&key)
                    .encrypt_inout_detached(&GCM_NONCE.into(), GCM_AAD, data.as_mut_slice().into())
                    .map_err(|e| e.to_string())?;
            }
        }
        let text = String::from_utf8(data).map_err(|e| e.to_string())?;
        let end = text.rfind('}').ok_or("substring not found")?;
        let tail = &text[end + 1..];
        let text = if tail.is_empty() {
            text.clone()
        } else {
            text.replace(tail, "")
        };
        serde_json::from_str(&text).map_err(|e| e.to_string())
    }
}

impl Cipher {
    /// GCM decryption that rejects a packet whose tag does not match.
    /// `decrypt` above skips the check to stay byte-compatible with greeclimate;
    /// the automation uses this one.
    pub fn decrypt_verified(&self, b64: &str, tag_b64: &str) -> Result<Value, String> {
        if self.kind != Kind::Gcm {
            return self.decrypt(b64);
        }
        let key = self.aes_key()?;
        let mut data = LENIENT.decode(b64).map_err(|e| e.to_string())?;
        let tag = LENIENT.decode(tag_b64).map_err(|e| e.to_string())?;
        let tag: [u8; 16] = tag.try_into().map_err(|_| "GCM tag must be 16 bytes")?;
        gcm(&key)
            .decrypt_inout_detached(
                &GCM_NONCE.into(),
                GCM_AAD,
                data.as_mut_slice().into(),
                &tag.into(),
            )
            .map_err(|_| "GCM tag mismatch".to_string())?;
        serde_json::from_slice(&data).map_err(|e| e.to_string())
    }
}

fn gcm(key: &[u8; 16]) -> Aes128Gcm {
    Aes128Gcm::new(&(*key).into())
}
