//! Recover known form submissions without changing error status or write guards.
use super::{
    AppError, Form, Html, PageQuery, PgPool, Result, State, Template, compliance, document_review,
    navigation::RentReturn, render_with_form_draft,
};
use axum::{
    body::{Body, to_bytes},
    extract::{FromRequest, Request},
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{borrow::Borrow, collections::BTreeMap};

// The original handler deserializes and validates the exact same request.
const FORM_LIMIT: usize = 2 * 1024 * 1024;
const DRAFT_VALUE_LIMIT: usize = 1024;

#[derive(Clone, Copy)]
pub(super) struct ErrorMessage(pub &'static str);

#[derive(Default)]
pub(super) struct Draft {
    pub message: &'static str,
    pub uncertain: bool,
    kind: &'static str,
    id: i64,
    pub back: String,
    values: BTreeMap<String, String>,
}
impl Draft {
    #[cfg(test)]
    pub(super) fn test_bank_allocation(id: i64, target: &str) -> Self {
        Target::BankAction(id).draft(
            "Saisie invalide",
            BTreeMap::from([
                ("kind".into(), "allocate".into()),
                ("revision".into(), "0".into()),
                ("target".into(), target.into()),
                ("confirm_owner".into(), "yes".into()),
            ]),
        )
    }

    #[cfg(test)]
    pub(super) fn test_reconciliation(id: i64) -> Self {
        Target::Reconciliation(id).draft(
            "Saisie invalide",
            BTreeMap::from([
                ("resolved_on".into(), "2024-01-01".into()),
                ("note".into(), "FICTIVE NOTE".into()),
            ]),
        )
    }

    pub fn active(&self) -> bool {
        !self.message.is_empty()
    }
    pub fn matches(&self, kind: &str, id: impl Borrow<i64>) -> bool {
        self.kind == kind && self.id == *id.borrow()
    }
    pub fn value(&self, name: &str, fallback: impl ToString) -> String {
        self.values
            .get(name)
            .cloned()
            .unwrap_or_else(|| fallback.to_string())
    }
    pub fn scoped(
        &self,
        kind: &str,
        id: impl Borrow<i64>,
        name: &str,
        fallback: impl ToString,
    ) -> String {
        if self.matches(kind, id) {
            self.value(name, fallback)
        } else {
            fallback.to_string()
        }
    }
    pub(super) fn discard_if_stale(
        &mut self,
        kind: &str,
        id: i64,
        field: &str,
        version: &str,
        message: &'static str,
    ) {
        if self.matches(kind, id) && self.value(field, "") != version {
            self.values.clear();
            self.message = message;
        }
    }
    pub fn partial(&self, id: impl Borrow<i64>, start: impl ToString, end: impl ToString) -> bool {
        self.matches("partial", id)
            && self.value("start", "") == start.to_string()
            && self.value("end", "") == end.to_string()
    }
    pub fn partial_proposal(
        &self,
        id: impl Borrow<i64>,
        start: impl ToString,
        end: impl ToString,
        proposed: impl Borrow<bool>,
        rebuilt: impl Borrow<bool>,
        version: &str,
    ) -> bool {
        let expected = if *proposed.borrow() { version } else { "" };
        self.partial(id, start, end)
            && self.value("proposal_revision", "") == expected
            && match self.values.get("lease_revision") {
                Some(revision) => revision == version,
                None => !*rebuilt.borrow(),
            }
    }
    pub fn correction(&self, id: impl Borrow<i64>, revision: impl Borrow<i64>, kind: &str) -> bool {
        // Never reapply values from a stale revision to a fresh revision.
        self.matches("correction", id)
            && self.value("revision", "") == revision.borrow().to_string()
            && self.value("kind", "") == kind
    }
    pub fn request(&self, kind: &str, id: impl Borrow<i64>, revision: &str) -> bool {
        self.matches(kind, id) && self.value("request_revision", "") == revision
    }
    pub fn partial_delivery(&self, id: impl Borrow<i64>, revision: &str) -> bool {
        !revision.is_empty()
            && self.matches("partial_delivery", id)
            && self.value("delivery_revision", "") == revision
    }
    pub fn payment(&self, id: impl Borrow<i64>, version: &str) -> bool {
        !version.is_empty()
            && self.matches("payment", id)
            && self.value("due_version", "") == version
    }
    pub fn correction_observed(
        &self,
        id: impl Borrow<i64>,
        revision: impl Borrow<i64>,
        kind: &str,
        source_version: &str,
    ) -> bool {
        self.correction(id, revision, kind)
            && (!matches!(kind, "transfer" | "unmatch")
                || (!source_version.is_empty()
                    && self.value("source_version", "") == source_version))
    }
    pub fn due_amendment(&self, id: impl Borrow<i64>, version: &str, kind: &str) -> bool {
        self.matches("due_amendment", id)
            && self.value("version", "") == version
            && self.value("kind", "") == kind
    }
    pub fn retained(
        &self,
        name: &str,
        fallback: impl ToString,
        applicable: impl Borrow<bool>,
    ) -> String {
        if *applicable.borrow() {
            self.value(name, fallback)
        } else {
            fallback.to_string()
        }
    }
}

#[derive(Clone, Copy)]
enum Target {
    Settings,
    Property,
    Payment,
    BankCreate,
    BankAction(i64),
    Partial,
    Review(i64),
    Correction(i64),
    Identity(i64),
    DueAmendment(i64),
    Request(i64),
    RequestCorrection(i64),
    Reconciliation(i64),
    Receipt(i64),
    PaymentReceipt(i64),
    PartialDelivery(i64),
    DocumentReview(bool, i64),
}

fn rent_path(id: i64) -> String {
    if id > 0 {
        format!("/rent/{id}")
    } else {
        "/rent".into()
    }
}

impl Target {
    fn parse(path: &str) -> Option<Self> {
        let id = |s: &str| s.parse::<i64>().ok().filter(|n| *n > 0);
        match path.split('/').collect::<Vec<_>>().as_slice() {
            ["", "settings"] => Some(Self::Settings),
            ["", "properties"] => Some(Self::Property),
            ["", "payments"] => Some(Self::Payment),
            ["", "bank-credits"] => Some(Self::BankCreate),
            ["", "bank-credits", n] => Some(Self::BankAction(id(n)?)),
            ["", "partial"] => Some(Self::Partial),
            ["", "leases", n, "review"] => Some(Self::Review(id(n)?)),
            ["", "payments", n, "corrections"] => Some(Self::Correction(id(n)?)),
            ["", "rent", n, "identity"] => Some(Self::Identity(id(n)?)),
            ["", "rent", n, "amendment"] => Some(Self::DueAmendment(id(n)?)),
            ["", "rent", n, "request"] => Some(Self::Request(id(n)?)),
            ["", "rent", n, "request", "correction"] => Some(Self::RequestCorrection(id(n)?)),
            ["", "rent", n, "reconciliation"] => Some(Self::Reconciliation(id(n)?)),
            ["", "receipts", n] => Some(Self::Receipt(id(n)?)),
            ["", "payment-receipts", n] => Some(Self::PaymentReceipt(id(n)?)),
            ["", "payment-receipts", n, "delivery"] => Some(Self::PartialDelivery(id(n)?)),
            ["", "documents", "quittance", n, "correction"] => {
                Some(Self::DocumentReview(false, id(n)?))
            }
            ["", "documents", "recu", n, "correction"] => Some(Self::DocumentReview(true, id(n)?)),
            _ => None,
        }
    }
    fn due_context(self) -> bool {
        matches!(
            self,
            Self::Payment
                | Self::Correction(_)
                | Self::Identity(_)
                | Self::DueAmendment(_)
                | Self::Request(_)
                | Self::RequestCorrection(_)
                | Self::Reconciliation(_)
                | Self::Receipt(_)
                | Self::PaymentReceipt(_)
                | Self::PartialDelivery(_)
        )
    }
    fn draft(self, message: &'static str, mut values: BTreeMap<String, String>) -> Draft {
        // Existing server-owned controls access these values; unknown keys never render.
        values.retain(|key, value| key.len() <= 100 && value.len() <= DRAFT_VALUE_LIMIT);
        let numeric = |key: &str| {
            values
                .get(key)
                .and_then(|v| v.parse::<i64>().ok())
                .filter(|n| *n >= 0)
        };
        let (kind, id, back) = match self {
            Self::Settings => ("settings", 0, "/settings".into()),
            Self::Property => {
                let n = numeric("id").unwrap_or(-1);
                (
                    "property",
                    n,
                    if n == 0 {
                        "/properties/new".into()
                    } else if n < 0 {
                        "/properties".into()
                    } else {
                        format!("/properties/{n}/edit")
                    },
                )
            }
            Self::Payment => {
                let n = numeric("due_id").unwrap_or(0);
                ("payment", n, rent_path(n))
            }
            Self::Partial => ("partial", numeric("lease_id").unwrap_or(0), "/rent".into()),
            Self::BankCreate => ("bank_create", 0, "/bank-credits".into()),
            Self::BankAction(n) => ("bank_action", n, format!("/bank-credits#credit-{n}")),
            Self::Review(n) => ("review", n, format!("/leases/{n}/review")),
            Self::Correction(n) => ("correction", n, rent_path(numeric("due_id").unwrap_or(0))),
            Self::Identity(n) => ("identity", n, rent_path(n)),
            Self::DueAmendment(n) => ("due_amendment", n, rent_path(n)),
            Self::Request(n) => ("request", n, rent_path(n)),
            Self::RequestCorrection(n) => ("request_correction", n, rent_path(n)),
            Self::Reconciliation(n) => ("reconciliation", n, rent_path(n)),
            Self::Receipt(n) => ("receipt", n, rent_path(n)),
            Self::PaymentReceipt(n) => ("payment_receipt", n, "/rent".into()),
            Self::PartialDelivery(n) => ("partial_delivery", n, "/rent".into()),
            Self::DocumentReview(partial, n) => {
                ("document_review", n, document_review::path(partial, n))
            }
        };
        Draft {
            message,
            uncertain: false,
            kind,
            id,
            back,
            values,
        }
    }
    async fn restore(
        self,
        pool: PgPool,
        mut draft: Draft,
        context: Option<RentReturn>,
    ) -> Result<Html<String>> {
        if matches!(self, Self::Property) && draft.id < 0 {
            return Err(AppError::Missing);
        }
        let section = match self {
            Self::Settings => "settings",
            Self::Property if draft.id == 0 => "properties/new",
            Self::Property => "edit",
            Self::Partial => "rent",
            Self::Review(n) => return compliance::review_with_draft(pool, n, draft).await,
            Self::BankCreate | Self::BankAction(_) => {
                return super::bank_credits::page_with_draft(pool, draft).await;
            }
            Self::DocumentReview(partial, n) => {
                return document_review::review_with_draft(pool, partial, n, draft, context).await;
            }
            _ => "due",
        };
        let property = (section == "edit").then_some(draft.id);
        let due_id = match self {
            Self::Payment
            | Self::Identity(_)
            | Self::DueAmendment(_)
            | Self::Request(_)
            | Self::RequestCorrection(_)
            | Self::Reconciliation(_)
            | Self::Receipt(_) => Some(draft.id),
            Self::Correction(_) => draft
                .values
                .get("due_id")
                .and_then(|v| v.parse::<i64>().ok()),
            Self::PaymentReceipt(n) | Self::PartialDelivery(n) => {
                let due: i64 = sqlx::query_scalar(
                    "SELECT due_id FROM payment_receipt_ledger WHERE payment_id=$1 AND (NOT $2 OR receipt_issued)",
                )
                .bind(n)
                .bind(matches!(self, Self::PartialDelivery(_)))
                .fetch_one(&pool)
                .await?;
                draft.back = if matches!(self, Self::PartialDelivery(_)) {
                    format!("/rent/{due}#payment-delivery-{n}")
                } else {
                    rent_path(due)
                };
                Some(due)
            }
            _ => None,
        };
        if section == "due" && due_id.is_none_or(|id| id <= 0) {
            return Err(AppError::Missing);
        }
        let q = if section == "due" {
            if let Some(context) = &context {
                // Partial-receipt targets resolve the due only through the
                // database, not through a client-provided due identifier.
                if let Some(back) = context.decorate_due_path(&draft.back) {
                    draft.back = back;
                }
                context.page_query()
            } else {
                PageQuery::default()
            }
        } else {
            PageQuery::default()
        };
        render_with_form_draft(pool, section, property, due_id, q, draft).await
    }
}

#[derive(Template)]
#[template(path = "form-failure.html")]
struct FailurePage {
    draft: Draft,
}

pub async fn recover_forms(State(pool): State<PgPool>, request: Request, next: Next) -> Response {
    let target = if request.method() == axum::http::Method::POST {
        Target::parse(request.uri().path())
    } else {
        None
    };
    let Some(target) = target else {
        return next.run(request).await;
    };
    if !request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(';').next() == Some("application/x-www-form-urlencoded"))
    {
        return next.run(request).await;
    }
    let context = if target.due_context() || matches!(target, Target::DocumentReview(..)) {
        RentReturn::from_uri(request.uri())
    } else {
        None
    };
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, FORM_LIMIT).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let mut response = next
        .run(Request::from_parts(parts, Body::from(bytes.clone())))
        .await;
    let status = response.status();
    if status == StatusCode::SEE_OTHER {
        if let Some(location) = context.as_ref().and_then(|context| {
            response
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|location| context.decorate_due_path(location))
                .and_then(|location| header::HeaderValue::from_str(&location).ok())
        }) {
            // Fall back to the handler's original redirect if the optional
            // context cannot be represented, never panic after a mutation.
            response.headers_mut().insert(header::LOCATION, location);
        }
        return response;
    }
    if !matches!(
        status,
        StatusCode::BAD_REQUEST
            | StatusCode::CONFLICT
            | StatusCode::UNPROCESSABLE_ENTITY
            | StatusCode::NOT_FOUND
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::INTERNAL_SERVER_ERROR
    ) {
        return response;
    }
    if response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"))
    {
        return response;
    }
    let copy = Request::builder()
        .method(axum::http::Method::POST)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(bytes))
        .expect("known valid request");
    let mut values = Form::<BTreeMap<String, String>>::from_request(copy, &())
        .await
        .map(|Form(v)| v)
        .unwrap_or_default();
    // A failed typed decode can contain duplicate singleton fields. The
    // recovery map collapses such keys, so its apparent revision is not a
    // trustworthy observation. Reload versioned owner editors rather than
    // reattaching these malformed inputs to a current revision.
    if status == StatusCode::UNPROCESSABLE_ENTITY {
        match target {
            Target::Settings => {
                values.remove("profile_version");
            }
            Target::Property => {
                values.remove("property_version");
            }
            _ => {}
        }
    }
    let message = response.extensions().get::<ErrorMessage>().map(|v| v.0).unwrap_or("Vérifiez les champs saisis, notamment les dates, les montants et les choix obligatoires.");
    let mut draft = target.draft(message, values);
    if let Some(context) = &context {
        // When the outcome is uncertain, an unresolved payment-receipt target
        // can still return safely to its known list context without DB access.
        if matches!(target, Target::DocumentReview(..)) {
            draft.back = format!("{}?{}", draft.back, context.query());
        } else if draft.back == "/rent" {
            draft.back = context.list_url();
        } else if let Some(back) = context.decorate_due_path(&draft.back) {
            draft.back = back;
        }
    }
    // A lost connection at commit time can leave the mutation outcome unknown.
    // Do not invite a replay or preserve inputs as a ready-to-submit form.
    if status.is_server_error() {
        let uncertain = Draft {
            message: "Impossible de confirmer le résultat. Rechargez les données enregistrées et vérifiez le résultat avant de réessayer.",
            uncertain: true,
            back: draft.back,
            ..Draft::default()
        };
        return match (FailurePage { draft: uncertain }).render() {
            Ok(html) => (status, Html(html)).into_response(),
            Err(_) => response,
        };
    }
    let fallback = Draft {
        message: draft.message,
        back: draft.back.clone(),
        ..Draft::default()
    };
    match target.restore(pool, draft, context).await {
        Ok(html) => (status, html).into_response(),
        Err(_) => match (FailurePage { draft: fallback }).render() {
            Ok(html) => (status, Html(html)).into_response(),
            Err(_) => response,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_is_scoped_to_the_original_form_target_and_revision() {
        let values = BTreeMap::from([
            ("due_id".into(), "12".into()),
            ("revision".into(), "3".into()),
            ("kind".into(), "correct".into()),
            ("amount".into(), "invalide".into()),
        ]);
        let draft = Target::Correction(7).draft("Saisie invalide", values);
        assert_eq!(draft.back, "/rent/12");
        assert!(draft.correction(7_i64, 3_i64, "correct"));
        assert!(!draft.correction(7_i64, 4_i64, "correct"));
        assert!(!draft.correction(7_i64, 3_i64, "reverse"));
        assert_eq!(draft.scoped("payment", 7_i64, "amount", "900"), "900");
        assert_eq!(
            draft.retained("amount", "900", draft.correction(7_i64, 3_i64, "correct")),
            "invalide"
        );
    }

    #[test]
    fn owner_form_recovery_requires_matching_observation() {
        let fields = |version: &str| {
            BTreeMap::from([
                ("id".into(), "7".into()),
                ("property_version".into(), version.into()),
                ("landlord_name".into(), "Old owner".into()),
                ("label".into(), "Draft label".into()),
            ])
        };
        let mut current = Target::Property.draft("Validation", fields("12"));
        current.discard_if_stale("property", 7, "property_version", "12", "Stale");
        assert_eq!(
            current.scoped("property", 7, "label", "Latest label"),
            "Draft label"
        );
        for old in ["11", "", "bad"] {
            let mut draft = Target::Property.draft("Validation", fields(old));
            draft.discard_if_stale("property", 7, "property_version", "12", "Stale");
            assert_eq!(draft.message, "Stale");
            assert_eq!(
                draft.scoped("property", 7, "landlord_name", "Latest owner"),
                "Latest owner"
            );
            assert_eq!(
                draft.scoped("property", 7, "label", "Latest label"),
                "Latest label"
            );
        }
        let mut absent = Target::Settings.draft(
            "Validation",
            BTreeMap::from([
                ("profile_version".into(), "new".into()),
                ("name".into(), "First draft".into()),
            ]),
        );
        absent.discard_if_stale("settings", 0, "profile_version", "new", "Stale");
        assert_eq!(absent.scoped("settings", 0, "name", ""), "First draft");
        absent.discard_if_stale("settings", 0, "profile_version", "13", "Stale");
        assert_eq!(absent.scoped("settings", 0, "name", "Winner"), "Winner");
        assert_eq!(absent.message, "Stale");
    }

    #[test]
    fn partial_recovery_never_reuses_stale_proposal_values() {
        let fields = |revision: &str| {
            Target::Partial.draft(
                "Saisie invalide",
                BTreeMap::from([
                    ("lease_id".into(), "7".into()),
                    ("start".into(), "2024-01-15".into()),
                    ("end".into(), "2024-01-31".into()),
                    ("proposal_revision".into(), revision.into()),
                ]),
            )
        };
        let matching = |draft: &Draft, proposed: bool, version: &str| {
            draft.partial_proposal(7_i64, "2024-01-15", "2024-01-31", proposed, false, version)
        };
        assert!(matching(&fields("12"), true, "12"));
        assert!(!matching(&fields("12"), true, "13"));
        assert!(!matching(&fields("12"), false, "13"));
        assert!(!matching(&fields(""), true, "13"));
        assert!(matching(&fields(""), false, "13"));
        let mut manual = fields("");
        assert!(!manual.partial_proposal(7_i64, "2024-01-15", "2024-01-31", false, true, "13"));
        manual.values.insert("lease_revision".into(), "13".into());
        assert!(manual.partial_proposal(7_i64, "2024-01-15", "2024-01-31", false, true, "13"));
        assert!(!manual.partial_proposal(7_i64, "2024-01-15", "2024-01-31", false, true, "14"));
        assert!(!matching(&manual, false, "14"));
    }

    #[test]
    fn payment_and_transfer_drafts_never_replay_against_changed_snapshots() {
        let payment = Target::Payment.draft(
            "Saisie invalide",
            BTreeMap::from([
                ("due_id".into(), "12".into()),
                ("due_version".into(), "12:7:0:0".into()),
                ("amount".into(), "bad".into()),
                ("external_reference".into(), "Test-reference".into()),
            ]),
        );
        assert!(payment.payment(12_i64, "12:7:0:0"));
        assert!(!payment.payment(13_i64, "12:7:0:0"));
        assert!(!payment.payment(12_i64, "12:8:0:0"));
        assert!(!payment.payment(12_i64, ""));
        let stale = payment.payment(12_i64, "12:8:0:0");
        assert_eq!(payment.retained("amount", "100,00", stale), "100,00");
        assert_eq!(payment.retained("external_reference", "", stale), "");

        let transfer = Target::Correction(7).draft(
            "Saisie invalide",
            BTreeMap::from([
                ("due_id".into(), "12".into()),
                ("revision".into(), "3".into()),
                ("kind".into(), "transfer".into()),
                ("source_version".into(), "12:7:5:3".into()),
                ("target".into(), "20:8:6000".into()),
            ]),
        );
        assert!(transfer.correction_observed(7_i64, 3_i64, "transfer", "12:7:5:3"));
        assert!(!transfer.correction_observed(7_i64, 3_i64, "transfer", "12:8:5:3"));
        assert!(!transfer.correction_observed(7_i64, 4_i64, "transfer", "12:7:5:3"));
        assert!(!transfer.correction_observed(7_i64, 3_i64, "correct", "12:7:5:3"));
        assert!(!transfer.correction_observed(7_i64, 3_i64, "transfer", ""));
    }

    #[test]
    fn amendment_recovery_never_replays_stale_or_other_form_values() {
        let draft = Target::DueAmendment(12).draft(
            "Saisie invalide",
            BTreeMap::from([
                ("version".into(), "12:7:0:0".into()),
                ("kind".into(), "terms".into()),
                ("rent".into(), "bad".into()),
            ]),
        );
        assert!(draft.due_amendment(12_i64, "12:7:0:0", "terms"));
        assert!(!draft.due_amendment(12_i64, "12:8:0:0", "terms"));
        assert!(!draft.due_amendment(12_i64, "12:7:0:0", "identity"));
        assert!(!draft.due_amendment(13_i64, "12:7:0:0", "terms"));
        let stale = draft.due_amendment(12_i64, "12:8:0:0", "terms");
        assert_eq!(draft.retained("rent", "100,00", stale), "100,00");
    }

    #[test]
    fn partial_delivery_recovery_never_reuses_stale_consent_or_handover() {
        let draft = Target::PartialDelivery(7).draft(
            "Saisie invalide",
            BTreeMap::from([
                ("delivery_revision".into(), "7:12:8:false".into()),
                ("consent".into(), "yes".into()),
                ("channel".into(), "email".into()),
                ("delivered_on".into(), "2026-12-31".into()),
                ("signed".into(), "yes".into()),
            ]),
        );
        let fresh = draft.partial_delivery(7_i64, "7:12:8:false");
        assert!(fresh);
        assert_eq!(draft.retained("channel", "", fresh), "email");
        for (id, version) in [
            (7, "7:12:9:false"),
            (7, "7:12:8:true"),
            (7, "7:12:-:false"),
            (8, "7:12:8:false"),
            (7, ""),
        ] {
            let stale = draft.partial_delivery(id, version);
            assert!(!stale);
            assert_eq!(draft.retained("consent", "no", stale), "no");
            assert_eq!(draft.retained("channel", "", stale), "");
            assert_eq!(draft.retained("delivered_on", "", stale), "");
            assert_eq!(draft.retained("signed", "", stale), "");
        }
    }

    #[test]
    fn request_recovery_never_reuses_a_stale_or_other_form_revision() {
        let draft = Target::RequestCorrection(12).draft(
            "Saisie invalide",
            BTreeMap::from([
                ("request_revision".into(), "12:7:9:false".into()),
                ("reason".into(), "Mistaken date".into()),
            ]),
        );
        assert!(draft.request("request_correction", 12_i64, "12:7:9:false"));
        assert!(!draft.request("request_correction", 12_i64, "12:7:10:false"));
        assert!(!draft.request("request_correction", 12_i64, "12:7:9:true"));
        assert!(!draft.request("request", 12_i64, "12:7:9:false"));
        assert!(!draft.request("request_correction", 13_i64, "12:7:9:false"));
        assert_eq!(
            draft.retained(
                "reason",
                "",
                draft.request("request_correction", 12_i64, "12:7:10:false")
            ),
            ""
        );
    }

    #[test]
    fn canonical_destinations_and_bounded_values() {
        let draft = Target::Property.draft(
            "Saisie invalide",
            BTreeMap::from([
                ("id".into(), "https://bad.invalid".into()),
                ("label".into(), "x".repeat(DRAFT_VALUE_LIMIT + 1)),
            ]),
        );
        assert_eq!(draft.back, "/properties");
        assert_eq!(draft.value("label", ""), "");
        assert!(Target::parse("/leases/3/review").is_some());
        assert!(Target::parse("/leases/0/review").is_none());
        assert!(Target::parse("/leases").is_none());
        assert!(Target::parse("/rent/12/reconciliation").is_some());
    }
}
