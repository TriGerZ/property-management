//! Deterministic French rent receipt PDFs. Issued bytes are archived unchanged.
mod font;
use font::Font;
use pdf_writer::{Content, Name, Pdf, Rect, Ref, Str};

pub struct Receipt<'a> {
    pub landlord: &'a str,
    pub landlord_address: &'a str,
    pub tenant: &'a str,
    pub tenant_postal_address: &'a str,
    pub address: &'a str,
    pub period_start: &'a str,
    pub period_end: &'a str,
    pub paid_on: &'a str,
    pub issued_on: &'a str,
    pub issued_at: &'a str,
    pub charge_type: &'a str,
    pub rent_cents: i64,
    pub charges_cents: i64,
    pub demo: bool,
}

pub fn money(cents: i64) -> String {
    format!("{},{:02} €", cents / 100, cents % 100)
}

fn number(n: u64) -> String {
    const SMALL: [&str; 20] = [
        "zéro", "un", "deux", "trois", "quatre", "cinq", "six", "sept", "huit", "neuf", "dix",
        "onze", "douze", "treize", "quatorze", "quinze", "seize", "dix-sept", "dix-huit",
        "dix-neuf",
    ];
    if n < 20 {
        return SMALL[n as usize].into();
    }
    if n < 100 {
        let tens = n / 10;
        let rest = n % 10;
        let base = match tens {
            2 => "vingt",
            3 => "trente",
            4 => "quarante",
            5 => "cinquante",
            6 | 7 => "soixante",
            _ => "quatre-vingt",
        };
        let suffix = if tens == 7 || tens == 9 {
            10 + rest
        } else {
            rest
        };
        return match suffix {
            0 if tens == 8 => "quatre-vingts".into(),
            0 => base.into(),
            1 if tens < 7 => format!("{base} et un"),
            11 if tens == 7 => "soixante et onze".into(),
            _ => format!("{base}-{}", number(suffix)),
        };
    }
    if n < 1000 {
        let hundreds = n / 100;
        let rest = n % 100;
        let base = if hundreds == 1 {
            "cent".into()
        } else {
            format!(
                "{} cent{}",
                number(hundreds),
                if rest == 0 { "s" } else { "" }
            )
        };
        return if rest == 0 {
            base
        } else {
            format!("{base} {}", number(rest))
        };
    }
    if n < 1_000_000 {
        let thousands = n / 1000;
        let rest = n % 1000;
        let base = if thousands == 1 {
            "mille".into()
        } else {
            let words = number(thousands);
            let words = if words.ends_with("cents") || words.ends_with("vingts") {
                words.trim_end_matches('s')
            } else {
                &words
            };
            format!("{words} mille")
        };
        return if rest == 0 {
            base
        } else {
            format!("{base} {}", number(rest))
        };
    }
    let (unit, label) = if n >= 1_000_000_000 {
        (1_000_000_000, "milliard")
    } else {
        (1_000_000, "million")
    };
    let count = n / unit;
    let rest = n % unit;
    let base = format!(
        "{} {label}{}",
        number(count),
        if count > 1 { "s" } else { "" }
    );
    if rest == 0 {
        base
    } else {
        format!("{base} {}", number(rest))
    }
}

fn money_words(cents: u64) -> String {
    let euros = cents / 100;
    let fraction = cents % 100;
    let de = if euros >= 1_000_000 && euros.is_multiple_of(1_000_000) {
        " d'"
    } else {
        " "
    };
    let mut result = format!(
        "{}{de}euro{}",
        number(euros),
        if euros > 1 { "s" } else { "" }
    );
    if fraction > 0 {
        result.push_str(&format!(
            " et {} centime{}",
            number(fraction),
            if fraction > 1 { "s" } else { "" }
        ));
    }
    result
}

