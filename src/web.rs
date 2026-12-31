use askama::Template;
use axum::{
    Form,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use chrono::{Datelike, NaiveDate};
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
    DuplicatePaymentReference,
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
            Self::DuplicatePaymentReference => (
                StatusCode::CONFLICT,
                "Cette référence de paiement existe déjà. Aucun paiement supplémentaire n’a été enregistré.",
            )
                .into_response(),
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
pub async fn identity_mark() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        include_str!("../static/identity-mark.svg"),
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
    #[serde(default)]
    receipt_city: String,
}
pub async fn settings(State(pool): State<PgPool>, Form(f): Form<Profile>) -> Result<Redirect> {
    sqlx::query(
        "INSERT INTO landlord(name,address,email,phone,receipt_city) VALUES($1,$2,$3,$4,$5)
 ON CONFLICT(singleton) DO UPDATE SET name=$1,address=$2,email=$3,phone=$4,receipt_city=$5",
    )
    .bind(required(&f.name)?)
    .bind(f.address.trim())
    .bind(f.email.trim())
    .bind(f.phone.trim())
    .bind(f.receipt_city.trim())
    .execute(&pool)
    .await?;
    Ok(Redirect::to("/settings?saved"))
}
#[derive(Default, FromRow)]
pub struct Property {
    id: i64,
    label: String,
    address: String,
    kind: String,
    surface: String,
    rooms: String,
    ownership: String,
    occupied: bool,
    landlord_name: String,
    landlord_address: String,
    use_profile: bool,
    tenant_name: String,
    current_amount: i64,
}
#[derive(Deserialize)]
pub struct PropertyForm {
    id: i64,
    label: String,
    address: String,
    kind: String,
    surface: String,
    rooms: String,
    ownership: String,
    use_profile: Option<bool>,
    landlord_name: Option<String>,
    landlord_address: Option<String>,
}
fn property_url(id: i64, section: &str) -> Redirect {
    Redirect::to(&format!("/properties/{id}/{section}"))
}
pub async fn property(State(pool): State<PgPool>, Form(f): Form<PropertyForm>) -> Result<Redirect> {
    let label = required(&f.label)?;
    let address = required(&f.address)?;
    if f.use_profile == Some(false) {
        required(f.landlord_name.as_deref().unwrap_or_default())?;
        required(f.landlord_address.as_deref().unwrap_or_default())?;
    }
    let statement = if f.id == 0 {
        "INSERT INTO properties(label,address,kind,surface,rooms,ownership,landlord_name,use_profile,landlord_address)
         SELECT $1,$2,$3,nullif($4,'')::numeric,nullif($5,'')::integer,$6,
         CASE WHEN coalesce($8,true) THEN name ELSE $9 END,
         coalesce($8,true),coalesce($10,'') FROM landlord WHERE $7::bigint=0 RETURNING id"
    } else {
        "UPDATE properties SET label=$1,address=$2,kind=$3,surface=nullif($4,'')::numeric,
         rooms=nullif($5,'')::integer,ownership=$6,use_profile=coalesce($8,use_profile),
         landlord_name=CASE WHEN $8=false THEN $9 ELSE landlord_name END,
         landlord_address=CASE WHEN $8=false THEN $10 ELSE landlord_address END
         WHERE id=$7 RETURNING id"
    };
    let id = sqlx::query_scalar(statement)
        .bind(label)
        .bind(address)
        .bind(f.kind)
        .bind(f.surface.replace(',', "."))
        .bind(f.rooms)
        .bind(f.ownership)
        .bind(f.id)
        .bind(f.use_profile)
        .bind(f.landlord_name.as_deref().map(str::trim))
        .bind(f.landlord_address.as_deref().map(str::trim))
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
    tenant_postal_address: Option<String>,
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
        "INSERT INTO leases(property_id,tenant_name,tenant_email,kind,start_on,end_on,rent_cents,charges_cents,charge_type,due_day,deposit_cents,tenant_postal_address)
 SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,coalesce($13,'') WHERE $12::bigint=0 RETURNING id"
    } else {
        sqlx::query("SELECT id FROM leases WHERE id=$1 FOR UPDATE")
            .bind(f.id)
            .fetch_one(&mut *tx)
            .await?;
        "UPDATE leases SET tenant_name=$2,tenant_email=$3,kind=$4,start_on=$5,end_on=$6,rent_cents=$7,charges_cents=$8,charge_type=$9,due_day=$10,deposit_cents=$11,tenant_postal_address=coalesce($13,tenant_postal_address)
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
        .bind(f.tenant_postal_address.as_deref().map(str::trim))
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
    tenant_postal_address: String,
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
#[derive(Clone, FromRow)]
struct Due {
    id: i64,
    property_id: i64,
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
            _ if self.due_on > *today => "À venir",
            _ => "À payer",
        }
    }
    fn tone(&self, today: &NaiveDate) -> &'static str {
        if self.balance() == 0 {
            "success"
        } else if self.balance() < 0 || self.paid > 0 {
            "warning"
        } else if self.late(today) {
            "danger"
        } else {
            "neutral"
        }
    }
    fn needs_action(&self, today: &NaiveDate) -> bool {
        self.late(today) || self.balance() < 0 || (self.balance() == 0 && !self.issued)
    }
    fn matches_filter(&self, filter: &str, today: &NaiveDate) -> bool {
        match filter {
            "received" => self.paid > 0,
            "outstanding" => self.balance() > 0,
            "paid" => self.balance() == 0,
            "late" => self.late(today),
            "partial" => self.paid > 0 && self.balance() > 0,
            "overpaid" => self.balance() < 0,
            "upcoming" => self.paid == 0 && self.due_on > *today,
            _ => true,
        }
    }
}
#[derive(Clone, FromRow)]
struct Payment {
    payment_id: i64,
    due_id: i64,
    label: String,
    tenant_name: String,
    period_start: NaiveDate,
    received_on: NaiveDate,
    external_reference: String,
    amount_cents: i64,
    receipt_eligible: bool,
    receipt_issued: bool,
    final_receipt_issued: bool,
}
#[derive(FromRow)]
struct Pending {
    lease_id: i64,
    label: String,
    tenant_name: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
}
fn month_date(value: &str) -> Option<NaiveDate> {
    if value.len() != 7 {
        return None;
    }
    NaiveDate::parse_from_str(&format!("{value}-01"), "%Y-%m-%d").ok()
}
fn adjacent_month(date: NaiveDate, offset: i32) -> NaiveDate {
    let index = date.year() * 12 + date.month0() as i32 + offset;
    NaiveDate::from_ymd_opt(index.div_euclid(12), index.rem_euclid(12) as u32 + 1, 1)
        .unwrap_or(date)
}
impl Page {
    // Inputs keep an ungrouped decimal representation, accepted by the cent parser.
    fn money(&self, value: impl std::borrow::Borrow<i64>) -> String {
        let value = *value.borrow();
        format!(
            "{}{},{:02}",
            if value < 0 { "−" } else { "" },
            value.unsigned_abs() / 100,
            value.unsigned_abs() % 100
        )
    }
    fn display_money(&self, value: impl std::borrow::Borrow<i64>) -> String {
        let value = *value.borrow();
        let digits = (value.unsigned_abs() / 100).to_string();
        let mut grouped = String::new();
        for (index, ch) in digits.chars().enumerate() {
            if index > 0 && (digits.len() - index).is_multiple_of(3) {
                grouped.push('\u{202f}');
            }
            grouped.push(ch);
        }
        format!(
            "{}{grouped},{:02}",
            if value < 0 { "−" } else { "" },
            value.unsigned_abs() % 100
        )
    }
    fn nav(&self) -> &str {
        if self.property.id > 0 || matches!(self.section.as_str(), "properties" | "properties/new")
        {
            "properties"
        } else if self.section == "due" {
            "rent"
        } else {
            &self.section
        }
    }
    fn rent_path(&self) -> String {
        if self.property.id > 0 {
            format!("/properties/{}/rent", self.property.id)
        } else {
            "/rent".into()
        }
    }
    fn date_label(&self, value: impl AsRef<str>) -> String {
        let value = value.as_ref();
        NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .map(|date| date.format("%d/%m/%Y").to_string())
            .unwrap_or_else(|_| value.to_owned())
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
    tasks: Vec<Due>,
    payments: Vec<Payment>,
    partial_receipts: Vec<Payment>,
    partial_receipt_tasks: Vec<Payment>,
    pending: Vec<Pending>,
    today: NaiveDate,
    expected: i64,
    received: i64,
    remaining: i64,
    occupied: usize,
    vacant: usize,
    property_count: usize,
    unscheduled: i64,
    saved: bool,
    demo: bool,
    month: String,
    month_label: String,
    month_filter: String,
    previous_month: String,
    next_month: String,
    filter: String,
}
use axum::extract::{OriginalUri, Query};
#[derive(Default, Deserialize)]
pub struct PageQuery {
    edit: Option<i64>,
    month: Option<String>,
    filter: Option<String>,
    saved: Option<String>,
}
pub async fn detail(
    State(pool): State<PgPool>,
    Path(params): Path<std::collections::HashMap<String, String>>,
    Query(q): Query<PageQuery>,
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
    render(pool, section, Some(id), None, q).await
}
pub async fn due_detail(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Html<String>> {
    render(pool, "due", None, Some(id), PageQuery::default()).await
}
pub async fn page(
    State(pool): State<PgPool>,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<PageQuery>,
) -> Result<Html<String>> {
    render(pool, uri.path().trim_start_matches('/'), None, None, q).await
}
async fn render(
    pool: PgPool,
    section: &str,
    id: Option<i64>,
    due_id: Option<i64>,
    q: PageQuery,
) -> Result<Html<String>> {
    let (today, demo): (NaiveDate, bool) =
        sqlx::query_as("SELECT current_date,current_database()='portfolio_demo'")
            .fetch_one(&pool)
            .await?;
    let month_filter = q.month.unwrap_or_default();
    let month_start = if month_filter.is_empty() {
        today.with_day(1).unwrap_or(today)
    } else {
        month_date(&month_filter).ok_or(AppError::Invalid("Choisissez un mois valide."))?
    };
    let filter = q.filter.unwrap_or_else(|| "all".into());
    let profile = sqlx::query_as::<_, Profile>("SELECT * FROM landlord")
        .fetch_optional(&pool)
        .await?
        .unwrap_or_default();
    let mut properties = if id.is_none() && !matches!(section, "" | "properties") {
        vec![]
    } else {
        sqlx::query_as::<_, Property>(
            "SELECT p.id,p.label,p.address,p.kind,coalesce(p.surface::text,'') surface,
             coalesce(p.rooms::text,'') rooms,p.ownership,p.landlord_name,p.landlord_address,p.use_profile,
             active.id IS NOT NULL occupied,coalesce(active.tenant_name,'') tenant_name,
             coalesce(active.rent_cents+active.charges_cents,0)::bigint current_amount
             FROM properties p LEFT JOIN LATERAL (
               SELECT id,tenant_name,rent_cents,charges_cents FROM leases WHERE property_id=p.id
               AND current_date BETWEEN start_on AND coalesce(end_on,current_date)
               ORDER BY start_on DESC,id DESC LIMIT 1
             ) active ON true WHERE $1::bigint IS NULL OR p.id=$1 ORDER BY p.label",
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
    let property_count = properties.len();
    let vacant = properties.iter().filter(|p| !p.occupied).count();
    let occupied = property_count - vacant;
    if section == "properties" {
        properties.retain(|p| match filter.as_str() {
            "occupied" => p.occupied,
            "vacant" => !p.occupied,
            _ => true,
        });
    }
    let mut leases = vec![];
    let mut edit = Lease::default();
    if matches!(section, "overview" | "leases" | "lease") {
        leases = sqlx::query_as::<_, Lease>(
            "SELECT id,tenant_name,coalesce(tenant_email,'') tenant_email,tenant_postal_address,coalesce(kind,'') kind,
             start_on::text,coalesce(end_on::text,'') end_on,rent_cents,charges_cents,
             coalesce(charge_type,'') charge_type,coalesce(due_day::text,'') due_day,
             coalesce(replace((deposit_cents/100.0)::numeric(15,2)::text,'.',','),'') deposit,
             CASE WHEN start_on>current_date THEN 'À venir' WHEN end_on<current_date THEN 'Terminé'
             ELSE 'En cours' END status FROM leases WHERE property_id=$1 ORDER BY start_on DESC",
        )
        .bind(id)
        .fetch_all(&pool)
        .await?;
        if let Some(key) = q.edit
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
             WHERE partial AND ($1::bigint IS NULL OR p.id=$1)
             ORDER BY m.period_start,p.label",
        )
        .bind(id)
        .fetch_all(&pool)
        .await?;
        unscheduled = sqlx::query_scalar(
            "SELECT count(*) FROM leases WHERE due_day IS NULL AND ($1::bigint IS NULL OR property_id=$1)"
        ).bind(id).fetch_one(&pool).await?;
    }
    if matches!(section, "" | "rent" | "documents" | "due") {
        dues = sqlx::query_as::<_, Due>(
            "SELECT * FROM rent_ledger WHERE ($1::bigint IS NULL OR property_id=$1)
             AND (NOT $2 OR issued) AND ($3::bigint IS NULL OR id=$3) ORDER BY period_start DESC,id",
        )
        .bind(id)
        .bind(section == "documents")
        .bind(due_id)
        .fetch_all(&pool)
        .await?;
    }
    let payments = if let Some(key) = due_id {
        if dues.is_empty() {
            return Err(AppError::Missing);
        }
        sqlx::query_as::<_, Payment>(
            "SELECT * FROM payment_receipt_ledger WHERE due_id=$1 ORDER BY received_on,payment_id",
        )
        .bind(key)
        .fetch_all(&pool)
        .await?
    } else {
        vec![]
    };
    let partial_receipts = if section == "documents" {
        sqlx::query_as::<_, Payment>(
            "SELECT * FROM payment_receipt_ledger WHERE receipt_issued
             AND ($1::bigint IS NULL OR property_id=$1) ORDER BY received_on DESC,payment_id DESC",
        )
        .bind(id)
        .fetch_all(&pool)
        .await?
    } else {
        vec![]
    };
    let partial_receipt_tasks = if section.is_empty() {
        sqlx::query_as::<_, Payment>(
            "SELECT * FROM payment_receipt_ledger WHERE receipt_eligible AND NOT receipt_issued
             AND NOT final_receipt_issued ORDER BY received_on,payment_id",
        )
        .fetch_all(&pool)
        .await?
    } else {
        vec![]
    };
    // Global actions always use the complete ledger, independently of the visible month.
    let tasks: Vec<Due> = if section.is_empty() {
        dues.iter()
            .filter(|d| d.needs_action(&today))
            .cloned()
            .collect()
    } else {
        vec![]
    };
    let month_rows = dues
        .iter()
        .filter(|d| d.period_start.with_day(1) == Some(month_start));
    let (mut expected, mut received, mut remaining) = (0, 0, 0);
    for d in month_rows {
        expected += d.expected;
        received += d.paid;
        remaining += d.balance().max(0);
    }
    if section.is_empty() || (section == "rent" && !month_filter.is_empty()) {
        dues.retain(|d| d.period_start.with_day(1) == Some(month_start));
    }
    if section == "rent" {
        dues.retain(|d| d.matches_filter(&filter, &today));
    }
    let clear = section.is_empty()
        && !properties.is_empty()
        && !profile.name.is_empty()
        && vacant == 0
        && unscheduled == 0
        && pending.is_empty()
        && tasks.is_empty()
        && partial_receipt_tasks.is_empty();
    let months = [
        "Janvier",
        "Février",
        "Mars",
        "Avril",
        "Mai",
        "Juin",
        "Juillet",
        "Août",
        "Septembre",
        "Octobre",
        "Novembre",
        "Décembre",
    ];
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
            tasks,
            payments,
            partial_receipts,
            partial_receipt_tasks,
            pending,
            today,
            expected,
            received,
            remaining,
            occupied,
            vacant,
            property_count,
            unscheduled,
            saved: q.saved.is_some(),
            demo,
            month: month_start.format("%Y-%m").to_string(),
            month_label: format!(
                "{} {}",
                months[month_start.month0() as usize],
                month_start.year()
            ),
            month_filter,
            previous_month: adjacent_month(month_start, -1).format("%Y-%m").to_string(),
            next_month: adjacent_month(month_start, 1).format("%Y-%m").to_string(),
            filter,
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
    let reference = required(&f.external_reference)?;
    if issued {
        // A replayed form stays a duplicate even after its receipt was issued.
        let duplicate: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM payments WHERE external_reference=$1)")
                .bind(reference)
                .fetch_one(&mut *tx)
                .await?;
        if duplicate {
            return Err(AppError::DuplicatePaymentReference);
        }
        return Err(AppError::Invalid(
            "Quittance déjà émise ; paiement supplémentaire à rapprocher séparément",
        ));
    }
    let result = sqlx::query(
        "INSERT INTO payments(due_id,external_reference,received_on,amount_cents) VALUES($1,$2,$3,$4)
         ON CONFLICT (external_reference) DO NOTHING",
    )
    .bind(f.due_id)
    .bind(reference)
    .bind(f.received_on)
    .bind(amount)
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() == 0 {
        tx.rollback().await?;
        return Err(AppError::DuplicatePaymentReference);
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{}", f.due_id)))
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
    landlord_address: String,
    receipt_city: String,
    tenant_name: String,
    tenant_postal_address: String,
    address: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    last_payment: Option<NaiveDate>,
    charge_type: String,
    rent_cents: i64,
    charges_cents: i64,
    paid_cents: i64,
    demo: bool,
}
async fn receipt_data(db: &mut sqlx::PgConnection, id: i64) -> Result<ReceiptData> {
    sqlx::query_as::<_,ReceiptData>(
            "SELECT CASE WHEN p.use_profile THEN coalesce(owner.name,'') ELSE p.landlord_name END AS landlord_name,
             CASE WHEN p.use_profile THEN coalesce(owner.address,'') ELSE p.landlord_address END AS landlord_address,
             coalesce(owner.receipt_city,'') receipt_city,
             l.tenant_name,coalesce(nullif(trim(lease.tenant_postal_address),''),p.address) tenant_postal_address,
             p.address,d.period_start,d.period_end,l.last_payment,coalesce(lease.charge_type,'') charge_type,
             d.rent_cents,d.charges_cents,l.paid AS paid_cents,current_database()='portfolio_demo' demo
             FROM rent_dues d JOIN rent_ledger l ON l.id=d.id JOIN leases lease ON lease.id=d.lease_id
             JOIN properties p ON p.id=l.property_id LEFT JOIN landlord owner ON true WHERE d.id=$1"
        ).bind(id).fetch_one(db).await.map_err(Into::into)
}

impl ReceiptData {
    fn pdf(
        &self,
        paid_on: NaiveDate,
        issue_date: NaiveDate,
        partial: Option<receipt::PartialSettlement>,
    ) -> Result<Vec<u8>> {
        let doc = receipt::Receipt {
            landlord: &self.landlord_name,
            landlord_address: &self.landlord_address,
            tenant: &self.tenant_name,
            tenant_postal_address: &self.tenant_postal_address,
            address: &self.address,
            period_start: &self.period_start.format("%d/%m/%Y").to_string(),
            period_end: &self.period_end.format("%d/%m/%Y").to_string(),
            paid_on: &paid_on.format("%d/%m/%Y").to_string(),
            issued_on: &issue_date.format("%d/%m/%Y").to_string(),
            issued_at: &self.receipt_city,
            charge_type: &self.charge_type,
            rent_cents: self.rent_cents,
            charges_cents: self.charges_cents,
            demo: self.demo,
        };
        match partial {
            Some(partial) => receipt::generate_partial(&doc, partial),
            None => receipt::generate(&doc),
        }
        .map_err(AppError::Invalid)
    }
}

pub async fn issue_receipt(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    if !lock_due(&mut tx, id).await? {
        let d = receipt_data(&mut tx, id).await?;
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
        let last_payment = d
            .last_payment
            .ok_or(AppError::Invalid("Date de paiement manquante"))?;
        let pdf = d.pdf(last_payment, now, None)?;
        sqlx::query(
            "INSERT INTO receipts(due_id,issued_on,pdf,tenant_name_at_issue) VALUES($1,$2,$3,$4)",
        )
        .bind(id)
        .bind(now)
        .bind(pdf)
        .bind(&d.tenant_name)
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
    pdf_download(pdf, "quittance", id)
}

#[derive(FromRow)]
struct PartialCredit {
    received_on: NaiveDate,
    amount_cents: i64,
    paid_to_date: i64,
    receipt_eligible: bool,
    receipt_issued: bool,
}

pub async fn issue_payment_receipt(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    let due_id: i64 = sqlx::query_scalar("SELECT due_id FROM payments WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Missing)?;
    // Serialize with both payment entry and final rent receipt issuance.
    let final_issued = lock_due(&mut tx, due_id).await?;
    let p = sqlx::query_as::<_, PartialCredit>(
        "SELECT received_on,amount_cents,paid_to_date,receipt_eligible,receipt_issued
         FROM payment_receipt_ledger WHERE payment_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if !p.receipt_issued {
        if final_issued || !p.receipt_eligible {
            return Err(AppError::Invalid(
                "Reçu partiel indisponible : ce versement ne laisse pas de solde ou une quittance a déjà été émise.",
            ));
        }
        let d = receipt_data(&mut tx, due_id).await?;
        let today: NaiveDate = sqlx::query_scalar("SELECT current_date")
            .fetch_one(&mut *tx)
            .await?;
        let pdf = d.pdf(
            p.received_on,
            today,
            Some(receipt::PartialSettlement {
                payment_cents: p.amount_cents,
                paid_to_date_cents: p.paid_to_date,
            }),
        )?;
        sqlx::query("INSERT INTO payment_receipts(payment_id,issued_on,pdf,tenant_name_at_issue) VALUES($1,$2,$3,$4)")
            .bind(id)
            .bind(today)
            .bind(pdf)
            .bind(&d.tenant_name)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!("/payment-receipts/{id}")))
}

pub async fn download_payment_receipt(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
) -> Result<Response> {
    let pdf: Vec<u8> = sqlx::query_scalar("SELECT pdf FROM payment_receipts WHERE payment_id=$1")
        .bind(id)
        .fetch_optional(&pool)
        .await?
        .ok_or(AppError::Missing)?;
    pdf_download(pdf, "recu-paiement", id)
}

fn pdf_download(pdf: Vec<u8>, name: &str, id: i64) -> Result<Response> {
    let disposition = HeaderValue::from_str(&format!("attachment; filename={name}-{id}.pdf"))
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
            property_id: 1,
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
    fn month_filters_and_action_states() {
        let december = month_date("2026-12").unwrap();
        assert_eq!(adjacent_month(december, 1), month_date("2027-01").unwrap());
        assert_eq!(adjacent_month(december, -1), month_date("2026-11").unwrap());
        assert!(month_date("2026-13").is_none());
        let mut due = Due {
            id: 1,
            property_id: 1,
            label: "Example property".into(),
            tenant_name: "Example tenant".into(),
            period_start: december,
            period_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            due_on: december,
            expected: 94_000,
            paid: 40_000,
            last_payment: Some(december),
            issued: false,
        };
        let today = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();
        assert!(due.matches_filter("received", &today));
        assert!(due.matches_filter("outstanding", &today));
        assert!(due.needs_action(&today));
        assert!(!due.matches_filter("paid", &today));
        due.paid = due.expected;
        assert!(due.needs_action(&today));
        assert!(due.matches_filter("paid", &today));
        due.issued = true;
        assert!(!due.needs_action(&today));
    }

    #[test]
    fn dashboard_and_due_detail_render_real_actions_and_separate_states() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();
        let period = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let due = Due {
            id: 12,
            property_id: 1,
            label: "Example property".into(),
            tenant_name: "Example tenant".into(),
            period_start: period,
            period_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            due_on: period,
            expected: 94_000,
            paid: 40_000,
            last_payment: Some(period),
            issued: false,
        };
        let older = Due {
            id: 13,
            label: "Older outstanding property".into(),
            period_start: month_date("2026-11").unwrap(),
            due_on: month_date("2026-11").unwrap(),
            ..due.clone()
        };
        let credit = Payment {
            payment_id: 7,
            due_id: 12,
            label: "Example property".into(),
            tenant_name: "Example tenant".into(),
            period_start: period,
            received_on: period,
            external_reference: "EXAMPLE-001".into(),
            amount_cents: 40_000,
            receipt_eligible: true,
            receipt_issued: false,
            final_receipt_issued: false,
        };
        let mut page = Page {
            clear: false,
            section: String::new(),
            profile: Profile {
                name: "Example landlord".into(),
                ..Profile::default()
            },
            properties: vec![Property::default()],
            property: Property::default(),
            leases: vec![],
            edit: Lease::default(),
            dues: vec![due.clone()],
            tasks: vec![older, due],
            payments: vec![credit.clone()],
            partial_receipts: vec![],
            partial_receipt_tasks: vec![credit],
            pending: vec![],
            today,
            expected: 94_000,
            received: 40_000,
            remaining: 54_000,
            occupied: 1,
            vacant: 0,
            property_count: 1,
            unscheduled: 0,
            saved: false,
            demo: true,
            month: "2026-12".into(),
            month_label: "Décembre 2026".into(),
            month_filter: String::new(),
            previous_month: "2026-11".into(),
            next_month: "2027-01".into(),
            filter: "all".into(),
        };
        let dashboard = page.render().unwrap();
        assert!(
            dashboard.find("id=\"tasks-heading\"").unwrap()
                < dashboard.find("id=\"month-heading\"").unwrap()
        );
        assert!(dashboard.contains("/rent/13#payment-form"));
        assert!(dashboard.contains("/rent/12#payment-7"));
        assert!(dashboard.contains("Reçu à générer"));
        assert!(dashboard.contains("/rent?month=2026-12&amp;filter=received"));
        assert!(dashboard.contains("/properties?filter=occupied"));
        assert!(dashboard.contains("Enregistrer un paiement"));
        assert!(dashboard.contains("Partiel en retard"));
        assert!(dashboard.contains("Non disponible"));
        assert!(!dashboard.contains("href=\"/finances\""));
        assert!(dashboard.contains("id=\"due-12\""));
        assert_eq!(
            page.display_money(123_456_789),
            "1\u{202f}234\u{202f}567,89"
        );
        page.section = "due".into();
        let partial = page.render().unwrap();
        assert!(partial.contains("action=\"/payments\""));
        assert!(!partial.contains("action=\"/receipts/12\""));
        assert!(partial.contains("action=\"/payment-receipts/7\""));
        page.payments[0].receipt_issued = true;
        let with_receipt = page.render().unwrap();
        assert!(with_receipt.contains("href=\"/payment-receipts/7\""));
        assert!(!with_receipt.contains("action=\"/payment-receipts/7\""));
        page.dues[0].paid = page.dues[0].expected;
        let settled = page.render().unwrap();
        assert!(settled.contains("action=\"/receipts/12\""));
        assert!(!settled.contains("action=\"/payments\""));
        page.dues[0].issued = true;
        page.payments[0].final_receipt_issued = true;
        let issued = page.render().unwrap();
        assert!(issued.contains("href=\"/receipts/12\""));
        assert!(issued.contains("Envoi non suivi"));
        assert!(issued.contains("Remplacé par la quittance"));
        assert!(issued.contains("href=\"/payment-receipts/7\""));
        assert!(!issued.contains("action=\"/receipts/12\""));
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
