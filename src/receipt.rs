//! Deterministic French rent receipt PDFs. Issued bytes are archived unchanged.
use encoding_rs::WINDOWS_1252;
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

// Conservative Helvetica width estimates in thousandths of an em. Keep every
// line within the A4 content width, including long names and unbroken words.
fn glyph_width(ch: char) -> usize {
    match ch {
        ' ' | '.' | ',' | ':' | ';' | '!' | '\'' | 'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' => 450,
        'm' | 'w' | 'M' | 'W' | 'Œ' | 'œ' | 'Æ' | 'æ' | '@' | '—' | '…' => 1000,
        ch if ch.is_uppercase() => 850,
        ch if ch.is_alphabetic() || ch.is_ascii_digit() => 700,
        _ => 1000,
    }
}
fn text_lines(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut used = 0;
    for word in text.split_whitespace() {
        let word_width = word.chars().map(glyph_width).sum::<usize>();
        if !current.is_empty() && used + glyph_width(' ') + word_width > width {
            lines.push(std::mem::take(&mut current));
            used = 0;
        }
        if !current.is_empty() {
            current.push(' ');
            used += glyph_width(' ');
        }
        for ch in word.chars() {
            if used + glyph_width(ch) > width {
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push(ch);
            used += glyph_width(ch);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

struct Line {
    text: String,
    size: f32,
    bold: bool,
    gap: f32,
}

fn block(lines: &mut Vec<Line>, text: &str, bold: bool, gap: f32) {
    for line in text_lines(text, 46_000) {
        lines.push(Line {
            text: line,
            size: 10.5,
            bold,
            gap: 0.0,
        });
    }
    if let Some(last) = lines.last_mut() {
        last.gap = gap;
    }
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

    let mut pdf = Pdf::new();
    let catalog = Ref::new(1);
    let pages = Ref::new(2);
    let page = Ref::new(3);
    let font = Ref::new(4);
    let bold_font = Ref::new(5);
    let stream = Ref::new(6);
    pdf.catalog(catalog).pages(pages);
    pdf.pages(pages).kids([page]).count(1);
    pdf.page(page)
        .media_box(Rect::new(0.0, 0.0, 595.0, 842.0))
        .parent(pages)
        .contents(stream)
        .resources()
        .fonts()
        .pair(Name(b"F1"), font)
        .pair(Name(b"F2"), bold_font);
    pdf.type1_font(font)
        .base_font(Name(b"Helvetica"))
        .encoding_predefined(Name(b"WinAnsiEncoding"));
    pdf.type1_font(bold_font)
        .base_font(Name(b"Helvetica-Bold"))
        .encoding_predefined(Name(b"WinAnsiEncoding"));
    let mut content = Content::new();
    let mut y = 790.0;
    for line in &lines {
        if y < 45.0 {
            return Err("Texte trop long pour la quittance");
        }
        let (encoded, _, errors) = WINDOWS_1252.encode(&line.text);
        if errors {
            return Err("Caractères non pris en charge dans la quittance");
        }
        content
            .begin_text()
            .set_font(Name(if line.bold { b"F2" } else { b"F1" }), line.size)
            .next_line(48.0, y)
            .show(Str(&encoded))
            .end_text();
        y -= line.size + 3.5 + line.gap;
    }
    pdf.stream(stream, &content.finish());
    Ok(pdf.finish())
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
        let content = String::from_utf8_lossy(&pdf).to_ascii_lowercase();
        for field in [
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
        ] {
            let hex = WINDOWS_1252
                .encode(field)
                .0
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            let literal = format!("({})", field.to_ascii_lowercase());
            assert!(
                content.contains(&hex) || content.contains(&literal),
                "missing {field}"
            );
        }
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
        let content = String::from_utf8_lossy(&pdf).to_ascii_lowercase();
        for field in [
            "REÇU DE PAIEMENT PARTIEL",
            "Ce versement reçu : 200,00 €",
            "Cumul reçu après ce versement : 600,00 €",
            "Solde après ce versement : 400,00 €",
            "En lettres : deux cents euros",
        ] {
            let hex = WINDOWS_1252
                .encode(field)
                .0
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            assert!(
                content.contains(&hex)
                    || content.contains(&format!("({})", field.to_ascii_lowercase())),
                "missing {field}"
            );
        }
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
        let mut r = example();
        r.landlord_address = "";
        assert!(generate(&r).is_err());
    }
    #[test]
    fn long_fields_are_wrapped_without_truncating_and_real_documents_are_not_demo() {
        let field = "W".repeat(160);
        let lines = text_lines(&field, 46_000);
        assert!(lines.len() > 1);
        assert_eq!(lines.concat(), field);
        assert!(
            lines
                .iter()
                .all(|line| line.chars().map(glyph_width).sum::<usize>() <= 46_000)
        );
        let mut r = example();
        r.demo = false;
        let pdf = generate(&r).unwrap();
        let content = String::from_utf8_lossy(&pdf).to_ascii_lowercase();
        let watermark = WINDOWS_1252
            .encode("DÉMONSTRATION - DOCUMENT FICTIF")
            .0
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert!(!content.contains(&watermark));
        assert!(!content.contains("document fictif"));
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
