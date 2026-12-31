use super::*;
use Evidence::*;
use Lease::*;
use Review::*;
use Stage::*;

fn date(value: &str) -> NaiveDate {
    value.parse().unwrap()
}

#[test]
fn room_alternatives_and_decency_evidence() {
    assert!(main_room_size(90_000, 220, 19_999));
    assert!(!main_room_size(89_999, 220, 19_999));
    assert!(!main_room_size(90_000, 219, 19_999));
    assert!(main_room_size(89_999, 219, 20_000));
    assert_eq!(
        missing_evidence(BeforeLetting, Unfurnished, Some(&[]), &[]).unwrap(),
        [Safety, Equipment, PestFree, LocalDecency]
    );
}

#[test]
fn furnished_equipment_is_independent_of_the_signed_inventory() {
    let common = [Safety, Equipment, PestFree, LocalDecency];
    assert_eq!(
        missing_evidence(BeforeLetting, Furnished, Some(&[]), &common).unwrap(),
        [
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
            CleaningEquipment
        ]
    );
    assert!(
        missing_evidence(BeforeLetting, Unfurnished, Some(&[]), &common)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn energy_transitions_use_the_lease_event_and_verified_label() {
    let report = Report {
        issued: date("2024-12-31"),
        valid_through: date("2034-12-30"),
    };
    for (event, last) in [
        ("2025-01-01", 'F'),
        ("2027-12-31", 'F'),
        ("2028-01-01", 'E'),
        ("2033-12-31", 'E'),
        ("2034-01-01", 'D'),
    ] {
        for label in 'A'..='G' {
            assert_eq!(
                energy(date(event), &report, Some(label)),
                if label <= last { Satisfied } else { Required }
            );
        }
    }
    for label in [None, Some('H')] {
        assert_eq!(energy(date("2027-01-01"), &report, label), Unknown);
    }
    assert_eq!(energy(report.issued, &report, Some('A')), Unknown);
    assert_eq!(energy(report.valid_through, &report, Some('D')), Satisfied);
    assert_eq!(energy(date("2034-12-31"), &report, Some('A')), Unknown);
}

#[test]
fn diagnostic_annexes_depend_on_age_zone_and_valid_supply() {
    use Diagnostic::*;
    let day = date("2026-03-01");
    for (built, expected) in [
        (Some(1948), Required),
        (Some(1949), NotApplicable),
        (None, Unknown),
    ] {
        assert_eq!(Lead { built }.annex(day, None), expected);
    }
    for (installed, expected) in [
        (Some(date("2011-02-28")), Required),
        (Some(date("2011-03-01")), NotApplicable),
        (None, Unknown),
    ] {
        assert_eq!(GasOrElectricity { installed }.annex(day, None), expected);
    }
    for (in_zone, expected) in [
        (Some(true), Required),
        (Some(false), NotApplicable),
        (None, Unknown),
    ] {
        assert_eq!(RiskOrNoise { in_zone }.annex(day, None), expected);
    }
    assert_eq!(Energy.annex(day, None), Required);
    let supplied = Report {
        issued: day,
        valid_through: date("2026-04-01"),
    };
    assert_eq!(Energy.annex(day, Some(&supplied)), Satisfied);
    assert_eq!(Energy.annex(date("2026-02-28"), Some(&supplied)), Required);
    assert_eq!(Energy.annex(date("2026-04-02"), Some(&supplied)), Required);
    assert!(
        !missing_evidence(Signing, Unfurnished, Some(&[]), &[])
            .unwrap()
            .contains(&AsbestosOnRequest)
    );
}

#[test]
fn signing_distinguishes_common_conditional_and_furnished_evidence() {
    let common = [
        SignedApplicableForm,
        Parties,
        PremisesAndAmenities,
        EffectiveDateAndTerm,
        FinancialTerms,
        Communications,
        InformationNotice,
        EntryInspectionAndKeys,
        Insurance,
    ];
    assert_eq!(
        missing_evidence(Signing, Unfurnished, Some(&[]), &[]).unwrap(),
        common
    );
    assert_eq!(
        missing_evidence(Signing, Furnished, Some(&[]), &common).unwrap(),
        [SignedEntryInventory]
    );
    assert_eq!(missing_evidence(Signing, Unfurnished, None, &common), None);
    for item in [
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
    ] {
        assert_eq!(
            missing_evidence(Signing, Unfurnished, Some(&[item]), &common).unwrap(),
            [item]
        );
        let mut verified = common.to_vec();
        verified.push(item);
        assert!(
            missing_evidence(Signing, Unfurnished, Some(&[item]), &verified)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn ordinary_term_and_landlord_notice_depend_on_regime() {
    use Lessor::*;
    for lease in [Unfurnished, UnfurnishedColocation] {
        assert_eq!(lease.minimum_months(IndividualOrFamilySci), 36);
        assert_eq!(lease.minimum_months(OtherLegalEntity), 72);
        assert_eq!(
            missing_evidence(LandlordSaleOrOccupationNotice, lease, Some(&[]), &[]).unwrap(),
            [NoticeInformation]
        );
    }
    assert_eq!(Furnished.minimum_months(IndividualOrFamilySci), 12);
    assert_eq!(Furnished.minimum_months(OtherLegalEntity), 12);
    assert!(
        missing_evidence(LandlordSaleOrOccupationNotice, Furnished, Some(&[]), &[])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn receipt_request_never_implies_email_consent() {
    use Delivery::*;
    for agreement in [None, Some(false), Some(true)] {
        assert_eq!(receipt_request(false, agreement), NoRequest);
    }
    assert_eq!(receipt_request(true, None), FreePaper);
    assert_eq!(receipt_request(true, Some(false)), FreePaper);
    assert_eq!(receipt_request(true, Some(true)), FreePaperOrEmail);
}

#[test]
fn flat_charges_require_an_eligible_regime_and_preclude_adjustments() {
    assert!(!Unfurnished.allows_flat_charges());
    assert!(UnfurnishedColocation.allows_flat_charges());
    assert!(Furnished.allows_flat_charges());
    assert_eq!(Charges::Flat.annual_statement(1, date("2026-01-01")), None);
}

#[test]
fn annual_provisions_preserve_cents_and_calendar_months() {
    for (actual, balance) in [(9999, -1), (10000, 0), (10001, 1)] {
        let charges = Charges::Provisions { paid_cents: 10000 };
        assert_eq!(
            charges
                .annual_statement(actual, date("2028-01-31"))
                .unwrap(),
            AnnualStatement {
                balance_cents: balance,
                earliest_adjustment: date("2028-02-29"),
                evidence_until: date("2028-07-31")
            }
        );
    }
}

#[test]
fn energy_and_water_reporting_are_independent() {
    use Disclosure::*;
    assert!(disclosures(false, false).is_empty());
    assert_eq!(disclosures(true, false), [MonthlyConsumption]);
    assert_eq!(disclosures(false, true), [AnnualWaterBillAndQuality]);
    assert_eq!(
        disclosures(true, true),
        [MonthlyConsumption, AnnualWaterBillAndQuality]
    );
}

#[test]
fn qualifying_repairs_and_rent_reduction_threshold() {
    for repair in [Repair::Major, Repair::Wear, Repair::ForceMajeure] {
        assert!(repair.landlord_responsible());
    }
    assert!(!Repair::TenantMaintenance.landlord_responsible());
    assert!(actions(21, true, true, false).is_empty());
    assert_eq!(
        actions(22, true, true, false),
        [Action::ReviewRentReduction]
    );
}

#[test]
fn prior_notice_does_not_authorize_entry_or_resolve_disturbances() {
    use Action::*;
    assert_eq!(actions(1, true, false, false), [ObtainAccessAgreement]);
    assert_eq!(actions(1, false, true, false), [NotifyBeforeWorks]);
    assert_eq!(actions(0, false, false, true), [NotifyTenantOfDisturbance]);
    assert_eq!(
        actions(1, false, false, true),
        [
            NotifyBeforeWorks,
            ObtainAccessAgreement,
            NotifyTenantOfDisturbance
        ]
    );
}

#[test]
fn deposit_caps_use_base_rent_and_advance_frequency() {
    for (lease, cap) in [
        (Unfurnished, 50101),
        (UnfurnishedColocation, 50101),
        (Furnished, 100202),
    ] {
        assert_eq!(lease.deposit_cap(50101, 0), None);
        assert_eq!(lease.deposit_cap(50101, 1), Some(cap));
        assert_eq!(lease.deposit_cap(50101, 2), Some(cap));
        assert_eq!(lease.deposit_cap(50101, 3), Some(0));
    }
    assert_eq!(Furnished.deposit_cap(u64::MAX, 1), None);
}

#[test]
fn departure_requires_key_return_comparison_and_deduction_evidence() {
    let keys = Some(date("2028-01-31"));
    assert_eq!(deposit_deadline(None, Some(true)), None);
    assert_eq!(deposit_deadline(keys, None), None);
    assert_eq!(deposit_deadline(keys, Some(true)), Some(date("2028-02-29")));
    assert_eq!(
        deposit_deadline(keys, Some(false)),
        Some(date("2028-03-31"))
    );
    assert_eq!(
        missing_evidence(Departure, Unfurnished, Some(&[]), &[]).unwrap(),
        [ExitInspectionAndKeys, ForwardingAddress]
    );
    assert_eq!(
        missing_evidence(
            Departure,
            Furnished,
            Some(&[DeductionProof]),
            &[ExitInspectionAndKeys, ForwardingAddress]
        )
        .unwrap(),
        [ExitInventory, DeductionProof]
    );
}

#[test]
fn written_form_depends_on_signing_date() {
    assert_eq!(lease_form(date("2025-01-19")), None);
    assert_eq!(lease_form(date("2025-01-20")), Some(LeaseForm::January2025));
    assert_eq!(lease_form(date("2026-09-30")), Some(LeaseForm::January2025));
    assert_eq!(lease_form(date("2026-10-01")), Some(LeaseForm::October2026));
}

#[test]
fn only_supported_deductions_reduce_the_received_deposit() {
    assert_eq!(deposit_balance(50001, 0, false), Some(50001));
    assert_eq!(deposit_balance(50001, 1, false), None);
    assert_eq!(deposit_balance(50001, 1, true), Some(50000));
    assert_eq!(deposit_balance(50001, 50002, true), Some(0));
}
