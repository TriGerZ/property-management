//! Keep the original issued document and the complete correction evidence.
use super::{AppError, Form, Html, NaiveDate, Path, PgPool, Redirect, Result, State, Template,
    delivery::Handover, forms::Draft, lock_due, required};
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
    if partial { (None, Some(id)) } else { (Some(id), None) }
}

pub(super) fn path(partial: bool, id: i64) -> String {
    format!("/documents/{}/{id}/correction", if partial { "recu" } else { "quittance" })
}

pub(super) async fn guard_standard(
    db: &mut PgConnection,
    partial: bool,
    id: i64,
) -> Result<()> {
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
}
impl ReviewState {
    pub(super) fn pending(&self) -> bool {
        !self.blocked && self.rectification == "rectification_open"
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
            coalesce((SELECT kind FROM document_review_events e
                WHERE (e.receipt_due_id=t.receipt_due_id OR e.payment_receipt_id=t.payment_receipt_id)
                AND kind<>'delivery' ORDER BY e.id DESC LIMIT 1),'') AS rectification
         FROM targets t LEFT JOIN allocated_payments a ON a.id=t.payment_receipt_id
         JOIN rent_dues d ON d.id=coalesce(t.receipt_due_id,a.due_id)
         JOIN leases l ON l.id=d.lease_id JOIN properties p ON p.id=l.property_id",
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
}
async fn events(db: &mut PgConnection, partial: bool, id: i64) -> Result<Vec<Event>> {
    let (due, payment) = target(partial, id);
    Ok(sqlx::query_as(
        "SELECT id,kind,reason,old_requested_on,old_email_agreed,old_delivered_on,old_channel,
            new_requested_on,new_email_agreed,new_delivered_on,new_channel,evidence_on,
            evidence_reference,recorded_at::date AS recorded_on
         FROM document_review_events WHERE receipt_due_id=$1 OR payment_receipt_id=$2 ORDER BY id DESC",
    )
    .bind(due)
    .bind(payment)
    .fetch_all(db)
    .await?)
}

fn active_rectification(events: &[Event]) -> &str {
    events.iter().find(|e| e.kind != "delivery").map_or("", |e| e.kind.as_str())
}

fn revision(doc: &Document, events: &[Event]) -> String {
    format!("{}:{}", doc.version, events.first().map_or(0, |e| e.id))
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
    let request = requested.map_or_else(String::new, |day| format!("Demande le {} · ", day.format("%d/%m/%Y")));
    let agreement = if consent { "accord courriel déclaré" } else { "accord courriel non confirmé" };
    let handover = delivered.map_or_else(|| "Remise non déclarée".into(), |day| {
        let medium = if channel == Some("email") { "par courriel" } else { "sur papier" };
        format!("Remise signée le {} {medium}", day.format("%d/%m/%Y"))
    });
    format!("{request}{handover} · {agreement}")
}

impl Event {
    fn old_delivery(&self) -> String {
        delivery_label(self.old_requested_on, self.old_email_agreed.unwrap_or(false),
            self.old_delivered_on, self.old_channel.as_deref())
    }
    fn new_delivery(&self) -> String {
        delivery_label(self.new_requested_on, self.new_email_agreed.unwrap_or(false),
            self.new_delivered_on, self.new_channel.as_deref())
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
}
impl ReviewPage {
    fn path(&self) -> String {
        path(self.partial, self.id)
    }
    fn download_path(&self) -> String {
        format!("/{}/{}", if self.partial { "payment-receipts" } else { "receipts" }, self.id)
    }
    fn current_delivery(&self) -> String {
        if self.doc.version.is_empty() {
            "Remise non renseignée (historique)".into()
        } else {
            delivery_label(self.doc.requested_on,self.doc.consent,self.doc.delivered_on,self.doc.channel.as_deref())
        }
    }
    fn retained(&self, kind: &str, name: &str, fallback: impl ToString) -> String {
        self.draft.retained(name, fallback,
            self.draft.value("revision", "") == self.revision && self.draft.value("kind", "") == kind)
    }
    fn requested(&self) -> String {
        self.retained("delivery", "requested_on", date_input(self.doc.requested_on))
    }
    fn delivered(&self) -> String {
        self.retained("delivery", "delivered_on", date_input(self.doc.delivered_on))
    }
    fn consent(&self) -> String {
        self.retained("delivery", "consent", if self.doc.consent {"yes"} else {"no"})
    }
    fn channel(&self) -> String {
        self.retained("delivery", "channel", self.doc.channel.as_deref().unwrap_or_default())
    }
    fn signed(&self) -> String {
        self.retained("delivery", "signed", if self.doc.delivered_on.is_some() {"yes"} else {""})
    }
}
pub async fn review(
    State(pool): State<PgPool>,
    Path((kind, id)): Path<(String, i64)>,
) -> Result<Html<String>> {
    review_with_draft(pool, partial_kind(&kind)?, id, Draft::default()).await
}

pub(super) async fn review_with_draft(
    pool: PgPool,
    partial: bool,
    id: i64,
    draft: Draft,
) -> Result<Html<String>> {
    let mut db = pool.acquire().await?;
    let doc = document(&mut db, partial, id).await?;
    let events = events(&mut db, partial, id).await?;
    let revision = revision(&doc, &events);
    let rectification = active_rectification(&events).to_owned();
    Ok(Html(ReviewPage { partial, id, doc, events, revision, rectification, draft }.render()?))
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

fn validate_rectification(kind: &str, current: &str, issued: NaiveDate, today: NaiveDate,
    evidence_on: &str, reference: &str) -> Result<Option<NaiveDate>> {
    match (kind, current) {
        ("rectification_open", "" | "rectification_resolved")
            if evidence_on.is_empty() && reference.trim().is_empty() => Ok(None),
        ("rectification_resolved", "rectification_open") => {
            required(reference)?;
            let day = evidence_on.parse::<NaiveDate>().ok()
                .filter(|day| *day >= issued && *day <= today)
                .ok_or(AppError::Invalid("Vérifiez la date réelle du document rectificatif."))?;
            Ok(Some(day))
        }
        _ => Err(AppError::Invalid("Rectification déjà modifiée. Rechargez la page.")),
    }
}

pub async fn save(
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
        return Err(AppError::Invalid("Document modifié entre-temps. Rechargez la page."));
    }
    let (receipt, payment) = target(partial, id);
    let state = active_rectification(&events);
    if f.kind == "delivery" {
        if !state.is_empty() || doc.version.is_empty() || !f.evidence_on.is_empty()
            || !f.evidence_reference.is_empty() || (partial && !f.requested_on.is_empty()) {
            return Err(AppError::Invalid("Corrigez uniquement une déclaration existante hors rectification."));
        }
        let handover = Handover {
            requested_on: f.requested_on, consent: f.consent, delivered_on: f.delivered_on,
            channel: f.channel, signed: f.signed,
        };
        // This is an explicit correction: unlike ordinary tracking, a blank
        // request date intentionally retracts the previous erroneous date.
        let d = handover.validate(doc.today, Some(doc.issued_on), None)?;
        if (d.requested, d.agreed, d.delivered, d.channel) ==
            (doc.requested_on,doc.consent,doc.delivered_on,doc.channel.as_deref()) {
            return Err(AppError::Invalid("Aucune modification de la déclaration."));
        }
        sqlx::query(
            "INSERT INTO document_review_events(receipt_due_id,payment_receipt_id,kind,reason,
                old_requested_on,old_email_agreed,old_delivered_on,old_channel,
                new_requested_on,new_email_agreed,new_delivered_on,new_channel)
             VALUES($1,$2,'delivery',$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(receipt).bind(payment).bind(reason)
        .bind(doc.requested_on).bind(doc.consent).bind(doc.delivered_on).bind(&doc.channel)
        .bind(d.requested).bind(d.agreed).bind(d.delivered).bind(d.channel)
        .execute(&mut *tx).await?;
        if partial {
            sqlx::query("UPDATE payment_receipt_deliveries SET email_agreed=$2,delivered_on=$3,channel=$4,signed_confirmed=($3::date IS NOT NULL) WHERE payment_id=$1")
                .bind(id).bind(d.agreed).bind(d.delivered).bind(d.channel).execute(&mut *tx).await?;
        } else {
            sqlx::query("UPDATE receipt_requests SET email_agreed=$2,delivered_on=$3,channel=$4,signed_confirmed=($3::date IS NOT NULL),requested_on=$5 WHERE due_id=$1")
                .bind(id).bind(d.agreed).bind(d.delivered).bind(d.channel).bind(d.requested).execute(&mut *tx).await?;
        }
    } else {
        if !f.requested_on.is_empty() || !f.consent.is_empty() || !f.delivered_on.is_empty()
            || !f.channel.is_empty() || f.signed.is_some() {
            return Err(AppError::Invalid("Une rectification ne modifie pas la déclaration de remise de l’original."));
        }
        let day = validate_rectification(&f.kind,state,doc.issued_on,doc.today,&f.evidence_on,&f.evidence_reference)?;
        let reference = day.map(|_| f.evidence_reference.trim());
        sqlx::query(
            "INSERT INTO document_review_events(receipt_due_id,payment_receipt_id,kind,reason,evidence_on,evidence_reference)
             VALUES($1,$2,$3,$4,$5,$6)",
        )
        .bind(receipt).bind(payment).bind(&f.kind).bind(reason).bind(day).bind(reference)
        .execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(Redirect::to(&path(partial,id)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rectification_requires_an_open_review_and_real_evidence() {
        let issued = "2026-01-01".parse().unwrap();
        let today = "2026-02-01".parse().unwrap();
        assert!(validate_rectification("rectification_open","",issued,today,"","").unwrap().is_none());
        assert!(validate_rectification("rectification_open","rectification_open",issued,today,"","").is_err());
        assert!(validate_rectification("rectification_resolved","",issued,today,"2026-01-02","File").is_err());
        for (day, evidence) in [("2025-12-31","File"),("2026-02-02","File"),("2026-01-02","")] {
            assert!(validate_rectification("rectification_resolved","rectification_open",issued,today,day,evidence).is_err());
        }
        assert_eq!(validate_rectification("rectification_resolved","rectification_open",issued,today,"2026-01-02","File").unwrap(),
            Some("2026-01-02".parse().unwrap()));
    }
}
