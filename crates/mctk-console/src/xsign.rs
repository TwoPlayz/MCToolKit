//! Signing an Xbox 360 `CON ` package as a console does, with the key in a keyvault (`KV.bin`, decrypted) that
//! the user provides. No key comes with this tool.
//!
//! The header carries the console's certificate (0x004, 0x1A8 bytes) and, after it, an RSA-1024 signature
//! (PKCS#1 v1.5, SHA-1) of the bytes 0x22C..0x344, which hold the hash of the rest of the header. Big numbers
//! in the certificate and keyvault are 64-bit words, the least significant first, each big-endian; the
//! signature is stored the other way round, least significant byte first. (Checked against a package a console
//! signed: its signature verifies with its own certificate read like this.)

use std::cmp::Ordering;

use crate::ps3_crypto::sha1;
use crate::{Error, bad};

const CERTIFICATE: usize = 0x1A8;
const SIGNATURE: usize = 0x80;
const MODULUS: usize = 0x80;

/// A number as 32-bit digits, the least significant first, with no zero digits at the top.
type Big = Vec<u32>;

fn trim(mut a: Big) -> Big {
    while a.last() == Some(&0) {
        a.pop();
    }
    a
}

fn from_le(bytes: &[u8]) -> Big {
    trim(bytes.chunks(4).map(|c| c.iter().rev().fold(0u32, |v, &b| v << 8 | u32::from(b))).collect())
}

/// A number stored as big-endian 64-bit words, the least significant word first.
fn from_words(bytes: &[u8]) -> Big {
    let le: Vec<u8> = bytes.chunks(8).flat_map(|w| w.iter().rev().copied()).collect();
    from_le(&le)
}

fn to_le(a: &[u32], len: usize) -> Vec<u8> {
    let mut out: Vec<u8> = a.iter().flat_map(|d| d.to_le_bytes()).collect();
    out.resize(len, 0);
    out
}

fn order(a: &[u32], b: &[u32]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

fn add(a: &[u32], b: &[u32]) -> Big {
    let mut out = Vec::with_capacity(a.len().max(b.len()) + 1);
    let mut carry = 0u64;
    for i in 0..a.len().max(b.len()) {
        carry += u64::from(*a.get(i).unwrap_or(&0)) + u64::from(*b.get(i).unwrap_or(&0));
        out.push(carry as u32);
        carry >>= 32;
    }
    out.push(carry as u32);
    trim(out)
}

/// `a - b`, for `a >= b`.
fn sub(a: &[u32], b: &[u32]) -> Big {
    let mut borrow = 0i64;
    let out = a
        .iter()
        .enumerate()
        .map(|(i, &d)| {
            let v = i64::from(d) - i64::from(*b.get(i).unwrap_or(&0)) - borrow;
            borrow = i64::from(v < 0);
            v as u32
        })
        .collect();
    trim(out)
}

fn mul(a: &[u32], b: &[u32]) -> Big {
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, &y) in b.iter().enumerate() {
            carry += u64::from(x) * u64::from(y) + u64::from(out[i + j]);
            out[i + j] = carry as u32;
            carry >>= 32;
        }
        out[i + b.len()] = carry as u32;
    }
    trim(out)
}

/// `a mod m`, a bit at a time: plenty for one signature.
fn rem(a: &[u32], m: &[u32]) -> Big {
    let mut r: Big = Vec::new();
    for bit in (0..a.len() * 32).rev() {
        let mut carry = a[bit / 32] >> (bit % 32) & 1;
        for d in r.iter_mut() {
            let out = *d >> 31;
            *d = *d << 1 | carry;
            carry = out;
        }
        if carry != 0 {
            r.push(carry);
        }
        if order(&r, m) != Ordering::Less {
            r = sub(&r, m);
        }
    }
    r
}

fn pow(base: &[u32], exponent: &[u32], m: &[u32]) -> Big {
    let base = rem(base, m);
    let mut out: Big = vec![1];
    for bit in (0..exponent.len() * 32).rev() {
        out = rem(&mul(&out, &out), m);
        if exponent[bit / 32] >> (bit % 32) & 1 != 0 {
            out = rem(&mul(&out, &base), m);
        }
    }
    out
}

/// The parts of a keyvault that signing needs.
pub struct KeyVault {
    certificate: Vec<u8>,
    n: Big,
    e: Big,
    p: Big,
    q: Big,
    dp: Big,
    dq: Big,
    /// The inverse of `q` modulo `p`.
    qinv: Big,
}

