//! A self-signed certificate for signing documents, written as DER.

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match content.len() {
        n @ 0..=127 => out.push(n as u8),
        n => {
            let bytes: Vec<u8> = n.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
            out.push(0x80 | bytes.len() as u8);
            out.extend(bytes);
        }
    }
    out.extend_from_slice(content);
    out
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const SHA256_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];

fn algorithm(oid: &[u8]) -> Vec<u8> {
    seq(&[tlv(0x06, oid), tlv(0x05, &[])])
}

fn name(common_name: &str) -> Vec<u8> {
    let attribute = seq(&[tlv(0x06, COMMON_NAME), tlv(0x0c, common_name.as_bytes())]);
    seq(&[tlv(0x31, &attribute)])
}

/// `YYYYMMDDHHMMSS` in UTC.
pub fn utc_digits(unix: i64) -> String {
    let (days, secs) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}{:02}{:02}{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

fn time(unix: i64) -> Vec<u8> {
    let digits = utc_digits(unix);
    // Certificates write years before 2050 with two digits.
    if digits.as_str() < "2050" {
        tlv(0x17, format!("{}Z", &digits[2..]).as_bytes())
    } else {
        tlv(0x18, format!("{digits}Z").as_bytes())
    }
}

/// The part of the certificate that gets signed.
pub fn to_be_signed(common_name: &str, serial: [u8; 16], public_key: &[u8], from: i64, until: i64) -> Vec<u8> {
    let mut serial = serial;
    // Positive, and not shortened by a leading zero.
    serial[0] = serial[0] & 0x7f | 0x40;
    let key = [&[0][..], public_key].concat();
    let extensions = seq(&[
        seq(&[tlv(0x06, BASIC_CONSTRAINTS), tlv(0x01, &[0xff]), tlv(0x04, &seq(&[]))]),
        // Digital signature and non-repudiation.
        seq(&[tlv(0x06, KEY_USAGE), tlv(0x01, &[0xff]), tlv(0x04, &tlv(0x03, &[6, 0xc0]))]),
    ]);
    seq(&[
        tlv(0xa0, &tlv(0x02, &[2])),
        tlv(0x02, &serial),
        algorithm(SHA256_RSA),
        name(common_name),
        seq(&[time(from), time(until)]),
        name(common_name),
        seq(&[algorithm(RSA), tlv(0x03, &key)]),
        tlv(0xa3, &extensions),
    ])
}

pub fn assemble(to_be_signed: Vec<u8>, signature: &[u8]) -> Vec<u8> {
    seq(&[to_be_signed, algorithm(SHA256_RSA), tlv(0x03, &[&[0][..], signature].concat())])
}

/// Length of the DER value at the start of `bytes`, if its length is stated.
pub fn der_length(bytes: &[u8]) -> Option<usize> {
    let first = *bytes.get(1)?;
    if first < 0x80 {
        return Some(2 + usize::from(first));
    }
    let n = usize::from(first & 0x7f);
    if n == 0 || n > 4 {
        return None;
    }
    let len = bytes.get(2..2 + n)?.iter().fold(0, |acc, b| acc << 8 | usize::from(*b));
    Some(2 + n + len)
}
