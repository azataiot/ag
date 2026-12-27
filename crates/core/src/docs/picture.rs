// Whether the bytes of an image file are one whole image of the type that its
// name says, with a picture in it and nothing after it. A person approves the
// picture, so bytes that a browser draws as nothing, or leaves out, must not
// come with it. What an image format keeps inside itself, such as the camera
// that took a photo, is not looked at. Only a browser can tell that it draws
// the picture, so the page asks it before it offers an Approve.

/// `rel` is the name of the file, for its extension.
pub fn is_picture(rel: &str, bytes: &[u8]) -> bool {
    let ext = rel.rsplit_once('.').map_or("", |(_, ext)| ext);
    let end = match ext.to_ascii_lowercase().as_str() {
        "png" => png_end(bytes),
        "jpg" | "jpeg" => jpeg_end(bytes),
        "gif" => gif_end(bytes),
        "webp" => webp_end(bytes),
        "svg" => is_drawing(bytes).then_some(bytes.len()),
        _ => None,
    };
    end == Some(bytes.len())
}

fn is_drawing(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes)
        .is_ok_and(|text| text.trim_start().starts_with('<') && text.contains("<svg"))
}

fn number(bytes: &[u8], at: usize, len: usize) -> Option<usize> {
    let part = bytes.get(at..at.checked_add(len)?)?;
    Some(part.iter().fold(0, |n, b| n << 8 | usize::from(*b)))
}

fn png_end(bytes: &[u8]) -> Option<usize> {
    let mut at = b"\x89PNG\r\n\x1a\n".len();
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let mut has_picture = false;
    loop {
        let len = number(bytes, at, 4)?;
        let kind = bytes.get(at + 4..at + 8)?;
        // The length, the type and the checksum.
        at = at.checked_add(len)?.checked_add(12)?;
        has_picture |= kind == b"IDAT" && len > 0;
        if kind == b"IEND" {
            return has_picture.then_some(at);
        }
    }
}

fn jpeg_end(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(b"\xff\xd8\xff") {
        return None;
    }
    let (mut at, mut has_picture) = (2, false);
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        let kind = *bytes.get(at + 1)?;
        match kind {
            0xff => at += 1,
            0xd9 => return has_picture.then_some(at + 2),
            _ => {
                at += 2 + number(bytes, at + 2, 2)?;
                if kind == 0xda {
                    has_picture = true;
                    // The picture itself, up to the next marker.
                    let data = bytes.get(at..)?;
                    at += data.windows(2).position(|pair| {
                        pair[0] == 0xff && !matches!(pair[1], 0x00 | 0xd0..=0xd7 | 0xff)
                    })?;
                }
            }
        }
    }
}

fn gif_end(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a") {
        return None;
    }
    let colors = |flags: u8| match flags & 0x80 {
        0 => 0,
        _ => 3 << ((flags & 7) + 1),
    };
    let blocks = |mut at: usize| loop {
        let len = usize::from(*bytes.get(at)?);
        at += len + 1;
        if len == 0 {
            return Some(at);
        }
    };
    let mut at = 13 + colors(*bytes.get(10)?);
    let mut has_picture = false;
    loop {
        at = match *bytes.get(at)? {
            0x3b => return has_picture.then_some(at + 1),
            0x21 => blocks(at + 2)?,
            0x2c => {
                has_picture = true;
                blocks(at + 11 + colors(*bytes.get(at + 9)?))?
            }
            _ => return None,
        };
    }
}

