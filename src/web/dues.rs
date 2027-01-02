//! Rent ledger presentation and period summaries.

use chrono::{Datelike, NaiveDate};
use property_management::rent::Settlement;
use sqlx::FromRow;

#[derive(Clone, FromRow)]
pub(super) struct Due {
    pub(super) id: i64,
    pub(super) property_id: i64,
    pub(super) label: String,
    pub(super) tenant_name: String,
    pub(super) period_start: NaiveDate,
    pub(super) period_end: NaiveDate,
    pub(super) due_on: NaiveDate,
    pub(super) expected: i64,
    pub(super) paid: i64,
    pub(super) last_payment: Option<NaiveDate>,
    pub(super) issued: bool,
    pub(super) requested: String,
    pub(super) request_revision: String,
    pub(super) consent: bool,
    pub(super) delivered: String,
    pub(super) channel: String,
    pub(super) delivery_tracked: bool,
    pub(super) charge_type_known: bool,
    pub(super) reconciliation_required: bool,
    pub(super) reconciliation_resolved_on: Option<NaiveDate>,
    pub(super) reconciliation_note: Option<String>,
}
impl Due {
    fn settlement(&self) -> Settlement {
        // rent_ledger sums nonnegative rent and charges, and strictly positive payments.
        Settlement::from_totals(self.expected as u64, self.paid as u64)
    }

    pub(super) fn balance(&self) -> i64 {
        self.expected - self.paid
    }

    pub(super) fn late(&self, today: &NaiveDate) -> bool {
        !self.reconciliation_required && self.due_on < *today && self.settlement().is_outstanding()
    }

    pub(super) fn status(&self, today: &NaiveDate) -> &'static str {
        if self.reconciliation_required {
            return if self.reconciliation_resolved_on.is_some() {
                "Régularisé hors application"
            } else {
                "À régulariser"
            };
        }
        match self.settlement() {
            Settlement::Overpaid { .. } => "Trop-perçu",
            Settlement::Paid if self.last_payment > Some(self.due_on) => "Payé en retard",
            Settlement::Paid => "Payé",
            Settlement::Partial { .. } if self.due_on < *today => "Partiel en retard",
            Settlement::Partial { .. } => "Partiel",
            Settlement::Unpaid if self.due_on < *today => "En retard",
            Settlement::Unpaid if self.due_on > *today => "À venir",
            Settlement::Unpaid => "À payer",
        }
    }

    pub(super) fn tone(&self, today: &NaiveDate) -> &'static str {
        if self.reconciliation_required {
            return if self.reconciliation_resolved_on.is_some() {
                "neutral"
            } else {
                "warning"
            };
        }
        match self.settlement() {
            Settlement::Paid => "success",
            Settlement::Overpaid { .. } | Settlement::Partial { .. } => "warning",
            Settlement::Unpaid if self.due_on < *today => "danger",
            Settlement::Unpaid => "neutral",
        }
    }

    pub(super) fn needs_delivery(&self) -> bool {
        self.issued
            && !self.reconciliation_required
            && self.delivery_tracked
            && self.delivered.is_empty()
    }

    pub(super) fn needs_action(&self, today: &NaiveDate) -> bool {
        if self.reconciliation_required {
            return self.reconciliation_resolved_on.is_none();
        }
        match self.settlement() {
            Settlement::Overpaid { .. } => true,
            Settlement::Paid => !self.issued || self.needs_delivery(),
            Settlement::Unpaid | Settlement::Partial { .. } => self.due_on < *today,
        }
    }

    pub(super) fn matches_filter(&self, filter: &str, today: &NaiveDate) -> bool {
        if self.reconciliation_required {
            return filter == "all"
                || (filter == "reconciliation" && self.reconciliation_resolved_on.is_none())
                || (filter == "received" && self.paid > 0);
        }
        match filter {
            "reconciliation" => false,
            "received" => self.settlement() != Settlement::Unpaid,
            "outstanding" => self.settlement().is_outstanding(),
            "paid" => self.settlement() == Settlement::Paid,
            "late" => self.late(today),
            "partial" => matches!(self.settlement(), Settlement::Partial { .. }),
            "overpaid" => matches!(self.settlement(), Settlement::Overpaid { .. }),
            "upcoming" => self.settlement() == Settlement::Unpaid && self.due_on > *today,
            _ => true,
        }
    }
}

pub(super) struct RentSummary {
    pub(super) tasks: Vec<Due>,
    pub(super) expected: i64,
    pub(super) received: i64,
    pub(super) remaining: i64,
}

pub(super) fn summarize_dues(
    dues: &mut Vec<Due>,
    section: &str,
    month_start: NaiveDate,
    month_selected: bool,
    filter: &str,
    today: &NaiveDate,
) -> RentSummary {
    // Global actions always use the complete ledger, independently of the visible month.
    let tasks: Vec<Due> = if section.is_empty() {
        dues.iter()
            .filter(|d| d.needs_action(today))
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
        received += d.paid;
        if !d.reconciliation_required {
            expected += d.expected;
            remaining += d.balance().max(0);
        }
    }
    if section.is_empty() || (section == "rent" && month_selected) {
        dues.retain(|d| d.period_start.with_day(1) == Some(month_start));
    }
    if section == "rent" {
        dues.retain(|d| d.matches_filter(filter, today));
    }
    RentSummary {
        tasks,
        expected,
        received,
        remaining,
    }
}
