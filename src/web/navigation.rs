//! Bounded list navigation and cross-period dashboard actions.

use super::{Due, Page, PageQuery, Payment, compliance::DepositFollowUp};
use axum::{extract::Query, http::Uri};
use chrono::{Datelike, NaiveDate};
use std::collections::BTreeSet;

const PAGE_SIZE: usize = 10;

#[derive(Default)]
pub(super) struct Pagination {
    pub(super) total: usize,
    pub(super) current: usize,
    pub(super) pages: usize,
    pub(super) first: usize,
    pub(super) last: usize,
}

impl Pagination {
    fn new(total: usize, page: usize) -> Self {
        let pages = total.div_ceil(PAGE_SIZE).max(1);
        let current = page.clamp(1, pages);
        let first = if total == 0 {
            0
        } else {
            (current - 1) * PAGE_SIZE + 1
        };
        let last = (current * PAGE_SIZE).min(total);
        Self {
            total,
            current,
            pages,
            first,
            last,
        }
    }

    fn range(&self) -> std::ops::Range<usize> {
        self.first.saturating_sub(1)..self.last
    }

    pub(super) fn previous(&self) -> usize {
        self.current.saturating_sub(1)
    }

    pub(super) fn next(&self) -> usize {
        (self.current + 1).min(self.pages)
    }
}

#[derive(Default)]
pub(super) struct Browse {
    pub(super) property_id: i64,
    pub(super) search: String,
    pub(super) document_type: String,
    pub(super) pagination: Pagination,
    pub(super) identity_pending: BTreeSet<i64>,
    pub(super) back_url: String,
    pub(super) rent_return: Option<RentReturn>,
    pub(super) show_pending: bool,
    pub(super) document_reviews: Vec<super::document_review::ReviewState>,
}

// Encode user input in relative query strings; never accept an arbitrary return URL.
fn encode(value: &str) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(b));
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    encoded
}

