//! Review rules for ordinary metropolitan main residences. These decisions do
//! not change existing contracts, allocate credits or certify real documents.
//! See tests/compliance/requirements.json for scope and sources.

use chrono::{Datelike, Months, NaiveDate};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lease {
    Unfurnished,
    UnfurnishedColocation,
    Furnished,
}

impl Lease {
    pub fn allows_flat_charges(self) -> bool {
        self != Self::Unfurnished
    }

    /// Ordinary advance payments only. Unknown schedules require review.
    pub fn deposit_cap(self, base_cents: u64, advance_months: u8) -> Option<u64> {
        match advance_months {
            0 => None,
            1 | 2 if self == Self::Furnished => base_cents.checked_mul(2),
            1 | 2 => Some(base_cents),
            _ => Some(0),
        }
    }

    /// Excludes short-term exceptions and student contracts. This duration
    /// does not imply departure or key return.
    pub fn minimum_months(self, lessor: Lessor) -> u32 {
        match (self, lessor) {
            (Self::Furnished, _) => 12,
            (_, Lessor::IndividualOrFamilySci) => 36,
            (_, Lessor::OtherLegalEntity) => 72,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Lessor {
    IndividualOrFamilySci,
    OtherLegalEntity,
}

pub fn main_room_size(area_cm2: u64, height_cm: u32, volume_litres: u64) -> bool {
    (area_cm2 >= 90_000 && height_cm >= 220) || volume_litres >= 20_000
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Review {
    Required,
    Satisfied,
    NotApplicable,
    Unknown,
}

/// Only the energy class criterion at signing, renewal or tacit extension.
/// Supply the verified label, including any official replacement attestation.
/// An updated label does not extend the report's original validity.
pub fn energy(event: NaiveDate, report: &Report, label: Option<char>) -> Review {
    if !report.valid_on(event) {
        return Review::Unknown;
    }
    energy_class(event, label)
}

/// A known excluded class is sufficient to stop a new ordinary contract.
/// Report validity must still be checked separately.
pub fn energy_class(event: NaiveDate, label: Option<char>) -> Review {
    let last = match event.year() {
        ..=2024 => return Review::Unknown,
        2025..=2027 => 'F',
        2028..=2033 => 'E',
        _ => 'D',
    };
    match label {
        Some(c @ 'A'..='G') if c <= last => Review::Satisfied,
        Some('A'..='G') => Review::Required,
        _ => Review::Unknown,
    }
}

pub struct Report {
    pub issued: NaiveDate,
    pub valid_through: NaiveDate,
}

impl Report {
    fn valid_on(&self, date: NaiveDate) -> bool {
        self.issued <= date && date <= self.valid_through
    }
}

pub enum Diagnostic {
    Energy,
    Lead { built: Option<i32> },
    GasOrElectricity { installed: Option<NaiveDate> },
    RiskOrNoise { in_zone: Option<bool> },
}

impl Diagnostic {
    /// For an absent installation use NotApplicable separately. Unknown
    /// installation dates must not waive a check.
    pub fn annex(&self, date: NaiveDate, supplied: Option<&Report>) -> Review {
        let applies = match *self {
            Self::Energy => Some(true),
            Self::Lead { built } => built.map(|year| year < 1949),
            Self::GasOrElectricity { installed } => installed
                .filter(|start| *start <= date)
                .and_then(|start| start.checked_add_months(Months::new(180)))
                .map(|anniversary| anniversary < date),
            Self::RiskOrNoise { in_zone } => in_zone,
        };
        match applies {
            None => Review::Unknown,
            Some(false) => Review::NotApplicable,
            Some(true) if supplied.is_some_and(|r| r.valid_on(date)) => Review::Satisfied,
            Some(true) => Review::Required,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    Bedding,
    BedroomShuttersOrCurtains,
    Hob,
    OvenOrMicrowave,
    Refrigerator,
    FreezerOrCompartmentAtMostMinusSix,
    SufficientDishes,
    Utensils,
    Table,
    Seating,
    Shelves,
    Lighting,
    CleaningEquipment,
    Safety,
    Equipment,
    PestFree,
    LocalDecency,
    SignedApplicableForm,
    Parties,
    PremisesAndAmenities,
    EffectiveDateAndTerm,
    FinancialTerms,
    Communications,
    InformationNotice,
    EntryInspectionAndKeys,
    Insurance,
    SignedEntryInventory,
    ExitInspectionAndKeys,
    ExitInventory,
    FiscalId,
    PriorRent,
    Works,
    EnergyCosts,
    RentControl,
    Guarantor,
    WearGrid,
    CondominiumExtract,
    LettingPermission,
    AsbestosOnRequest,
    NoticeInformation,
    ForwardingAddress,
    DeductionProof,
}

#[derive(Clone, Copy)]
pub enum Stage {
    BeforeLetting,
    Signing,
    LandlordSaleOrOccupationNotice,
    Departure,
}

/// Additional evidence depends on verified local, contractual and date
/// conditions. None means applicability has not yet been established.
pub fn missing_evidence(
    stage: Stage,
    lease: Lease,
    additional: Option<&[Evidence]>,
    verified: &[Evidence],
) -> Option<Vec<Evidence>> {
    use Evidence::*;
    let mut required = match stage {
        Stage::BeforeLetting => vec![Safety, Equipment, PestFree, LocalDecency],
        Stage::Signing => vec![
            SignedApplicableForm,
            Parties,
            PremisesAndAmenities,
            EffectiveDateAndTerm,
            FinancialTerms,
            Communications,
            InformationNotice,
            EntryInspectionAndKeys,
            Insurance,
        ],
        Stage::LandlordSaleOrOccupationNotice if lease != Lease::Furnished => {
            vec![NoticeInformation]
        }
        Stage::LandlordSaleOrOccupationNotice => vec![],
        Stage::Departure => vec![ExitInspectionAndKeys, ForwardingAddress],
    };
    match (stage, lease) {
        (Stage::BeforeLetting, Lease::Furnished) => required.extend([
            Bedding,
            BedroomShuttersOrCurtains,
            Hob,
            OvenOrMicrowave,
            Refrigerator,
            FreezerOrCompartmentAtMostMinusSix,
            SufficientDishes,
            Utensils,
            Table,
            Seating,
            Shelves,
            Lighting,
            CleaningEquipment,
        ]),
        (Stage::Signing, Lease::Furnished) => required.push(SignedEntryInventory),
        (Stage::Departure, Lease::Furnished) => required.push(ExitInventory),
        _ => {}
    }
    for &item in additional? {
        if !required.contains(&item) {
            required.push(item);
        }
    }
    required.retain(|item| !verified.contains(item));
    Some(required)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    NoRequest,
    FreePaper,
    FreePaperOrEmail,
}

/// For a settled period. Generation alone is never evidence of delivery.
pub fn receipt_request(requested: bool, email_agreement: Option<bool>) -> Delivery {
    match (requested, email_agreement) {
        (false, _) => Delivery::NoRequest,
        (true, Some(true)) => Delivery::FreePaperOrEmail,
        (true, _) => Delivery::FreePaper,
    }
}

pub enum Charges {
    Flat,
    Provisions { paid_cents: u64 },
}

#[derive(Debug, PartialEq, Eq)]
pub struct AnnualStatement {
    /// Negative means a refund. Costs are the tenant's justified recoverable share.
    pub balance_cents: i128,
    pub earliest_adjustment: NaiveDate,
    pub evidence_until: NaiveDate,
}

impl Charges {
    pub fn annual_statement(
        &self,
        recoverable_cents: u64,
        breakdown_sent: NaiveDate,
    ) -> Option<AnnualStatement> {
        let Self::Provisions { paid_cents } = *self else {
            return None;
        };
        Some(AnnualStatement {
            balance_cents: i128::from(recoverable_cents) - i128::from(paid_cents),
            earliest_adjustment: breakdown_sent.checked_add_months(Months::new(1))?,
            evidence_until: breakdown_sent.checked_add_months(Months::new(6))?,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Disclosure {
    MonthlyConsumption,
    AnnualWaterBillAndQuality,
}

pub fn disclosures(
    remote_individual_metering: bool,
    shared_water_contract: bool,
) -> Vec<Disclosure> {
    let mut items = vec![];
    if remote_individual_metering {
        items.push(Disclosure::MonthlyConsumption);
    }
    if shared_water_contract {
        items.push(Disclosure::AnnualWaterBillAndQuality);
    }
    items
}

#[derive(Clone, Copy)]
pub enum Repair {
    TenantMaintenance,
    Wear,
    ForceMajeure,
    Major,
}

impl Repair {
    pub fn landlord_responsible(self) -> bool {
        !matches!(self, Self::TenantMaintenance)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    NotifyBeforeWorks,
    ObtainAccessAgreement,
    ReviewRentReduction,
    NotifyTenantOfDisturbance,
}

pub fn actions(
    qualifying_work_days: u32,
    notified: bool,
    access_agreed: bool,
    disturbance_reported: bool,
) -> Vec<Action> {
    let mut items = vec![];
    if qualifying_work_days > 0 {
        if !notified {
            items.push(Action::NotifyBeforeWorks);
        }
        if !access_agreed {
            items.push(Action::ObtainAccessAgreement);
        }
        if qualifying_work_days > 21 {
            items.push(Action::ReviewRentReduction);
        }
    }
    if disturbance_reported {
        items.push(Action::NotifyTenantOfDisturbance);
    }
    items
}

/// Standard deadline only, before exceptional retentions or extensions.
pub fn deposit_deadline(
    keys_returned: Option<NaiveDate>,
    inspections_match: Option<bool>,
) -> Option<NaiveDate> {
    let months = if inspections_match? { 1 } else { 2 };
    keys_returned?.checked_add_months(Months::new(months))
}

/// Only the two most recent editions reviewed for ordinary unfurnished leases.
#[derive(Debug, PartialEq, Eq)]
pub enum LeaseForm {
    January2025,
    October2026,
}

pub fn lease_form(signed: NaiveDate) -> Option<LeaseForm> {
    if signed >= NaiveDate::from_ymd_opt(2026, 10, 1)? {
        Some(LeaseForm::October2026)
    } else if signed >= NaiveDate::from_ymd_opt(2025, 1, 20)? {
        Some(LeaseForm::January2025)
    } else {
        None
    }
}

/// Calculate only the deposit balance, independently of any rent allocation.
/// Missing justification leaves the balance unresolved.
pub fn deposit_balance(
    received_cents: u64,
    deductions_cents: u64,
    documented: bool,
) -> Option<u64> {
    if deductions_cents > 0 && !documented {
        return None;
    }
    Some(received_cents.saturating_sub(deductions_cents))
}

#[cfg(test)]
mod tests;
