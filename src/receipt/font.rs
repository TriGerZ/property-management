//! Static, subset-embedded fonts for left-to-right receipt text. This is not a
//! shaping engine: unsupported scripts or marks must fail before issuance.
use pdf_writer::types::{CidFontType, FontFlags, SystemInfo, UnicodeCmap};
use pdf_writer::{Name, Pdf, Rect, Ref, Str};
use read_fonts::tables::{
    cmap::{CmapSubtable, PlatformId},
    glyf::Glyf,
    head::Head,
    hmtx::Hmtx,
    loca::Loca,
    os2::{Os2, SelectionFlags},
    post::Post,
};
use read_fonts::types::Tag;
use read_fonts::{FontRef, TableProvider};
use std::collections::{BTreeMap, BTreeSet};
use subsetter::{GlyphRemapper, subset};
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
    cmap: CmapSubtable<'static>,
    glyf: Glyf<'static>,
    loca: Loca<'static>,
    hmtx: Hmtx<'static>,
    head: Head<'static>,
    os2: Os2<'static>,
    post: Post<'static>,
    name: Name<'static>,
    weight: u16,
}

struct GlyphMetrics {
    id: u16,
    advance: u16,
    bounds: Option<[i16; 4]>,
}

impl Font {
    pub fn new(bold: bool) -> Result<Self, &'static str> {
        let bytes = if bold { BOLD } else { REGULAR };
        let font = FontRef::new(bytes).map_err(|_| FONT_ERROR)?;
        let os2 = font.os2().map_err(|_| FONT_ERROR)?;
        let head = font.head().map_err(|_| FONT_ERROR)?;
        // Both pinned static TrueType faces explicitly permit unrestricted
        // embedding/subsetting, and use the OS/2 typographic line metrics.
        if font.data_for_tag(Tag::new(b"fvar")).is_some()
            || os2.fs_type() != 0
            || !os2
                .fs_selection()
                .contains(SelectionFlags::USE_TYPO_METRICS)
            || head.units_per_em() == 0
            || os2.s_typo_ascender() <= 0
            || os2.s_typo_descender() >= 0
            || os2.s_cap_height().is_none_or(|height| height <= 0)
        {
            return Err(FONT_ERROR);
        }
        let (_, record, cmap) = font
            .cmap()
            .map_err(|_| FONT_ERROR)?
            .best_subtable()
            .ok_or(FONT_ERROR)?;
        let unicode_cmap = record.platform_id() == PlatformId::Unicode
            || (record.platform_id() == PlatformId::Windows
                && matches!(record.encoding_id(), 1 | 10));
        if !unicode_cmap {
            return Err(FONT_ERROR);
        }
        Ok(Self {
            bytes,
            cmap,
            head,
            os2,
            hmtx: font.hmtx().map_err(|_| FONT_ERROR)?,
            loca: font.loca(None).map_err(|_| FONT_ERROR)?,
            glyf: font.glyf().map_err(|_| FONT_ERROR)?,
            post: font.post().map_err(|_| FONT_ERROR)?,
            // Six-letter distinct subset tags, one per font in each document.
            name: Name(if bold {
                b"PMBOLD+NotoSans-Bold"
            } else {
                b"PMREGA+NotoSans-Regular"
            }),
            weight: if bold { 700 } else { 400 },
        })
    }

    fn glyph(&self, ch: char) -> Result<GlyphMetrics, &'static str> {
        if !supported(ch) || is_combining_mark(ch) {
            return Err(UNSUPPORTED);
        }
        let glyph = self
            .cmap
            .map_codepoint(ch)
            .filter(|id| id.to_u32() != 0)
            .ok_or(UNSUPPORTED)?;
        let id = u16::try_from(glyph.to_u32()).map_err(|_| FONT_ERROR)?;
        let advance = self
            .hmtx
            .advance(glyph)
            .filter(|width| *width > 0)
            .ok_or(UNSUPPORTED)?;
        // Empty outline and an unreadable outline are different states.
        // Only supported spaces may be empty; the pinned face is TrueType.
        let outline = self.loca.get(glyph, &self.glyf).ok_or(FONT_ERROR)?;
        let bounds = outline
            .glyph()
            .filter(|outline| outline.number_of_contours() != 0)
            .map(|outline| {
                [
                    outline.x_min(),
                    outline.y_min(),
                    outline.x_max(),
                    outline.y_max(),
                ]
            });
        if bounds.is_none() && !matches!(ch, ' ' | '\u{00a0}' | '\u{202f}') {
            return Err(UNSUPPORTED);
        }
        Ok(GlyphMetrics {
            id,
            advance,
            bounds,
        })
    }

    pub fn width(&self, ch: char) -> Result<u32, &'static str> {
        Ok(u32::from(self.glyph(ch)?.advance))
    }

    pub fn max_units(&self, points: f32, size: f32) -> u32 {
        (points * f32::from(self.head.units_per_em()) / size).floor() as u32
    }

    pub fn line_advance(&self, size: f32) -> f32 {
        let metrics =
            f32::from(self.os2.s_typo_ascender()) - f32::from(self.os2.s_typo_descender());
        (metrics * size / f32::from(self.head.units_per_em()) + 1.0).max(size + 3.5)
    }

    // Check actual ink boxes, including left and right overhangs, not just
    // advances. A bad layout must not result in a clipped archived document.
    pub fn check_bounds(&self, text: &str, size: f32, x: f32, y: f32) -> Result<(), &'static str> {
        let scale = size / f32::from(self.head.units_per_em());
        let mut advance = 0.0;
        for ch in text.chars() {
            let glyph = self.glyph(ch)?;
            if let Some([x_min, y_min, x_max, y_max]) = glyph.bounds
                && (x + advance + f32::from(x_min) * scale < 36.0
                    || x + advance + f32::from(x_max) * scale > 559.0
                    || y + f32::from(y_min) * scale < 35.0
                    || y + f32::from(y_max) * scale > 808.0)
            {
                return Err("Le texte dépasse la zone imprimable du document.");
            }
            advance += f32::from(glyph.advance) * scale;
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
        let scale = 1000.0 / f32::from(self.head.units_per_em());
        for (index, ch) in chars.into_iter().enumerate() {
            let cid = u16::try_from(index + 1).map_err(|_| FONT_ERROR)?;
            let glyph = self.glyph(ch)?;
            let remapped_gid = remapper.remap(glyph.id);
            cid_to_gid.extend_from_slice(&remapped_gid.to_be_bytes());
            cmap.pair(cid, ch);
            widths.push(f32::from(glyph.advance) * scale);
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
        pdf.font_descriptor(descriptor)
            .name(self.name)
            .family(Str(b"Noto Sans"))
            .weight(self.weight)
            .flags(FontFlags::SYMBOLIC)
            .bbox(Rect::new(
                f32::from(self.head.x_min()) * scale,
                f32::from(self.head.y_min()) * scale,
                f32::from(self.head.x_max()) * scale,
                f32::from(self.head.y_max()) * scale,
            ))
            .italic_angle(self.post.italic_angle().to_f32())
            .ascent(f32::from(self.os2.s_typo_ascender()) * scale)
            .descent(f32::from(self.os2.s_typo_descender()) * scale)
            .cap_height(f32::from(self.os2.s_cap_height().ok_or(FONT_ERROR)?) * scale)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_static_metrics_and_spacing_match_font_tables() {
        // Independent expected values from the pinned TTF cmap, hmtx and glyf
        // tables, including a Vietnamese composite glyph with a descender.
        for (bold, advance, bounds) in [
            (false, 564, [55, -176, 513, 766]),
            (true, 597, [47, -211, 551, 766]),
        ] {
            let font = Font::new(bold).unwrap();
            assert_eq!(font.head.units_per_em(), 1000);
            let accented = font.glyph('ệ').unwrap();
            assert_eq!(accented.id, 797);
            assert_eq!(accented.advance, advance);
            assert_eq!(accented.bounds, Some(bounds));
            for (ch, id) in [(' ', 3), ('\u{00a0}', 98)] {
                let space = font.glyph(ch).unwrap();
                assert_eq!(space.id, id);
                assert_eq!(space.advance, 260);
                assert_eq!(space.bounds, None);
            }
        }
    }
}