impl KeyVault {
    /// Reads a decrypted keyvault: the console's certificate and the private key that matches it, wherever in
    /// the file they are.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        for at in 0..bytes.len().saturating_sub(CERTIFICATE) {
            let certificate = &bytes[at..at + CERTIFICATE];
            if certificate[..2] != [0x01, 0xA8] || certificate[0x24..0x28] != [0, 1, 0, 1] {
                continue;
            }
            let modulus = &certificate[0x28..0x28 + MODULUS];
            // The private key: a count of words (16), the public exponent, 8 bytes, then the same modulus and
            // the five halves.
            let key = (0..bytes.len().saturating_sub(0x1D0))
                .find(|&k| bytes[k..k + 8] == [0, 0, 0, 0x10, 0, 1, 0, 1] && &bytes[k + 0x10..k + 0x90] == modulus);
            let Some(k) = key else { continue };
            let part = |from: usize, len: usize| from_words(&bytes[k + from..k + from + len]);
            return Ok(KeyVault {
                certificate: certificate.to_vec(),
                n: part(0x10, MODULUS),
                e: vec![0x0001_0001],
                p: part(0x90, 0x40),
                q: part(0xD0, 0x40),
                dp: part(0x110, 0x40),
                dq: part(0x150, 0x40),
                qinv: part(0x190, 0x40),
            });
        }
        Err(bad("not a keyvault: it needs a decrypted KV.bin, with the console's certificate and private key"))
    }

    /// The signature of `data`, as a package holds it.
    fn sign(&self, data: &[u8]) -> Result<Vec<u8>, Error> {
        // PKCS#1 v1.5: 00 01 FF..FF 00, what the hash is, the hash.
        let mut block = vec![0xFFu8; MODULUS];
        let tail = [&[0x00, 0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2B, 0x0E, 0x03, 0x02, 0x1A, 0x05, 0x00, 0x04, 0x14][..], &sha1(data)].concat();
        block[0] = 0;
        block[1] = 1;
        block[MODULUS - tail.len()..].copy_from_slice(&tail);
        block.reverse();
        let message = from_le(&block);
        if self.p.is_empty() || self.q.is_empty() {
            return Err(bad("the keyvault's private key is empty"));
        }
        // With the two primes apart (the Chinese remainder theorem).
        let m1 = pow(&message, &self.dp, &self.p);
        let m2 = pow(&message, &self.dq, &self.q);
        let m2_mod_p = rem(&m2, &self.p);
        let difference = if order(&m1, &m2_mod_p) == Ordering::Less { sub(&add(&m1, &self.p), &m2_mod_p) } else { sub(&m1, &m2_mod_p) };
        let h = rem(&mul(&self.qinv, &difference), &self.p);
        let signature = add(&m2, &mul(&h, &self.q));
        if pow(&signature, &self.e, &self.n) != message {
            return Err(bad("the keyvault's private key does not match its certificate"));
        }
        Ok(to_le(&signature, SIGNATURE))
    }

    /// Signs a package whose hashes are already right, putting this console's certificate in it.
    /// The console's number goes into the header too, unless `keep_console` says the one there was asked for.
    pub fn resign(&self, package: &mut [u8], keep_console: bool) -> Result<(), Error> {
        if package.len() < 0x344 || &package[..4] != b"CON " {
            return Err(bad("only a console-signed (CON) package can be re-signed"));
        }
        if !keep_console {
            package[0x36C..0x371].copy_from_slice(&self.certificate[2..7]);
        }
        // The header's hash is what is signed for.
        crate::stfs::hash_header(package)?;
        let signature = self.sign(&package[0x22C..0x344])?;
        package[0x004..0x004 + CERTIFICATE].copy_from_slice(&self.certificate);
        package[0x1AC..0x1AC + SIGNATURE].copy_from_slice(&signature);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arithmetic_matches_the_machine() {
        let big = |v: u128| trim((0..4).map(|i| (v >> (32 * i)) as u32).collect());
        let (a, b, m) = (0x1234_5678_9ABC_DEF0_u128, 0xFEDC_BA98_7654_3210_u128, 0xFFFF_FFFF_FFC5_u128);
        assert_eq!(mul(&big(a), &big(b)), big(a * b));
        assert_eq!(rem(&big(a * b), &big(m)), big(a * b % m));
        assert_eq!(add(&big(a), &big(b)), big(a + b));
        assert_eq!(sub(&big(b), &big(a)), big(b - a));
        // Fermat: a^(p-1) = 1 modulo the prime 2^61 - 1.
        let p = (1u128 << 61) - 1;
        assert_eq!(pow(&big(3), &big(p - 1), &big(p)), big(1));
        assert_eq!(from_words(&[0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1]), big(2 + (1 << 64)));
    }
}
