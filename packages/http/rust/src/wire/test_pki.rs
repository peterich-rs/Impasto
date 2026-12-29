//! Minimal pure-Rust X.509 v3 (Ed25519) test PKI for real `rustls` / `rustls-webpki` TLS tests.

use std::net::IpAddr;

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _};
use base64::Engine as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sha2::{Digest as _, Sha256};

const OID_ED25519: &[u8] = &[0x06, 0x03, 0x2b, 0x65, 0x70];
const OID_CN: &[u8] = &[0x06, 0x03, 0x55, 0x04, 0x03];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x13];
const OID_KEY_USAGE: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x0f];
const OID_EXT_KEY_USAGE: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x25];
const OID_SERVER_AUTH: &[u8] = &[0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const OID_SAN: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x11];

pub(crate) struct TestCert {
    pub(crate) cert_der: CertificateDer<'static>,
    pub(crate) pkcs8_der: Vec<u8>,
    pub(crate) spki_der: Vec<u8>,
    pub(crate) cn: String,
    key: Ed25519KeyPair,
}

impl TestCert {
    pub(crate) fn private_key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.pkcs8_der.clone()))
    }

    pub(crate) fn spki_pin(&self) -> String {
        let digest = Sha256::digest(&self.spki_der);
        format!(
            "sha256/{}",
            base64::engine::general_purpose::STANDARD.encode(digest)
        )
    }

    pub(crate) fn cross_sign_intermediate(
        existing: &TestCert,
        issuer: &TestCert,
        serial: u64,
    ) -> Self {
        let key = Ed25519KeyPair::from_pkcs8(&existing.pkcs8_der)
            .unwrap_or_else(|e| panic!("reload ed25519 pkcs8: {e:?}"));
        build_cert(
            existing.cn.clone(),
            existing.pkcs8_der.clone(),
            key,
            Some(issuer),
            serial,
            true,
            &[],
            &[],
            "250101000000Z",
            "350101000000Z",
        )
    }
}

pub(crate) fn generate_ca(cn: &str, serial: u64) -> TestCert {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .unwrap_or_else(|e| panic!("generate ed25519 ca: {e:?}"));
    let pkcs8_der = pkcs8.as_ref().to_vec();
    let key = Ed25519KeyPair::from_pkcs8(&pkcs8_der)
        .unwrap_or_else(|e| panic!("parse ed25519 ca: {e:?}"));
    build_cert(
        cn.to_owned(),
        pkcs8_der,
        key,
        None,
        serial,
        true,
        &[],
        &[],
        "250101000000Z",
        "350101000000Z",
    )
}

pub(crate) fn generate_intermediate(cn: &str, issuer: &TestCert, serial: u64) -> TestCert {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .unwrap_or_else(|e| panic!("generate ed25519 intermediate: {e:?}"));
    let pkcs8_der = pkcs8.as_ref().to_vec();
    let key = Ed25519KeyPair::from_pkcs8(&pkcs8_der)
        .unwrap_or_else(|e| panic!("parse ed25519 intermediate: {e:?}"));
    build_cert(
        cn.to_owned(),
        pkcs8_der,
        key,
        Some(issuer),
        serial,
        true,
        &[],
        &[],
        "250101000000Z",
        "350101000000Z",
    )
}

pub(crate) fn generate_leaf(
    cn: &str,
    issuer: &TestCert,
    serial: u64,
    dns_names: &[&str],
    ip_addrs: &[IpAddr],
) -> TestCert {
    generate_leaf_with_validity(
        cn,
        issuer,
        serial,
        dns_names,
        ip_addrs,
        "250101000000Z",
        "350101000000Z",
    )
}

pub(crate) fn generate_leaf_with_validity(
    cn: &str,
    issuer: &TestCert,
    serial: u64,
    dns_names: &[&str],
    ip_addrs: &[IpAddr],
    not_before: &str,
    not_after: &str,
) -> TestCert {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .unwrap_or_else(|e| panic!("generate ed25519 leaf: {e:?}"));
    let pkcs8_der = pkcs8.as_ref().to_vec();
    let key = Ed25519KeyPair::from_pkcs8(&pkcs8_der)
        .unwrap_or_else(|e| panic!("parse ed25519 leaf: {e:?}"));
    build_cert(
        cn.to_owned(),
        pkcs8_der,
        key,
        Some(issuer),
        serial,
        false,
        dns_names,
        ip_addrs,
        not_before,
        not_after,
    )
}

