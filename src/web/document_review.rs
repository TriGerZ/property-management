//! Keep the original issued document and the complete correction evidence.
use super::{
    AppError, Form, Html, NaiveDate, Path, PgPool, Redirect, Response, Result, State, Template,
    delivery::Handover, forms::Draft, lock_due, navigation::RentReturn, pdf_download, required,
};
use axum::{
    body::Bytes,
    extract::Query,
    http::{HeaderMap, Uri, header},
};
use serde::Deserialize;
use sqlx::{FromRow, PgConnection};

fn partial_kind(kind: &str) -> Result<bool> {
    match kind {
        "quittance" => Ok(false),
        "recu" => Ok(true),
        _ => Err(AppError::Missing),
    }
}

fn target(partial: bool, id: i64) -> (Option<i64>, Option<i64>) {
    if partial {
        (None, Some(id))
    } else {
        (Some(id), None)
    }
}

pub(super) fn path(partial: bool, id: i64) -> String {
    format!(
        "/documents/{}/{id}/correction",
        if partial { "recu" } else { "quittance" }
    )
}

pub(super) async fn guard_standard(db: &mut PgConnection, partial: bool, id: i64) -> Result<()> {
    let (due, payment) = target(partial, id);
    let revised: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM document_review_events WHERE receipt_due_id=$1 OR payment_receipt_id=$2)",
    )
    .bind(due)
    .bind(payment)
    .fetch_one(db)
    .await?;
    if revised {
        return Err(AppError::Invalid(
            "Consultez la correction du document avant de modifier sa remise.",
        ));
    }
    Ok(())
}

#[derive(Clone, FromRow)]
pub(super) struct ReviewState {
    pub(super) partial: bool,
    pub(super) id: i64,
    pub(super) label: String,
    pub(super) tenant: String,
    pub(super) period_start: NaiveDate,
    pub(super) blocked: bool,
    pub(super) rectification: String,
    pub(super) replacement_pending: bool,
}
impl ReviewState {
    pub(super) fn pending(&self) -> bool {
        !self.blocked && (self.rectification == "rectification_open" || self.replacement_pending)
    }
}

pub(super) async fn states(pool: &PgPool) -> Result<Vec<ReviewState>> {
    Ok(sqlx::query_as(
        "WITH targets AS (
            SELECT DISTINCT receipt_due_id, payment_receipt_id FROM document_review_events
         )
         SELECT t.payment_receipt_id IS NOT NULL AS partial,
            coalesce(t.receipt_due_id,t.payment_receipt_id) AS id,
            p.label,d.tenant_name AS tenant,d.period_start,
            d.reconciliation_required OR d.cancelled_at IS NOT NULL AS blocked,
            coalesce(r.kind,'') AS rectification,
            coalesce(r.kind='rectification_resolved'
                AND NOT coalesce((SELECT h.new_delivered_on IS NOT NULL FROM document_review_events h
                    WHERE h.rectification_event_id=r.id ORDER BY h.id DESC LIMIT 1),false)
                AND (t.payment_receipt_id IS NULL OR NOT EXISTS(SELECT FROM receipts WHERE due_id=d.id)),false) AS replacement_pending
         FROM targets t LEFT JOIN allocated_payments a ON a.id=t.payment_receipt_id
         JOIN rent_dues d ON d.id=coalesce(t.receipt_due_id,a.due_id)
         JOIN leases l ON l.id=d.lease_id JOIN properties p ON p.id=l.property_id
         LEFT JOIN LATERAL (
           SELECT e.id,e.kind FROM document_review_events e
           WHERE (e.receipt_due_id=t.receipt_due_id OR e.payment_receipt_id=t.payment_receipt_id)
           AND e.kind IN ('rectification_open','rectification_resolved','rectification_cancelled')
           ORDER BY e.id DESC LIMIT 1
         ) last_review ON true
         LEFT JOIN LATERAL (
           SELECT e.id,e.kind FROM document_review_events e
           WHERE (e.receipt_due_id=t.receipt_due_id OR e.payment_receipt_id=t.payment_receipt_id)
           AND ((last_review.kind<>'rectification_cancelled' AND e.id=last_review.id)
                OR (last_review.kind='rectification_cancelled' AND e.kind='rectification_resolved'))
           ORDER BY e.id DESC LIMIT 1
         ) r ON true",
    )
    .fetch_all(pool)
    .await?)
}

#[derive(FromRow)]
struct Document {
    due_id: i64,
    label: String,
    tenant: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    issued_on: NaiveDate,
    today: NaiveDate,
    blocked: bool,
    requested_on: Option<NaiveDate>,
    consent: bool,
    delivered_on: Option<NaiveDate>,
    channel: Option<String>,
    version: String,
}

