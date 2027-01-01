//! Static, subset-embedded fonts for left-to-right receipt text. This is not a
//! shaping engine: unsupported scripts or marks must fail before issuance.
use pdf_writer::types::{CidFontType, FontFlags, SystemInfo, UnicodeCmap};
use pdf_writer::{Name, Pdf, Rect, Ref, Str};
use std::collections::{BTreeMap, BTreeSet};
use subsetter::{GlyphRemapper, subset};
use ttf_parser::{Face, GlyphId, Permissions};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const REGULAR: &[u8] = include_bytes!("../../fonts/NotoSans-Regular.ttf");
const BOLD: &[u8] = include_bytes!("../../fonts/NotoSans-Bold.ttf");
const UNSUPPORTED: &str = "Ce document contient des caractères non pris en charge. Conservez les coordonnées exactes et établissez le document hors application.";
const FONT_ERROR: &str = "Impossible de préparer la police du document.";

// Explicit scripts and common punctuation. Neither arbitrary glyph coverage nor
// a successful font lookup establishes correct direction/shaping. The allowed
// ranges contain only characters that can be shown independently after NFC.
fn supported(ch: char) -> bool {
    matches!(ch,
        ' '..='~' | '\u{00a0}'..='\u{00ac}' | '\u{00ae}'..='\u{024f}' |
        '\u{0370}'..='\u{03ff}' | '\u{0400}'..='\u{052f}' |
        '\u{1e00}'..='\u{1fff}' | '\u{2c60}'..='\u{2c7f}' |
        '\u{a720}'..='\u{a7ff}' | '\u{ab30}'..='\u{ab6f}' |
        '\u{2010}'..='\u{2015}' | '\u{2018}'..='\u{201f}' |
        '\u{2022}' | '\u{2026}' | '\u{202f}' | '\u{2032}' | '\u{2033}' |
        '\u{20ac}' | '\u{2212}'
    )
}

pub(super) fn normalized(text: &str) -> Result<String, &'static str> {
    // Reject raw control characters before normalizing whitespace: a restricted
    // script must not disappear in a splitter. Only ordinary ASCII line breaks
    // and tabs become spaces; nonbreaking spaces remain their own scalars.
    if text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
    {
        return Err(UNSUPPORTED);
    }
    let normalized: String = text
        .chars()
        .map(|ch| {
            if matches!(ch, '\t' | '\r' | '\n') {
                ' '
            } else {
                ch
            }
        })
        .nfc()
        .collect();
    if !normalized
        .chars()
        .all(|ch| supported(ch) && !is_combining_mark(ch))
    {
        return Err(UNSUPPORTED);
    }
    Ok(normalized)
}

pub(super) struct Font {
    bytes: &'static [u8],
    face: Face<'static>,
    name: Name<'static>,
    weight: u16,
}

