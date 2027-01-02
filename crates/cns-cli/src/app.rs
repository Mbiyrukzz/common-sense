//! What systems have to know about an app, apart from its page. TVs by Samsung and LG each look at one file in the folder, and
//! only at their own. For Android, `apk.rs` writes that, and for Windows `resources.rs`.

use std::{fs, io};

use aws_lc_rs::digest;
use png::{BitDepth, ColorType, Decoder, DecodingError, Encoder, Transformations};

use crate::paths::Shown;
use crate::project::App;

/// What the page and Samsung show of it.
pub const ICON: &str = "icon.png";

/// The pictures that LG wants instead, each with its width.
const FOR_LG: [(&str, usize); 2] = [("icon-80.png", 80), ("icon-130.png", 130)];

/// The file with the icon, and what is in it.
fn icon(app: &App) -> Result<(Vec<u8>, Picture), String> {
    let shown = app.icon.shown();
    let icon = fs::read(&app.icon).map_err(|error| format!("cannot read {shown}: {error}"))?;
    let picture = Picture::read(&icon);
    let picture = picture.map_err(|error| format!("cannot read {shown}: {error}"))?;
    Ok((icon, picture))
}

/// What Android shows of an app, as PNG files.
pub struct Pictures {
    pub icon: Vec<u8>,
    /// For TVs, which show a wide picture.
    pub banner: Vec<u8>,
}

pub fn for_android(app: &App) -> Result<Pictures, String> {
    let (icon, picture) = icon(app)?;
    Ok(Pictures {
        icon,
        banner: picture.banner(),
    })
}

/// The widths that Windows shows an icon with: in a list, in the bar with all programs, and on the desktop. Each also comes larger, for
/// screens with more dots.
const FOR_WINDOWS: [usize; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// An icon with one of these, in the form that is inside of a program.
pub struct Icon {
    pub width: usize,
    pub file: Vec<u8>,
}

pub fn for_windows(app: &App) -> Result<Vec<Icon>, String> {
    let (_, picture) = icon(app)?;
    Ok(FOR_WINDOWS.map(|width| picture.for_windows(width)).into())
}

/// All files of an app besides its page, by their names.
pub fn files(app: &App) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    let (icon, picture) = icon(app)?;
    let mut files = vec![
        ("config.xml", for_samsung(app).into_bytes()),
        ("appinfo.json", for_lg(app).into_bytes()),
        (ICON, icon),
    ];
    files.extend(FOR_LG.map(|(name, width)| (name, picture.resized(width).to_png())));
    Ok(files)
}

/// Writes a text such that it can be anywhere in HTML or XML.
pub fn escaped(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;").replace('"', "&quot;")
}

/// See <https://docs.tizen.org/application/web/tutorials/process/configuring-tizen-apps>.
fn for_samsung(app: &App) -> String {
    let App { id, version, .. } = app;
    let (title, package) = (escaped(&app.title), package(id));
    // This can have 52 letters.
    let name = id.rsplit('.').next().unwrap_or_default();
    let name = &name[..name.len().min(52)];
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<widget xmlns="http://www.w3.org/ns/widgets" xmlns:tizen="http://tizen.org/ns/widgets" id="http://{id}" version="{version}" viewmodes="maximized">
    <tizen:application id="{package}.{name}" package="{package}" required_version="5.5"/>
    <content src="index.html"/>
    <feature name="http://tizen.org/feature/screen.size.normal.1080.1920"/>
    <icon src="{ICON}"/>
    <name>{title}</name>
    <tizen:profile name="tv-samsung"/>
</widget>
"#
    )
}

/// Samsung knows an app by 10 letters or digits. These are always the same for one id, so a new version takes the place of the old
/// one.
fn package(id: &str) -> String {
    const LETTERS: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let digest = digest::digest(&digest::SHA256, id.as_bytes());
    let bytes = digest.as_ref().iter().take(10);
    bytes
        .map(|byte| char::from(LETTERS[usize::from(*byte) % LETTERS.len()]))
        .collect()
}

/// See <https://webostv.developer.lge.com/develop/references/appinfo-json>. With `disableBackHistoryAPI`, the program itself gets
/// the Back key.
fn for_lg(app: &App) -> String {
    let App { id, version, .. } = app;
    let title = serde_json::Value::from(app.title.as_str());
    let [(small, _), (large, _)] = FOR_LG;
    format!(
        r#"{{
    "id": "{id}",
    "version": "{version}",
    "type": "web",
    "main": "index.html",
    "title": {title},
    "icon": "{small}",
    "largeIcon": "{large}",
    "resolution": "1920x1080",
    "disableBackHistoryAPI": true
}}
"#
    )
}

/// A square picture. Each dot has red, green, blue, and how much of it one sees.
struct Picture {
    width: usize,
    dots: Vec<[u8; 4]>,
}

