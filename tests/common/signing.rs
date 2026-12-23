//! Synthetic RS256 test vectors without committed private key material.
//!
//! `ring` 0.17 does not expose runtime RSA key generation, and tests must not commit a private
//! key. Instead this helper uses a deliberately weak, public-only synthetic modulus
//! `n = 3^1292` (exactly 2048 bits) with public exponent `e = 5`. Because `n` is a prime power
//! whose factorization is public, the matching private exponent `d = 5^-1 mod phi(n)` is derived
//! at test runtime; nothing secret is stored in the repository. Tokens signed here exist only to
//! exercise the project's RS256/JWKS validator and are not valid for any real service.

#![allow(dead_code)]

use std::sync::OnceLock;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};

const LIMBS: usize = 32;
const MODULUS_EXPONENT: usize = 1292;
const PUBLIC_EXPONENT: u64 = 5;
const TEST_KID: &str = "test-key-1";

type Limbs = [u64; LIMBS];

struct SyntheticKey {
    n: Limbs,
    n0_inv: u64,
    d: Limbs,
    r2: Limbs,
}

fn key() -> &'static SyntheticKey {
    static KEY: OnceLock<SyntheticKey> = OnceLock::new();
    KEY.get_or_init(build_key)
}

fn build_key() -> SyntheticKey {
    let n = power_of_three(MODULUS_EXPONENT);
    assert_eq!(bit_length(&n), 2048, "synthetic modulus must be 2048 bits");

    // n / 3 = 3^(K-1), phi(3^K) = 2 * 3^(K-1).
    let n_over_three = div_small(&n, 3);
    let phi = mul_small(&n_over_three, 2);

    // Find k in 1..=4 so that 1 + k*phi is divisible by 5; then d = (1 + k*phi)/5 is the inverse
    // of 5 modulo phi.
    let phi_mod_five = remainder_small(&phi, 5);
    let mut k = 0u64;
    for candidate in 1..=4 {
        if (1 + candidate * phi_mod_five).is_multiple_of(5) {
            k = candidate;
            break;
        }
    }
    assert!(k >= 1, "no inverse multiplier for public exponent");
    let mut numerator = [0u64; LIMBS + 1];
    numerator[..LIMBS].copy_from_slice(&phi);
    mul_small_slice(&mut numerator, k);
    numerator[0] = numerator[0]
        .checked_add(1)
        .expect("numerator has room for the carry");
    let quotient = div_small_slice(&numerator, 5);
    assert_eq!(quotient[LIMBS], 0, "private exponent must fit the modulus");
    let mut d = [0u64; LIMBS];
    d.copy_from_slice(&quotient[..LIMBS]);

    let n0_inv = montgomery_n0(&n);
    let mut r2 = [0u64; LIMBS];
    r2[0] = 1;
    for _ in 0..(2 * LIMBS * 64) {
        double_mod(&mut r2, &n);
    }

    SyntheticKey { n, n0_inv, d, r2 }
}

/// Public JWKS document that matches tokens produced by [`sign_id_token`].
pub fn jwks() -> Value {
    json!({
        "keys": [{
            "kty": "RSA",
            "kid": TEST_KID,
            "alg": "RS256",
            "use": "sig",
            "n": URL_SAFE_NO_PAD.encode(limbs_to_be(&key().n)),
            "e": URL_SAFE_NO_PAD.encode([PUBLIC_EXPONENT as u8])
        }]
    })
}

/// Sign `claims` with the synthetic test key, including `header` verbatim.
pub fn sign_id_token(header: &Value, claims: &Value) -> String {
    let header_json = serde_json::to_string(header).expect("header JSON");
    let header_segment = URL_SAFE_NO_PAD.encode(header_json.as_bytes());
    let base_payload = serde_json::to_string(claims).expect("claims JSON");

    // The synthetic modulus is a power of 3, so the 5th root exists only when the PKCS#1 block
    // is not divisible by 3. Trailing JSON whitespace changes the hash without changing claims.
    for spaces in 0..8 {
        let mut payload_json = base_payload.clone();
        payload_json.push_str(&" ".repeat(spaces));
        let payload_segment = URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
        let signing_input = format!("{header_segment}.{payload_segment}");
        let block = pkcs1_block(signing_input.as_bytes());
        if remainder_bytes_by_three(&block) == 0 {
            continue;
        }
        let base = limbs_from_be(&block);
        let signature = modpow(&base, key());
        let signature_segment = URL_SAFE_NO_PAD.encode(limbs_to_be(&signature));
        return format!("{signing_input}.{signature_segment}");
    }
    panic!("could not find a payload encoding invertible under the synthetic test modulus");
}

