use askama::Template;
use axum::{
    Form,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use chrono::NaiveDate;
use property_management::rent::RentDue;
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

pub async fn script() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../static/app.js"),
    )
}
#[derive(Default, FromRow, Deserialize)]
pub struct Profile {
    name: String,
    address: String,
    email: String,
    phone: String,
}
pub async fn settings(State(pool): State<PgPool>, Form(f): Form<Profile>) -> Result<Redirect> {
    sqlx::query(
        "INSERT INTO landlord(name,address,email,phone) VALUES($1,$2,$3,$4)
 ON CONFLICT(singleton) DO UPDATE SET name=$1,address=$2,email=$3,phone=$4",
    )
    .bind(required(&f.name)?)
    .bind(f.address.trim())
    .bind(f.email.trim())
    .bind(f.phone.trim())
    .execute(&pool)
    .await?;
    Ok(Redirect::to("/settings?saved"))
}
#[derive(Default, FromRow, Deserialize)]
pub struct Property {
    id: i64,
    label: String,
    address: String,
    kind: String,
    surface: String,
    rooms: String,
    ownership: String,
    #[serde(default)]
    occupied: bool,
    #[serde(default)]
    landlord_name: String,
    #[serde(default)]
    use_profile: bool,
}
fn property_url(id: i64, section: &str) -> Redirect {
    Redirect::to(&format!("/properties/{id}/{section}"))
}
pub async fn property(State(pool): State<PgPool>, Form(f): Form<Property>) -> Result<Redirect> {
    let label = required(&f.label)?;
    let address = required(&f.address)?;
    let statement = if f.id == 0 {
        "INSERT INTO properties(label,address,kind,surface,rooms,ownership,landlord_name,use_profile)
         SELECT $1,$2,$3,nullif($4,'')::numeric,nullif($5,'')::integer,$6,name,true
         FROM landlord WHERE $7::bigint=0 RETURNING id"
    } else {
        "UPDATE properties SET label=$1,address=$2,kind=$3,surface=nullif($4,'')::numeric,
         rooms=nullif($5,'')::integer,ownership=$6 WHERE id=$7 RETURNING id"
    };
    let id = sqlx::query_scalar(statement)
        .bind(label)
        .bind(address)
        .bind(f.kind)
        .bind(f.surface.replace(',', "."))
        .bind(f.rooms)
        .bind(f.ownership)
        .bind(f.id)
        .fetch_optional(&pool)
        .await?
        .ok_or(AppError::Invalid(
            "Vérifiez le bien et les paramètres du bailleur.",
        ))?;
    Ok(property_url(id, "overview"))
}

#[derive(Deserialize)]
pub struct LeaseForm {
    id: i64,
    property_id: i64,
    tenant_name: String,
    tenant_email: String,
    kind: String,
    start_on: NaiveDate,
    end_on: String,
    rent: String,
    charges: String,
    charge_type: String,
    due_day: i32,
    deposit: String,
}
pub async fn lease(State(pool): State<PgPool>, Form(f): Form<LeaseForm>) -> Result<Redirect> {
    let rent = cents(&f.rent)?;
    let charges = cents(&f.charges)?;
    check_due(rent, charges)?;
    let end = if f.end_on.is_empty() {
        None
    } else {
        Some(
            f.end_on
                .parse::<NaiveDate>()
                .map_err(|_| AppError::Invalid("Date de fin invalide"))?,
        )
    };
    if end.is_some_and(|e| e < f.start_on) {
        return Err(AppError::Invalid("La fin précède le début du bail."));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM properties WHERE id=$1 FOR UPDATE")
        .bind(f.property_id)
        .fetch_one(&mut *tx)
        .await?;
    let overlap: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM leases WHERE property_id=$1 AND id<>$2
         AND daterange(start_on,end_on,'[]') && daterange($3,$4,'[]'))",
    )
    .bind(f.property_id)
    .bind(f.id)
    .bind(f.start_on)
    .bind(end)
    .fetch_one(&mut *tx)
    .await?;
    if overlap {
        return Err(AppError::Invalid("Un bail couvre déjà cette période."));
    }
    let statement = if f.id == 0 {
        "INSERT INTO leases(property_id,tenant_name,tenant_email,kind,start_on,end_on,rent_cents,charges_cents,charge_type,due_day,deposit_cents)
 SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11 WHERE $12::bigint=0 RETURNING id"
    } else {
        sqlx::query("SELECT id FROM leases WHERE id=$1 FOR UPDATE")
            .bind(f.id)
            .fetch_one(&mut *tx)
            .await?;
        "UPDATE leases SET tenant_name=$2,tenant_email=$3,kind=$4,start_on=$5,end_on=$6,rent_cents=$7,charges_cents=$8,charge_type=$9,due_day=$10,deposit_cents=$11
 WHERE property_id=$1 AND id=$12 AND NOT EXISTS(SELECT FROM rent_dues WHERE lease_id=$12 AND (period_start<$5 OR period_end>$6)) RETURNING id"
    };
    let lease_id: i64 = sqlx::query_scalar(statement)
        .bind(f.property_id)
        .bind(required(&f.tenant_name)?)
        .bind(f.tenant_email)
        .bind(f.kind)
        .bind(f.start_on)
        .bind(end)
        .bind(rent)
        .bind(charges)
        .bind(f.charge_type)
        .bind(f.due_day)
        .bind(cents(&f.deposit)?)
        .bind(f.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Invalid(
            "Ces dates excluent une échéance existante.",
        ))?;
    insert_months(&mut tx, Some(lease_id)).await?;
    tx.commit().await?;
    Ok(property_url(f.property_id, "leases"))
}