pub(super) fn rent_query(month: &str, filter: &str, property: i64, page: usize) -> String {
    format!(
        "month={}&filter={}&property={}&page={}",
        encode(month),
        encode(filter),
        property,
        page
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Archive {
    kind: &'static str,
    search: String,
}

impl Archive {
    fn from_query(q: &PageQuery) -> Option<Self> {
        let kind = match q.document_type.as_deref() {
            Some("quittance") => "quittance",
            Some("receipt") => "receipt",
            _ => "all",
        };
        let search = super::bounded_text(q.search.as_deref().unwrap_or_default(), 200).ok()?;
        Some(Self {
            kind,
            search: search.into(),
        })
    }
}

/// Validated list context, never a caller-provided destination URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RentReturn {
    property_list: bool,
    archive: Option<Archive>,
    row: Option<String>,
    month: String,
    filter: &'static str,
    property: i64,
    page: usize,
}

impl RentReturn {
    pub(super) fn from_query(q: &PageQuery) -> Option<Self> {
        let (property_list, archive) = match q.from.as_deref()? {
            "rent" => (false, None),
            "property" => (true, None),
            "documents" => (false, Some(Archive::from_query(q)?)),
            "property-documents" if q.property.is_some_and(|id| id > 0) => {
                (true, Some(Archive::from_query(q)?))
            }
            _ => return None,
        };
        if let Some(row) = &q.row {
            let (prefix, id) = row.split_once('-')?;
            let number = id.parse::<i64>().ok()?;
            let valid = if archive.is_some() {
                matches!(prefix, "quittance" | "recu")
            } else {
                matches!(prefix, "due" | "card")
            };
            if !valid || number <= 0 || number.to_string() != id {
                return None;
            }
        }
        let month = q.month.as_deref()?;
        if !month.is_empty() {
            let bytes = month.as_bytes();
            // Chrono accepts some whitespace in numeric date fields. Only
            // canonical HTML month values may be carried in return context.
            if bytes.len() != 7
                || bytes[4] != b'-'
                || !bytes[..4].iter().chain(&bytes[5..]).all(u8::is_ascii_digit)
                || super::month_date(month).is_none()
            {
                return None;
            }
        }
        let filter = match q.filter.as_deref() {
            Some("received") => "received",
            Some("outstanding") => "outstanding",
            Some("paid") => "paid",
            Some("late") => "late",
            Some("partial") => "partial",
            Some("overpaid") => "overpaid",
            Some("upcoming") => "upcoming",
            Some("reconciliation") => "reconciliation",
            _ => "all",
        };
        Some(Self {
            property_list,
            archive,
            row: q.row.clone(),
            month: month.into(),
            filter,
            property: q.property.unwrap_or(0).max(0),
            // The list independently clamps to its current maximum page.
            page: q.page.unwrap_or(1).max(1),
        })
    }

    pub(super) fn from_uri(uri: &Uri) -> Option<Self> {
        let Query(q) = Query::<PageQuery>::try_from_uri(uri).ok()?;
        Self::from_query(&q)
    }

    pub(super) fn with_due_property(mut self, property: i64) -> Self {
        // Older property-list links used property=0. Bind the actual origin
        // on the first detail render, before following a transfer to another due.
        if self.property_list && self.property == 0 {
            self.property = property;
        }
        self
    }

    fn origin(&self) -> &'static str {
        if self.archive.is_some() {
            if self.property_list {
                "property-documents"
            } else {
                "documents"
            }
        } else if self.property_list {
            "property"
        } else {
            "rent"
        }
    }

    pub(super) fn page_query(&self) -> PageQuery {
        PageQuery {
            from: Some(self.origin().into()),
            row: self.row.clone(),
            search: self.archive.as_ref().map(|a| a.search.clone()),
            document_type: self.archive.as_ref().map(|a| a.kind.into()),
            month: Some(self.month.clone()),
            filter: Some(self.filter.into()),
            property: Some(self.property),
            page: Some(self.page),
            ..PageQuery::default()
        }
    }

    pub(super) fn archive_url(&self) -> Option<String> {
        self.archive.as_ref().map(|_| self.list_url())
    }

    fn filters(&self, property: i64) -> String {
        if let Some(archive) = &self.archive {
            documents_query(
                &self.month,
                archive.kind,
                property,
                &archive.search,
                self.page,
            )
        } else {
            rent_query(&self.month, self.filter, property, self.page)
        }
    }

    pub(super) fn query(&self) -> String {
        let row = self
            .row
            .as_ref()
            .map_or_else(String::new, |r| format!("&row={r}"));
        format!(
            "from={}&{}{row}",
            self.origin(),
            self.filters(self.property)
        )
    }

    pub(super) fn list_url(&self) -> String {
        let list = if self.archive.is_some() {
            "documents"
        } else {
            "rent"
        };
        let (path, property) = if self.property_list && self.property > 0 {
            (format!("/properties/{}/{list}", self.property), 0)
        } else {
            (format!("/{list}"), self.property)
        };
        let anchor = self
            .row
            .as_ref()
            .map_or_else(String::new, |r| format!("#{r}"));
        format!("{path}?{}{anchor}", self.filters(property))
    }

    // Only decorate a server-generated due redirect, preserving the selected
    // due and its existing fragment. Other routes, queries or hosts are never
    // eligible, even if a future handler introduces a different redirect.
    pub(super) fn decorate_due_path(&self, location: &str) -> Option<String> {
        let path = location.strip_prefix("/rent/")?;
        let (due, fragment) = path.split_once('#').unwrap_or((path, ""));
        let id = due.parse::<i64>().ok().filter(|id| *id > 0)?;
        if due != id.to_string()
            || !fragment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }
        let anchor = if fragment.is_empty() {
            String::new()
        } else {
            format!("#{fragment}")
        };
        Some(format!("/rent/{id}?{}{anchor}", self.query()))
    }
}

fn documents_query(month: &str, kind: &str, property: i64, search: &str, page: usize) -> String {
    format!(
        "month={}&document_type={}&property={}&search={}&page={}",
        encode(month),
        encode(kind),
        property,
        encode(search),
        page
    )
}

pub(super) fn paginate_rents(dues: &mut Vec<Due>, page: usize) -> Pagination {
    let pagination = Pagination::new(dues.len(), page);
    *dues = dues.drain(pagination.range()).collect();
    pagination
}