// Keep wrapping within the available A4 width using the actual font advances.
// Ordinary ASCII whitespace may separate words; NBSP remains a distinct scalar.
fn text_lines(text: &str, font: &Font, size: f32) -> Result<Vec<String>, &'static str> {
    let normalized = font::normalized(text)?;
    let width = font.max_units(486.0, size);
    let space = font.width(' ')?;
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    for word in normalized.split(' ').filter(|word| !word.is_empty()) {
        let word_width = word
            .chars()
            .try_fold(0, |sum, ch| -> Result<u32, &'static str> {
                Ok(sum + font.width(ch)?)
            })?;
        if !current.is_empty() && used + space + word_width > width {
            lines.push(std::mem::take(&mut current));
            used = 0;
        }
        if !current.is_empty() {
            current.push(' ');
            used += space;
        }
        for ch in word.chars() {
            let advance = font.width(ch)?;
            if used + advance > width {
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push(ch);
            used += advance;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    Ok(lines)
}

struct Line {
    text: String,
    size: f32,
    bold: bool,
    gap: f32,
    keep_next: bool,
}

fn block(lines: &mut Vec<Line>, text: &str, bold: bool, gap: f32) {
    lines.push(Line {
        text: text.into(),
        size: 10.5,
        bold,
        gap,
        // Keep short bold section labels with the following content.
        keep_next: bold && gap <= 12.0,
    });
}

struct PositionedLine {
    text: String,
    size: f32,
    bold: bool,
    y: f32,
}

fn layout(
    lines: &[Line],
    header_count: usize,
    regular: &Font,
    bold: &Font,
) -> Result<Vec<Vec<PositionedLine>>, &'static str> {
    const TOP: f32 = 790.0;
    const BOTTOM: f32 = 45.0;
    let font = |line: &Line| if line.bold { bold } else { regular };
    let wrapped: Vec<Vec<String>> = lines
        .iter()
        .map(|line| text_lines(&line.text, font(line), line.size))
        .collect::<Result<_, _>>()?;
    let height = |index: usize| {
        font(&lines[index]).line_advance(lines[index].size) * wrapped[index].len() as f32
            + lines[index].gap
    };
    let append =
        |page: &mut Vec<PositionedLine>, y: &mut f32, index: usize| -> Result<(), &'static str> {
            let line = &lines[index];
            for text in &wrapped[index] {
                font(line).check_bounds(text, line.size, 48.0, *y)?;
                page.push(PositionedLine {
                    text: text.clone(),
                    size: line.size,
                    bold: line.bold,
                    y: *y,
                });
                *y -= font(line).line_advance(line.size);
            }
            *y -= line.gap;
            Ok(())
        };
    let header = |page: &mut Vec<PositionedLine>, y: &mut f32| -> Result<(), &'static str> {
        for index in 0..header_count {
            append(page, y, index)?;
        }
        Ok(())
    };
    let mut pages = Vec::new();
    let mut page = Vec::new();
    let mut y = TOP;
    header(&mut page, &mut y)?;
    let mut index = header_count;
    while index < lines.len() {
        // Keep each complete field, title/value cluster and signature space
        // together. Repeat the document type, watermark and period on overflow.
        let mut end = index + 1;
        while end < lines.len() && lines[end - 1].keep_next {
            end += 1;
        }
        let required = (index..end).map(height).sum::<f32>();
        if y - required < BOTTOM {
            pages.push(std::mem::take(&mut page));
            y = TOP;
            header(&mut page, &mut y)?;
        }
        if y - required < BOTTOM {
            return Err(
                "Texte trop long pour le document. Conservez les coordonnées exactes et établissez-le hors application.",
            );
        }
        for item in index..end {
            append(&mut page, &mut y, item)?;
        }
        index = end;
    }
    pages.push(page);
    Ok(pages)
}

pub struct PartialSettlement {
    pub payment_cents: i64,
    pub paid_to_date_cents: i64,
}

