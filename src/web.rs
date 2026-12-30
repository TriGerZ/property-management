use askama::Template;
use axum::{
    Form,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use chrono::{Local, NaiveDate};
use property_management::rent::{RentDue, Settlement};
use serde::Deserialize;
use sqlx::{FromRow, PgPool};

use crate::receipt;

pub async fn local_only(req: Request<Body>, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let authority = host.split(':').next().unwrap_or_default();
    if !matches!(authority, "localhost" | "127.0.0.1") {
        return StatusCode::FORBIDDEN.into_response();
    }
    if req.method() != axum::http::Method::GET && req.method() != axum::http::Method::HEAD {
        let expected = format!("http://{host}");
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        if origin != Some(expected.as_str()) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let mut response = next.run(req).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
        .headers_mut()
        .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'self'; style-src 'self'; frame-ancestors 'none'; form-action 'self'; base-uri 'none'"));
    response
}

#[derive(Debug)]
pub enum AppError {
    Invalid(&'static str),
    Database(sqlx::Error),
    Template(askama::Error),
    Missing,
}
impl From<sqlx::Error> for AppError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}
impl From<askama::Error> for AppError {
    fn from(value: askama::Error) -> Self {
        Self::Template(value)
    }
}
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            Self::Invalid(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
            Self::Missing => (StatusCode::NOT_FOUND, "Élément introuvable").into_response(),
            Self::Database(e) => {
                tracing::warn!(kind=?e.as_database_error().and_then(|x| x.code()), "Database operation failed");
                (
                    StatusCode::CONFLICT,
                    "Opération non enregistrée. Vérifiez les références et les doublons.",
                )
                    .into_response()
            }
            Self::Template(e) => {
                tracing::warn!(%e, "Template rendering failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}
type Result<T> = std::result::Result<T, AppError>;

pub async fn style() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../static/style.css"),
    )
}
pub async fn ready(State(pool): State<PgPool>) -> StatusCode {
    if sqlx::query("SELECT 1").execute(&pool).await.is_ok() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

fn required(value: &str) -> Result<&str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 200 {
        Err(AppError::Invalid("Champ obligatoire ou trop long"))
    } else {
        Ok(value)
    }
}
fn cents(value: &str) -> Result<i64> {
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
fn check_due(rent: i64, charges: i64) -> Result<()> {
    if rent + charges == 0 {
        Err(AppError::Invalid("Le total doit être positif"))
    } else {
        Ok(())
    }
}

#[derive(FromRow)]
struct Property {
    id: i64,
    label: String,
    address: String,
    ownership: String,
}
#[derive(FromRow)]
struct Lease {
    id: i64,
    label: String,
    tenant_name: String,
    bank_reference: String,
    rent_cents: i64,
    charges_cents: i64,
}
impl Lease {
    fn rent_display(&self) -> String {
        receipt::money(self.rent_cents)
    }
    fn charges_display(&self) -> String {
        receipt::money(self.charges_cents)
    }
}
#[derive(FromRow)]
struct Due {
    id: i64,
    label: String,
    tenant_name: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    due_on: NaiveDate,
    rent_cents: i64,
    charges_cents: i64,
    paid_cents: i64,
    issued: bool,
}
struct DueView {
    id: i64,
    label: String,
    tenant: String,
    period: String,
    due_date: String,
    expected: String,
    paid: String,
    status: String,
    eligible: bool,
    issued: bool,
}
#[derive(Template)]
#[template(path = "dashboard.html")]
struct Dashboard {
    properties: Vec<Property>,
    leases: Vec<Lease>,
    dues: Vec<DueView>,
    expected: String,
    paid: String,
    remaining: String,
}

pub async fn dashboard(State(pool): State<PgPool>) -> Result<Html<String>> {
    let properties = sqlx::query_as::<_, Property>(
        "SELECT id,label,address,ownership FROM properties ORDER BY label",
    )
    .fetch_all(&pool)
    .await?;
    let leases = sqlx::query_as::<_,Lease>("SELECT l.id,p.label,l.tenant_name,l.bank_reference,l.rent_cents,l.charges_cents FROM leases l JOIN properties p ON p.id=l.property_id WHERE l.end_on IS NULL OR l.end_on >= CURRENT_DATE ORDER BY p.label").fetch_all(&pool).await?;
    let dues = sqlx::query_as::<_,Due>("SELECT d.id,p.label,l.tenant_name,d.period_start,d.period_end,d.due_on,d.rent_cents,d.charges_cents,COALESCE((SELECT SUM(a.amount_cents) FROM payments a WHERE a.due_id=d.id),0)::bigint AS paid_cents,EXISTS(SELECT 1 FROM receipts q WHERE q.due_id=d.id) AS issued FROM rent_dues d JOIN leases l ON l.id=d.lease_id JOIN properties p ON p.id=l.property_id ORDER BY d.period_start DESC,p.label").fetch_all(&pool).await?;
    let mut expected = 0i64;
    let mut paid = 0i64;
    let mut remaining = 0i64;
    let mut views = Vec::new();
    for d in dues {
        let total = d.rent_cents + d.charges_cents;
        expected = expected.saturating_add(total);
        paid = paid.saturating_add(d.paid_cents);
        remaining = remaining.saturating_add((total - d.paid_cents).max(0));
        let settlement = RentDue {
            rent_cents: d.rent_cents as u64,
            charges_cents: d.charges_cents as u64,
        }
        .settlement(d.paid_cents as u64)
        .map_err(|_| AppError::Invalid("Échéance invalide"))?;
        let label = match settlement {
            Settlement::Unpaid => "À payer",
            Settlement::Partial { .. } => "Partiel",
            Settlement::Paid => "Payé",
            Settlement::Overpaid { .. } => "Trop-perçu à vérifier",
        };
        views.push(DueView {
            id: d.id,
            label: d.label,
            tenant: d.tenant_name,
            period: format!(
                "{} → {}",
                d.period_start.format("%d/%m/%Y"),
                d.period_end.format("%d/%m/%Y")
            ),
            due_date: d.due_on.format("%d/%m/%Y").to_string(),
            expected: receipt::money(total),
            paid: receipt::money(d.paid_cents),
            status: label.into(),
            eligible: settlement == Settlement::Paid,
            issued: d.issued,
        });
    }
    Ok(Html(
        Dashboard {
            properties,
            leases,
            dues: views,
            expected: receipt::money(expected),
            paid: receipt::money(paid),
            remaining: receipt::money(remaining),
        }
        .render()?,
    ))
}

#[derive(Deserialize)]
pub struct PropertyForm {
    label: String,
    address: String,
    landlord_name: String,
    ownership: String,
}
pub async fn create_property(
    State(pool): State<PgPool>,
    Form(f): Form<PropertyForm>,
) -> Result<Redirect> {
    if !matches!(f.ownership.as_str(), "personal" | "sci") {
        return Err(AppError::Invalid("Type de propriété invalide"));
    }
    sqlx::query(
        "INSERT INTO properties(label,address,landlord_name,ownership) VALUES($1,$2,$3,$4)",
    )
    .bind(required(&f.label)?)
    .bind(required(&f.address)?)
    .bind(required(&f.landlord_name)?)
    .bind(f.ownership)
    .execute(&pool)
    .await?;
    Ok(Redirect::to("/"))
}
#[derive(Deserialize)]
pub struct LeaseForm {
    property_id: i64,
    tenant_name: String,
    tenant_email: Option<String>,
    bank_reference: String,
    start_on: NaiveDate,
    rent: String,
    charges: String,
}
pub async fn create_lease(
    State(pool): State<PgPool>,
    Form(f): Form<LeaseForm>,
) -> Result<Redirect> {
    let rent = cents(&f.rent)?;
    let charges = cents(&f.charges)?;
    check_due(rent, charges)?;
    let email = f
        .tenant_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    sqlx::query("INSERT INTO leases(property_id,tenant_name,tenant_email,bank_reference,start_on,rent_cents,charges_cents) VALUES($1,$2,$3,$4,$5,$6,$7)").bind(f.property_id).bind(required(&f.tenant_name)?).bind(email).bind(required(&f.bank_reference)?).bind(f.start_on).bind(rent).bind(charges).execute(&pool).await?;
    Ok(Redirect::to("/"))
}
#[derive(Deserialize)]
pub struct DueForm {
    lease_id: i64,
    period_start: NaiveDate,
    period_end: NaiveDate,
    due_on: NaiveDate,
    rent: String,
    charges: String,
}
pub async fn create_due(State(pool): State<PgPool>, Form(f): Form<DueForm>) -> Result<Redirect> {
    let rent = cents(&f.rent)?;
    let charges = cents(&f.charges)?;
    check_due(rent, charges)?;
    if f.period_end < f.period_start {
        return Err(AppError::Invalid("Période invalide"));
    }
    let mut tx = pool.begin().await?;
    let (start, end): (NaiveDate, Option<NaiveDate>) =
        sqlx::query_as("SELECT start_on,end_on FROM leases WHERE id=$1 FOR UPDATE")
            .bind(f.lease_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::Missing)?;
    if f.period_start < start || end.is_some_and(|e| f.period_end > e) {
        return Err(AppError::Invalid("Période en dehors du bail"));
    }
    let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM rent_dues WHERE lease_id=$1 AND period_start <= $3 AND period_end >= $2)").bind(f.lease_id).bind(f.period_start).bind(f.period_end).fetch_one(&mut *tx).await?;
    if exists {
        return Err(AppError::Invalid(
            "Cette période chevauche une échéance existante",
        ));
    }
    sqlx::query("INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents) VALUES($1,$2,$3,$4,$5,$6)").bind(f.lease_id).bind(f.period_start).bind(f.period_end).bind(f.due_on).bind(rent).bind(charges).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/"))
}
#[derive(Deserialize)]
pub struct PaymentForm {
    due_id: i64,
    external_reference: String,
    received_on: NaiveDate,
    amount: String,
}
pub async fn create_payment(
    State(pool): State<PgPool>,
    Form(f): Form<PaymentForm>,
) -> Result<Redirect> {
    let amount = cents(&f.amount)?;
    if amount == 0 || f.received_on > Local::now().date_naive() {
        return Err(AppError::Invalid("Montant ou date de crédit invalide"));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM rent_dues WHERE id=$1 FOR UPDATE")
        .bind(f.due_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Missing)?;
    let issued: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM receipts WHERE due_id=$1)")
        .bind(f.due_id)
        .fetch_one(&mut *tx)
        .await?;
    if issued {
        return Err(AppError::Invalid(
            "Quittance déjà émise ; paiement supplémentaire à rapprocher séparément",
        ));
    }
    sqlx::query("INSERT INTO payments(due_id,external_reference,received_on,amount_cents) VALUES($1,$2,$3,$4)").bind(f.due_id).bind(required(&f.external_reference)?).bind(f.received_on).bind(amount).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to("/"))
}
#[derive(FromRow)]
struct ReceiptData {
    landlord_name: String,
    tenant_name: String,
    address: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    rent_cents: i64,
    charges_cents: i64,
    paid_cents: i64,
}
pub async fn issue_receipt(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM rent_dues WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Missing)?;
    let issued: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM receipts WHERE due_id=$1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if !issued {
        let d=sqlx::query_as::<_,ReceiptData>("SELECT p.landlord_name,l.tenant_name,p.address,d.period_start,d.period_end,d.rent_cents,d.charges_cents,COALESCE((SELECT SUM(a.amount_cents) FROM payments a WHERE a.due_id=d.id),0)::bigint AS paid_cents FROM rent_dues d JOIN leases l ON l.id=d.lease_id JOIN properties p ON p.id=l.property_id WHERE d.id=$1").bind(id).fetch_one(&mut *tx).await?;
        if !(RentDue {
            rent_cents: d.rent_cents as u64,
            charges_cents: d.charges_cents as u64,
        })
        .receipt_eligible(d.paid_cents as u64)
        .map_err(|_| AppError::Invalid("Échéance invalide"))?
        {
            return Err(AppError::Invalid(
                "Quittance impossible : paiement non intégralement rapproché",
            ));
        }
        let now = Local::now().date_naive();
        let pdf = receipt::generate(&receipt::Receipt {
            landlord: &d.landlord_name,
            tenant: &d.tenant_name,
            address: &d.address,
            period_start: &d.period_start.format("%d/%m/%Y").to_string(),
            period_end: &d.period_end.format("%d/%m/%Y").to_string(),
            issued_on: &now.format("%d/%m/%Y").to_string(),
            rent_cents: d.rent_cents,
            charges_cents: d.charges_cents,
        })
        .map_err(AppError::Invalid)?;
        sqlx::query("INSERT INTO receipts(due_id,issued_on,pdf) VALUES($1,$2,$3)")
            .bind(id)
            .bind(now)
            .bind(pdf)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/receipts/{id}")))
}
pub async fn download_receipt(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Response> {
    let pdf: Vec<u8> = sqlx::query_scalar("SELECT pdf FROM receipts WHERE due_id=$1")
        .bind(id)
        .fetch_optional(&pool)
        .await?
        .ok_or(AppError::Missing)?;
    let disposition = HeaderValue::from_str(&format!("attachment; filename=quittance-{id}.pdf"))
        .map_err(|_| AppError::Invalid("Référence invalide"))?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/pdf"),
            ),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        pdf,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_cent_parser() {
        assert_eq!(cents("850,99").unwrap(), 85099);
        assert_eq!(cents("45.1").unwrap(), 4510);
        assert!(cents("2.999").is_err());
        assert!(cents("-5").is_err());
        assert!(cents("1e5").is_err());
    }
}