/// Sign with the default kid used by the synthetic JWKS and `alg = "RS256"`.
pub fn sign_rs256(claims: &Value) -> String {
    sign_id_token(
        &json!({"alg": "RS256", "typ": "JWT", "kid": TEST_KID}),
        claims,
    )
}

/// Sign with an explicit header, defaulting header objects to `alg = RS256` and the test kid
/// only when the caller supplies them.
pub fn sign_with_header(header: &Value, claims: &Value) -> String {
    sign_id_token(header, claims)
}

fn pkcs1_block(message: &[u8]) -> [u8; 256] {
    const PREFIX: [u8; 19] = [
        0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01,
        0x05, 0x00, 0x04, 0x20,
    ];
    let hash = digest(&SHA256, message);
    let mut block = [0u8; 256];
    block[0] = 0;
    block[1] = 1;
    let padding_len = block.len() - PREFIX.len() - hash.as_ref().len() - 3;
    for byte in &mut block[2..2 + padding_len] {
        *byte = 0xff;
    }
    block[2 + padding_len] = 0;
    let start = 3 + padding_len;
    block[start..start + PREFIX.len()].copy_from_slice(&PREFIX);
    block[start + PREFIX.len()..].copy_from_slice(hash.as_ref());
    block
}

fn remainder_bytes_by_three(bytes: &[u8; 256]) -> u32 {
    // 256 is a power of 2 and 256 mod 3 == 1, so the value mod 3 is the byte sum mod 3.
    bytes.iter().map(|&byte| u32::from(byte)).sum::<u32>() % 3
}

fn modpow(base: &Limbs, key: &SyntheticKey) -> Limbs {
    let one = {
        let mut value = [0u64; LIMBS];
        value[0] = 1;
        value
    };
    let base_mont = mont_mul(base, &key.r2, &key.n, key.n0_inv);
    let mut acc = mont_mul(&one, &key.r2, &key.n, key.n0_inv);
    let bits = bit_length(&key.d);
    for bit_index in (0..bits).rev() {
        acc = mont_mul(&acc, &acc, &key.n, key.n0_inv);
        if get_bit(&key.d, bit_index) {
            acc = mont_mul(&acc, &base_mont, &key.n, key.n0_inv);
        }
    }
    mont_mul(&acc, &one, &key.n, key.n0_inv)
}

fn mont_mul(a: &Limbs, b: &Limbs, n: &Limbs, n0_inv: u64) -> Limbs {
    let mut t = [0u64; 2 * LIMBS + 2];
    for i in 0..LIMBS {
        let mut carry: u128 = 0;
        for j in 0..LIMBS {
            let sum = u128::from(t[i + j]) + u128::from(a[i]) * u128::from(b[j]) + carry;
            t[i + j] = sum as u64;
            carry = sum >> 64;
        }
        let mut index = i + LIMBS;
        while carry != 0 {
            let sum = u128::from(t[index]) + carry;
            t[index] = sum as u64;
            carry = sum >> 64;
            index += 1;
        }
    }
    for i in 0..LIMBS {
        let factor = t[i].wrapping_mul(n0_inv);
        let mut carry: u128 = 0;
        for j in 0..LIMBS {
            let sum = u128::from(t[i + j]) + u128::from(factor) * u128::from(n[j]) + carry;
            t[i + j] = sum as u64;
            carry = sum >> 64;
        }
        let mut index = i + LIMBS;
        while carry != 0 {
            let sum = u128::from(t[index]) + carry;
            t[index] = sum as u64;
            carry = sum >> 64;
            index += 1;
        }
    }
    let mut result = [0u64; LIMBS + 2];
    result[..LIMBS].copy_from_slice(&t[LIMBS..2 * LIMBS]);
    result[LIMBS] = t[2 * LIMBS];
    result[LIMBS + 1] = t[2 * LIMBS + 1];
    assert_eq!(result[LIMBS + 1], 0, "reduction carried too far");
    let mut modulus = [0u64; LIMBS + 2];
    modulus[..LIMBS].copy_from_slice(n);
    if compare_limbs(&result, &modulus) != std::cmp::Ordering::Less {
        subtract_limbs(&mut result, &modulus);
    }
    assert!(result[LIMBS..].iter().all(|&limb| limb == 0));
    let mut out = [0u64; LIMBS];
    out.copy_from_slice(&result[..LIMBS]);
    out
}

fn montgomery_n0(n: &Limbs) -> u64 {
    let mut inverse = 1u64;
    for _ in 0..6 {
        inverse = inverse.wrapping_mul(2u64.wrapping_sub(n[0].wrapping_mul(inverse)));
    }
    inverse.wrapping_neg()
}

