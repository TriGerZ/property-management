//! Parsers and field validation shared across form handlers.

use super::{AppError, Result};

pub(super) fn required(value: &str) -> Result<&str> {
    let value = bounded_text(value, 200)?;
    if value.is_empty() {
        Err(AppError::Invalid("Champ obligatoire ou trop long"))
    } else {
        Ok(value)
    }
}
pub(super) fn bounded_text(value: &str, max_chars: usize) -> Result<&str> {
    let value = value.trim();
    if value.contains('\0') || value.chars().count() > max_chars {
        Err(AppError::Invalid("Champ trop long ou invalide"))
    } else {
        Ok(value)
    }
}
pub(super) fn valid_surface(value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    // numeric(9,2): positive, at most seven integer digits and two fractional digits.
    let amount = cents(value).map_err(|_| AppError::Invalid("Surface invalide"))?;
    if amount == 0 || amount > 999_999_999 {
        return Err(AppError::Invalid("Surface invalide"));
    }
    Ok(format!("{}.{:02}", amount / 100, amount % 100))
}
pub(super) fn valid_rooms(value: &str) -> Result<&str> {
    let value = value.trim();
    if !value.is_empty() && !value.parse::<i32>().is_ok_and(|rooms| rooms > 0) {
        return Err(AppError::Invalid("Nombre de pièces invalide"));
    }
    Ok(value)
}
pub(super) fn valid_charge_type(value: &str) -> Result<&str> {
    match value {
        "provisions" | "flat" => Ok(value),
        _ => Err(AppError::Invalid("Mode de charges invalide")),
    }
}
pub(super) fn cents(value: &str) -> Result<i64> {
    let clean = value.trim().replace(',', ".");
    let (whole, fraction) = clean.split_once('.').unwrap_or((&clean, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 2
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(AppError::Invalid("Montant en euros invalide"));
    }
    let whole = whole
        .parse::<i64>()
        .map_err(|_| AppError::Invalid("Montant invalide"))?;
    let f = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<i64>().unwrap_or(0) * 10,
        _ => fraction.parse::<i64>().unwrap_or(0),
    };
    whole
        .checked_mul(100)
        .and_then(|w| w.checked_add(f))
        .filter(|n| *n <= 100_000_000_000)
        .ok_or(AppError::Invalid("Montant trop élevé"))
}
pub(super) fn check_due(rent: i64, charges: i64) -> Result<()> {
    if rent < 0 || charges < 0 || !rent.checked_add(charges).is_some_and(|total| total > 0) {
        Err(AppError::Invalid("Le total doit être positif"))
    } else {
        Ok(())
    }
}

pub(super) fn valid_row_version(version: &str) -> bool {
    version
        .parse::<u32>()
        .is_ok_and(|value| value > 0 && value.to_string() == version)
}
