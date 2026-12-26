//! Takes the place where a photo was taken out of its file, and nothing else.
//!
//! The position is in the EXIF data (a TIFF structure with a directory of its own for GPS) and may be again in the XMP data
//! (XML). Both are blanked where they are: the file keeps its size and its structure, and every other byte, so the
//! picture, its colour profile, the copyright and the camera's data stay as they were. This works for each format that
//! holds them as they are: JPEG, WebP, AVIF and PNG. In a PNG, text may also be compressed; XMP and EXIF kept that way
//! are left out as a whole.

/// EXIF's tag for the address of the GPS directory.
const GPS: u16 = 0x8825;

/// The file without its position; none when it has none.
pub fn without_location(file: &[u8]) -> Option<Vec<u8>> {
    if super::is_png(file) {
        return png(file);
    }
    let mut out = file.to_vec();
    blank(&mut out).then_some(out)
}

fn blank(bytes: &mut [u8]) -> bool {
    // A file may hold several pictures, each with its own data: a preview, or the brightness map of an HDR photo.
    let mut found = false;
    for at in 0..bytes.len().saturating_sub(8) {
        match bytes[at] {
            b'I' if bytes[at..].starts_with(b"II*\0") => found |= exif(&mut bytes[at..], false).is_some(),
            b'M' if bytes[at..].starts_with(b"MM\0*") => found |= exif(&mut bytes[at..], true).is_some(),
            b':' => found |= xmp(bytes, at),
            _ => {}
        }
    }
    found
}

/// Blanks the GPS directory of the TIFF structure that `t` begins with. None when there is no such structure (four bytes
/// that look like its start are nothing rare in a large file) or no position in it.
fn exif(t: &mut [u8], big: bool) -> Option<()> {
    fn get<const N: usize>(t: &[u8], at: usize) -> Option<[u8; N]> {
        t.get(at..at.checked_add(N)?)?.try_into().ok()
    }
    let short = |t: &[u8], at| {
        get(t, at).map(|b| {
            if big {
                u16::from_be_bytes(b)
            } else {
                u16::from_le_bytes(b)
            }
        })
    };
    let long = |t: &[u8], at| {
        get(t, at).map(|b| if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) } as usize)
    };
    // The entries of a directory: tag, type, how many, value or its address. All must be sound.
    let entries = |t: &[u8], at: usize| -> Option<Vec<(usize, u16, usize)>> {
        let count = usize::from(short(t, at)?);
        if !(1..=1000).contains(&count) {
            return None;
        }
        (0..count)
            .map(|i| {
                let at = at + 2 + i * 12;
                let size = match short(t, at + 2)? {
                    1 | 2 | 6 | 7 => 1,
                    3 | 8 => 2,
                    4 | 9 | 11 | 13 => 4,
                    5 | 10 | 12 => 8,
                    _ => return None,
                };
                Some((at, short(t, at)?, long(t, at + 4)?.checked_mul(size)?))
            })
            .collect()
    };
    let first = long(t, 4)?;
    let (link, ..) = entries(t, first)?.into_iter().find(|(_, tag, _)| *tag == GPS)?;
    let gps = long(t, link + 8)?;
    let all = entries(t, gps)?;
    for (at, _, size) in &all {
        if *size > 4
            && let Some(from) = long(t, at + 8)
            && let Some(value) = from.checked_add(*size).and_then(|to| t.get_mut(from..to))
        {
            value.fill(0);
        }
    }
    // A directory with nothing in it.
    t.get_mut(gps..gps + 2 + all.len() * 12)?.fill(0);
    Some(())
}