fn double_mod(value: &mut Limbs, n: &Limbs) {
    let mut carry = 0u64;
    for limb in value.iter_mut() {
        let next = *limb >> 63;
        *limb = (*limb << 1) | carry;
        carry = next;
    }
    if carry != 0 || compare_limbs(value, n) != std::cmp::Ordering::Less {
        subtract_limbs_wrapping(value, n);
    }
}

fn power_of_three(exponent: usize) -> Limbs {
    let mut value = [0u64; LIMBS];
    value[0] = 1;
    for _ in 0..exponent {
        mul_small_assign(&mut value, 3);
    }
    value
}

fn mul_small(value: &Limbs, factor: u64) -> Limbs {
    let mut out = *value;
    mul_small_assign(&mut out, factor);
    out
}

fn mul_small_assign(value: &mut Limbs, factor: u64) {
    let mut carry = 0u128;
    for limb in value.iter_mut() {
        let product = u128::from(*limb) * u128::from(factor) + carry;
        *limb = product as u64;
        carry = product >> 64;
    }
    assert_eq!(carry, 0, "small multiplication overflowed the limb array");
}

fn mul_small_slice(value: &mut [u64], factor: u64) {
    let mut carry = 0u128;
    for limb in value.iter_mut() {
        let product = u128::from(*limb) * u128::from(factor) + carry;
        *limb = product as u64;
        carry = product >> 64;
    }
    assert_eq!(carry, 0, "small multiplication overflowed the limb slice");
}

fn div_small(value: &Limbs, divisor: u64) -> Limbs {
    let mut out = [0u64; LIMBS];
    let mut remainder = 0u128;
    for index in (0..LIMBS).rev() {
        let current = (remainder << 64) | u128::from(value[index]);
        out[index] = (current / u128::from(divisor)) as u64;
        remainder = current % u128::from(divisor);
    }
    assert_eq!(remainder, 0, "value is not divisible by {divisor}");
    out
}

fn div_small_slice(value: &[u64], divisor: u64) -> Vec<u64> {
    let mut out = vec![0u64; value.len()];
    let mut remainder = 0u128;
    for index in (0..value.len()).rev() {
        let current = (remainder << 64) | u128::from(value[index]);
        out[index] = (current / u128::from(divisor)) as u64;
        remainder = current % u128::from(divisor);
    }
    assert_eq!(remainder, 0, "value is not divisible by {divisor}");
    out
}

fn remainder_small(value: &Limbs, divisor: u64) -> u64 {
    let mut remainder = 0u128;
    for index in (0..LIMBS).rev() {
        let current = (remainder << 64) | u128::from(value[index]);
        remainder = current % u128::from(divisor);
    }
    remainder as u64
}

fn bit_length(value: &Limbs) -> usize {
    for index in (0..LIMBS).rev() {
        if value[index] != 0 {
            return index * 64 + (64 - value[index].leading_zeros() as usize);
        }
    }
    0
}

fn get_bit(value: &Limbs, bit: usize) -> bool {
    (value[bit / 64] >> (bit % 64)) & 1 == 1
}

fn compare_limbs(left: &[u64], right: &[u64]) -> std::cmp::Ordering {
    assert_eq!(left.len(), right.len());
    for index in (0..left.len()).rev() {
        match left[index].cmp(&right[index]) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    std::cmp::Ordering::Equal
}

fn subtract_limbs_wrapping(left: &mut [u64], right: &[u64]) {
    let _ = subtract_limbs_checked(left, right);
}

fn subtract_limbs(left: &mut [u64], right: &[u64]) {
    let borrow = subtract_limbs_checked(left, right);
    assert_eq!(borrow, 0, "limb subtraction underflowed");
}

fn subtract_limbs_checked(left: &mut [u64], right: &[u64]) -> u64 {
    assert_eq!(left.len(), right.len());
    let mut borrow = 0u64;
    for index in 0..left.len() {
        let (first, second) = left[index].overflowing_sub(right[index]);
        let (result, third) = first.overflowing_sub(borrow);
        left[index] = result;
        borrow = u64::from(second || third);
    }
    borrow
}

fn limbs_from_be(bytes: &[u8; 256]) -> Limbs {
    let mut out = [0u64; LIMBS];
    for (index, chunk) in bytes.as_chunks::<8>().0.iter().rev().enumerate() {
        out[index] = u64::from_be_bytes(*chunk);
    }
    out
}

fn limbs_to_be(value: &Limbs) -> [u8; 256] {
    let mut out = [0u8; 256];
    for (index, &limb) in value.iter().enumerate() {
        let end = 256 - index * 8;
        let start = end - 8;
        out[start..end].copy_from_slice(&limb.to_be_bytes());
    }
    out
}