impl Picture {
    fn read(png: &[u8]) -> Result<Self, DecodingError> {
        let mut decoder = Decoder::new(io::Cursor::new(png));
        decoder.set_transformations(Transformations::normalize_to_color8());
        let mut reader = decoder.read_info()?;
        let mut bytes = vec![0; reader.output_buffer_size().unwrap_or_default()];
        let info = reader.next_frame(&mut bytes)?;
        let bytes = &bytes[..info.buffer_size()];
        let dots = bytes.chunks_exact(info.color_type.samples());
        let dots = dots.map(|dot| match *dot {
            [gray] => [gray, gray, gray, 255],
            [gray, seen] => [gray, gray, gray, seen],
            [red, green, blue] => [red, green, blue, 255],
            [red, green, blue, seen, ..] => [red, green, blue, seen],
            [] => [0; 4],
        });
        Ok(Picture {
            width: info.width as usize,
            dots: dots.collect(),
        })
    }

    /// The same picture with more or fewer dots. Each of them is what is on average in its place.
    fn resized(&self, width: usize) -> Picture {
        let from = self.width;
        // How much of each old dot is in the new one with this number, along one side. An old one is `width` wide here, and a new
        // one `from`, so all of these are whole numbers.
        let parts = |new: usize| {
            let (start, end) = (new * from, (new + 1) * from);
            (start / width..end.div_ceil(width)).map(move |old| {
                let (left, right) = (start.max(old * width), end.min((old + 1) * width));
                (old, (right - left) as u64)
            })
        };
        let dot = |x: usize, y: usize| {
            // A dot that nobody sees must not change the color of the others.
            let (mut colors, mut seen) = ([0; 3], 0);
            for (row, high) in parts(y) {
                for (column, wide) in parts(x) {
                    let old = self.dots[row * from + column];
                    let weight = high * wide * u64::from(old[3]);
                    seen += weight;
                    for (sum, color) in colors.iter_mut().zip(old) {
                        *sum += weight * u64::from(color);
                    }
                }
            }
            let average = |sum: u64, count: u64| ((sum + count / 2) / count.max(1)) as u8;
            let [red, green, blue] = colors.map(|sum| average(sum, seen));
            [red, green, blue, average(seen, (from * from) as u64)]
        };
        let dots = (0..width).flat_map(|y| (0..width).map(move |x| (x, y)));
        Picture {
            width,
            dots: dots.map(|(x, y)| dot(x, y)).collect(),
        }
    }

    /// The picture in the middle of a wider one, in the size that TVs with Android want. What is around it has the color of its corner.
    fn banner(&self) -> Vec<u8> {
        const SIZE: (usize, usize) = (320, 180);
        let (width, height) = SIZE;
        let small = self.resized(height);
        let around = match small.dots[0] {
            color @ [.., 255] => color,
            _ => [0, 0, 0, 255],
        };
        let side = vec![around; (width - height) / 2];
        let rows = small.dots.chunks(height);
        let rows = rows.flat_map(|row| [&side, row, &side].concat());
        to_png(width, &rows.collect::<Vec<_>>())
    }

    fn to_png(&self) -> Vec<u8> {
        to_png(self.width, &self.dots)
    }

    /// The largest one is a PNG file. Not everybody can read that for the others, so they have the older form, which is a BMP file
    /// without its start.
    fn for_windows(&self, width: usize) -> Icon {
        let picture = self.resized(width);
        if width == 256 {
            let file = picture.to_png();
            return Icon { width, file };
        }
        // Below the picture comes another one, with one bit for each dot. It says what nobody sees, for those who do not know that
        // colors can say it too. Each of its rows has whole numbers with 4 bytes.
        let below = vec![0; width.div_ceil(32) * 4 * width];
        let size = (width * width * 4 + below.len()) as u32;
        let (wide, high) = (width as u32, 2 * width as u32);
        // How long this is, one picture with 32 bits for each dot, and no colors in a list.
        let start = [40, wide, high, 32 << 16 | 1, 0, size, 0, 0, 0, 0];
        let mut file: Vec<u8> = start.iter().flat_map(|n| n.to_le_bytes()).collect();
        // The last row comes first.
        for [red, green, blue, seen] in picture.dots.chunks(width).rev().flatten() {
            file.extend([blue, green, red, seen]);
        }
        file.extend(below);
        Icon { width, file }
    }
}