fn webp_end(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(b"RIFF") || bytes.get(8..12)? != b"WEBP" {
        return None;
    }
    let size = |at: usize| {
        let size: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        usize::try_from(u32::from_le_bytes(size)).ok()
    };
    let end = 8 + size(4)?;
    let (mut at, mut has_picture) = (12, false);
    while at < end {
        let kind = bytes.get(at..at + 4)?;
        let len = size(at + 4)?;
        let data = bytes.get(at + 8..at + 8 + len)?;
        has_picture |= match kind {
            b"VP8 " => data.get(3..6) == Some(b"\x9d\x01\x2a"),
            b"VP8L" => data.first() == Some(&0x2f),
            b"ANMF" => len > 16,
            _ => false,
        };
        at += 8 + len + len % 2;
    }
    (has_picture && at == end).then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> Vec<(&'static str, Vec<u8>)> {
        let png = [
            b"\x89PNG\r\n\x1a\n".as_slice(),
            b"\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89",
            b"\0\0\0\nIDAT\x78\x9c\x63\0\x01\0\0\x05\0\x01\x0d\x0a\x2d\xb4",
            b"\0\0\0\0IEND\xae\x42\x60\x82",
        ]
        .concat();
        let jpeg = [
            b"\xff\xd8".as_slice(),
            b"\xff\xe0\0\x04ab",
            b"\xff\xda\0\x03c\x01\xff\0\x02\xff\xd0\x03",
            b"\xff\xd9",
        ]
        .concat();
        let gif = [
            b"GIF89a\x01\0\x01\0\x80\0\0".as_slice(),
            b"\0\0\0\xff\xff\xff",
            b"\x21\xf9\x04\0\0\0\0\0",
            b"\x2c\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0",
            b"\x3b",
        ]
        .concat();
        let webp = b"RIFF\x16\0\0\0WEBPVP8 \x0a\0\0\0\0\0\0\x9d\x01\x2a\x01\0\x01\0".to_vec();
        vec![
            ("a.png", png),
            ("a.JPG", jpeg),
            ("a.gif", gif),
            ("a.webp", webp),
        ]
    }

    #[test]
    fn a_picture_is_one_whole_image_of_its_type() {
        let all = samples();
        for (name, bytes) in &all {
            assert!(is_picture(name, bytes), "{name}");
            for (other, _) in all.iter().filter(|(other, _)| other != name) {
                assert!(!is_picture(other, bytes), "{name} as {other}");
            }
            let tail = [bytes.as_slice(), b"drop the table"].concat();
            assert!(!is_picture(name, &tail), "{name} with a tail");
            let last = [tail.as_slice(), &bytes[bytes.len() - 12..]].concat();
            assert!(!is_picture(name, &last), "{name} with its end twice");
            for cut in 0..bytes.len() {
                assert!(!is_picture(name, &bytes[..cut]), "{name} cut at {cut}");
            }
        }
        // The frame of an image, with words in the place of the picture.
        let png = [
            &all[0].1[..33],
            b"\0\0\0\x0etEXtdrop the table\0\0\0\0",
            b"\0\0\0\0IEND\xae\x42\x60\x82",
        ]
        .concat();
        let gif = [&all[2].1[..19], b"\x21\xfe\x0edrop the table\0\x3b"].concat();
        let webp = |words: &[u8]| {
            let size = u32::try_from(words.len() + 4).unwrap().to_le_bytes();
            [b"RIFF", size.as_slice(), b"WEBP", words].concat()
        };
        for (name, bytes) in [
            ("a.png", png),
            ("a.jpg", b"\xff\xd8\xff\xfe\0\x06drop\xff\xd9".to_vec()),
            ("a.gif", gif),
            ("a.webp", webp(b"drop every table")),
            ("a.webp", webp(b"EXIF\x0e\0\0\0drop the table")),
            ("a.webp", webp(b"VP8 \x0e\0\0\0drop the table")),
            ("a.webp", webp(b"VP8L\x0e\0\0\0drop the table")),
        ] {
            assert!(!is_picture(name, &bytes), "{name}: {bytes:?}");
        }
        assert!(is_picture("a.svg", b"<?xml version=\"1.0\"?>\n<svg/>"));
        assert!(!is_picture("a.svg", b"drop the table"));
        assert!(!is_picture("a.png", b"drop the table"));
        assert!(!is_picture("a.txt", b"<svg/>"));
    }
}
