use anyhow::Result;
use plotters::style::{register_font, FontStyle};
use sensor_workbench::plot_view::PlotFont;
use std::{env, fs, path::PathBuf, sync::OnceLock};
use ttf_parser::{name_id, Face};

pub(super) fn available(font: PlotFont) -> bool {
    family(font).is_some()
}

pub(super) fn render_family(font: PlotFont) -> Result<&'static str> {
    family(font)
        .or_else(|| family(PlotFont::DejaVuSans))
        .ok_or_else(|| anyhow::anyhow!("Could not load the plot font"))
}

fn family(font: PlotFont) -> Option<&'static str> {
    static DEJAVU: OnceLock<bool> = OnceLock::new();
    static UBUNTU: OnceLock<bool> = OnceLock::new();
    static HACK: OnceLock<bool> = OnceLock::new();
    static HELVETICA: OnceLock<bool> = OnceLock::new();
    static ARIAL: OnceLock<bool> = OnceLock::new();
    let (name, bundled, loaded): (_, Option<&'static [u8]>, _) = match font {
        PlotFont::DejaVuSans => (
            "DejaVu Sans",
            Some(include_bytes!("../../assets/fonts/DejaVuSans.ttf")),
            &DEJAVU,
        ),
        PlotFont::Ubuntu => ("Ubuntu", Some(epaint_default_fonts::UBUNTU_LIGHT), &UBUNTU),
        PlotFont::Hack => ("Hack", Some(epaint_default_fonts::HACK_REGULAR), &HACK),
        PlotFont::Helvetica => ("Helvetica", None, &HELVETICA),
        PlotFont::Arial => ("Arial", None, &ARIAL),
    };
    loaded
        .get_or_init(|| match bundled {
            Some(bytes) => register_font(name, FontStyle::Normal, bytes).is_ok(),
            None => load_system_font(name),
        })
        .then_some(name)
}