// Keep one page budget across receipts and quittances, not one full page per type.
pub(super) fn paginate_documents(
    dues: &mut Vec<Due>,
    receipts: &mut Vec<Payment>,
    month: Option<NaiveDate>,
    kind: &str,
    search: &str,
    page: usize,
) -> Pagination {
    let search = search.to_lowercase();
    let matches = |period: NaiveDate, property: &str, tenant: &str| {
        month.is_none_or(|m| period.with_day(1) == Some(m))
            && (search.is_empty()
                || property.to_lowercase().contains(&search)
                || tenant.to_lowercase().contains(&search))
    };
    dues.retain(|d| kind != "receipt" && matches(d.period_start, &d.label, &d.tenant_name));
    receipts.retain(|d| kind != "quittance" && matches(d.period_start, &d.label, &d.tenant_name));
    let mut keys: Vec<_> = dues
        .iter()
        .map(|d| (d.period_start, false, d.id))
        .chain(
            receipts
                .iter()
                .map(|d| (d.period_start, true, d.payment_id)),
        )
        .collect();
    keys.sort_unstable_by_key(|key| std::cmp::Reverse(*key));
    let pagination = Pagination::new(keys.len(), page);
    let visible: BTreeSet<_> = keys[pagination.range()]
        .iter()
        .map(|(_, partial, id)| (*partial, *id))
        .collect();
    dues.retain(|d| visible.contains(&(false, d.id)));
    receipts.retain(|d| visible.contains(&(true, d.payment_id)));
    pagination
}

pub(super) struct Task {
    rank: u8,
    day: NaiveDate,
    pub(super) title: String,
    pub(super) detail: String,
    pub(super) href: String,
    pub(super) label: &'static str,
    pub(super) symbol: &'static str,
}

impl Task {
    fn new(
        rank: u8,
        day: NaiveDate,
        title: String,
        detail: String,
        href: String,
        label: &'static str,
        symbol: &'static str,
    ) -> Self {
        Self {
            rank,
            day,
            title,
            detail,
            href,
            label,
            symbol,
        }
    }

    fn urgent(&self) -> bool {
        self.rank <= 2
    }

    pub(super) fn secondary(&self) -> bool {
        self.rank >= 6
    }

    pub(super) fn tone(&self) -> &'static str {
        if self.rank == 0 {
            "urgent"
        } else if self.rank >= 3 {
            "action"
        } else {
            ""
        }
    }
}

impl Page {
    pub(super) fn document_reviewed(
        &self,
        partial: bool,
        id: impl std::borrow::Borrow<i64>,
    ) -> bool {
        self.browse
            .document_reviews
            .iter()
            .any(|r| r.partial == partial && r.id == *id.borrow())
    }

    pub(super) fn rectification(&self, partial: bool, id: impl std::borrow::Borrow<i64>) -> &str {
        self.browse
            .document_reviews
            .iter()
            .find(|r| r.partial == partial && r.id == *id.borrow())
            .map_or("", |r| r.rectification.as_str())
    }

    pub(super) fn list_path(&self) -> String {
        if self.section == "documents" {
            if self.property.id > 0 {
                format!("/properties/{}/documents", self.property.id)
            } else {
                "/documents".into()
            }
        } else {
            self.rent_path()
        }
    }

    pub(super) fn page_url(&self, page: impl std::borrow::Borrow<usize>) -> String {
        let page = *page.borrow();
        let query = if self.section == "documents" {
            documents_query(
                &self.month_filter,
                &self.browse.document_type,
                self.browse.property_id,
                &self.browse.search,
                page,
            )
        } else {
            rent_query(
                &self.month_filter,
                &self.filter,
                self.browse.property_id,
                page,
            )
        };
        format!("{}?{query}", self.list_path())
    }