async fn schedule(pool: &PgPool) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM leases WHERE due_day IS NOT NULL ORDER BY id FOR SHARE")
        .execute(&mut *tx)
        .await?;
    insert_months(&mut tx, None).await?;
    tx.commit().await?;
    Ok(())
}

async fn insert_months(db: &mut sqlx::PgConnection, lease: Option<i64>) -> Result<()> {
    sqlx::query(
        "INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents)
         SELECT lease_id,period_start,period_end,due_on,rent_cents,charges_cents
         FROM pending_periods WHERE NOT partial AND ($1::bigint IS NULL OR lease_id=$1)
         ORDER BY lease_id,period_start ON CONFLICT(lease_id,period_start) DO NOTHING",
    )
    .bind(lease)
    .execute(db)
    .await?;
    Ok(())
}
#[derive(Deserialize)]
pub struct PartialForm {
    lease_id: i64,
    start: NaiveDate,
    end: NaiveDate,
    due_on: NaiveDate,
    rent: String,
    charges: String,
}
pub async fn partial(State(pool): State<PgPool>, Form(f): Form<PartialForm>) -> Result<Redirect> {
    let rent = cents(&f.rent)?;
    let charges = cents(&f.charges)?;
    check_due(rent, charges)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM leases WHERE id=$1 FOR UPDATE")
        .bind(f.lease_id)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents)
         SELECT lease_id,period_start,period_end,$4,$5,$6 FROM pending_periods
         WHERE partial AND lease_id=$1 AND period_start=$2 AND period_end=$3 RETURNING id",
    )
    .bind(f.lease_id)
    .bind(f.start)
    .bind(f.end)
    .bind(f.due_on)
    .bind(rent)
    .bind(charges)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Invalid("Période déjà traitée ou invalide."))?;
    tx.commit().await?;
    Ok(Redirect::to("/rent"))
}
#[derive(Default, FromRow)]
struct Lease {
    id: i64,
    tenant_name: String,
    tenant_email: String,
    kind: String,
    start_on: String,
    end_on: String,
    rent_cents: i64,
    charges_cents: i64,
    charge_type: String,
    due_day: String,
    deposit: String,
    status: String,
}
#[derive(FromRow)]
struct Due {
    id: i64,
    label: String,
    tenant_name: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    due_on: NaiveDate,
    expected: i64,
    paid: i64,
    last_payment: Option<NaiveDate>,
    issued: bool,
}
impl Due {
    fn balance(&self) -> i64 {
        self.expected - self.paid
    }
    fn late(&self, today: &NaiveDate) -> bool {
        self.balance() > 0 && self.due_on < *today
    }
    fn status(&self, today: &NaiveDate) -> &'static str {
        match self.balance() {
            n if n < 0 => "Trop-perçu",
            0 if self.last_payment > Some(self.due_on) => "Payé en retard",
            0 => "Payé",
            _ if self.late(today) && self.paid > 0 => "Partiel en retard",
            _ if self.late(today) => "En retard",
            _ if self.paid > 0 => "Partiel",
            _ => "À payer",
        }
    }
}
#[derive(FromRow)]
struct Pending {
    lease_id: i64,
    label: String,
    tenant_name: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
}
impl Page {
    fn money(&self, value: impl std::borrow::Borrow<i64>) -> String {
        let value = *value.borrow();
        format!(
            "{}{},{:02}",
            if value < 0 { "−" } else { "" },
            value.abs() / 100,
            value.abs() % 100
        )
    }
}
#[derive(Template)]
#[template(path = "page.html")]
struct Page {
    clear: bool,
    section: String,
    profile: Profile,
    properties: Vec<Property>,
    property: Property,
    leases: Vec<Lease>,
    edit: Lease,
    dues: Vec<Due>,
    pending: Vec<Pending>,
    today: NaiveDate,
    expected: i64,
    received: i64,
    late: i64,
    vacant: usize,
    unscheduled: i64,
    saved: bool,
    demo: bool,
}
use axum::extract::{OriginalUri, Query};
#[derive(Deserialize)]
pub struct Edit {
    edit: Option<i64>,
}
pub async fn detail(
    State(pool): State<PgPool>,
    Path(params): Path<std::collections::HashMap<String, String>>,
    Query(q): Query<Edit>,
) -> Result<Html<String>> {
    let id = params["id"].parse().map_err(|_| AppError::Missing)?;
    let section = params
        .get("section")
        .map(String::as_str)
        .unwrap_or("overview");
    if !matches!(
        section,
        "overview" | "leases" | "lease" | "rent" | "documents" | "edit"
    ) {
        return Err(AppError::Missing);
    }
    render(pool, section, Some(id), q.edit, false).await
}
pub async fn page(
    State(pool): State<PgPool>,
    OriginalUri(uri): OriginalUri,
) -> Result<Html<String>> {
    render(
        pool,
        uri.path().trim_start_matches('/'),
        None,
        None,
        uri.query() == Some("saved"),
    )
    .await
}
async fn render(
    pool: PgPool,
    section: &str,
    id: Option<i64>,
    edit_id: Option<i64>,
    saved: bool,
) -> Result<Html<String>> {
    use chrono::Datelike;
    let (today, demo): (NaiveDate, bool) =
        sqlx::query_as("SELECT current_date,current_database()='portfolio_demo'")
            .fetch_one(&pool)
            .await?;
    let profile = sqlx::query_as("SELECT * FROM landlord")
        .fetch_optional(&pool)
        .await?
        .unwrap_or_default();
    let mut properties = if id.is_none() && !matches!(section, "" | "properties") {
        vec![]
    } else {
        sqlx::query_as::<_, Property>(
            "SELECT p.id,label,address,kind,coalesce(surface::text,'') surface,
             coalesce(rooms::text,'') rooms,ownership,landlord_name,use_profile,
             EXISTS(SELECT FROM leases WHERE property_id=p.id
             AND current_date BETWEEN start_on AND coalesce(end_on,current_date)) occupied
             FROM properties p WHERE $1::bigint IS NULL OR p.id=$1 ORDER BY label",
        )
        .bind(id)
        .fetch_all(&pool)
        .await?
    };
    let property = if id.is_some() {
        properties.pop().ok_or(AppError::Missing)?
    } else {
        Property::default()
    };
    let vacant = properties.iter().filter(|p| !p.occupied).count();
    let mut leases = vec![];
    let mut edit = Lease::default();
    if matches!(section, "leases" | "lease") {
        leases = sqlx::query_as::<_, Lease>(
            "SELECT id,tenant_name,coalesce(tenant_email,'') tenant_email,coalesce(kind,'') kind,
             start_on::text,coalesce(end_on::text,'') end_on,rent_cents,charges_cents,
             coalesce(charge_type,'') charge_type,coalesce(due_day::text,'') due_day,
             coalesce(replace((deposit_cents/100.0)::numeric(15,2)::text,'.',','),'') deposit,
             CASE WHEN start_on>current_date THEN 'À venir' WHEN end_on<current_date THEN 'Terminé'
             ELSE 'En cours' END status FROM leases WHERE property_id=$1 ORDER BY start_on DESC",
        )
        .bind(id)
        .fetch_all(&pool)
        .await?;
        if let Some(key) = edit_id
            && section == "lease"
        {
            edit = leases.remove(
                leases
                    .iter()
                    .position(|l| l.id == key)
                    .ok_or(AppError::Missing)?,
            );
        }
    }
    let mut dues = vec![];
    let mut pending = vec![];
    let mut unscheduled = 0;
    if matches!(section, "" | "rent") {
        schedule(&pool).await?;
        pending = sqlx::query_as(
            "SELECT m.*,p.label FROM pending_periods m JOIN properties p ON p.id=m.property_id
             WHERE partial AND ($1::bigint IS NULL OR p.id=$1)",
        )
        .bind(id)
        .fetch_all(&pool)
        .await?;
        unscheduled = sqlx::query_scalar(
            "SELECT count(*) FROM leases WHERE due_day IS NULL AND ($1::bigint IS NULL OR property_id=$1)"
        ).bind(id).fetch_one(&pool).await?;
    }
    if matches!(section, "" | "rent" | "documents") {
        dues = sqlx::query_as::<_, Due>(
            "SELECT * FROM rent_ledger WHERE ($1::bigint IS NULL OR property_id=$1)
             AND (NOT $2 OR issued) ORDER BY period_start DESC,id",
        )
        .bind(id)
        .bind(section == "documents")
        .fetch_all(&pool)
        .await?;
    }
    let (mut expected, mut received, mut late) = (0, 0, 0);
    for d in &dues {
        if d.period_start.with_day(1) == today.with_day(1) {
            expected += d.expected;
            received += d.paid;
            if d.late(&today) {
                late += d.balance()
            }
        }
    }
    let clear = section.is_empty()
        && !properties.is_empty()
        && vacant == 0
        && unscheduled == 0
        && pending.is_empty()
        && dues
            .iter()
            .all(|d| !d.late(&today) && (d.balance() > 0 || d.issued));
    Ok(Html(
        Page {
            clear,
            section: section.into(),
            profile,
            properties,
            property,
            leases,
            edit,
            dues,
            pending,
            today,
            expected,
            received,
            late,
            vacant,
            unscheduled,
            saved,
            demo,
        }
        .render()?,
    ))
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
    let today: NaiveDate = sqlx::query_scalar("SELECT current_date")
        .fetch_one(&pool)
        .await?;
    if amount == 0 || f.received_on > today {
        return Err(AppError::Invalid("Montant ou date de crédit invalide"));
    }
    let mut tx = pool.begin().await?;
    let issued = lock_due(&mut tx, f.due_id).await?;
    if issued {
        return Err(AppError::Invalid(
            "Quittance déjà émise ; paiement supplémentaire à rapprocher séparément",
        ));
    }
    sqlx::query("INSERT INTO payments(due_id,external_reference,received_on,amount_cents) VALUES($1,$2,$3,$4)")
        .bind(f.due_id).bind(required(&f.external_reference)?).bind(f.received_on).bind(amount).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent#due-{}", f.due_id)))
}