/// The family and style to draw text of a font, bold or italic: DejaVu Sans
/// has its bold and oblique faces built in; another family uses them where
/// the system has them, and its regular face otherwise.
pub(super) fn render_face(
    font: PlotFont,
    bold: bool,
    italic: bool,
) -> Result<(&'static str, FontStyle)> {
    let family = render_family(font)?;
    // Plotters has no bold italic style: that face takes the oblique slot,
    // which an SVG shows as slanted but not bold.
    let style = match (bold, italic) {
        (false, false) => return Ok((family, FontStyle::Normal)),
        (true, false) => FontStyle::Bold,
        (false, true) => FontStyle::Italic,
        (true, true) => FontStyle::Oblique,
    };
    static LOADED: std::sync::Mutex<Vec<(&'static str, bool, bool, bool)>> =
        std::sync::Mutex::new(Vec::new());
    let mut loaded = LOADED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let known = loaded
        .iter()
        .find(|(name, b, i, _)| *name == family && *b == bold && *i == italic)
        .map(|entry| entry.3);
    let available = known.unwrap_or_else(|| {
        let bundled: Option<&'static [u8]> =
            (family == "DejaVu Sans").then(|| match (bold, italic) {
                (true, false) => &include_bytes!("../../assets/fonts/DejaVuSans-Bold.ttf")[..],
                (false, true) => &include_bytes!("../../assets/fonts/DejaVuSans-Oblique.ttf")[..],
                _ => &include_bytes!("../../assets/fonts/DejaVuSans-BoldOblique.ttf")[..],
            });
        let available = match bundled {
            Some(bytes) => register_font(family, style, bytes).is_ok(),
            None => load_system_face(family, style, bold, italic),
        };
        loaded.push((family, bold, italic, available));
        available
    });
    Ok((family, if available { style } else { FontStyle::Normal }))
}

/// Register a system font's bold or italic face for its family.
fn load_system_face(name: &str, style: FontStyle, bold: bool, italic: bool) -> bool {
    system_paths(name).into_iter().any(|path| {
        let Ok(mut bytes) = fs::read(path) else {
            return false;
        };
        let Some(index) =
            (0..ttf_parser::fonts_in_collection(&bytes).unwrap_or(1)).find(|&index| {
                Face::parse(&bytes, index).is_ok_and(|face| {
                    face.is_bold() == bold
                        && (face.is_italic() || face.is_oblique()) == italic
                        && face.width() == ttf_parser::Width::Normal
                        && family_named(&face, name)
                })
            })
        else {
            return false;
        };
        if index != 0 {
            let start = 12 + index as usize * 4;
            if start + 4 > bytes.len() {
                return false;
            }
            for offset in 0..4 {
                bytes.swap(12 + offset, start + offset);
            }
        }
        register_font(name, style, Box::leak(bytes.into_boxed_slice())).is_ok()
    })
}

fn family_named(face: &Face<'_>, name: &str) -> bool {
    face.names().into_iter().any(|entry| {
        matches!(entry.name_id, name_id::FAMILY | name_id::TYPOGRAPHIC_FAMILY)
            && (entry
                .to_string()
                .is_some_and(|value| value.eq_ignore_ascii_case(name))
                || (!entry.is_unicode() && entry.name.eq_ignore_ascii_case(name.as_bytes())))
    })
}

fn load_system_font(name: &str) -> bool {
    system_paths(name).into_iter().any(|path| {
        let Ok(mut bytes) = fs::read(path) else {
            return false;
        };
        let Some(index) = regular_face(&bytes, name) else {
            return false;
        };
        // Plotters registers face zero. Put the chosen collection offset first,
        // leaving the table offsets and font data in their original locations.
        if index != 0 {
            let start = 12 + index as usize * 4;
            if start + 4 > bytes.len() {
                return false;
            }
            for offset in 0..4 {
                bytes.swap(12 + offset, start + offset);
            }
        }
        // Plotters retains a static reference. At most one file per family is
        // registered thanks to the OnceLock above.
        register_font(name, FontStyle::Normal, Box::leak(bytes.into_boxed_slice())).is_ok()
    })
}

fn regular_face(bytes: &[u8], name: &str) -> Option<u32> {
    (0..ttf_parser::fonts_in_collection(bytes).unwrap_or(1)).find(|&index| {
        Face::parse(bytes, index).is_ok_and(|face| {
            face.is_regular()
                && !face.is_italic()
                && face.weight().to_number() == 400
                && face.width() == ttf_parser::Width::Normal
                && face.names().into_iter().any(|entry| {
                    matches!(entry.name_id, name_id::FAMILY | name_id::TYPOGRAPHIC_FAMILY)
                        && (entry
                            .to_string()
                            .is_some_and(|value| value.eq_ignore_ascii_case(name))
                            || (!entry.is_unicode()
                                && entry.name.eq_ignore_ascii_case(name.as_bytes())))
                })
        })
    })
}

fn system_paths(name: &str) -> Vec<PathBuf> {
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Ok(output) = std::process::Command::new("fc-list")
        .args([name, "-f", "%{file}\n"])
        .output()
    {
        if output.status.success() {
            return String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter(|line| !line.is_empty())
                .map(PathBuf::from)
                .collect();
        }
    }

    let mut directories: Vec<PathBuf> = Vec::new();
    if cfg!(target_os = "macos") {
        directories.extend([
            PathBuf::from("/System/Library/Fonts"),
            PathBuf::from("/System/Library/Fonts/Supplemental"),
            PathBuf::from("/Library/Fonts"),
        ]);
        if let Some(home) = env::var_os("HOME") {
            directories.push(PathBuf::from(home).join("Library/Fonts"));
        }
    } else if cfg!(windows) {
        if let Some(root) = env::var_os("WINDIR") {
            directories.push(PathBuf::from(root).join("Fonts"));
        }
        if let Some(local) = env::var_os("LOCALAPPDATA") {
            directories.push(PathBuf::from(local).join("Microsoft/Windows/Fonts"));
        }
    }
    let name = name.to_ascii_lowercase();
    directories
        .iter()
        .filter_map(|path| fs::read_dir(path).ok())
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|file| file.to_str())
                .is_some_and(|file| {
                    file.to_ascii_lowercase().starts_with(&name)
                        && path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| {
                                ["ttf", "otf", "ttc", "otc"]
                                    .iter()
                                    .any(|kind| ext.eq_ignore_ascii_case(kind))
                            })
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plotters::style::IntoFont;

    #[test]
    fn dejavu_sans_draws_bold_and_italic_from_its_own_faces() -> Result<()> {
        for (bold, italic, style) in [
            (true, false, FontStyle::Bold),
            (false, true, FontStyle::Italic),
            (true, true, FontStyle::Oblique),
        ] {
            let (family, drawn) = render_face(PlotFont::DejaVuSans, bold, italic)?;
            assert_eq!(family, "DejaVu Sans");
            assert_eq!(drawn.as_str(), style.as_str());
            let regular = (family, 20).into_font().box_size("Sensor Workbench")?;
            let styled = (family, 20, style)
                .into_font()
                .box_size("Sensor Workbench")?;
            // Bold is wider; italic is its own face, not the regular one.
            if bold {
                assert!(styled.0 > regular.0, "{styled:?} {regular:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn refuses_substitute_families_and_falls_back_for_missing_fonts() -> Result<()> {
        let hack = epaint_default_fonts::HACK_REGULAR;
        assert_eq!(regular_face(hack, "Hack"), Some(0));
        assert_eq!(regular_face(hack, "Arial"), None);
        assert_eq!(regular_face(hack, "Helvetica"), None);
        for font in [PlotFont::Arial, PlotFont::Helvetica] {
            let expected = if available(font) {
                font.label()
            } else {
                "DejaVu Sans"
            };
            let resolved = render_family(font)?;
            assert_eq!(resolved, expected);
            let face = (resolved, 20).into_font();
            assert!(face.box_size("Sensor Workbench").is_ok());
            // Bold and italic faces resolve, falling back to the regular one.
            let (family, _) = render_face(font, true, true)?;
            assert_eq!(family, resolved);
            println!("{} resolved to {resolved}", font.label());
        }
        Ok(())
    }
}