    pub(super) fn rent_filters(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("all", "Tous les statuts"),
            ("received", "Avec versement"),
            ("outstanding", "Reste à recevoir"),
            ("paid", "Payé"),
            ("late", "En retard"),
            ("partial", "Partiel"),
            ("upcoming", "À venir"),
            ("reconciliation", "À régulariser"),
            ("overpaid", "Trop-perçu"),
        ]
    }

    fn filtered_rent_url(&self, month: &str, status: &str, property: i64) -> String {
        format!(
            "{}?{}",
            self.rent_path(),
            rent_query(month, status, property, 1)
        )
    }

    pub(super) fn period_url(&self, month: &str) -> String {
        self.filtered_rent_url(month, &self.filter, self.browse.property_id)
    }

    pub(super) fn clear_status_url(&self) -> String {
        self.filtered_rent_url(&self.month_filter, "all", self.browse.property_id)
    }

    pub(super) fn clear_property_url(&self) -> String {
        self.filtered_rent_url(&self.month_filter, &self.filter, 0)
    }

    pub(super) fn current_period_url(&self) -> String {
        self.period_url(&self.today.format("%Y-%m").to_string())
    }

    pub(super) fn current_period_selected(&self) -> bool {
        super::month_date(&self.month_filter) == self.today.with_day(1)
    }

    pub(super) fn identity_required(&self, due: impl std::borrow::Borrow<i64>) -> bool {
        self.browse.identity_pending.contains(due.borrow())
    }

    pub(super) fn due_url(
        &self,
        id: impl std::borrow::Borrow<i64>,
        anchor: &str,
        row: &str,
    ) -> String {
        let id = id.borrow();
        if self.section != "rent" {
            return format!("/rent/{id}{anchor}");
        }
        let from = if self.property.id > 0 {
            "property"
        } else {
            "rent"
        };
        format!(
            "/rent/{id}?from={from}&{}&row={row}-{id}{anchor}",
            rent_query(
                &self.month_filter,
                &self.filter,
                if self.property.id > 0 {
                    self.property.id
                } else {
                    self.browse.property_id
                },
                self.browse.pagination.current.max(1)
            )
        )
    }

    pub(super) fn document_suffix(
        &self,
        partial: bool,
        id: impl std::borrow::Borrow<i64>,
    ) -> String {
        if self.section != "documents" {
            return self.rent_context_suffix("?");
        }
        let scoped = self.property.id > 0;
        let kind = if partial { "recu" } else { "quittance" };
        let origin = if scoped {
            "property-documents"
        } else {
            "documents"
        };
        let property = if scoped {
            self.property.id
        } else {
            self.browse.property_id
        };
        format!(
            "?from={origin}&row={kind}-{}&{}",
            id.borrow(),
            documents_query(
                &self.month_filter,
                &self.browse.document_type,
                property,
                &self.browse.search,
                self.browse.pagination.current.max(1)
            )
        )
    }

    pub(super) fn returns_to_documents(&self) -> bool {
        self.browse
            .rent_return
            .as_ref()
            .is_some_and(|c| c.archive.is_some())
    }

    pub(super) fn rent_context_suffix(&self, separator: &str) -> String {
        self.browse
            .rent_return
            .as_ref()
            .map_or_else(String::new, |context| {
                format!("{separator}{}", context.query())
            })
    }

    pub(super) fn back_url(&self) -> &str {
        if self.browse.back_url.is_empty() {
            "/rent"
        } else {
            &self.browse.back_url
        }
    }

    pub(super) fn issuer_setup_needed(&self) -> bool {
        self.profile.name.trim().is_empty()
            || self.profile.receipt_city_missing()
            || (self.profile.address.trim().is_empty()
                && self.properties.iter().any(|p| p.use_profile))
    }

    pub(super) fn action_items(&self) -> Vec<Task> {
        let mut actions = Vec::new();
        let today = self.today;
        let mut identity_tasks = BTreeSet::new();
        let city_missing = self.profile.receipt_city_missing();
        if self.issuer_setup_needed() {
            let (detail, href) = if self.profile.name.trim().is_empty() {
                (
                    "Renseignez les coordonnées pour créer vos biens.",
                    "/settings",
                )
            } else if city_missing {
                (
                    "Renseignez le lieu d’établissement pour générer quittances et reçus.",
                    "/settings#receipt-city",
                )
            } else {
                (
                    "Renseignez l’adresse postale utilisée par vos biens.",
                    "/settings",
                )
            };
            actions.push(Task::new(
                0,
                today,
                "Configurer le bailleur".into(),
                detail.into(),
                href.into(),
                "Configurer",
                "!",
            ));
        } else if self.properties.is_empty() {
            actions.push(Task::new(
                0,
                today,
                "Ajouter votre premier bien".into(),
                "Créez un bien pour commencer.".into(),
                "/properties/new".into(),
                "Ajouter un bien",
                "+",
            ));
        }
        if self.unmatched_credits > 0 {
            actions.push(Task::new(
                1,
                today,
                "Virements à rapprocher".into(),
                format!(
                    "{} crédit(s) reçu(s), non affecté(s) aux loyers",
                    self.unmatched_credits
                ),
                "/bank-credits".into(),
                "Rapprocher",
                "!",
            ));
        }
        for d in self.tasks.iter().filter(|d| d.needs_action(&today)) {
            let period = format!("{} · {}", d.tenant_name, d.period_start.format("%m/%Y"));
            let (rank, title, detail, anchor, label, symbol) = if d.reconciliation_required {
                if d.reconciliation_resolved_on.is_some() {
                    continue;
                }
                (
                    0,
                    format!("Régularisation nécessaire · {}", d.label),
                    format!("{period} · ancien décompte à vérifier"),
                    "#reconciliation",
                    "Vérifier le décompte",
                    "!",
                )
            } else if d.balance() > 0 {
                (
                    0,
                    format!("Loyer en retard · {}", d.label),
                    format!(
                        "{period} · {} € restant à recevoir",
                        self.display_money(d.balance())
                    ),
                    "#payment-form",
                    "Enregistrer un paiement",
                    "!",
                )
            } else if d.balance() < 0 {
                (
                    1,
                    format!("Trop-perçu à vérifier · {}", d.label),
                    format!("{period} · {} €", self.display_money(-d.balance())),
                    "",
                    "Contrôler",
                    "!",
                )
            } else if d.issued {
                (
                    if d.requested.is_empty() { 3 } else { 2 },
                    format!("Quittance à remettre · {}", d.label),
                    format!("{period} · Paiement intégral confirmé"),
                    "#delivery",
                    "Suivre la remise",
                    "▤",
                )
            } else if self.identity_required(d.id) {
                identity_tasks.insert(d.id);
                (
                    if d.requested.is_empty() { 3 } else { 2 },
                    format!("Coordonnées à vérifier · {}", d.label),
                    format!("{period} · Quittance à générer"),
                    "#identity-review",
                    "Vérifier les coordonnées",
                    "▤",
                )
            } else if city_missing {
                // One global setup action covers all documents blocked by the
                // current issue location; historical identities are separate.
                continue;
            } else {
                (
                    if d.requested.is_empty() { 4 } else { 2 },
                    format!("Quittance à générer · {}", d.label),
                    format!("{period} · Paiement intégral confirmé"),
                    "#receipt-action",
                    "Générer la quittance",
                    "▤",
                )
            };
            actions.push(Task::new(
                rank,
                d.due_on,
                title,
                detail,
                self.due_url(d.id, anchor, "due"),
                label,
                symbol,
            ));
        }
        if !self.pending.is_empty() {
            actions.push(Task::new(
                1,
                self.pending[0].period_start,
                "Périodes à confirmer".into(),
                format!("{} période(s) · montants à vérifier", self.pending.len()),
                "/rent?pending=1#pending".into(),
                "Vérifier",
                "!",
            ));
        }
        if self.unscheduled > 0 {
            actions.push(Task::new(
                1,
                today,
                "Baux à compléter".into(),
                format!("{} bail(s) sans jour d’échéance", self.unscheduled),
                "/properties".into(),
                "Vérifier",
                "!",
            ));
        }
        for tx in &self.partial_receipt_tasks {
            if tx.reconciliation_required
                || tx.final_receipt_issued
                || (tx.receipt_issued && !tx.needs_delivery())
                || (!tx.receipt_issued && !tx.receipt_eligible)
            {
                continue;
            }
            let manual = tx.needs_manual_receipt();
            let needs_identity = !manual && !tx.receipt_issued && self.identity_required(tx.due_id);
            if needs_identity && !identity_tasks.insert(tx.due_id) {
                continue;
            }
            if city_missing && !tx.receipt_issued && !needs_identity && !manual {
                continue;
            }
            let detail = if manual {
                format!("{} · remboursement dans l’historique", tx.tenant_name)
            } else {
                format!(
                    "{} · {} € reçus le {}",
                    tx.tenant_name,
                    self.display_money(tx.amount_cents),
                    tx.received_on.format("%d/%m/%Y")
                )
            };
            let (title, href, label) = if manual {
                (
                    format!("Reçu à établir manuellement · {}", tx.label),
                    format!("/rent/{}#payment-{}", tx.due_id, tx.payment_id),
                    "Vérifier le versement",
                )
            } else if tx.needs_delivery() {
                (
                    format!("Reçu à remettre · {}", tx.label),
                    format!("/rent/{}#payment-delivery-{}", tx.due_id, tx.payment_id),
                    "Suivre la remise",
                )
            } else if needs_identity {
                (
                    format!("Coordonnées à vérifier · {}", tx.label),
                    format!("/rent/{}#identity-review", tx.due_id),
                    "Vérifier les coordonnées",
                )
            } else {
                (
                    format!("Reçu à générer · {}", tx.label),
                    format!("/rent/{}#payment-{}", tx.due_id, tx.payment_id),
                    "Générer le reçu",
                )
            };
            actions.push(Task::new(
                3,
                tx.received_on,
                title,
                detail,
                href,
                label,
                "▤",
            ));
        }
        for document in self.browse.document_reviews.iter().filter(|r| r.pending()) {
            actions.push(Task::new(
                1,
                document.period_start,
                format!(
                    "{} · {}",
                    if document.replacement_pending {
                        "Rectificatif à remettre"
                    } else {
                        "Document à rectifier"
                    },
                    document.label
                ),
                format!(
                    "{} · {} · {}",
                    document.tenant,
                    if document.partial {
                        "Reçu"
                    } else {
                        "Quittance"
                    },
                    document.period_start.format("%m/%Y")
                ),
                super::document_review::path(document.partial, document.id),
                if document.replacement_pending {
                    "Suivre la remise du rectificatif"
                } else {
                    "Suivre la rectification"
                },
                "▤",
            ));
        }
        for deposit in &self.deposit_tasks {
            let href = format!("/leases/{}/review#review-group-6", deposit.id);
            actions.push(match deposit.follow_up {
                DepositFollowUp::Repay { deadline, balance } => Task::new(
                    if deadline < today { 1 } else { 3 },
                    deadline,
                    format!("Dépôt à restituer · {}", deposit.label),
                    format!(
                        "{} · {} € · délai ordinaire {}",
                        deposit.tenant_name,
                        self.display_money(balance as i64),
                        deadline.format("%d/%m/%Y")
                    ),
                    href,
                    "Suivre la restitution",
                    "!",
                ),
                DepositFollowUp::Verify { keys, archive } => Task::new(
                    if archive { 6 } else { 2 },
                    keys,
                    format!(
                        "{} · {}",
                        if archive {
                            "Dépôt historique à vérifier"
                        } else {
                            "Dépôt à vérifier"
                        },
                        deposit.label
                    ),
                    format!(
                        "{} · clés remises le {} · situation à confirmer",
                        deposit.tenant_name,
                        keys.format("%d/%m/%Y")
                    ),
                    href,
                    "Vérifier le dépôt",
                    "!",
                ),
            });
        }
        for p in &self.properties {
            if !p.occupied {
                actions.push(Task::new(
                    6,
                    today,
                    p.label.clone(),
                    "Bien vacant".into(),
                    format!("/properties/{}/leases", p.id),
                    "Voir les locations",
                    "⌂",
                ));
            }
        }
        actions.sort_by(|a, b| {
            (a.rank, a.day, &a.title, &a.href).cmp(&(b.rank, b.day, &b.title, &b.href))
        });
        actions
    }

    pub(super) fn remaining_urgent(&self, tasks: &[Task]) -> usize {
        tasks.iter().skip(3).filter(|task| task.urgent()).count()
    }
}