fn to_png(width: usize, dots: &[[u8; 4]]) -> Vec<u8> {
    let mut png = Vec::new();
    let height = dots.len() / width;
    let mut encoder = Encoder::new(&mut png, width as u32, height as u32);
    encoder.set_color(ColorType::Rgba);
    encoder.set_depth(BitDepth::Eight);
    let written = encoder.write_header().and_then(|mut writer| {
        writer.write_image_data(dots.as_flattened())?;
        writer.finish()
    });
    written.expect("a Vec takes everything, and there are as many dots as it says");
    png
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn app(title: &str, id: &str) -> App {
        App {
            title: title.to_string(),
            id: id.to_string(),
            version: "1.2.3".to_string(),
            icon: Path::new("icon.png").to_path_buf(),
        }
    }

    #[test]
    fn what_tvs_know() {
        let samsung = for_samsung(&app("Up & \"down\"", "org.example.blocks"));
        for part in [
            r#" id="http://org.example.blocks" version="1.2.3" "#,
            r#"<name>Up &amp; &quot;down&quot;</name>"#,
            r#"<icon src="icon.png"/>"#,
        ] {
            assert!(samsung.contains(part), "{part}: {samsung}");
        }
        let package = package("org.example.blocks");
        assert!(package.len() == 10 && package.bytes().all(|byte| byte.is_ascii_alphanumeric()));
        let named = format!(r#"<tizen:application id="{package}.blocks" package="{package}" "#);
        assert!(samsung.contains(&named), "{samsung}");
        assert_ne!(package, super::package("org.example.block"));
        let long = for_samsung(&app("a", &format!("a.{}", "b".repeat(90))));
        assert!(long.contains(&format!(".{}\"", "b".repeat(52))), "{long}");

        let lg = for_lg(&app("Up & \"down\"\\", "org.example.blocks"));
        let lg: serde_json::Value = serde_json::from_str(&lg).unwrap();
        for (name, value) in [
            ("id", "org.example.blocks"),
            ("version", "1.2.3"),
            ("type", "web"),
            ("title", "Up & \"down\"\\"),
            ("icon", "icon-80.png"),
        ] {
            assert_eq!(lg[name], value);
        }
        assert_eq!(lg["disableBackHistoryAPI"], true);
    }

    #[test]
    fn icons_for_windows() {
        let picture = Picture {
            width: 16,
            dots: (0..=255).map(|i| [i, 1, 2, 255 - i]).collect(),
        };
        let Icon { width, file } = picture.for_windows(16);
        assert_eq!((width, file.len()), (16, 40 + 16 * 16 * 4 + 16 * 4));
        let start = [40, 0, 0, 0, 16, 0, 0, 0, 32, 0, 0, 0, 1, 0, 32, 0];
        assert_eq!(file[..16], start);
        // The first dot of the last row, with its colors in another order.
        assert_eq!(file[40..44], [2, 1, 240, 15]);
        assert_eq!(file[40 + 16 * 15 * 4..][..8], [2, 1, 0, 255, 2, 1, 1, 254]);
        let Icon { width, file } = picture.for_windows(256);
        assert_eq!((width, Picture::read(&file).unwrap().width), (256, 256));
    }

    #[test]
    fn icons_get_smaller() {
        // Two dots of each color, and one of three in a new place.
        let colors = [[200, 0, 0, 255], [0, 100, 0, 255], [9, 9, 9, 0]];
        let dot = |i: usize| colors[(i % 6) / 2];
        let picture = Picture {
            width: 6,
            dots: (0..36).map(dot).collect(),
        };
        let again = Picture::read(&picture.to_png()).unwrap();
        assert_eq!((again.width, &again.dots), (6, &picture.dots));
        // Of one that nobody sees, the color is not kept.
        let same = picture.resized(3);
        assert_eq!(same.dots, [colors[0], colors[1], [0; 4]].repeat(3));
        // The first one has two of the first color and one of the second, and nobody sees two thirds of the last one.
        let two = picture.resized(2);
        let row = [[133, 33, 0, 255], [0, 100, 0, 85]];
        assert_eq!(two.dots, row.repeat(2));
        // Dots that are not whole.
        let four = picture.resized(4);
        let row = [[200, 0, 0, 255], [67, 67, 0, 255], [0, 100, 0, 170], [0; 4]];
        assert_eq!(four.dots[..4], row);
        // One without colors, and one whose dots have a place in a list.
        for (color, bytes, seen) in [
            (ColorType::Grayscale, vec![7; 4], [7, 7, 7, 255]),
            (ColorType::GrayscaleAlpha, [7, 50].repeat(4), [7, 7, 7, 50]),
            (ColorType::Rgb, [1, 2, 3].repeat(4), [1, 2, 3, 255]),
            (ColorType::Indexed, vec![1; 4], [4, 5, 6, 255]),
        ] {
            let mut png = Vec::new();
            let mut encoder = Encoder::new(&mut png, 2, 2);
            encoder.set_color(color);
            encoder.set_depth(BitDepth::Eight);
            encoder.set_palette(&[1, 2, 3, 4, 5, 6][..]);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&bytes).unwrap();
            writer.finish().unwrap();
            assert_eq!(Picture::read(&png).unwrap().dots, [seen; 4], "{color:?}");
        }
    }
}
