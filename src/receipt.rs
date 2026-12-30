//! Génération déterministe d'une quittance PDF. Les octets émis sont archivés.
use encoding_rs::WINDOWS_1252;
use pdf_writer::{Content, Name, Pdf, Rect, Ref, Str};

pub struct Receipt<'a> {
    pub landlord: &'a str,
    pub tenant: &'a str,
    pub address: &'a str,
    pub period_start: &'a str,
    pub period_end: &'a str,
    pub issued_on: &'a str,
    pub rent_cents: i64,
    pub charges_cents: i64,
}

pub fn money(cents: i64) -> String {
    format!("{}.{:02} EUR", cents / 100, cents % 100)
}

fn text_lines(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        if !current.is_empty() && current.chars().count() + word.chars().count() + 1 > width {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

pub fn generate(r: &Receipt<'_>) -> Result<Vec<u8>, &'static str> {
    let total = r
        .rent_cents
        .checked_add(r.charges_cents)
        .ok_or("Montant invalide")?;
    if r.rent_cents < 0 || r.charges_cents < 0 || total <= 0 {
        return Err("Montant invalide");
    }
    let fields = [
        format!("Bailleur : {}", r.landlord),
        format!("Locataire : {}", r.tenant),
        format!("Logement : {}", r.address),
        format!("Période : du {} au {}", r.period_start, r.period_end),
        format!("Loyer hors charges : {}", money(r.rent_cents)),
        format!("Charges : {}", money(r.charges_cents)),
        format!("Total reçu : {}", money(total)),
        "Le bailleur reconnaît avoir reçu le paiement intégral du loyer et des charges pour la période indiquée.".into(),
        format!("Émis le {}", r.issued_on),
    ];
    let mut lines = vec!["QUITTANCE DE LOYER".to_string(), String::new()];
    for field in fields {
        lines.extend(text_lines(&field, 75));
        lines.push(String::new());
    }
    if lines.len() > 35 {
        return Err("Texte trop long pour la quittance");
    }
    let mut pdf = Pdf::new();
    let catalog = Ref::new(1);
    let pages = Ref::new(2);
    let page = Ref::new(3);
    let font = Ref::new(4);
    let stream = Ref::new(5);
    pdf.catalog(catalog).pages(pages);
    pdf.pages(pages).kids([page]).count(1);
    pdf.page(page)
        .media_box(Rect::new(0.0, 0.0, 595.0, 842.0))
        .parent(pages)
        .contents(stream)
        .resources()
        .fonts()
        .pair(Name(b"F1"), font);
    pdf.type1_font(font)
        .base_font(Name(b"Helvetica"))
        .encoding_predefined(Name(b"WinAnsiEncoding"));
    let mut content = Content::new();
    for (i, line) in lines.iter().enumerate() {
        let (encoded, _, errors) = WINDOWS_1252.encode(line);
        if errors {
            return Err("Caractères non pris en charge dans la quittance");
        }
        content
            .begin_text()
            .set_font(Name(b"F1"), if i == 0 { 20.0 } else { 11.0 })
            .next_line(45.0, 790.0 - i as f32 * 20.0)
            .show(Str(&encoded))
            .end_text();
    }
    pdf.stream(stream, &content.finish());
    Ok(pdf.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn creates_pdf_with_euro_amounts() {
        let r = Receipt {
            landlord: "Exemple Bailleur",
            tenant: "Locataire Démo",
            address: "1 rue Exemple",
            period_start: "01/01/2027",
            period_end: "31/01/2027",
            issued_on: "05/01/2027",
            rent_cents: 90_000,
            charges_cents: 10_000,
        };
        let pdf = generate(&r).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        assert_eq!(money(100_000), "1000.00 EUR");
        let content = String::from_utf8_lossy(&pdf).to_ascii_lowercase();
        let total_hex = WINDOWS_1252
            .encode("Total reçu : 1000.00 EUR")
            .0
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert!(content.contains(&total_hex));
        if let Ok(path) = std::env::var("RECEIPT_TEST_OUT") {
            std::fs::write(path, pdf).unwrap();
        }
    }
}