#[cfg(test)]
mod rent_return_tests {
    use super::*;

    #[test]
    fn archive_context_keeps_search_and_row_separate_from_the_write_target() {
        let parse = |value: &str| RentReturn::from_uri(&value.parse::<Uri>().unwrap());
        let ctx = parse("/rent/12?from=property-documents&month=&row=recu-7&property=42&document_type=receipt&search=%C3%89rable%20%26%20Cie%23test&page=2").unwrap();
        assert_eq!(
            ctx.list_url(),
            "/properties/42/documents?month=&document_type=receipt&property=0&search=%C3%89rable%20%26%20Cie%23test&page=2#recu-7"
        );
        let redirected = ctx
            .decorate_due_path("/rent/99#payment-delivery-7")
            .unwrap();
        assert!(redirected.starts_with("/rent/99?from=property-documents"));
        assert!(redirected.ends_with("#payment-delivery-7"));
        assert_eq!(parse(&redirected), Some(ctx.clone()));
        assert_eq!(RentReturn::from_query(&ctx.page_query()), Some(ctx));
        for row in [
            "due-12",
            "quittance-0",
            "recu-01",
            "recu-1%23bad",
            "recu-2%26page=4",
            "https://example.invalid",
        ] {
            assert!(parse(&format!("/rent/12?from=documents&month=&row={row}")).is_none());
        }
        assert!(parse("/rent/12?from=property-documents&month=&row=recu-7").is_none());
        assert!(parse("/rent/12?from=documents&month=&search=%00").is_none());
    }

