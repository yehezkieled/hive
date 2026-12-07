//! Tile 2 (protocol.md section 10.6): start a program through Windows' "run as
//! administrator" verb, so Windows shows its own admin prompt.
//!
//! The session helper starts Windows PowerShell with the signed-in user's own token and
//! has it call `Start-Process -Verb RunAs`. The script is passed as `-EncodedCommand`
//! (base64 of UTF-16LE), so no quoting of the command line is involved; inside the script
//! the program and its arguments, which come only from the settings file, are single-quoted
//! PowerShell strings, in which the only special characters are `'` itself and the four
//! typographic quotes PowerShell reads as `'` (U+2018, U+2019, U+201A, U+201B); each is
//! written twice.

/// The arguments for `powershell.exe` that start `program` with `args` elevated.
pub fn runas_arguments(program: &str, args: &str) -> String {
    let mut script = format!("Start-Process -FilePath {} -Verb RunAs", quote(program));
    if !args.is_empty() {
        script.push_str(" -ArgumentList ");
        script.push_str(&quote(args));
    }
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!(
        "-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand {}",
        base64(&utf16)
    )
}

/// A PowerShell single-quoted string.
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for c in text.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(arguments: &str) -> String {
        let b64 = arguments.rsplit(' ').next().unwrap();
        let mut bits = Vec::new();
        for c in b64.bytes().filter(|c| *c != b'=') {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                _ => 63,
            };
            bits.push(v);
        }
        let mut bytes = Vec::new();
        for q in bits.chunks(4) {
            let n = q
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, v)| n | u32::from(*v) << (18 - 6 * i));
            for i in 0..q.len() - 1 {
                bytes.push((n >> (16 - 8 * i)) as u8);
            }
        }
        let units: Vec<u16> = bytes
            .chunks(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn base64_matches_rfc_4648() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), encoded);
        }
    }

    #[test]
    fn the_script_quotes_the_settings_values() {
        let a = runas_arguments(r"C:\Program Files\wt.exe", "-p 'PowerShell' ; calc");
        assert!(a.starts_with(
            "-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand "
        ));
        assert_eq!(
            decode(&a),
            r"Start-Process -FilePath 'C:\Program Files\wt.exe' -Verb RunAs -ArgumentList '-p ''PowerShell'' ; calc'"
        );
        assert_eq!(
            decode(&runas_arguments(r"C:\wt.exe", "")),
            r"Start-Process -FilePath 'C:\wt.exe' -Verb RunAs"
        );
    }

    #[test]
    fn typographic_quotes_cannot_end_the_string() {
        let a = runas_arguments(
            "C:\\Users\\O\u{2019}Brien\\app.exe",
            "\u{2018}a\u{201A}b\u{201B} ; calc",
        );
        assert_eq!(
            decode(&a),
            "Start-Process -FilePath 'C:\\Users\\O\u{2019}\u{2019}Brien\\app.exe' -Verb RunAs \
             -ArgumentList '\u{2018}\u{2018}a\u{201A}\u{201A}b\u{201B}\u{201B} ; calc'"
        );
    }
}