async fn document(db: &mut PgConnection, partial: bool, id: i64) -> Result<Document> {
    let sql = if partial {
        "SELECT d.id AS due_id,p.label,coalesce(r.tenant_name_at_issue,d.tenant_name) AS tenant,
            d.period_start,d.period_end,r.issued_on,current_date AS today,
            d.reconciliation_required OR d.cancelled_at IS NOT NULL AS blocked,
            NULL::date AS requested_on,coalesce(h.email_agreed,false) AS consent,h.delivered_on,h.channel,
            coalesce(h.xmin::text,'') AS version
         FROM payment_receipts r JOIN allocated_payments a ON a.id=r.payment_id
         JOIN rent_dues d ON d.id=a.due_id JOIN leases l ON l.id=d.lease_id
         JOIN properties p ON p.id=l.property_id
         LEFT JOIN payment_receipt_deliveries h ON h.payment_id=r.payment_id WHERE r.payment_id=$1"
    } else {
        "SELECT d.id AS due_id,p.label,coalesce(r.tenant_name_at_issue,d.tenant_name) AS tenant,
            d.period_start,d.period_end,r.issued_on,current_date AS today,
            d.reconciliation_required OR d.cancelled_at IS NOT NULL AS blocked,
            h.requested_on,coalesce(h.email_agreed,false) AS consent,h.delivered_on,h.channel,
            coalesce(h.xmin::text,'') AS version
         FROM receipts r JOIN rent_dues d ON d.id=r.due_id
         JOIN leases l ON l.id=d.lease_id JOIN properties p ON p.id=l.property_id
         LEFT JOIN receipt_requests h ON h.due_id=r.due_id WHERE r.due_id=$1"
    };
    sqlx::query_as(sql)
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or(AppError::Missing)
}

#[derive(FromRow)]
struct Event {
    id: i64,
    kind: String,
    reason: String,
    old_requested_on: Option<NaiveDate>,
    old_email_agreed: Option<bool>,
    old_delivered_on: Option<NaiveDate>,
    old_channel: Option<String>,
    new_requested_on: Option<NaiveDate>,
    new_email_agreed: Option<bool>,
    new_delivered_on: Option<NaiveDate>,
    new_channel: Option<String>,
    evidence_on: Option<NaiveDate>,
    evidence_reference: Option<String>,
    recorded_on: NaiveDate,
    rectification_event_id: Option<i64>,
    pdf_archived: bool,
}
async fn events(db: &mut PgConnection, partial: bool, id: i64) -> Result<Vec<Event>> {
    let (due, payment) = target(partial, id);
    Ok(sqlx::query_as(
        "SELECT id,kind,reason,old_requested_on,old_email_agreed,old_delivered_on,old_channel,
            new_requested_on,new_email_agreed,new_delivered_on,new_channel,evidence_on,
            evidence_reference,recorded_at::date AS recorded_on,rectification_event_id,
            EXISTS(SELECT FROM document_rectification_pdfs WHERE review_event_id=document_review_events.id) AS pdf_archived
         FROM document_review_events WHERE receipt_due_id=$1 OR payment_receipt_id=$2 ORDER BY id DESC",
    )
    .bind(due)
    .bind(payment)
    .fetch_all(db)
    .await?)
}

fn effective_rectification(events: &[Event]) -> Option<&Event> {
    let latest = events.iter().find(|e| {
        matches!(
            e.kind.as_str(),
            "rectification_open" | "rectification_resolved" | "rectification_cancelled"
        )
    })?;
    if latest.kind == "rectification_cancelled" {
        events.iter().find(|e| e.kind == "rectification_resolved")
    } else {
        Some(latest)
    }
}

fn active_rectification(events: &[Event]) -> &str {
    effective_rectification(events).map_or("", |e| e.kind.as_str())
}

fn revision(doc: &Document, events: &[Event]) -> String {
    format!(
        "{}:{}:{}",
        doc.version,
        events.first().map_or(0, |e| e.id),
        events
            .iter()
            .find(|e| e.kind == "rectification_resolved")
            .is_some_and(|e| e.pdf_archived)
    )
}

fn date_input(day: Option<NaiveDate>) -> String {
    day.map_or_else(String::new, |d| d.to_string())
}

fn delivery_label(
    requested: Option<NaiveDate>,
    consent: bool,
    delivered: Option<NaiveDate>,
    channel: Option<&str>,
) -> String {
    let request = requested.map_or_else(String::new, |day| {
        format!("Demande le {} · ", day.format("%d/%m/%Y"))
    });
    let agreement = if consent {
        "accord courriel déclaré"
    } else {
        "accord courriel non confirmé"
    };
    let handover = delivered.map_or_else(
        || "Remise non déclarée".into(),
        |day| {
            let medium = if channel == Some("email") {
                "par courriel"
            } else {
                "sur papier"
            };
            format!("Remise signée le {} {medium}", day.format("%d/%m/%Y"))
        },
    );
    format!("{request}{handover} · {agreement}")
}