    #[test]
    fn context_is_canonical_and_never_accepts_arbitrary_locations() {
        let parse = |value: &str| RentReturn::from_uri(&value.parse::<Uri>().unwrap());
        let ctx = parse("/payments?from=rent&month=&filter=late&property=7&page=2").unwrap();
        assert_eq!(ctx.list_url(), "/rent?month=&filter=late&property=7&page=2");
        assert_eq!(
            ctx.decorate_due_path("/rent/12#receipt-action").as_deref(),
            Some("/rent/12?from=rent&month=&filter=late&property=7&page=2#receipt-action")
        );
        for path in [
            "https://evil.invalid/rent/12",
            "//evil.invalid/rent/12",
            "/rent/12?evil=1",
            "/rent/0",
            "/rent/-1",
            "/rent/01",
            "/rent/12#bad%0d%0a",
            "/rent/12#other#anchor",
            "/bank-credits#credit-12",
        ] {
            assert!(ctx.decorate_due_path(path).is_none(), "{path}");
        }
        for path in [
            "/payments",
            "/payments?from=https%3A%2F%2Fevil.invalid&month=",
            "/payments?from=rent&month=2026-99",
            "/payments?from=rent&month=2026-%0A1",
            "/payments?from=rent&month=2026-%0D1",
            "/payments?from=rent&month=2026-%091",
            "/payments?from=rent&month=2026-%201",
            "/payments?from=rent&month=2026-+1",
            "/payments?from=rent&month=%202026-1",
            "/payments?from=rent&month=2026-1",
            "/payments?from=rent&month=2026-%C2%A01",
            "/payments?from=rent&month=&property=evil",
            "/payments?from=rent&month=&page=evil",
            "/payments?from=rent&from=property&month=",
        ] {
            assert!(parse(path).is_none(), "{path}");
        }
        let normalized = parse("/payments?from=rent&month=2024-06&filter=late%26property%3D999&property=-4&page=0&return=https%3A%2F%2Fevil.invalid").unwrap();
        assert_eq!(
            normalized.list_url(),
            "/rent?month=2024-06&filter=all&property=0&page=1"
        );
        let property = parse("/payments?from=property&month=&filter=late&property=0&page=2")
            .unwrap()
            .with_due_property(7);
        assert_eq!(
            property.list_url(),
            "/properties/7/rent?month=&filter=late&property=0&page=2"
        );
        let transfer = property.decorate_due_path("/rent/88").unwrap();
        assert_eq!(
            transfer,
            "/rent/88?from=property&month=&filter=late&property=7&page=2"
        );
        assert_eq!(
            parse(&transfer).unwrap().with_due_property(42).list_url(),
            property.list_url()
        );
    }
}
