//! Package signatures. The author signs the SHA-256 of the package archive with an Ed25519 key, and the signature
//! travels next to the package as `verso.sig`. The server pins the key of the first signed version of a namespace
//! (`author/...`) and then accepts versions of that namespace only with the same key, signed.

use std::io::Read;

use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The signature file in a tool's directory; it is not packed.
pub const FILE: &str = "verso.sig";
/// The HTTP header that carries the signature when a package is installed: `KEY.SIGNATURE` in hex.
pub const HEADER: &str = "verso-signature";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signature {
    /// The public key in hex.
    pub key: String,
    pub signature: String,
}

/// A new private key in PKCS#8.
pub fn generate() -> Result<Vec<u8>, String> {
    let pair = Ed25519KeyPair::generate().map_err(|_| "cannot generate a key")?;
    Ok(pair.to_pkcs8().map_err(|_| "cannot encode the key")?.as_ref().to_vec())
}

/// SHA-256 of an archive in hex, as the server computes it.
pub fn digest(mut archive: impl Read) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut archive, &mut hash)?;
    Ok(hex(&hash.finalize()))
}

/// What is signed: the digest with a prefix, so that the signature means nothing elsewhere.
fn message(digest: &str) -> Vec<u8> {
    format!("verso-package-v1 {digest}").into_bytes()
}

impl Signature {
    pub fn sign(pkcs8: &[u8], digest: &str) -> Result<Self, String> {
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|e| format!("not an Ed25519 key: {e}"))?;
        let signature = pair.sign(&message(digest));
        Ok(Self { key: hex(pair.public_key().as_ref()), signature: hex(signature.as_ref()) })
    }

    pub fn verify(&self, digest: &str) -> Result<(), String> {
        let (key, signature) = (unhex(&self.key)?, unhex(&self.signature)?);
        let key = UnparsedPublicKey::new(&ED25519, key);
        key.verify(&message(digest), &signature).map_err(|_| "the signature does not match the package".into())
    }

    pub fn header(&self) -> String {
        format!("{}.{}", self.key, self.signature)
    }

    pub fn from_header(text: &str) -> Result<Self, String> {
        let (key, signature) = text.split_once('.').ok_or("the signature header must be KEY.SIGNATURE")?;
        // The server compares keys as text.
        Ok(Self { key: key.to_ascii_lowercase(), signature: signature.into() })
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Result<Vec<u8>, String> {
    let bad = || format!("not hex: {}", text.chars().take(20).collect::<String>());
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return Err(bad());
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).map_err(|_| bad())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_and_refuses_changes() {
        let key = generate().unwrap();
        let signature = Signature::sign(&key, "abc").unwrap();
        signature.verify("abc").unwrap();
        assert!(signature.verify("abd").is_err());
        let other = Signature::sign(&generate().unwrap(), "abc").unwrap();
        assert!(Signature { key: other.key, ..signature.clone() }.verify("abc").is_err());
        assert_eq!(Signature::from_header(&signature.header()).unwrap(), signature);
        let upper = format!("{}.{}", signature.key.to_uppercase(), signature.signature);
        assert_eq!(Signature::from_header(&upper).unwrap(), signature, "keys are compared as lowercase text");
        assert!(unhex("0g").is_err() && unhex("abc").is_err());
    }
}