impl Event {
    fn old_delivery(&self) -> String {
        if self.old_email_agreed.is_none() {
            return "Remise non renseignée (historique)".into();
        }
        delivery_label(
            self.old_requested_on,
            self.old_email_agreed.unwrap_or(false),
            self.old_delivered_on,
            self.old_channel.as_deref(),
        )
    }
    fn new_delivery(&self) -> String {
        delivery_label(
            self.new_requested_on,
            self.new_email_agreed.unwrap_or(false),
            self.new_delivered_on,
            self.new_channel.as_deref(),
        )
    }
}

#[derive(Template)]
#[template(path = "document-review.html")]
struct ReviewPage {
    partial: bool,
    id: i64,
    doc: Document,
    events: Vec<Event>,
    revision: String,
    rectification: String,
    draft: Draft,
    context: Option<RentReturn>,
}
fn context_suffix(context: Option<&RentReturn>) -> String {
    context.map_or_else(String::new, |c| format!("?{}", c.query()))
}

impl ReviewPage {
    fn suffix(&self) -> String {
        context_suffix(self.context.as_ref())
    }

    fn archive_url(&self) -> Option<String> {
        self.context.as_ref().and_then(RentReturn::archive_url)
    }

    fn path(&self) -> String {
        path(self.partial, self.id)
    }
    fn download_path(&self) -> String {
        format!(
            "/{}/{}",
            if self.partial {
                "payment-receipts"
            } else {
                "receipts"
            },
            self.id
        )
    }
    fn current_rectification(&self) -> Option<&Event> {
        effective_rectification(&self.events).filter(|e| e.kind == "rectification_resolved")
    }
    fn corrected_handover(&self) -> Option<&Event> {
        let current = self.current_rectification()?;
        self.events
            .iter()
            .find(|e| e.rectification_event_id == Some(current.id))
    }
    fn corrected_consent(&self) -> String {
        self.retained(
            "rectification_delivery",
            "consent",
            if self.corrected_handover().and_then(|e| e.new_email_agreed) == Some(true) {
                "yes"
            } else {
                "no"
            },
        )
    }
    fn corrected_channel(&self) -> String {
        self.retained(
            "rectification_delivery",
            "channel",
            self.corrected_handover()
                .and_then(|e| e.new_channel.as_deref())
                .unwrap_or_default(),
        )
    }
    fn corrected_day(&self) -> String {
        self.retained(
            "rectification_delivery",
            "delivered_on",
            date_input(self.corrected_handover().and_then(|e| e.new_delivered_on)),
        )
    }
    fn corrected_signed(&self) -> String {
        self.retained(
            "rectification_delivery",
            "signed",
            if self
                .corrected_handover()
                .and_then(|e| e.new_delivered_on)
                .is_some()
            {
                "yes"
            } else {
                ""
            },
        )
    }
    fn current_delivery(&self) -> String {
        if self.doc.version.is_empty() {
            "Remise non renseignée (historique)".into()
        } else {
            delivery_label(
                self.doc.requested_on,
                self.doc.consent,
                self.doc.delivered_on,
                self.doc.channel.as_deref(),
            )
        }
    }
    fn retained(&self, kind: &str, name: &str, fallback: impl ToString) -> String {
        self.draft.retained(
            name,
            fallback,
            self.draft.value("revision", "") == self.revision
                && self.draft.value("kind", "") == kind,
        )
    }
    fn requested(&self) -> String {
        self.retained(
            "delivery",
            "requested_on",
            date_input(self.doc.requested_on),
        )
    }
    fn delivered(&self) -> String {
        self.retained(
            "delivery",
            "delivered_on",
            date_input(self.doc.delivered_on),
        )
    }
    fn consent(&self) -> String {
        self.retained(
            "delivery",
            "consent",
            if self.doc.consent { "yes" } else { "no" },
        )
    }
    fn channel(&self) -> String {
        self.retained(
            "delivery",
            "channel",
            self.doc.channel.as_deref().unwrap_or_default(),
        )
    }
    fn signed(&self) -> String {
        self.retained(
            "delivery",
            "signed",
            if self.doc.delivered_on.is_some() {
                "yes"
            } else {
                ""
            },
        )
    }
}
pub async fn review(
    uri: Uri,
    State(pool): State<PgPool>,
    Path((kind, id)): Path<(String, i64)>,
) -> Result<Html<String>> {
    review_with_draft(
        pool,
        partial_kind(&kind)?,
        id,
        Draft::default(),
        RentReturn::from_uri(&uri),
    )
    .await
}