/// Blanks `exif:GPSLatitude="…"` or `<exif:GPSLatitude>…</exif:GPSLatitude>` around the colon at `at`, also as drones
/// write it (`drone-dji:GpsLatitude`, `drone-dji:Latitude`).
fn xmp(bytes: &mut [u8], at: usize) -> bool {
    const LONGEST: usize = 500;
    let name = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    let local = &bytes[at + 1..];
    if ![&b"GPS"[..], b"Gps", b"Latitude", b"Longitude"]
        .iter()
        .any(|n| local.starts_with(n))
    {
        return false;
    }
    let from = at - bytes[..at].iter().rev().take(LONGEST).take_while(|b| name(b)).count();
    let after = at + 1 + local.iter().take(LONGEST).take_while(|b| name(b)).count();
    if from == at || from == 0 {
        return false;
    }
    let text = &bytes[after..bytes.len().min(after + LONGEST)];
    let find = |t: &[u8], what: &[u8]| t.windows(what.len()).position(|w| w == what);
    let (from, to) = if bytes[from - 1] == b'<' {
        let end = [b"</", &bytes[from..after], b">"].concat();
        let Some(i) = find(text, &end) else { return false };
        (from - 1, after + i + end.len())
    } else {
        let Some(open) = text.iter().position(|b| !b.is_ascii_whitespace() && *b != b'=') else {
            return false;
        };
        let quote = text[open];
        if !matches!(quote, b'"' | b'\'') || !text[..open].contains(&b'=') {
            return false;
        }
        let Some(i) = text[open + 1..].iter().position(|b| *b == quote) else {
            return false;
        };
        (from, after + open + 1 + i + 1)
    };
    // Text has no such bytes: this is no XMP, or the edge of a part of it.
    if bytes[from..to].iter().any(|b| *b < b'\t') {
        return false;
    }
    bytes[from..to].fill(b' ');
    true
}

/// A PNG is a row of chunks (length, name, data, checksum).
fn png(file: &[u8]) -> Option<Vec<u8>> {
    const START: usize = 8;
    let mut out = file[..START].to_vec();
    let mut rest = &file[START..];
    let mut found = false;
    while let Some((length, _)) = rest.split_first_chunk::<4>() {
        let size = (u32::from_be_bytes(*length) as usize).checked_add(12)?;
        // Cut off, or no chunk: the rest stays as it is.
        let Some((chunk, next)) = rest.split_at_checked(size) else {
            break;
        };
        let (kind, data) = (&chunk[4..8], &chunk[8..size - 4]);
        let packed = match kind {
            b"zTXt" | b"tEXt" => data.starts_with(b"Raw profile type "),
            // Its keyword, a zero, then whether it is compressed.
            b"iTXt" => data.starts_with(b"XML:com.adobe.xmp\0\x01"),
            _ => false,
        };
        // Such a raw profile can also be the colours'.
        if packed && !data.starts_with(b"Raw profile type ic") {
            found = true;
        } else {
            let at = out.len();
            out.extend_from_slice(chunk);
            if matches!(kind, b"eXIf" | b"iTXt" | b"tEXt") && blank(&mut out[at + 8..at + size - 4]) {
                found = true;
                let sum = checksum(&out[at + 4..at + size - 4]);
                out[at + size - 4..].copy_from_slice(&sum.to_be_bytes());
            }
        }
        rest = next;
    }
    out.extend_from_slice(rest);
    found.then_some(out)
}