// Serialize both operations before reading the settlement or archived receipt.
async fn lock_due(db: &mut sqlx::PgConnection, id: i64) -> Result<bool> {
    sqlx::query("SELECT id FROM rent_dues WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *db)
        .await?
        .ok_or(AppError::Missing)?;
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM receipts WHERE due_id=$1)")
            .bind(id)
            .fetch_one(db)
            .await?,
    )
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
    if !lock_due(&mut tx, id).await? {
        let d = sqlx::query_as::<_,ReceiptData>(
            "SELECT CASE WHEN p.use_profile THEN (SELECT name FROM landlord) ELSE p.landlord_name END AS landlord_name,
             l.tenant_name,p.address,d.period_start,d.period_end,d.rent_cents,d.charges_cents,l.paid AS paid_cents
             FROM rent_dues d JOIN rent_ledger l ON l.id=d.id JOIN properties p ON p.id=l.property_id WHERE d.id=$1"
        ).bind(id).fetch_one(&mut *tx).await?;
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
        let now: NaiveDate = sqlx::query_scalar("SELECT current_date")
            .fetch_one(&mut *tx)
            .await?;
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
    fn deadline_is_inclusive_and_late_settlement_closes_the_balance() {
        let day = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
        let later = day.succ_opt().unwrap();
        let mut due = Due {
            id: 1,
            label: String::new(),
            tenant_name: String::new(),
            period_start: day,
            period_end: day,
            due_on: day,
            expected: 1000,
            paid: 600,
            last_payment: Some(day),
            issued: false,
        };
        assert_eq!(due.balance(), 400);
        assert!(!due.late(&day));
        assert!(due.late(&later));
        due.paid = 1000;
        due.last_payment = Some(later);
        assert!(!due.late(&later));
        assert_eq!(due.status(&later), "Payé en retard");
    }

    #[test]
    fn exact_cent_parser() {
        assert_eq!(cents("850,99").unwrap(), 85099);
        assert_eq!(cents("45.1").unwrap(), 4510);
        assert!(cents("2.999").is_err());
        assert!(cents("-5").is_err());
        assert!(cents("1e5").is_err());
    }
}
