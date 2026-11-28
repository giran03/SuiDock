//! DirectWrite text formats (cached) and the bundled Material Symbols icon font.
//! Icons are addressed by ligature name ("volume_up"); fill and weight use the font's
//! variable axes.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::core::{w, Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Graphics::DirectWrite::*;

static ICON_WOFF2: &[u8] = include_bytes!("../../assets/fonts/material-symbols-outlined.woff2");
const ICON_FAMILY: &str = "Material Symbols Outlined";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align { Leading, Center, Trailing }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[allow(dead_code)]
pub enum Font { Text, Display, Mono }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    font: Font,
    size_x10: u32,
    weight: u32,
    align: Align,
}

pub struct Text {
    pub factory: IDWriteFactory5,
    icons: Option<IDWriteFontCollection1>,
    formats: RefCell<HashMap<Key, IDWriteTextFormat>>,
    icon_formats: RefCell<HashMap<(u32, u32, u32), IDWriteTextFormat>>,
    text_family: HSTRING,
    display_family: HSTRING,
}

impl Text {
    pub fn new(factory: IDWriteFactory5) -> Result<Text> {
        let icons = match load_icons(&factory) {
            Ok(c) => Some(c),
            Err(e) => {
                crate::log(&format!("icon font unavailable: {e}"));
                None
            }
        };
        let has = |name: PCWSTR| unsafe {
            let mut coll: Option<IDWriteFontCollection> = None;
            if IDWriteFactory::GetSystemFontCollection(&factory, &mut coll, false).is_err() {
                return false;
            }
            let (mut idx, mut exists) = (0u32, windows::core::BOOL(0));
            coll.map(|c| c.FindFamilyName(name, &mut idx, &mut exists).is_ok() && exists.as_bool()).unwrap_or(false)
        };
        let text_family = if has(w!("Segoe UI Variable Text")) { "Segoe UI Variable Text" } else { "Segoe UI" };
        let display_family = if has(w!("Segoe UI Variable Display")) { "Segoe UI Variable Display" } else { "Segoe UI" };
        Ok(Text {
            factory,
            icons,
            formats: RefCell::new(HashMap::new()),
            icon_formats: RefCell::new(HashMap::new()),
            text_family: HSTRING::from(text_family),
            display_family: HSTRING::from(display_family),
        })
    }

    pub fn format(&self, font: Font, size: f32, weight: u32, align: Align) -> Option<IDWriteTextFormat> {
        let key = Key { font, size_x10: (size * 10.0) as u32, weight, align };
        if let Some(f) = self.formats.borrow().get(&key) {
            return Some(f.clone());
        }
        let family = match font {
            Font::Text => self.text_family.clone(),
            Font::Display => self.display_family.clone(),
            Font::Mono => HSTRING::from("Cascadia Mono"),
        };
        let f = unsafe {
            let f = self
                .factory
                .CreateTextFormat(
                    &family,
                    None,
                    DWRITE_FONT_WEIGHT(weight as i32),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )
                .ok()?;
            setup(&f, align);
            f
        };
        self.formats.borrow_mut().insert(key, f.clone());
        Some(f)
    }

    /// Icon format for a size, fill (0/1) and weight (100-700).
    pub fn icon_format(&self, size: f32, fill: bool, weight: u32) -> Option<IDWriteTextFormat> {
        let key = ((size * 10.0) as u32, fill as u32, weight);
        if let Some(f) = self.icon_formats.borrow().get(&key) {
            return Some(f.clone());
        }
        let coll = self.icons.as_ref()?;
        let f = unsafe {
            let f = self
                .factory
                .CreateTextFormat(
                    &HSTRING::from(ICON_FAMILY),
                    coll,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )
                .ok()?;
            setup(&f, Align::Center);
            if let Ok(f3) = f.cast::<IDWriteTextFormat3>() {
                let axes = [
                    DWRITE_FONT_AXIS_VALUE { axisTag: tag(b"wght"), value: weight as f32 },
                    DWRITE_FONT_AXIS_VALUE { axisTag: tag(b"FILL"), value: if fill { 1.0 } else { 0.0 } },
                    DWRITE_FONT_AXIS_VALUE { axisTag: tag(b"opsz"), value: size.clamp(20.0, 48.0) },
                    DWRITE_FONT_AXIS_VALUE { axisTag: tag(b"GRAD"), value: 0.0 },
                ];
                let _ = f3.SetFontAxisValues(&axes);
            }
            f
        };
        self.icon_formats.borrow_mut().insert(key, f.clone());
        Some(f)
    }
}

fn tag(t: &[u8; 4]) -> DWRITE_FONT_AXIS_TAG {
    DWRITE_FONT_AXIS_TAG(u32::from_le_bytes(*t))
}

unsafe fn setup(f: &IDWriteTextFormat, align: Align) {
    let _ = f.SetTextAlignment(match align {
        Align::Leading => DWRITE_TEXT_ALIGNMENT_LEADING,
        Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
        Align::Trailing => DWRITE_TEXT_ALIGNMENT_TRAILING,
    });
    let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
    let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
    if let Ok(sign) = (|| -> Result<IDWriteInlineObject> {
        // Trim with an ellipsis instead of cutting text off.
        let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        factory.CreateEllipsisTrimmingSign(f)
    })() {
        let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
        let _ = f.SetTrimming(&trim, &sign);
    }
}

/// Unpacks the WOFF2 container into an in-memory font set.
fn load_icons(factory: &IDWriteFactory5) -> Result<IDWriteFontCollection1> {
    unsafe {
        let stream = factory.UnpackFontFile(DWRITE_CONTAINER_TYPE_WOFF2, ICON_WOFF2.as_ptr() as *const _, ICON_WOFF2.len() as u32)?;
        let size = stream.GetFileSize()?;
        let mut ptr = std::ptr::null_mut();
        let mut ctx = std::ptr::null_mut();
        stream.ReadFileFragment(&mut ptr, 0, size, &mut ctx)?;
        let bytes = std::slice::from_raw_parts(ptr as *const u8, size as usize).to_vec();
        stream.ReleaseFileFragment(ctx);
        let loader = factory.CreateInMemoryFontFileLoader()?;
        factory.RegisterFontFileLoader(&loader)?;
        let file = loader.CreateInMemoryFontFileReference(factory, bytes.as_ptr() as *const _, bytes.len() as u32, None)?;
        let builder = factory.CreateFontSetBuilder()?;
        builder.AddFontFile(&file)?;
        let set = builder.CreateFontSet()?;
        factory.CreateFontCollectionFromFontSet(&set)
    }
}