/// PNG's checksum (CRC-32), over a chunk's name and data.
fn checksum(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |sum, b| {
        (0..8).fold(sum ^ u32::from(*b), |s, _| {
            if s & 1 == 1 { (s >> 1) ^ 0xedb8_8320 } else { s >> 1 }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EXIF with a camera's name and a position (latitude 52° 31' 12").
    fn tiff(big: bool) -> Vec<u8> {
        let s = |n: u16| if big { n.to_be_bytes() } else { n.to_le_bytes() };
        let l = |n: u32| if big { n.to_be_bytes() } else { n.to_le_bytes() };
        let mut t = if big { b"MM\0*".to_vec() } else { b"II*\0".to_vec() };
        t.extend(l(8));
        t.extend(s(2));
        for (tag, kind, count, value) in [(0x010f, 2, 6, 38), (GPS, 4, 1, 44)] {
            t.extend([&s(tag)[..], &s(kind), &l(count), &l(value)].concat());
        }
        t.extend(l(0));
        t.extend(b"Canon\0");
        t.extend(s(1));
        t.extend([&s(2)[..], &s(5), &l(3), &l(62)].concat());
        t.extend(l(0));
        for n in [52, 1, 31, 1, 12, 1] {
            t.extend(l(n));
        }
        t
    }

    fn has(file: &[u8], what: &[u8]) -> bool {
        file.windows(what.len()).any(|w| w == what)
    }

    #[test]
    fn exif_loses_only_the_position() {
        for big in [false, true] {
            let t = tiff(big);
            let place = t[62..].to_vec();
            let file = [b"\xff\xd8before Exif\0\0", &t[..], b"II*\0 the picture MM\0*"].concat();
            let out = without_location(&file).unwrap();
            assert_eq!(out.len(), file.len());
            assert!(has(&out, b"Canon") && !has(&out, &place));
            let at = 15 + 44;
            assert_eq!(
                (&out[..at], &out[at + 14..at + 18]),
                (&file[..at], &file[at + 14..at + 18])
            );
            assert_eq!(&out[15 + 86..], &file[15 + 86..]);
            assert_eq!(without_location(&out), None, "nothing left to blank");
        }
    }

    #[test]
    fn xmp_loses_only_the_position() {
        let file = br#"<rdf:Description exif:GPSLatitude="52,31.2N" dc:rights="Me" drone-dji:Longitude = '13.4'>
            <exif:GPSLongitude>13,24.1E</exif:GPSLongitude><dc:title>GPSLatitude: a poem</dc:title></rdf:Description>"#;
        let out = String::from_utf8(without_location(file).unwrap()).unwrap();
        assert_eq!(out.len(), file.len());
        for gone in ["52,31", "13.4", "13,24"] {
            assert!(!out.contains(gone), "{out}");
        }
        assert!(
            out.contains(r#"dc:rights="Me""#)
                && out.contains("<dc:title>GPSLatitude: a poem</dc:title></rdf:Description>")
        );
    }

    #[test]
    fn png_stays_sound() {
        let chunk = |kind: &[u8], data: &[u8]| {
            let named = [kind, data].concat();
            [
                &(data.len() as u32).to_be_bytes()[..],
                &named,
                &checksum(&named).to_be_bytes(),
            ]
            .concat()
        };
        let mut plain = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(4, 4)
            .write_to(&mut plain, image::ImageFormat::Png)
            .unwrap();
        let plain = plain.into_inner();
        assert_eq!(without_location(&plain), None);
        // After the header, which takes 25 bytes.
        let (head, rest) = plain.split_at(33);
        let file = [
            head,
            &chunk(b"eXIf", &tiff(true)),
            &chunk(b"iTXt", b"XML:com.adobe.xmp\0\x01\0\0\0packed"),
            rest,
        ]
        .concat();
        let out = without_location(&file).unwrap();
        assert!(has(&out, b"Canon") && !has(&out, &tiff(true)[62..]) && !has(&out, b"packed"));
        let expected = [head, &chunk(b"eXIf", &without_location(&tiff(true)).unwrap()), rest].concat();
        assert_eq!(out, expected);
        assert!(image::load_from_memory(&out).is_ok());
    }

    #[test]
    fn broken_data_is_left_alone() {
        for broken in [
            &b"II*\0\xff\xff\xff\xff\0\0\0\0"[..],
            b"II*\0",
            b"",
            b"\x89PNG\r\n\x1a\n\xff\xff\xff\xffeXIf",
            b":GPS",
            b"<a:GPS",
        ] {
            assert_eq!(without_location(broken), None);
        }
        // Cut off at every place.
        let t = tiff(false);
        for n in 0..t.len() {
            without_location(&t[..n]);
        }
    }
}