pub(super) async fn review_with_draft(
    pool: PgPool,
    partial: bool,
    id: i64,
    draft: Draft,
    context: Option<RentReturn>,
) -> Result<Html<String>> {
    let mut db = pool.acquire().await?;
    let doc = document(&mut db, partial, id).await?;
    let events = events(&mut db, partial, id).await?;
    let revision = revision(&doc, &events);
    let rectification = active_rectification(&events).to_owned();
    Ok(Html(
        ReviewPage {
            context,
            partial,
            id,
            doc,
            events,
            revision,
            rectification,
            draft,
        }
        .render()?,
    ))
}

#[derive(Deserialize)]
pub struct ReviewForm {
    revision: String,
    kind: String,
    reason: String,
    #[serde(default)]
    requested_on: String,
    #[serde(default)]
    consent: String,
    #[serde(default)]
    delivered_on: String,
    #[serde(default)]
    channel: String,
    signed: Option<String>,
    #[serde(default)]
    evidence_on: String,
    #[serde(default)]
    evidence_reference: String,
}

fn validate_rectification(
    kind: &str,
    current: &str,
    issued: NaiveDate,
    today: NaiveDate,
    evidence_on: &str,
    reference: &str,
) -> Result<Option<NaiveDate>> {
    match (kind, current) {
        ("rectification_open", "" | "rectification_resolved")
        | ("rectification_cancelled", "rectification_open")
            if evidence_on.is_empty() && reference.trim().is_empty() =>
        {
            Ok(None)
        }
        ("rectification_resolved", "rectification_open") => {
            required(reference)?;
            let day = evidence_on
                .parse::<NaiveDate>()
                .ok()
                .filter(|day| *day >= issued && *day <= today)
                .ok_or(AppError::Invalid(
                    "Vérifiez la date réelle du document rectificatif.",
                ))?;
            Ok(Some(day))
        }
        _ => Err(AppError::Invalid(
            "Rectification déjà modifiée. Rechargez la page.",
        )),
    }
}

struct ReviewedHandover {
    requested: Option<NaiveDate>,
    consent: bool,
    delivered: Option<NaiveDate>,
    channel: Option<String>,
}

impl ReviewForm {
    fn handover(&self, today: NaiveDate, issue: Option<NaiveDate>) -> Result<ReviewedHandover> {
        let f = Handover {
            requested_on: self.requested_on.clone(),
            consent: self.consent.clone(),
            delivered_on: self.delivered_on.clone(),
            channel: self.channel.clone(),
            signed: self.signed.clone(),
        };
        let d = f.validate(today, issue, None)?;
        Ok(ReviewedHandover {
            requested: d.requested,
            consent: d.agreed,
            delivered: d.delivered,
            channel: d.channel.map(str::to_owned),
        })
    }

    fn original_handover(&self, partial: bool, doc: &Document) -> Result<ReviewedHandover> {
        if !self.evidence_on.is_empty()
            || !self.evidence_reference.is_empty()
            || (partial && !self.requested_on.is_empty())
        {
            return Err(AppError::Invalid(
                "Vérifiez les champs de la déclaration de remise de l’original.",
            ));
        }
        let d = self.handover(doc.today, Some(doc.issued_on))?;
        // A blank request deliberately retracts an erroneous declaration.
        if !doc.version.is_empty()
            && (d.requested, d.consent, d.delivered, d.channel.as_deref())
                == (
                    doc.requested_on,
                    doc.consent,
                    doc.delivered_on,
                    doc.channel.as_deref(),
                )
        {
            return Err(AppError::Invalid("Aucune modification de la déclaration."));
        }
        Ok(d)
    }

    fn corrected_handover<'a>(
        &self,
        doc: &Document,
        events: &'a [Event],
    ) -> Result<(i64, Option<&'a Event>, ReviewedHandover)> {
        if active_rectification(events) != "rectification_resolved"
            || !self.requested_on.is_empty()
            || !self.evidence_on.is_empty()
            || !self.evidence_reference.is_empty()
        {
            return Err(AppError::Invalid(
                "Enregistrez d’abord le justificatif du document rectificatif.",
            ));
        }
        let current = events
            .iter()
            .find(|e| e.kind == "rectification_resolved")
            .ok_or(AppError::Missing)?;
        let prior = events
            .iter()
            .find(|e| e.rectification_event_id == Some(current.id));
        let d = self.handover(doc.today, current.evidence_on)?;
        if prior.is_some_and(|old| {
            (Some(d.consent), d.delivered, d.channel.as_deref())
                == (
                    old.new_email_agreed,
                    old.new_delivered_on,
                    old.new_channel.as_deref(),
                )
        }) {
            return Err(AppError::Invalid(
                "Aucune modification de la remise du rectificatif.",
            ));
        }
        Ok((current.id, prior, d))
    }

    fn rectification(&self, doc: &Document, events: &[Event]) -> Result<Option<NaiveDate>> {
        if !self.requested_on.is_empty()
            || !self.consent.is_empty()
            || !self.delivered_on.is_empty()
            || !self.channel.is_empty()
            || self.signed.is_some()
        {
            return Err(AppError::Invalid(
                "Une rectification ne modifie pas la déclaration de remise de l’original.",
            ));
        }
        validate_rectification(
            &self.kind,
            active_rectification(events),
            doc.issued_on,
            doc.today,
            &self.evidence_on,
            &self.evidence_reference,
        )
    }
}