pub fn generate(r: &Receipt<'_>) -> Result<Vec<u8>, &'static str> {
    render(r, None)
}

pub fn generate_partial(
    r: &Receipt<'_>,
    settlement: PartialSettlement,
) -> Result<Vec<u8>, &'static str> {
    render(r, Some(settlement))
}

fn render(r: &Receipt<'_>, partial: Option<PartialSettlement>) -> Result<Vec<u8>, &'static str> {
    let total = r
        .rent_cents
        .checked_add(r.charges_cents)
        .ok_or("Montant invalide")?;
    if r.rent_cents < 0 || r.charges_cents < 0 || total <= 0 {
        return Err("Montant invalide");
    }
    if let Some(ref p) = partial
        && (p.payment_cents <= 0
            || p.paid_to_date_cents < p.payment_cents
            || p.paid_to_date_cents >= total)
    {
        return Err("Reçu partiel impossible : ce versement ne laisse pas de solde à régler.");
    }
    if [
        r.landlord,
        r.landlord_address,
        r.tenant,
        r.tenant_postal_address,
        r.address,
        r.issued_at,
        r.issued_on,
        r.paid_on,
        r.period_start,
        r.period_end,
    ]
    .iter()
    .any(|value| value.trim().is_empty())
    {
        return Err(if partial.is_some() {
            "Complétez les coordonnées du bailleur, du locataire et le lieu d’établissement avant de générer le reçu."
        } else {
            "Complétez les coordonnées du bailleur, du locataire et le lieu d’établissement avant de générer la quittance."
        });
    }

    let mut lines = vec![Line {
        text: if partial.is_some() {
            "REÇU DE PAIEMENT PARTIEL"
        } else {
            "QUITTANCE DE LOYER"
        }
        .into(),
        size: 22.0,
        bold: true,
        gap: 8.0,
        keep_next: true,
    }];
    if r.demo {
        block(&mut lines, "DÉMONSTRATION - DOCUMENT FICTIF", true, 6.0);
    }
    block(
        &mut lines,
        &format!("Période : du {} au {}", r.period_start, r.period_end),
        true,
        12.0,
    );
    let header_count = lines.len();
    block(&mut lines, "BAILLEUR", true, 1.0);
    block(&mut lines, r.landlord, false, 1.0);
    block(&mut lines, r.landlord_address, false, 8.0);
    block(&mut lines, "LOCATAIRE(S)", true, 1.0);
    block(&mut lines, r.tenant, false, 1.0);
    block(&mut lines, r.tenant_postal_address, false, 8.0);
    block(&mut lines, "LOGEMENT LOUÉ", true, 1.0);
    block(&mut lines, r.address, false, 10.0);
    block(
        &mut lines,
        if partial.is_some() {
            "Le bailleur confirme avoir reçu le versement indiqué ci-dessous au titre du loyer et des charges de cette période. Ce document ne constitue pas une quittance."
        } else {
            "Le bailleur atteste que les sommes dues pour la période ci-dessus ont été intégralement réglées, sans renoncer à ses autres droits."
        },
        false,
        10.0,
    );

    block(
        &mut lines,
        if partial.is_some() {
            "MONTANTS DUS ET VERSEMENT"
        } else {
            "DÉTAIL DU RÈGLEMENT"
        },
        true,
        4.0,
    );
    block(
        &mut lines,
        &format!(
            "Loyer hors charges{} : {}",
            if partial.is_some() { " dû" } else { "" },
            money(r.rent_cents)
        ),
        false,
        2.0,
    );
    let charge_label = match r.charge_type {
        "provisions" => "Provision pour charges",
        "flat" => "Forfait de charges",
        _ => "Charges",
    };
    block(
        &mut lines,
        &format!("{charge_label} : {}", money(r.charges_cents)),
        false,
        4.0,
    );
    if let Some(ref p) = partial {
        block(
            &mut lines,
            &format!("Total attendu : {}", money(total)),
            false,
            4.0,
        );
        block(
            &mut lines,
            &format!("Ce versement reçu : {}", money(p.payment_cents)),
            true,
            2.0,
        );
        block(
            &mut lines,
            &format!("En lettres : {}", money_words(p.payment_cents as u64)),
            false,
            2.0,
        );
        block(
            &mut lines,
            &format!(
                "Cumul reçu après ce versement : {}",
                money(p.paid_to_date_cents)
            ),
            false,
            2.0,
        );
        block(
            &mut lines,
            &format!(
                "Solde après ce versement : {}",
                money(total - p.paid_to_date_cents)
            ),
            true,
            5.0,
        );
        block(
            &mut lines,
            &format!("Date du versement : {}", r.paid_on),
            false,
            5.0,
        );
    } else {
        block(
            &mut lines,
            &format!("Total reçu : {}", money(total)),
            true,
            2.0,
        );
        block(
            &mut lines,
            &format!("En lettres : {}", money_words(total as u64)),
            false,
            6.0,
        );
        block(
            &mut lines,
            &format!("Date du dernier paiement : {}", r.paid_on),
            false,
            5.0,
        );
    }
    block(
        &mut lines,
        &format!("Établi à {}, le {}", r.issued_at, r.issued_on),
        false,
        10.0,
    );
    // Keep place/date adjacent to the signature and its reserved space.
    if let Some(last) = lines.last_mut() {
        last.keep_next = true;
    }
    block(
        &mut lines,
        "Signature du bailleur ou de son mandataire :",
        true,
        50.0,
    );
    block(
        &mut lines,
        if partial.is_some() {
            "Ce reçu atteste uniquement ce paiement et le solde connu après ce versement. Une quittance pourra être établie après rapprochement du paiement intégral. Loi du 6 juillet 1989, article 21."
        } else {
            "Cette quittance remplace les reçus de paiements partiels pour la même période. À conserver par le locataire pendant trois ans. Loi du 6 juillet 1989, articles 7-1 et 21."
        },
        false,
        0.0,
    );

    let regular = Font::new(false)?;
    let bold = Font::new(true)?;
    let layout = layout(&lines, header_count, &regular, &bold)?;
    let mut pdf = Pdf::new();
    let catalog = Ref::new(1);
    let pages = Ref::new(2);
    let regular_ref = Ref::new(3);
    let bold_ref = Ref::new(9);
    let regular_encoding = regular.embed(
        &mut pdf,
        3,
        layout
            .iter()
            .flatten()
            .filter(|line| !line.bold)
            .map(|line| line.text.as_str()),
    )?;
    let bold_encoding = bold.embed(
        &mut pdf,
        9,
        layout
            .iter()
            .flatten()
            .filter(|line| line.bold)
            .map(|line| line.text.as_str()),
    )?;
    let count = i32::try_from(layout.len()).map_err(|_| "Document trop long")?;
    pdf.catalog(catalog).pages(pages);
    pdf.pages(pages)
        .kids((0..count).map(|index| Ref::new(15 + index * 2)))
        .count(count);
    for (index, lines) in (0..count).zip(&layout) {
        let page = Ref::new(15 + index * 2);
        let stream = Ref::new(16 + index * 2);
        pdf.page(page)
            .media_box(Rect::new(0.0, 0.0, 595.0, 842.0))
            .parent(pages)
            .contents(stream)
            .resources()
            .fonts()
            .pair(Name(b"F1"), regular_ref)
            .pair(Name(b"F2"), bold_ref);
        let mut content = Content::new();
        for line in lines {
            let encoding = if line.bold {
                &bold_encoding
            } else {
                &regular_encoding
            };
            let encoded = encoding.encode(&line.text)?;
            content
                .begin_text()
                .set_font(Name(if line.bold { b"F2" } else { b"F1" }), line.size)
                .next_line(48.0, line.y)
                .show(Str(&encoded))
                .end_text();
        }
        pdf.stream(stream, &content.finish());
    }
    Ok(pdf.finish())
}

#[cfg(test)]
fn pdf_contains_field(pdf: &[u8], field: &str) -> bool {
    // Decode the generated CMaps, then verify actual page text using the
    // corresponding font encoding. Integration tests additionally use Poppler.
    let content = String::from_utf8_lossy(pdf);
    for (name, font) in [("PMRegularUnicode", "/F1 "), ("PMBoldUnicode", "/F2 ")] {
        let (_, cmap) = content.split_once(&format!("/CMapName /{name}")).unwrap();
        let (cmap, _) = cmap.split_once("endcmap").unwrap();
        let mut mapping = std::collections::BTreeMap::new();
        for line in cmap.lines() {
            let parts: Vec<_> = line.split_whitespace().collect();
            if parts.len() != 2 || !parts.iter().all(|p| p.starts_with('<') && p.ends_with('>')) {
                continue;
            }
            let Ok(cid) = u16::from_str_radix(parts[0].trim_matches(['<', '>']), 16) else {
                continue;
            };
            let Ok(scalar) = u32::from_str_radix(parts[1].trim_matches(['<', '>']), 16) else {
                continue;
            };
            if let Some(ch) = char::from_u32(scalar) {
                mapping.insert(ch, cid);
            }
        }
        let encoded: Option<Vec<_>> = field
            .chars()
            .map(|ch| mapping.get(&ch).map(|id| id.to_be_bytes()))
            .collect();
        if let Some(encoded) = encoded {
            let encoded: Vec<_> = encoded.into_iter().flatten().collect();
            let mut operand = Content::new();
            operand.show(Str(&encoded));
            let operand = operand.finish();
            if content
                .split("BT\n")
                .skip(1)
                .filter_map(|s| s.split_once("ET\n").map(|(text, _)| text))
                .any(|text| {
                    text.starts_with(font)
                        && text
                            .as_bytes()
                            .windows(operand.len())
                            .any(|window| window == operand.as_slice())
                })
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
pub(crate) fn assert_pdf_fields(pdf: &[u8], fields: &[&str]) {
    for field in fields {
        assert!(
            pdf_contains_field(pdf, field),
            "missing printed field: {field}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> Receipt<'static> {
        Receipt {
            landlord: "SCI Imaginaire",
            landlord_address: "1 place Imaginaire, Ville-Rêve",
            tenant: "Alix Mirage et Camille Songe",
            tenant_postal_address: "7 allée des Nuages, Ville-Rêve",
            address: "7 allée des Nuages, Ville-Rêve",
            period_start: "01/01/2027",
            period_end: "31/01/2027",
            paid_on: "05/01/2027",
            issued_on: "07/01/2027",
            issued_at: "Ville-Rêve",
            charge_type: "provisions",
            rent_cents: 90_000,
            charges_cents: 10_000,
            demo: true,
        }
    }
    #[test]
    fn creates_pdf_with_official_model_fields() {
        let pdf = generate(&example()).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        assert_eq!(money(100_000), "1000,00 €");
        if let Ok(path) = std::env::var("RECEIPT_TEST_OUT") {
            std::fs::write(path, &pdf).unwrap();
        }
        assert_pdf_fields(
            &pdf,
            &[
                "SCI Imaginaire",
                "1 place Imaginaire, Ville-Rêve",
                "Alix Mirage et Camille Songe",
                "7 allée des Nuages, Ville-Rêve",
                "Période : du 01/01/2027 au 31/01/2027",
                "Loyer hors charges : 900,00 €",
                "Provision pour charges : 100,00 €",
                "Total reçu : 1000,00 €",
                "En lettres : mille euros",
                "Date du dernier paiement : 05/01/2027",
                "Établi à Ville-Rêve, le 07/01/2027",
                "Signature du bailleur ou de son mandataire :",
                "DÉMONSTRATION - DOCUMENT FICTIF",
            ],
        );
    }
    #[test]
    fn partial_receipt_is_not_a_full_rent_receipt() {
        let pdf = generate_partial(
            &example(),
            PartialSettlement {
                payment_cents: 20_000,
                paid_to_date_cents: 60_000,
            },
        )
        .unwrap();
        assert_pdf_fields(
            &pdf,
            &[
                "REÇU DE PAIEMENT PARTIEL",
                "Ce versement reçu : 200,00 €",
                "Cumul reçu après ce versement : 600,00 €",
                "Solde après ce versement : 400,00 €",
                "En lettres : deux cents euros",
            ],
        );
        if let Ok(path) = std::env::var("PARTIAL_RECEIPT_TEST_OUT") {
            std::fs::write(path, pdf).unwrap();
        }
        for (payment, cumulative) in [
            (0, 0),
            (50_000, 10_000),
            (40_000, 100_000),
            (50_000, 110_000),
        ] {
            assert!(
                generate_partial(
                    &example(),
                    PartialSettlement {
                        payment_cents: payment,
                        paid_to_date_cents: cumulative
                    }
                )
                .is_err()
            );
        }
    }

    #[test]
    fn rejects_incomplete_identity() {
        let settlement = || PartialSettlement {
            payment_cents: 20_000,
            paid_to_date_cents: 40_000,
        };
        assert!(generate(&example()).is_ok());
        assert!(generate_partial(&example(), settlement()).is_ok());
        // Every required field is independently missing while all other
        // document facts and the settlement remain valid.
        type InvalidateField = fn(&mut Receipt<'static>, &'static str);
        let fields: [(&str, InvalidateField); 10] = [
            ("landlord", |r, value| r.landlord = value),
            ("landlord_address", |r, value| r.landlord_address = value),
            ("tenant", |r, value| r.tenant = value),
            ("tenant_postal_address", |r, value| {
                r.tenant_postal_address = value
            }),
            ("address", |r, value| r.address = value),
            ("period_start", |r, value| r.period_start = value),
            ("period_end", |r, value| r.period_end = value),
            ("paid_on", |r, value| r.paid_on = value),
            ("issued_on", |r, value| r.issued_on = value),
            ("issued_at", |r, value| r.issued_at = value),
        ];
        for (field, invalidate) in fields {
            for missing in ["", " \t\n"] {
                let mut r = example();
                invalidate(&mut r, missing);
                assert!(
                    generate(&r).is_err(),
                    "full receipt accepted missing {field}: {missing:?}"
                );
                assert!(
                    generate_partial(&r, settlement()).is_err(),
                    "partial receipt accepted missing {field}: {missing:?}"
                );
            }
        }
    }

    #[test]
    fn both_document_types_label_only_the_recorded_charge_mode() {
        let labels = [
            "Provision pour charges : 100,00 €",
            "Forfait de charges : 100,00 €",
            "Charges : 100,00 €",
        ];
        for (mode, expected) in [
            ("provisions", labels[0]),
            ("flat", labels[1]),
            ("", labels[2]),
        ] {
            let mut r = example();
            r.charge_type = mode;
            for pdf in [
                generate(&r).unwrap(),
                generate_partial(
                    &r,
                    PartialSettlement {
                        payment_cents: 20_000,
                        paid_to_date_cents: 40_000,
                    },
                )
                .unwrap(),
            ] {
                assert_pdf_fields(&pdf, &[expected]);
                for absent in labels.into_iter().filter(|label| *label != expected) {
                    assert!(
                        !pdf_contains_field(&pdf, absent),
                        "{mode:?} incorrectly printed {absent}"
                    );
                }
            }
        }
    }

    #[test]
    fn long_fields_are_wrapped_without_truncating_and_real_documents_are_not_demo() {
        let field = "W".repeat(200);
        let font = Font::new(false).unwrap();
        let lines = text_lines(&field, &font, 10.5).unwrap();
        assert!(lines.len() > 1);
        assert_eq!(lines.concat(), field);
        let mut r = example();
        r.demo = false;
        let address = "W".repeat(500);
        r.landlord = &field;
        r.tenant = &field;
        r.landlord_address = &address;
        r.tenant_postal_address = &address;
        r.address = &address;
        let city = "W".repeat(100);
        r.issued_at = &city;
        let pdf = generate(&r).unwrap();
        assert!(!pdf_contains_field(&pdf, "DÉMONSTRATION - DOCUMENT FICTIF"));
        assert_pdf_fields(
            &pdf,
            &[
                "QUITTANCE DE LOYER",
                "Signature du bailleur ou de son mandataire :",
            ],
        );
        if let Ok(path) = std::env::var("LONG_RECEIPT_TEST_OUT") {
            std::fs::write(path, pdf).unwrap();
        }
        let partial = generate_partial(
            &r,
            PartialSettlement {
                payment_cents: 20_000,
                paid_to_date_cents: 60_000,
            },
        )
        .unwrap();
        assert_pdf_fields(
            &partial,
            &[
                "REÇU DE PAIEMENT PARTIEL",
                "Signature du bailleur ou de son mandataire :",
            ],
        );
        if let Ok(path) = std::env::var("LONG_PARTIAL_TEST_OUT") {
            std::fs::write(path, partial).unwrap();
        }
    }

    #[test]
    fn unicode_identity_is_rendered_without_losing_scalars() {
        let mut r = example();
        r.landlord = "Łukasz Żółć";
        r.tenant = "Nguyễn Văn An et Σοφία Алексей";
        r.landlord_address = "Dvořák A B A\u{00a0}B";
        r.issued_at = "Jose\u{0301}";
        let full = generate(&r).unwrap();
        let partial = generate_partial(
            &r,
            PartialSettlement {
                payment_cents: 20_000,
                paid_to_date_cents: 60_000,
            },
        )
        .unwrap();
        for pdf in [&full, &partial] {
            assert_pdf_fields(
                pdf,
                &[
                    r.landlord,
                    r.tenant,
                    r.landlord_address,
                    "Établi à José, le 07/01/2027",
                ],
            );
            assert!(pdf.len() < 200_000);
        }
        r.issued_at = "José";
        assert_eq!(generate(&r).unwrap(), full);
        for (variable, pdf) in [
            ("UNICODE_RECEIPT_TEST_OUT", full),
            ("UNICODE_PARTIAL_TEST_OUT", partial),
        ] {
            if let Ok(path) = std::env::var(variable) {
                std::fs::write(path, pdf).unwrap();
            }
        }
    }

    #[test]
    fn unsupported_characters_fail_in_both_document_types() {
        for text in [
            "李",
            "محمد",
            "A\u{202e}",
            "A\u{200b}",
            "a\u{0338}",
            "A\u{fe0f}",
            "A\u{000b}B",
        ] {
            let mut r = example();
            r.tenant = text;
            assert!(generate(&r).is_err(), "{text:?}");
            assert!(
                generate_partial(
                    &r,
                    PartialSettlement {
                        payment_cents: 20_000,
                        paid_to_date_cents: 60_000
                    }
                )
                .is_err(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn french_amounts_are_unambiguous() {
        assert_eq!(money_words(100), "un euro");
        assert_eq!(money_words(2100), "vingt et un euros");
        assert_eq!(money_words(7101), "soixante et onze euros et un centime");
        assert_eq!(money_words(9100), "quatre-vingt-onze euros");
        assert_eq!(money_words(8000), "quatre-vingts euros");
        assert_eq!(
            money_words(8150),
            "quatre-vingt-un euros et cinquante centimes"
        );
        assert_eq!(money_words(20_000), "deux cents euros");
        assert_eq!(money_words(8_000_000), "quatre-vingt mille euros");
        assert_eq!(money_words(100_000_000), "un million d'euros");
        assert_eq!(money_words(200_000_000_000), "deux milliards d'euros");
    }
}
