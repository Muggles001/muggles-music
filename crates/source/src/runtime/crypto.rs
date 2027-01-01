//! 提供给脚本的加密函数。二进制内容一律用 Base64 传递。

use aes::{
    Aes128, Aes192, Aes256,
    cipher::{Array, BlockCipherEncrypt, BlockModeEncrypt, KeyInit, KeyIvInit, block_padding::Pkcs7},
};
use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use md5::{Digest, Md5};
use rsa::{Oaep, PublicKey, pkcs8::DecodePublicKey, rand_core::UnwrapErr};
use sha1::Sha1;

/// 与安卓的解码器一致，末尾的 `=` 可有可无。
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);
const MAX_RANDOM_BYTES: f64 = 4096.0;

type Result<T> = std::result::Result<T, &'static str>;

pub(super) fn md5(text: &str) -> String {
    hex(&Md5::digest(text))
}

pub(super) fn random(size: f64) -> Result<String> {
    if !(0.0..=MAX_RANDOM_BYTES).contains(&size) {
        return Err("随机数长度无效");
    }
    let mut bytes = vec![0; size as usize];
    getrandom::fill(&mut bytes).map_err(|_| "无法生成随机数")?;
    Ok(BASE64.encode(bytes))
}

/// 模式名含 `ecb` 时不填充，其余按 CBC 加 PKCS7 填充处理，与旧版一致。
pub(super) fn aes(data: &str, mode: &str, key: &str, iv: &str) -> Result<String> {
    let (data, key) = (decode(data)?, decode(key)?);
    let iv = if iv.is_empty() { vec![0; 16] } else { decode(iv)? };
    let is_ecb = mode.to_ascii_lowercase().contains("ecb");
    let encrypted = match key.len() {
        16 if is_ecb => ecb::<Aes128>(data, &key),
        24 if is_ecb => ecb::<Aes192>(data, &key),
        32 if is_ecb => ecb::<Aes256>(data, &key),
        16 => cbc_encrypt::<cbc::Encryptor<Aes128>>(&data, &key, &iv),
        24 => cbc_encrypt::<cbc::Encryptor<Aes192>>(&data, &key, &iv),
        32 => cbc_encrypt::<cbc::Encryptor<Aes256>>(&data, &key, &iv),
        _ => None,
    };
    encrypted.map(|bytes| BASE64.encode(bytes)).ok_or("AES 加密失败")
}

fn ecb<C: KeyInit + BlockCipherEncrypt>(mut data: Vec<u8>, key: &[u8]) -> Option<Vec<u8>> {
    let cipher = C::new_from_slice(key).ok()?;
    let mut blocks = data.chunks_exact_mut(C::block_size());
    for block in &mut blocks {
        cipher.encrypt_block(<&mut Array<u8, C::BlockSize>>::try_from(block).ok()?);
    }
    blocks.into_remainder().is_empty().then_some(data)
}

fn cbc_encrypt<C: KeyIvInit + BlockModeEncrypt>(data: &[u8], key: &[u8], iv: &[u8]) -> Option<Vec<u8>> {
    Some(C::new_from_slices(key, iv).ok()?.encrypt_padded_vec::<Pkcs7>(data))
}

pub(super) fn rsa(data: &str, key: &str) -> Result<String> {
    let key = key.replace("-----BEGIN PUBLIC KEY-----", "").replace("-----END PUBLIC KEY-----", "");
    let key = PublicKey::from_public_key_der(&decode(&key)?).map_err(|_| "RSA 公钥无效")?;
    let encrypted = key.encrypt(&mut UnwrapErr(getrandom::SysRng), Oaep::<Sha1>::new(), &decode(data)?);
    Ok(BASE64.encode(encrypted.map_err(|_| "RSA 加密失败")?))
}

pub(super) fn hex_to_base64(text: &str) -> Result<String> {
    let digits: Option<Vec<u32>> = text.chars().map(|digit| digit.to_digit(16)).collect();
    let digits = digits.filter(|digits| digits.len().is_multiple_of(2)).ok_or("十六进制内容无效")?;
    let bytes: Vec<u8> = digits.as_chunks().0.iter().map(|[high, low]| (high * 16 + low) as u8).collect();
    Ok(BASE64.encode(bytes))
}

pub(super) fn base64_to_hex(text: &str) -> Result<String> {
    Ok(hex(&decode(text)?))
}

fn decode(text: &str) -> Result<Vec<u8>> {
    let compact: String = text.split_ascii_whitespace().collect();
    BASE64.decode(compact).map_err(|_| "Base64 内容无效")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use rsa::{PrivateKey, pkcs8::EncodePublicKey};

    use super::*;

    fn base64(hex: &str) -> String {
        hex_to_base64(hex).unwrap()
    }

    #[test]
    fn md5_covers_utf8_text() {
        assert_eq!(md5("hello"), "5d41402abc4b2a76b9719d911017c592");
        assert_eq!(md5("音乐").len(), 32);
    }

    /// NIST SP 800-38A 的标准数据。
    #[test]
    fn aes_matches_the_published_vectors() {
        let key = base64("2b7e151628aed2a6abf7158809cf4f3c");
        let data = base64("6bc1bee22e409f96e93d7e117393172a");
        let ecb = aes(&data, "aes-128-ecb", &key, "").unwrap();
        assert_eq!(base64_to_hex(&ecb).unwrap(), "3ad77bb40d7a3660a89ecaf32466ef97");
        let iv = base64("000102030405060708090a0b0c0d0e0f");
        let cbc = base64_to_hex(&aes(&data, "aes-128-cbc", &key, &iv).unwrap()).unwrap();
        assert!(cbc.starts_with("7649abac8119b246cee98e9b12e9197d"));
        assert_eq!(cbc.len(), 64);
    }

    #[test]
    fn aes_rejects_wrong_lengths() {
        assert!(aes(&base64("00"), "aes-128-ecb", &base64(&"00".repeat(16)), "").is_err());
        assert!(aes("", "aes-128-cbc", &base64("00"), "").is_err());
    }

    #[test]
    fn rsa_output_can_be_decrypted_by_the_key_owner() {
        let private = PrivateKey::new(&mut UnwrapErr(getrandom::SysRng), 1024).unwrap();
        let public = private.to_public_key().to_public_key_pem(rsa::pkcs8::LineEnding::LF).unwrap();
        let encrypted = rsa(&BASE64.encode("secret"), &public).unwrap();
        assert_eq!(private.decrypt(Oaep::<Sha1>::new(), &decode(&encrypted).unwrap()).unwrap(), b"secret");
    }

    #[test]
    fn base64_accepts_missing_padding_and_line_breaks() {
        assert_eq!(base64_to_hex("YW\nI").unwrap(), "6162");
        assert!(base64_to_hex("*").is_err());
        assert!(hex_to_base64("abc").is_err() && hex_to_base64("zz").is_err());
    }

    #[test]
    fn random_length_is_limited() {
        assert_eq!(decode(&random(16.0).unwrap()).unwrap().len(), 16);
        assert!(random(4097.0).is_err() && random(-1.0).is_err() && random(f64::NAN).is_err());
    }
}