impl Font {
    pub fn new(bold: bool) -> Result<Self, &'static str> {
        let bytes = if bold { BOLD } else { REGULAR };
        let face = Face::parse(bytes, 0).map_err(|_| FONT_ERROR)?;
        if face.is_variable()
            || !face.is_outline_embedding_allowed()
            || !face.is_subsetting_allowed()
            || !matches!(face.permissions(), Some(Permissions::Installable))
        {
            return Err(FONT_ERROR);
        }
        Ok(Self {
            bytes,
            face,
            // Six-letter distinct subset tags, one per font in each document.
            name: Name(if bold {
                b"PMBOLD+NotoSans-Bold"
            } else {
                b"PMREGA+NotoSans-Regular"
            }),
            weight: if bold { 700 } else { 400 },
        })
    }

    fn glyph(&self, ch: char) -> Result<(GlyphId, u16), &'static str> {
        if !supported(ch) || is_combining_mark(ch) {
            return Err(UNSUPPORTED);
        }
        let id = self
            .face
            .glyph_index(ch)
            .filter(|id| id.0 != 0)
            .ok_or(UNSUPPORTED)?;
        let width = self
            .face
            .glyph_hor_advance(id)
            .filter(|w| *w > 0)
            .ok_or(UNSUPPORTED)?;
        // Missing outlines are permitted only for supported spacing scalars.
        if self.face.glyph_bounding_box(id).is_none()
            && !matches!(ch, ' ' | '\u{00a0}' | '\u{202f}')
        {
            return Err(UNSUPPORTED);
        }
        Ok((id, width))
    }

    pub fn width(&self, ch: char) -> Result<u32, &'static str> {
        Ok(u32::from(self.glyph(ch)?.1))
    }

    pub fn max_units(&self, points: f32, size: f32) -> u32 {
        (points * f32::from(self.face.units_per_em()) / size).floor() as u32
    }

    pub fn line_advance(&self, size: f32) -> f32 {
        let metrics = f32::from(self.face.ascender()) - f32::from(self.face.descender());
        (metrics * size / f32::from(self.face.units_per_em()) + 1.0).max(size + 3.5)
    }

    // Check actual ink boxes, including left and right overhangs, not just
    // advances. A bad layout must not result in a clipped archived document.
    pub fn check_bounds(&self, text: &str, size: f32, x: f32, y: f32) -> Result<(), &'static str> {
        let scale = size / f32::from(self.face.units_per_em());
        let mut advance = 0.0;
        for ch in text.chars() {
            let (glyph, width) = self.glyph(ch)?;
            if let Some(bbox) = self.face.glyph_bounding_box(glyph)
                && (x + advance + f32::from(bbox.x_min) * scale < 36.0
                    || x + advance + f32::from(bbox.x_max) * scale > 559.0
                    || y + f32::from(bbox.y_min) * scale < 35.0
                    || y + f32::from(bbox.y_max) * scale > 808.0)
            {
                return Err("Le texte dépasse la zone imprimable du document.");
            }
            advance += f32::from(width) * scale;
        }
        Ok(())
    }

    /// Each distinct normalized scalar gets a CID even if two scalars are
    /// aliases for one glyph. The remapper addresses the subset's glyph IDs;
    /// the ToUnicode CMap addresses logical characters (not glyph indices).
    pub fn embed<'a>(
        &self,
        pdf: &mut Pdf,
        first: i32,
        texts: impl Iterator<Item = &'a str>,
    ) -> Result<Encoding, &'static str> {
        let chars: BTreeSet<char> = texts.flat_map(str::chars).collect();
        let info = SystemInfo {
            registry: Str(b"Adobe"),
            ordering: Str(b"Identity"),
            supplement: 0,
        };
        let mut encoding = BTreeMap::new();
        let mut remapper = GlyphRemapper::new();
        let mut cmap = UnicodeCmap::<u16>::new(
            Name(if self.weight == 700 {
                b"PMBoldUnicode"
            } else {
                b"PMRegularUnicode"
            }),
            info,
        );
        let mut cid_to_gid = vec![0, 0]; // CID 0 = .notdef; never used.
        let mut widths = Vec::new();
        let scale = 1000.0 / f32::from(self.face.units_per_em());
        for (index, ch) in chars.into_iter().enumerate() {
            let cid = u16::try_from(index + 1).map_err(|_| FONT_ERROR)?;
            let (glyph, width) = self.glyph(ch)?;
            let remapped_gid = remapper.remap(glyph.0);
            cid_to_gid.extend_from_slice(&remapped_gid.to_be_bytes());
            cmap.pair(cid, ch);
            widths.push(f32::from(width) * scale);
            encoding.insert(ch, cid);
        }
        let subset = subset(self.bytes, 0, &remapper).map_err(|_| FONT_ERROR)?;
        let parent = Ref::new(first);
        let descendant = Ref::new(first + 1);
        let descriptor = Ref::new(first + 2);
        let font_file = Ref::new(first + 3);
        let gid_map = Ref::new(first + 4);
        let unicode_map = Ref::new(first + 5);
        pdf.type0_font(parent)
            .base_font(self.name)
            .encoding_predefined(Name(b"Identity-H"))
            .descendant_font(descendant)
            .to_unicode(unicode_map);
        let mut cid = pdf.cid_font(descendant);
        cid.subtype(CidFontType::Type2)
            .base_font(self.name)
            .system_info(info)
            .font_descriptor(descriptor)
            .cid_to_gid_map_stream(gid_map);
        cid.widths().consecutive(1, widths);
        drop(cid);
        let bbox = self.face.global_bounding_box();
        pdf.font_descriptor(descriptor)
            .name(self.name)
            .family(Str(b"Noto Sans"))
            .weight(self.weight)
            .flags(FontFlags::SYMBOLIC)
            .bbox(Rect::new(
                f32::from(bbox.x_min) * scale,
                f32::from(bbox.y_min) * scale,
                f32::from(bbox.x_max) * scale,
                f32::from(bbox.y_max) * scale,
            ))
            .italic_angle(self.face.italic_angle())
            .ascent(f32::from(self.face.ascender()) * scale)
            .descent(f32::from(self.face.descender()) * scale)
            .cap_height(f32::from(self.face.capital_height().ok_or(FONT_ERROR)?) * scale)
            .stem_v(if self.weight == 700 { 120.0 } else { 80.0 })
            .font_file2(font_file);
        pdf.stream(font_file, &subset).pair(
            Name(b"Length1"),
            i32::try_from(subset.len()).map_err(|_| FONT_ERROR)?,
        );
        pdf.stream(gid_map, &cid_to_gid);
        pdf.stream(unicode_map, &cmap.finish());
        Ok(Encoding(encoding))
    }
}

pub(super) struct Encoding(BTreeMap<char, u16>);
impl Encoding {
    pub fn encode(&self, text: &str) -> Result<Vec<u8>, &'static str> {
        let mut bytes = Vec::with_capacity(text.len() * 2);
        for ch in text.chars() {
            bytes.extend_from_slice(&self.0.get(&ch).ok_or(FONT_ERROR)?.to_be_bytes());
        }
        Ok(bytes)
    }
}