pub async fn save(
    uri: Uri,
    State(pool): State<PgPool>,
    Path((kind, id)): Path<(String, i64)>,
    Form(f): Form<ReviewForm>,
) -> Result<Redirect> {
    let partial = partial_kind(&kind)?;
    let reason = required(&f.reason)?;
    let mut tx = pool.begin().await?;
    let first = document(&mut tx, partial, id).await?;
    lock_due(&mut tx, first.due_id).await?;
    let doc = document(&mut tx, partial, id).await?;
    let events = events(&mut tx, partial, id).await?;
    if doc.due_id != first.due_id || f.revision != revision(&doc, &events) {
        return Err(AppError::Invalid(
            "Document modifié entre-temps. Rechargez la page.",
        ));
    }
    let (receipt, payment) = target(partial, id);
    if f.kind == "delivery" {
        let d = f.original_handover(partial, &doc)?;
        sqlx::query(
            "INSERT INTO document_review_events(receipt_due_id,payment_receipt_id,kind,reason,
                old_requested_on,old_email_agreed,old_delivered_on,old_channel,
                new_requested_on,new_email_agreed,new_delivered_on,new_channel)
             VALUES($1,$2,'delivery',$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(receipt)
        .bind(payment)
        .bind(reason)
        .bind(doc.requested_on)
        .bind((!doc.version.is_empty()).then_some(doc.consent))
        .bind(doc.delivered_on)
        .bind(&doc.channel)
        .bind(d.requested)
        .bind(d.consent)
        .bind(d.delivered)
        .bind(&d.channel)
        .execute(&mut *tx)
        .await?;
        if partial {
            sqlx::query("INSERT INTO payment_receipt_deliveries(payment_id,email_agreed,delivered_on,channel,signed_confirmed) VALUES($1,$2,$3,$4,($3::date IS NOT NULL)) ON CONFLICT(payment_id) DO UPDATE SET email_agreed=$2,delivered_on=$3,channel=$4,signed_confirmed=($3::date IS NOT NULL)")
                .bind(id).bind(d.consent).bind(d.delivered).bind(&d.channel).execute(&mut *tx).await?;
        } else {
            sqlx::query("INSERT INTO receipt_requests(due_id,email_agreed,delivered_on,channel,signed_confirmed,requested_on) VALUES($1,$2,$3,$4,($3::date IS NOT NULL),$5) ON CONFLICT(due_id) DO UPDATE SET email_agreed=$2,delivered_on=$3,channel=$4,signed_confirmed=($3::date IS NOT NULL),requested_on=$5")
                .bind(id).bind(d.consent).bind(d.delivered).bind(&d.channel).bind(d.requested).execute(&mut *tx).await?;
        }
    } else if f.kind == "rectification_delivery" {
        let (current_id, prior, d) = f.corrected_handover(&doc, &events)?;
        sqlx::query("INSERT INTO document_review_events(receipt_due_id,payment_receipt_id,kind,reason,
            rectification_event_id,old_email_agreed,old_delivered_on,old_channel,new_email_agreed,new_delivered_on,new_channel)
            VALUES($1,$2,'rectification_delivery',$3,$4,$5,$6,$7,$8,$9,$10)")
            .bind(receipt).bind(payment).bind(reason).bind(current_id)
            .bind(prior.and_then(|e|e.new_email_agreed)).bind(prior.and_then(|e|e.new_delivered_on))
            .bind(prior.and_then(|e|e.new_channel.as_deref()))
            .bind(d.consent).bind(d.delivered).bind(&d.channel).execute(&mut *tx).await?;
    } else {
        let day = f.rectification(&doc, &events)?;
        let reference = day.map(|_| f.evidence_reference.trim());
        sqlx::query(
            "INSERT INTO document_review_events(receipt_due_id,payment_receipt_id,kind,reason,evidence_on,evidence_reference)
             VALUES($1,$2,$3,$4,$5,$6)",
        )
        .bind(receipt).bind(payment).bind(&f.kind).bind(reason).bind(day).bind(reference)
        .execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&format!(
        "{}{}",
        path(partial, id),
        context_suffix(RentReturn::from_uri(&uri).as_ref())
    )))
}