#[expect(clippy::too_many_arguments, reason = "test certificate builder helper")]
fn build_cert(
    cn: String,
    pkcs8_der: Vec<u8>,
    key: Ed25519KeyPair,
    issuer: Option<&TestCert>,
    serial: u64,
    is_ca: bool,
    dns_names: &[&str],
    ip_addrs: &[IpAddr],
    not_before: &str,
    not_after: &str,
) -> TestCert {
    let alg_id = der_seq(OID_ED25519);
    let spki_der = der_seq(&concat(&[
        &alg_id,
        &der_bit_string(key.public_key().as_ref()),
    ]));
    let subject_name = der_cn_name(&cn);
    let issuer_name = issuer.map_or_else(|| subject_name.clone(), |ca| der_cn_name(&ca.cn));

    let mut exts = Vec::new();
    // BasicConstraints (critical = true)
    let bc_val = if is_ca {
        der_seq(&[0x01, 0x01, 0xff])
    } else {
        der_seq(&[])
    };
    exts.push(der_extension(OID_BASIC_CONSTRAINTS, true, &bc_val));

    // KeyUsage (critical = true)
    let ku_bits = if is_ca {
        // keyCertSign (bit 5) | cRLSign (bit 6) => 0x06 with 1 unused bit
        der_raw_bit_string(1, &[0x06])
    } else {
        // digitalSignature (bit 0) => 0x80 with 7 unused bits
        der_raw_bit_string(7, &[0x80])
    };
    exts.push(der_extension(OID_KEY_USAGE, true, &ku_bits));

    if !is_ca {
        // ExtendedKeyUsage: id-kp-serverAuth
        let eku = der_seq(OID_SERVER_AUTH);
        exts.push(der_extension(OID_EXT_KEY_USAGE, false, &eku));

        if !dns_names.is_empty() || !ip_addrs.is_empty() {
            let mut entries = Vec::new();
            for dns in dns_names {
                entries.extend_from_slice(&der_tlv(0x82, dns.as_bytes()));
            }
            for ip in ip_addrs {
                match ip {
                    IpAddr::V4(v4) => entries.extend_from_slice(&der_tlv(0x87, &v4.octets())),
                    IpAddr::V6(v6) => entries.extend_from_slice(&der_tlv(0x87, &v6.octets())),
                }
            }
            exts.push(der_extension(OID_SAN, false, &der_seq(&entries)));
        }
    }

    let exts_seq = der_seq(&concat_owned(&exts));
    let exts_field = der_tlv(0xa3, &exts_seq);

    let version = der_tlv(0xa0, &der_int_u64(2)); // v3
    let serial_der = der_int_u64(serial);
    let validity = der_seq(&concat(&[
        &der_tlv(0x17, not_before.as_bytes()),
        &der_tlv(0x17, not_after.as_bytes()),
    ]));

    let tbs = der_seq(&concat(&[
        &version,
        &serial_der,
        &alg_id,
        &issuer_name,
        &validity,
        &subject_name,
        &spki_der,
        &exts_field,
    ]));

    let signing_key = issuer.map_or(&key, |ca| &ca.key);
    let sig = signing_key.sign(&tbs);
    let cert_bytes = der_seq(&concat(&[&tbs, &alg_id, &der_bit_string(sig.as_ref())]));

    TestCert {
        cert_der: CertificateDer::from(cert_bytes),
        pkcs8_der,
        spki_der,
        cn,
        key,
    }
}

fn der_cn_name(cn: &str) -> Vec<u8> {
    let atv = der_seq(&concat(&[OID_CN, &der_tlv(0x0c, cn.as_bytes())]));
    let rdn = der_tlv(0x31, &atv);
    der_seq(&rdn)
}

fn der_extension(oid: &[u8], critical: bool, value: &[u8]) -> Vec<u8> {
    let octet = der_tlv(0x04, value);
    if critical {
        der_seq(&concat(&[oid, &[0x01, 0x01, 0xff], &octet]))
    } else {
        der_seq(&concat(&[oid, &octet]))
    }
}

fn der_seq(contents: &[u8]) -> Vec<u8> {
    der_tlv(0x30, contents)
}

fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
    der_raw_bit_string(0, bytes)
}

fn der_raw_bit_string(unused_bits: u8, bytes: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(1 + bytes.len());
    buf.push(unused_bits);
    buf.extend_from_slice(bytes);
    der_tlv(0x03, &buf)
}

fn der_int_u64(value: u64) -> Vec<u8> {
    let raw = value.to_be_bytes();
    let start = raw.iter().position(|&b| b != 0).unwrap_or(raw.len() - 1);
    let mut bytes = Vec::with_capacity(raw.len() - start + 1);
    if raw[start] & 0x80 != 0 {
        bytes.push(0);
    }
    bytes.extend_from_slice(&raw[start..]);
    der_tlv(0x02, &bytes)
}

fn der_tlv(tag: u8, contents: &[u8]) -> Vec<u8> {
    let len = contents.len();
    let mut out = Vec::with_capacity(1 + 5 + len);
    out.push(tag);
    if let Ok(short) = u8::try_from(len)
        && short < 0x80
    {
        out.push(short);
    } else {
        let len_bytes = len.to_be_bytes();
        let start = len_bytes
            .iter()
            .position(|&b| b != 0)
            .unwrap_or(len_bytes.len() - 1);
        let slice = &len_bytes[start..];
        let count = u8::try_from(slice.len()).unwrap_or(0);
        out.push(0x80 | count);
        out.extend_from_slice(slice);
    }
    out.extend_from_slice(contents);
    out
}

fn concat(parts: &[&[u8]]) -> Vec<u8> {
    let total: usize = parts.iter().map(|part| part.len()).sum();
    let mut out = Vec::with_capacity(total);
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

fn concat_owned(parts: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = parts.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}