const MAX_PDF_BYTES: usize = 2 * 1024 * 1024;

fn validate_pdf(content_type: Option<&str>, pdf: &[u8]) -> Result<()> {
    // Format detection only, not a document-content or malware validation.
    let tail = pdf
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(&pdf[..0], |i| &pdf[..=i]);
    if content_type != Some("application/pdf")
        || !(16..=MAX_PDF_BYTES).contains(&pdf.len())
        || !pdf.starts_with(b"%PDF-")
        || !tail.ends_with(b"%%EOF")
    {
        return Err(AppError::Invalid("Sélectionnez un PDF de 2 Mio maximum."));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct UploadQuery {
    revision: String,
    verified: String,
}

pub async fn upload(
    uri: Uri,
    State(pool): State<PgPool>,
    Path((kind, id, event_id)): Path<(String, i64, i64)>,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Redirect> {
    let partial = partial_kind(&kind)?;
    if query.verified != "yes" {
        return Err(AppError::Invalid(
            "Confirmez que le fichier correspond au document rectificatif vérifié.",
        ));
    }
    validate_pdf(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        &bytes,
    )?;
    let mut tx = pool.begin().await?;
    let first = document(&mut tx, partial, id).await?;
    lock_due(&mut tx, first.due_id).await?;
    let doc = document(&mut tx, partial, id).await?;
    let events = events(&mut tx, partial, id).await?;
    if doc.due_id != first.due_id
        || query.revision != revision(&doc, &events)
        || active_rectification(&events) != "rectification_resolved"
        || !events
            .iter()
            .find(|e| e.kind == "rectification_resolved")
            .is_some_and(|e| e.id == event_id && !e.pdf_archived)
    {
        return Err(AppError::Invalid(
            "Ce justificatif a été modifié. Rechargez la page.",
        ));
    }
    sqlx::query("INSERT INTO document_rectification_pdfs(review_event_id,pdf) VALUES($1,$2)")
        .bind(event_id)
        .bind(bytes.as_ref())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!(
        "{}{}",
        path(partial, id),
        context_suffix(RentReturn::from_uri(&uri).as_ref())
    )))
}

pub async fn download(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Response> {
    let pdf: Vec<u8> =
        sqlx::query_scalar("SELECT pdf FROM document_rectification_pdfs WHERE review_event_id=$1")
            .bind(id)
            .fetch_optional(&pool)
            .await?
            .ok_or(AppError::Missing)?;
    pdf_download(pdf, "rectificatif", id)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn day(value: &str) -> NaiveDate {
        value.parse().unwrap()
    }

    fn fixture() -> Document {
        Document {
            due_id: 1,
            label: "Bien fictif".into(),
            tenant: "Locataire <test>".into(),
            period_start: day("2026-01-01"),
            period_end: day("2026-01-31"),
            issued_on: day("2026-01-05"),
            today: day("2026-02-01"),
            blocked: false,
            requested_on: Some(day("2026-01-04")),
            consent: true,
            delivered_on: Some(day("2026-01-06")),
            channel: Some("email".into()),
            version: "12".into(),
        }
    }

    fn event(kind: &str, id: i64) -> Event {
        Event {
            id,
            kind: kind.into(),
            reason: "Proof <fiction>".into(),
            old_requested_on: None,
            old_email_agreed: None,
            old_delivered_on: None,
            old_channel: None,
            new_requested_on: None,
            new_email_agreed: None,
            new_delivered_on: None,
            new_channel: None,
            evidence_on: None,
            evidence_reference: None,
            recorded_on: day("2026-02-01"),
            rectification_event_id: None,
            pdf_archived: false,
        }
    }

    fn resolved() -> Event {
        let mut r = event("rectification_resolved", 4);
        r.evidence_on = Some(day("2026-01-07"));
        r.evidence_reference = Some("Reference <private>".into());
        r
    }

    fn form(kind: &str) -> ReviewForm {
        ReviewForm {
            revision: String::new(),
            kind: kind.into(),
            reason: "Verified".into(),
            requested_on: String::new(),
            consent: String::new(),
            delivered_on: String::new(),
            channel: String::new(),
            signed: None,
            evidence_on: String::new(),
            evidence_reference: String::new(),
        }
    }

    fn page(doc: Document, partial: bool, events: Vec<Event>) -> ReviewPage {
        let revision = revision(&doc, &events);
        let rectification = active_rectification(&events).to_owned();
        ReviewPage {
            context: None,
            partial,
            id: 1,
            doc,
            events,
            revision,
            rectification,
            draft: Draft::default(),
        }
    }

    #[test]
    fn original_and_corrected_handover_declarations_are_independent() {
        let doc = fixture();
        let mut f = form("delivery");
        f.consent = "yes".into();
        f.requested_on = "2026-01-04".into();
        f.channel = "email".into();
        f.delivered_on = "2026-01-06".into();
        f.signed = Some("yes".into());
        assert!(f.original_handover(false, &doc).is_err());
        assert!(f.original_handover(true, &doc).is_err());
        f.requested_on.clear();
        let actual = f.original_handover(false, &doc).unwrap();
        assert_eq!(actual.channel.as_deref(), Some("email"));
        assert!(actual.requested.is_none());
        f.evidence_reference = "Not a delivery field".into();
        assert!(f.original_handover(false, &doc).is_err());
        f.evidence_reference.clear();
        f.channel.clear();
        f.delivered_on.clear();
        f.signed = None;
        f.consent = "no".into();
        let actual = f.original_handover(false, &doc).unwrap();
        assert!(actual.delivered.is_none());
        let mut unknown = fixture();
        unknown.version.clear();
        unknown.requested_on = None;
        unknown.delivered_on = None;
        unknown.consent = false;
        unknown.channel = None;
        assert!(f.original_handover(false, &unknown).is_ok());

        let mut f = form("rectification_delivery");
        f.consent = "yes".into();
        f.channel = "email".into();
        f.delivered_on = "2026-01-06".into();
        f.signed = Some("yes".into());
        assert!(f.corrected_handover(&doc, &[]).is_err());
        let evidence = vec![resolved()];
        assert!(f.corrected_handover(&doc, &evidence).is_err()); // before corrective document
        f.delivered_on = "2026-01-07".into();
        let (id, prior, actual) = f.corrected_handover(&doc, &evidence).unwrap();
        assert_eq!(id, 4);
        assert!(prior.is_none());
        assert_eq!(actual.delivered, Some(day("2026-01-07")));
        let mut sent = event("rectification_delivery", 5);
        sent.rectification_event_id = Some(4);
        sent.new_email_agreed = Some(true);
        sent.new_channel = Some("email".into());
        sent.new_delivered_on = actual.delivered;
        let evidence = vec![sent, resolved()];
        assert!(f.corrected_handover(&doc, &evidence).is_err());
        f.channel = "paper".into();
        assert!(f.corrected_handover(&doc, &evidence).is_ok());

        let mut f = form("rectification_open");
        assert!(f.rectification(&doc, &evidence).is_ok());
        f.consent = "yes".into();
        assert!(f.rectification(&doc, &evidence).is_err());
    }

    #[test]
    fn review_page_distinguishes_immutable_original_from_external_evidence() {
        let archive = page(fixture(), false, vec![]);
        assert!(archive.revision.starts_with("12:0:"));
        let html = archive.render().unwrap();
        assert!(html.contains("Télécharger le PDF original"));
        assert!(html.contains("Locataire &#60;test&#62;"));
        assert!(html.contains("Signaler une rectification nécessaire"));
        assert_eq!(
            archive.current_delivery(),
            "Demande le 04/01/2026 · Remise signée le 06/01/2026 par courriel · accord courriel déclaré"
        );
        assert_eq!(archive.path(), "/documents/quittance/1/correction");
        assert_eq!(archive.download_path(), "/receipts/1");

        let mut prior = event("delivery", 2);
        prior.old_email_agreed = Some(true);
        prior.old_delivered_on = Some(day("2026-01-06"));
        prior.old_channel = Some("email".into());
        prior.new_email_agreed = Some(false);
        let pending = page(fixture(), true, vec![event("rectification_open", 3), prior]);
        let html = pending.render().unwrap();
        assert!(html.contains("Rectification à effectuer hors application"));
        assert!(html.contains("Enregistrer la déclaration corrigée"));
        assert!(html.contains("Avant : Remise signée"));
        assert!(html.contains("Après : Remise non déclarée"));
        assert!(html.contains("Proof &#60;fiction&#62;"));
        assert_eq!(pending.download_path(), "/payment-receipts/1");

        let mut doc = fixture();
        doc.version.clear();
        let mut evidence = resolved();
        let external = page(doc, false, vec![resolved()]);
        let html = external.render().unwrap();
        assert!(html.contains("Remise non renseignée (historique)"));
        assert!(html.contains("PDF rectificatif non archivé"));
        assert!(html.contains("Reference &#60;private&#62;"));
        assert!(html.contains("Archiver le PDF rectificatif"));
        evidence.pdf_archived = true;
        let mut handover = event("rectification_delivery", 5);
        handover.rectification_event_id = Some(4);
        handover.new_email_agreed = Some(true);
        handover.new_delivered_on = Some(day("2026-01-08"));
        handover.new_channel = Some("email".into());
        let archived = page(fixture(), false, vec![handover, evidence]);
        let html = archived.render().unwrap();
        assert!(html.contains("PDF rectificatif archivé séparément"));
        assert!(html.contains("documents/rectification/4/pdf"));
        assert_eq!(archived.corrected_consent(), "yes");
        assert_eq!(archived.corrected_signed(), "yes");
        assert_eq!(archived.corrected_day(), "2026-01-08");
        assert_eq!(archived.corrected_channel(), "email");
        assert_ne!(archived.revision, external.revision);
        let mut doc = fixture();
        doc.blocked = true;
        let held = page(doc, false, vec![resolved()]);
        assert!(!held.render().unwrap().contains("method=\"post\""));
    }

    #[test]
    fn pdf_upload_detects_format_and_limits_bytes_without_claiming_validation() {
        let valid = b"%PDF-1.7\nfixture\n%%EOF\n";
        assert!(validate_pdf(Some("application/pdf"), valid).is_ok());
        assert!(validate_pdf(Some("text/plain"), valid).is_err());
        assert!(validate_pdf(None, valid).is_err());
        assert!(validate_pdf(Some("application/pdf"), b"not a pdf").is_err());
        assert!(validate_pdf(Some("application/pdf"), b"%PDF-1.7\nfixture").is_err());
        assert!(validate_pdf(Some("application/pdf"), &vec![0; MAX_PDF_BYTES + 1]).is_err());
    }

    #[test]
    fn review_states_only_schedule_actionable_records() {
        let mut state = ReviewState {
            partial: false,
            id: 1,
            label: "Fictitious".into(),
            tenant: "Tenant".into(),
            period_start: day("2026-01-01"),
            blocked: false,
            rectification: "rectification_open".into(),
            replacement_pending: false,
        };
        assert!(state.pending());
        state.blocked = true;
        assert!(!state.pending());
        state.blocked = false;
        state.rectification = "rectification_resolved".into();
        assert!(!state.pending());
        state.replacement_pending = true;
        assert!(state.pending());
        assert_eq!(target(false, 1), (Some(1), None));
        assert_eq!(target(true, 1), (None, Some(1)));
        assert_eq!(path(true, 1), "/documents/recu/1/correction");
        assert!(!partial_kind("quittance").unwrap());
        assert!(partial_kind("recu").unwrap());
        assert!(partial_kind("unknown").is_err());
    }

    #[test]
    fn cancelled_rectification_restores_previous_effective_evidence() {
        let abandoned = event("rectification_cancelled", 3);
        let opened = event("rectification_open", 2);
        let history = vec![abandoned, opened];
        assert!(effective_rectification(&history).is_none());
        let mut f = form("rectification_cancelled");
        assert!(f.rectification(&fixture(), &history).is_err());
        let reopened = vec![event("rectification_open", 7), resolved()];
        assert!(f.rectification(&fixture(), &reopened).unwrap().is_none());
        f.evidence_reference = "Must not fabricate evidence".into();
        assert!(f.rectification(&fixture(), &reopened).is_err());
        let mut r = resolved();
        r.pdf_archived = true;
        let history = vec![
            event("rectification_cancelled", 8),
            event("rectification_open", 7),
            r,
        ];
        assert_eq!(effective_rectification(&history).unwrap().id, 4);
        let archive = page(fixture(), false, history);
        assert!(archive.current_rectification().unwrap().pdf_archived);
        assert!(
            archive
                .render()
                .unwrap()
                .contains("Rectification abandonnée après vérification")
        );
    }

    #[test]
    fn rectification_requires_an_open_review_and_real_evidence() {
        let issued = "2026-01-01".parse().unwrap();
        let today = "2026-02-01".parse().unwrap();
        assert!(
            validate_rectification("rectification_open", "", issued, today, "", "")
                .unwrap()
                .is_none()
        );
        assert!(
            validate_rectification(
                "rectification_open",
                "rectification_open",
                issued,
                today,
                "",
                ""
            )
            .is_err()
        );
        assert!(
            validate_rectification(
                "rectification_resolved",
                "",
                issued,
                today,
                "2026-01-02",
                "File"
            )
            .is_err()
        );
        for (day, evidence) in [
            ("2025-12-31", "File"),
            ("2026-02-02", "File"),
            ("2026-01-02", ""),
        ] {
            assert!(
                validate_rectification(
                    "rectification_resolved",
                    "rectification_open",
                    issued,
                    today,
                    day,
                    evidence
                )
                .is_err()
            );
        }
        assert_eq!(
            validate_rectification(
                "rectification_resolved",
                "rectification_open",
                issued,
                today,
                "2026-01-02",
                "File"
            )
            .unwrap(),
            Some("2026-01-02".parse().unwrap())
        );
    }
}
