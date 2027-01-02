//! French review-page construction and template-facing models.
use super::super::forms::Draft;
use super::super::{AppError, Result, Template, cents};
use super::contract::{Contract, Facts, Terms, date, regime};
use super::deposit::{
    DepositBasis, DepositBasisChange, current_deposit_confirmation, deposit_basis,
    repayment_verified, reported_deposit_balance,
};
use super::follow_up::{DepositFollowUp, deposit_follow_up};
use chrono::NaiveDate;
use property_management::obligations::*;

#[derive(Template)]
#[template(path = "review.html")]
pub(super) struct ReviewPage {
    pub(super) lease: Contract,
    pub(super) groups: Vec<Group>,
    pub(super) draft: Draft,
    pub(super) deposit_basis_changes: Vec<DepositBasisChange>,
}

#[derive(Default)]
pub(super) struct Group {
    title: &'static str,
    pub(super) fields: Vec<Field>,
    notes: Vec<String>,
    priority: Vec<String>,
    pending: usize,
    pub(super) reopened: bool,
}

impl Group {
    fn indication_count(&self) -> usize {
        self.notes.len()
    }
}

impl ReviewPage {
    pub(super) fn keys_label(&self) -> String {
        self.lease
            .keys_returned_on
            .map(|day| day.to_string())
            .unwrap_or_default()
    }

    fn has_priority(&self) -> bool {
        self.groups.iter().any(|group| !group.priority.is_empty())
    }
    fn rent_label(&self) -> String {
        self.lease
            .rent_cents
            .map(crate::receipt::money)
            .unwrap_or_else(|| "À vérifier".into())
    }
    fn deposit_label(&self) -> String {
        self.lease
            .deposit_cents
            .map(crate::receipt::money)
            .unwrap_or_else(|| "À vérifier".into())
    }
    fn signature_label(&self) -> String {
        self.lease
            .signed_on
            .map(|day| day.format("%d/%m/%Y").to_string())
            .unwrap_or_else(|| "À vérifier".into())
    }
}

type Options = &'static [(&'static str, &'static str)];
const YES_NO: Options = &[("yes", "Oui"), ("no", "Non")];
const GRADES: Options = &[
    ("A", "A"),
    ("B", "B"),
    ("C", "C"),
    ("D", "D"),
    ("E", "E"),
    ("F", "F"),
    ("G", "G"),
];
pub(super) struct Field {
    pub(super) name: String,
    label: String,
    kind: &'static str,
    pub(super) value: String,
    options: Options,
}
impl Field {
    fn condition(&self) -> &'static str {
        match self.name.as_str() {
            "grade" => "renewal",
            "lead_issued" | "lead_until" => "built",
            "gas_on" | "gas_issued" | "gas_until" => "gas",
            "electric_on" | "electric_issued" | "electric_until" => "electric",
            "risks_issued" | "risks_until" => "risks",
            "noise_issued" | "noise_until" => "noise",
            "proof_NoticeInformation" => "notice",
            "proof_ExitInspectionAndKeys"
            | "proof_ExitInventory"
            | "proof_ForwardingAddress"
            | "same"
            | "deductions"
            | "deposit_state"
            | "deposit_correction_reason" => "leaving",
            "deposit_returned_on" | "deposit_returned_amount" | "deposit_reference" => {
                "deposit_state"
            }
            "proof_DeductionProof" => "deductions",
            "days" | "notified" | "access" => "repair",
            _ => "",
        }
    }
}

struct Section<'a> {
    facts: &'a Facts,
    group: Group,
}

impl<'a> Section<'a> {
    fn new(facts: &'a Facts, title: &'static str) -> Self {
        Self {
            facts,
            group: Group {
                title,
                ..Group::default()
            },
        }
    }
    fn note(&mut self, text: impl Into<String>) {
        self.group.notes.push(text.into());
    }
    fn priority(&mut self, text: impl Into<String>) {
        self.group.priority.push(text.into());
    }
    fn input(
        &mut self,
        name: &str,
        label: &str,
        kind: &'static str,
        options: Options,
    ) -> Result<&'a str> {
        let value = self.facts.get(name).map_or("", String::as_str);
        if value.len() > 200
            || (!options.is_empty()
                && !value.is_empty()
                && !options.iter().any(|(key, _)| *key == value))
        {
            return Err(AppError::Invalid("Valeur de contrôle invalide."));
        }
        self.group.fields.push(Field {
            name: name.into(),
            label: label.into(),
            kind,
            value: value.into(),
            options,
        });
        Ok(value)
    }
    fn select(&mut self, name: &str, label: &str, options: Options) -> Result<&'a str> {
        self.input(name, label, "select", options)
    }
    fn day(&mut self, name: &str, label: &str) -> Result<Option<NaiveDate>> {
        date(self.input(name, label, "date", &[])?)
    }
    fn number(&mut self, name: &str, label: &str) -> Result<Option<u32>> {
        match self.input(name, label, "number", &[])? {
            "" => Ok(None),
            v => v
                .parse()
                .map(Some)
                .map_err(|_| AppError::Invalid("Nombre entier positif attendu.")),
        }
    }
    fn amount(&mut self, name: &str, label: &str) -> Result<Option<u64>> {
        match self.input(name, label, "text", &[])? {
            "" => Ok(None),
            v => Ok(Some(cents(v)? as u64)),
        }
    }
}

fn deposit_discrepancy(lease: &Contract, facts: &Facts) -> Option<&'static str> {
    let contractual = lease.deposit_cents?;
    let received = cents(facts.get("received")?).ok()?;
    (contractual != received).then_some("Le dépôt contractuel et le montant réellement reçu déclaré diffèrent. Vérifiez les justificatifs ; aucune déclaration de mouvement n’a été modifiée.")
}

fn manual_deposit_notes(lease: &Contract, facts: &Facts) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(contractual) = lease.deposit_cents {
        notes.push(format!(
            "Dépôt contractuel déclaré : {}.",
            crate::receipt::money(contractual)
        ));
    }
    if let Some(received) = facts.get("received").and_then(|value| cents(value).ok()) {
        notes.push(format!(
            "Montant reçu déclaré précédemment : {}.",
            crate::receipt::money(received)
        ));
    }
    if let Some(note) = deposit_discrepancy(lease, facts) {
        notes.push(note.into());
    }
    if facts
        .get("deposit_state")
        .is_some_and(|state| state == "returned")
    {
        notes.push("Restitution déclarée précédemment ; vérifiez les justificatifs sans présumer du solde ni du délai applicable.".into());
        if let Some(amount) = facts
            .get("deposit_returned_amount")
            .and_then(|value| cents(value).ok())
        {
            notes.push(format!(
                "Montant de restitution déclaré précédemment : {}.",
                crate::receipt::money(amount)
            ));
        }
        if let Some(day) = facts
            .get("deposit_returned_on")
            .and_then(|value| date(value).ok().flatten())
        {
            notes.push(format!(
                "Date de restitution déclarée précédemment : {}.",
                day.format("%d/%m/%Y")
            ));
        }
        if let Some(reference) = facts
            .get("deposit_reference")
            .filter(|value| !value.trim().is_empty())
        {
            notes.push(format!("Justificatif déclaré précédemment : {reference}."));
        }
    }
    notes
}

pub(super) fn build(lease: Contract, facts: &Facts) -> Result<ReviewPage> {
    let Some(kind) = regime(&lease.kind, lease.qualifying_share) else {
        let mut notes =
            vec!["Vérification manuelle nécessaire. Aucun calcul de droit commun appliqué.".into()];
        notes.extend(manual_deposit_notes(&lease, facts));
        return Ok(ReviewPage {
            lease,
            draft: Draft::default(),
            deposit_basis_changes: vec![],
            groups: vec![Group {
                title: "Régime particulier ou inconnu",
                notes,
                ..Group::default()
            }],
        });
    };
    let terms = Terms {
        shared: lease.qualifying_share,
        advance: lease.advance_months,
        signed: lease.signed_on,
        label: lease.energy_class.clone(),
    };
    let mut entry = Section::new(facts, "Contrat et pièce principale");
    if let Err(AppError::Invalid(message)) = terms.charge_mode(&lease.kind, &lease.charge_type) {
        entry.priority(message);
    }
    let basis = DepositBasis::stored(
        lease.deposit_basis_rent_cents,
        lease.deposit_basis_kind.clone(),
        lease.deposit_basis_advance_months,
    );
    if let (Some(basis), Some(deposit)) = (&basis, lease.deposit_cents) {
        let basis_label = if lease.deposit_basis_provisional && lease.start_on > lease.today {
            "Loyer hors charges proposé à la constitution du dépôt (signature non confirmée)"
        } else {
            "Loyer hors charges d’origine déclaré pour le dépôt"
        };
        entry.note(format!(
            "{basis_label} : {}.",
            crate::receipt::money(basis.rent)
        ));
        if let Err(AppError::Invalid(message)) = basis.validate(deposit) {
            entry.priority(message);
        }
        if basis.cap().is_none() || basis.advance.is_none() {
            entry.note(
                "Régime ou périodicité d’origine à vérifier pour confirmer le plafond du dépôt.",
            );
        }
    } else {
        if lease.rent_cents.is_none() || lease.deposit_cents.is_none() {
            entry.note("Loyer ou dépôt à vérifier.");
        }
        entry.note("Conditions d’origine du dépôt ou montant à vérifier à partir du bail. Le loyer actuel ne permet pas de confirmer son plafond.");
    }
    if let Some(note) = deposit_discrepancy(&lease, facts) {
        entry.note(note);
    }
    if terms.advance.is_none() {
        entry.note("Périodicité de paiement à vérifier.");
    }
    if let Err(AppError::Invalid(message)) = terms.energy(&lease.kind) {
        entry.priority(message);
    }
    if terms.signed.is_none() || terms.label.is_none() {
        entry.note("Date de signature ou classe DPE à compléter sur le bail.");
    }
    if kind != Lease::Furnished {
        entry.note(match terms.signed.and_then(lease_form) {
            Some(LeaseForm::January2025) => "Modèle de bail nu du 20 janvier 2025.",
            Some(LeaseForm::October2026) => "Modèle de bail nu du 1er octobre 2026.",
            None => "Vérifiez le modèle officiel à la date de signature.",
        });
    }
    let lessor = match entry.select(
        "lessor",
        "Bailleur",
        &[
            ("family", "Particulier ou SCI familiale"),
            ("company", "Autre personne morale"),
        ],
    )? {
        "family" => Some(Lessor::IndividualOrFamilySci),
        "company" => Some(Lessor::OtherLegalEntity),
        _ => None,
    };
    let months = entry.number("term", "Durée contractuelle (mois)")?;
    if let Some(owner) =
        lessor.or((kind == Lease::Furnished).then_some(Lessor::IndividualOrFamilySci))
    {
        let min = kind.minimum_months(owner);
        entry.note(format!(
            "Durée minimale ordinaire : {min} mois. Le terme ne vaut pas départ."
        ));
        if months.is_some_and(|n| n < min) {
            entry.note("Durée courte : vérifiez la dérogation et ses justificatifs.");
        }
    } else {
        entry.note("Précisez le type de bailleur pour vérifier la durée.");
    }
    let area = entry.amount("area", "Surface de la pièce principale (m²)")?;
    let height = entry.number("height", "Hauteur sous plafond (cm)")?;
    let volume = entry.amount("volume", "Volume habitable (m³)")?;
    if !main_room_size(
        area.unwrap_or(0) * 100,
        height.unwrap_or(0),
        volume.unwrap_or(0) * 10,
    ) {
        if area.is_some() && height.is_some() && volume.is_some() {
            entry.priority("Dimensions insuffisantes : ne pas remettre en location.");
        } else {
            entry.note("Vérifiez 9 m² avec 2,20 m de hauteur ou 20 m³.");
        }
    }
    let mut groups = vec![
        entry.group,
        diagnostics(facts, &lease)?,
        evidence(facts, kind)?,
        charges(facts, &lease)?,
        works(facts)?,
        departure(facts, kind, &lease)?,
    ];
    let mut proof = Section::new(facts, "Justificatifs");
    proof.input(
        "reference",
        "Référence du dossier conservé hors application",
        "text",
        &[],
    )?;
    groups.push(proof.group);
    Ok(ReviewPage {
        lease,
        groups,
        draft: Draft::default(),
        deposit_basis_changes: vec![],
    })
}

fn diagnostics(facts: &Facts, lease: &Contract) -> Result<Group> {
    let mut s = Section::new(facts, "Diagnostics à la signature ou au renouvellement");
    let renewal = s.day(
        "renewal",
        "Date de renouvellement ou reconduction (sinon signature)",
    )?;
    let event = renewal.or(lease.signed_on);
    let grade = s.select("grade", "Classe officielle au renouvellement", GRADES)?;
    let label = if renewal.is_some() {
        grade.chars().next()
    } else {
        lease.energy_class.as_deref().and_then(|v| v.chars().next())
    };
    let built = s
        .number("built", "Année de construction")?
        .map(i32::try_from)
        .transpose()
        .map_err(|_| AppError::Invalid("Année invalide."))?;
    if built.is_some_and(|y| !(1..=9999).contains(&y)) {
        return Err(AppError::Invalid("Année invalide."));
    }
    let mut checks = vec![
        ("dpe", "DPE", Some(Diagnostic::Energy)),
        ("lead", "Plomb", Some(Diagnostic::Lead { built })),
    ];
    for (name, label) in [("gas", "Gaz"), ("electric", "Électricité")] {
        let present = s.select(name, &format!("{label} · installation présente"), YES_NO)?;
        let installed = s.day(&format!("{name}_on"), &format!("{label} · installation"))?;
        checks.push((
            name,
            label,
            (present != "no").then_some(Diagnostic::GasOrElectricity { installed }),
        ));
    }
    for (name, label) in [("risks", "Risques"), ("noise", "Bruit aérien")] {
        let in_zone = match s.select(name, &format!("{label} · zone concernée"), YES_NO)? {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        };
        checks.push((name, label, Some(Diagnostic::RiskOrNoise { in_zone })));
    }
    if event.is_none() {
        s.note("Date de contrôle manquante. Complétez la signature ou le renouvellement.");
    }
    for (name, label_text, check) in checks {
        let issued = s.day(
            &format!("{name}_issued"),
            &format!("{label_text} · rapport remis, établi le"),
        )?;
        let valid = s.day(
            &format!("{name}_until"),
            &format!("{label_text} · valable jusqu’au"),
        )?;
        let report = issued.zip(valid).map(|(issued, valid_through)| Report {
            issued,
            valid_through,
        });
        let (Some(day), Some(check)) = (event, check) else {
            continue;
        };
        match check.annex(day, report.as_ref()) {
            Review::Required => s.note(format!(
                "{label_text} : rapport remis manquant ou invalide à cette date."
            )),
            Review::Unknown => s.note(format!("{label_text} : applicabilité à préciser.")),
            _ => {}
        }
        if name == "dpe" {
            if energy_class(day, label) == Review::Required {
                s.priority("DPE incompatible : ne pas louer ou renouveler sans réexamen.");
            }
            if report
                .as_ref()
                .is_none_or(|r| energy(day, r, label) == Review::Unknown)
            {
                s.note(
                    "Éligibilité énergétique à vérifier sans déduire une amélioration automatique.",
                );
            }
            if valid.is_some_and(|d| d < lease.today) {
                s.note("DPE expiré aujourd’hui. Vérifiez-le avant toute nouvelle location.");
            }
        }
    }
    Ok(s.group)
}

fn evidence_label(item: Evidence) -> &'static str {
    use Evidence::*;
    match item {
        Bedding => "Literie et couverture ou couette",
        BedroomShuttersOrCurtains => "Occultation des chambres",
        Hob => "Plaques de cuisson",
        OvenOrMicrowave => "Four ou micro-ondes",
        Refrigerator => "Réfrigérateur",
        FreezerOrCompartmentAtMostMinusSix => "Congélateur ou compartiment à −6 °C maximum",
        SufficientDishes => "Vaisselle suffisante",
        Utensils => "Ustensiles",
        Table => "Table",
        Seating => "Sièges",
        Shelves => "Rangements",
        Lighting => "Luminaires",
        CleaningEquipment => "Matériel de ménage adapté",
        Safety => "Sécurité et salubrité",
        Equipment => "Équipements en état",
        PestFree => "Absence de nuisibles",
        LocalDecency => "Règles locales de décence",
        SignedApplicableForm => "Modèle applicable signé",
        Parties => "Identité des parties",
        PremisesAndAmenities => "Description et équipements",
        EffectiveDateAndTerm => "Prise d’effet et durée",
        FinancialTerms => "Conditions financières",
        Communications => "Accès aux communications",
        InformationNotice => "Notice d’information",
        EntryInspectionAndKeys => "État des lieux et clés à l’entrée",
        Insurance => "Assurance du locataire",
        SignedEntryInventory => "Inventaire d’entrée signé",
        ExitInspectionAndKeys => "État des lieux et clés au départ",
        ExitInventory => "Inventaire de sortie",
        FiscalId => "Identifiant fiscal",
        PriorRent => "Loyer précédent",
        Works => "Travaux antérieurs",
        EnergyCosts => "Coûts énergétiques",
        RentControl => "Encadrement des loyers",
        Guarantor => "Caution ou Visale",
        WearGrid => "Grille de vétusté",
        CondominiumExtract => "Extrait de copropriété",
        LettingPermission => "Autorisation ou déclaration de location",
        AsbestosOnRequest => "Amiante disponible sur demande",
        NoticeInformation => "Notice du congé pour vente ou reprise",
        ForwardingAddress => "Adresse de départ",
        DeductionProof => "Justificatifs des retenues",
    }
}

fn checklist(s: &mut Section<'_>, stage: Stage, kind: Lease, extra: &[Evidence]) -> Result<()> {
    checklist_if(s, stage, kind, extra, true)
}

fn checklist_if(
    s: &mut Section<'_>,
    stage: Stage,
    kind: Lease,
    extra: &[Evidence],
    applicable: bool,
) -> Result<()> {
    for item in missing_evidence(stage, kind, Some(extra), &[]).unwrap_or_default() {
        let label = evidence_label(item);
        let value = s.select(&format!("proof_{item:?}"), label, YES_NO)?;
        if applicable
            && value != "yes"
            && (item != Evidence::DeductionProof
                || s.facts
                    .get("deductions")
                    .is_some_and(|v| cents(v).is_ok_and(|amount| amount > 0)))
        {
            s.group.pending += 1;
        }
    }
    Ok(())
}

fn evidence(facts: &Facts, kind: Lease) -> Result<Group> {
    use Evidence::*;
    let mut s = Section::new(facts, "Décence, contrat et pièces remises");
    checklist(&mut s, Stage::BeforeLetting, kind, &[])?;
    checklist(&mut s, Stage::Signing, kind, &[])?;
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
        let label = evidence_label(item);
        if !matches!(
            s.select(
                &format!("proof_{item:?}"),
                label,
                &[
                    ("yes", "Vérifié"),
                    ("no", "Manquant"),
                    ("na", "Non applicable après contrôle")
                ]
            )?,
            "yes" | "na"
        ) {
            s.group.pending += 1;
        }
    }
    Ok(s.group)
}

fn charges(facts: &Facts, lease: &Contract) -> Result<Group> {
    let mut s = Section::new(facts, "Charges et informations périodiques");
    let mode = lease.charge_type.as_str();
    let mode_label = match mode {
        "provisions" => "provisions",
        "flat" => "forfait",
        _ => "à vérifier",
    };
    s.note(format!(
        "Mode de charges {} au {} : {}.",
        if lease.start_on > lease.today {
            "prévu"
        } else {
            "applicable"
        },
        lease.terms_on.format("%d/%m/%Y"),
        mode_label
    ));
    let retained = ["paid", "actual", "statement"]
        .into_iter()
        .any(|key| facts.get(key).is_some_and(|value| !value.is_empty()));
    let ambiguous = lease.charge_period_ambiguous || (mode != "provisions" && retained);
    if lease.unknown_due_mode {
        s.note("Au moins une échéance conserve un mode de charges non renseigné. Vérifiez les conditions de cette période avant toute régularisation.");
    }
    if mode == "flat" {
        s.note("Forfait : aucune régularisation ultérieure pour les périodes au forfait.");
    } else if mode != "provisions" {
        s.note("Mode de charges à vérifier.");
    }
    if mode == "provisions" || ambiguous {
        let paid = s.amount("paid", "Provisions versées sur l’exercice (€)")?;
        let actual = s.amount("actual", "Part récupérable justifiée (€)")?;
        let sent = s.day("statement", "Décompte et répartition envoyés le")?;
        if lease.start_on > lease.today {
            s.note("Le bail n’a pas débuté. Aucun solde ni délai calculé avant l’entrée ; vérifiez les déclarations avant de les utiliser.");
        } else if ambiguous {
            // Neither the editable current contract nor merely knowing its
            // previous terms establishes an individually unknown due mode.
            // Migration 0006 deliberately leaves legacy snapshots unknown.
            s.note("Vérifiez quelles périodes relèvent des provisions et les déclarations conservées. Aucun solde ni délai calculé sans exercice identifié. Les périodes au forfait ne doivent pas être intégrées à une régularisation des provisions.");
        } else if let (Some(paid_cents), Some(cost), Some(day)) = (paid, actual, sent) {
            let statement = Charges::Provisions { paid_cents }
                .annual_statement(cost, day)
                .ok_or(AppError::Invalid("Date hors limites."))?;
            let balance = statement.balance_cents;
            s.note(format!(
                "{} : {}. Régularisation au plus tôt le {}. Justificatifs disponibles jusqu’au {}.",
                if balance < 0 {
                    "À rembourser"
                } else {
                    "Complément"
                },
                crate::receipt::money(balance.abs() as i64),
                statement.earliest_adjustment.format("%d/%m/%Y"),
                statement.evidence_until.format("%d/%m/%Y")
            ));
        } else {
            s.note(
                "Régularisation annuelle à préparer : justifiez les provisions et la répartition.",
            );
        }
    }
    let remote = s.select(
        "remote",
        "Individualisation télérelevable du chauffage, du froid ou de l’eau chaude",
        YES_NO,
    )?;
    let shared = s.select("water", "Contrat d’eau collectif", YES_NO)?;
    if remote.is_empty() || shared.is_empty() {
        s.note("Vérifiez les obligations d’information sur les consommations.");
    }
    for disclosure in disclosures(remote == "yes", shared == "yes") {
        s.note(match disclosure {
            Disclosure::MonthlyConsumption => "Transmettre les consommations chaque mois.",
            Disclosure::AnnualWaterBillAndQuality => {
                "Transmettre la facture et la qualité de l’eau chaque année."
            }
        });
    }
    Ok(s.group)
}

fn works(facts: &Facts) -> Result<Group> {
    let mut s = Section::new(facts, "Travaux, accès et tranquillité");
    let repair = match s.select(
        "repair",
        "Nature de la réparation",
        &[
            ("none", "Aucun travail concerné"),
            ("major", "Grosse réparation"),
            ("wear", "Vétusté"),
            ("force", "Force majeure"),
            ("tenant", "Entretien locatif"),
        ],
    )? {
        "major" => Some(Repair::Major),
        "wear" => Some(Repair::Wear),
        "force" => Some(Repair::ForceMajeure),
        "tenant" => Some(Repair::TenantMaintenance),
        _ => None,
    };
    if let Some(r) = repair {
        s.note(if r.landlord_responsible() {
            "Réparation à la charge du bailleur."
        } else {
            "Entretien locatif : vérifiez les exceptions."
        });
    }
    let days = s
        .number("days", "Durée des travaux concernés (jours)")?
        .unwrap_or(0);
    let notified = s.select("notified", "Information préalable du locataire", YES_NO)?;
    let access = s.select("access", "Accord pour entrer", YES_NO)?;
    let trouble = s.select("trouble", "Troubles de voisinage signalés", YES_NO)?;
    for action in actions(days, notified == "yes", access == "yes", trouble == "yes") {
        s.note(match action {
            Action::NotifyBeforeWorks => "Informer le locataire avant les travaux.",
            Action::ObtainAccessAgreement => "Ne pas entrer sans accord du locataire.",
            Action::ReviewRentReduction => {
                "Plus de 21 jours : vérifier la réduction proportionnelle du loyer."
            }
            Action::NotifyTenantOfDisturbance => {
                "Informer le locataire des troubles et conserver la preuve."
            }
        });
    }
    Ok(s.group)
}

fn departure(facts: &Facts, kind: Lease, lease: &Contract) -> Result<Group> {
    let mut s = Section::new(facts, "Congé, départ et restitution du dépôt");
    let notice = s.select("notice", "Congé du bailleur pour vente ou reprise", YES_NO)?;
    let leaving = s.select("leaving", "Départ en cours ou réalisé", YES_NO)?;
    let legacy = date(facts.get("keys").map_or("", String::as_str))?;
    if let Some(keys) = lease.keys_returned_on {
        s.note(format!("Remise des clés enregistrée dans le bail : {}. Modifiez le bail pour corriger cette date.", keys.format("%d/%m/%Y")));
    }
    if let Some(old) = legacy.filter(|old| Some(*old) != lease.keys_returned_on) {
        s.priority(format!("Ancienne date de remise dans un contrôle : {}. Rapprochez-la de la date effective du bail ; aucun délai calculé tant que les dates ne concordent pas.", old.format("%d/%m/%Y")));
        if lease.keys_returned_on.is_some() {
            s.select(
                "keys_resolution",
                "Rapprocher l’ancienne date",
                &[("use_lease", "Après vérification, conserver la date du bail")],
            )?;
        }
    }
    s.select("same", "États des lieux conformes", YES_NO)?;
    s.amount("received", "Dépôt réellement reçu (€)")?;
    let deductions = s.amount("deductions", "Retenues (€), zéro si aucune")?;
    let state = s.select(
        "deposit_state",
        "Restitution du solde du dépôt",
        &[
            ("pending", "Solde intégral restant dû, vérifié"),
            ("returned", "Solde intégral restitué, vérifié"),
            ("none_due", "Aucun solde à restituer, vérifié"),
        ],
    )?;
    s.day(
        "deposit_returned_on",
        "Date réelle de restitution intégrale",
    )?;
    s.amount("deposit_returned_amount", "Montant réellement restitué (€)")?;
    s.input(
        "deposit_reference",
        "Référence ou justificatif de la restitution",
        "text",
        &[],
    )?;
    let correction = s.input(
        "deposit_correction_reason",
        "Motif si vous corrigez une restitution déjà enregistrée",
        "text",
        &[],
    )?;
    if !correction.is_empty() {
        s.note(format!(
            "Motif de la dernière correction : {correction}. Le contrôle précédent reste conservé."
        ));
    }
    // A new correction must carry its own reason, not silently replay an old one.
    if let Some(field) = s.group.fields.last_mut() {
        field.value.clear();
    }
    checklist_if(
        &mut s,
        Stage::LandlordSaleOrOccupationNotice,
        kind,
        &[],
        notice == "yes",
    )?;
    let departing = leaving == "yes"
        || lease.keys_returned_on.is_some()
        || legacy.is_some()
        || deductions.is_some();
    checklist_if(
        &mut s,
        Stage::Departure,
        kind,
        &[Evidence::DeductionProof],
        departing,
    )?;
    let follow_up = deposit_follow_up(
        facts,
        lease.keys_returned_on,
        lease.start_on,
        lease.today,
        false,
    );
    if departing {
        let basis = deposit_basis(facts, lease.keys_returned_on, lease.today)?;
        if state == "none_due" && lease.keys_returned_on.is_some() && follow_up.is_none() {
            s.note("Aucun solde à restituer, confirmé.");
        } else if let Some((deadline, balance)) = basis {
            s.note(format!(
                "Solde calculé d’après les déclarations : {}.",
                crate::receipt::money(balance as i64)
            ));
            if balance == 0 {
                s.note("Aucun solde à restituer d’après ces déclarations ; confirmez le statut après vérification.");
            } else if current_deposit_confirmation(facts, lease.keys_returned_on)
                && state == "returned"
                && repayment_verified(
                    facts,
                    lease.keys_returned_on,
                    lease.start_on,
                    lease.today,
                    balance,
                )?
            {
                s.note(format!(
                    "Restitution intégrale déclarée effectuée le {} : {} · Justificatif : {}. Aucun rappel de remboursement.",
                    date(facts.get("deposit_returned_on").map_or("", String::as_str))?.map(|day| day.format("%d/%m/%Y").to_string()).unwrap_or_default(),
                    crate::receipt::money(balance as i64),
                    facts.get("deposit_reference").map_or("", String::as_str),
                ));
            } else if current_deposit_confirmation(facts, lease.keys_returned_on)
                && state == "pending"
            {
                s.priority(format!(
                    "Solde déclaré restant dû. Date limite ordinaire : {}. {}",
                    deadline.format("%d/%m/%Y"),
                    if lease.today > deadline {
                        "Délai écoulé."
                    } else {
                        ""
                    }
                ));
                s.group.reopened = true;
            } else {
                s.note("Confirmez un solde effectivement restant dû ou une restitution réellement effectuée pour activer le suivi.");
            }
        } else {
            if let Some(balance) = reported_deposit_balance(facts)? {
                s.note(format!(
                    "Solde du dépôt déclaré : {}.",
                    crate::receipt::money(balance as i64)
                ));
            }
            s.note("Solde ou délai à vérifier : date effective dans le bail, comparaison des états des lieux, montant reçu, retenues et justificatifs.");
        }
    }
    if matches!(follow_up, Some(DepositFollowUp::Verify { .. })) {
        s.note("Vérifiez la situation du dépôt et confirmez son statut. Aucun montant ni délai ne sont présumés.");
        s.group.reopened = true;
    }
    // A changed core date invalidates previous confirmation; require the operator
    // to choose again instead of silently resubmitting an old outstanding status.
    if !state.is_empty() && !current_deposit_confirmation(facts, lease.keys_returned_on) {
        for field in &mut s.group.fields {
            if field.name == "deposit_state" {
                field.value.clear();
            }
        }
        s.note("Le suivi doit être confirmé à nouveau après modification de la date de remise des clés.");
    }
    Ok(s.group)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{example_contract, pending_deposit_facts};
    use super::*;

    #[test]
    fn manual_regime_review_preserves_deposit_declarations_without_ordinary_calculation() {
        let mut lease = example_contract("other");
        lease.deposit_cents = Some(180_000);
        let facts = Facts::from([
            ("received".into(), "900".into()),
            ("deposit_state".into(), "returned".into()),
            ("deposit_returned_amount".into(), "900".into()),
            ("deposit_returned_on".into(), "2026-12-10".into()),
            ("deposit_reference".into(), "Fictional <transfer>".into()),
        ]);
        let html = build(lease, &facts).unwrap().render().unwrap();
        for expected in [
            "Vérification manuelle nécessaire",
            "Dépôt contractuel déclaré : 1800,00 €",
            "Montant reçu déclaré précédemment : 900,00 €",
            "Le dépôt contractuel et le montant réellement reçu déclaré diffèrent",
            "Montant de restitution déclaré précédemment : 900,00 €",
            "Date de restitution déclarée précédemment : 10/12/2026",
            "Fictional ",
        ] {
            assert!(html.contains(expected), "{expected}");
        }
        for absent in [
            "Dépôt excessif",
            "Date limite ordinaire",
            "Fictional <transfer>",
        ] {
            assert!(!html.contains(absent), "{absent}");
        }
    }

    #[test]
    fn deposit_review_does_not_infer_a_cap_from_current_rent() {
        let mut lease = example_contract("empty");
        lease.rent_cents = Some(85_000);
        let html = build(lease, &Facts::new()).unwrap().render().unwrap();
        assert!(html.contains("Loyer hors charges d’origine déclaré pour le dépôt : 900,00 €"));
        assert!(!html.contains("Dépôt excessif"));
        let mut lease = example_contract("furnished");
        lease.rent_cents = Some(110_000);
        lease.deposit_basis_kind = Some("empty".into());
        lease.deposit_cents = Some(90_001);
        let html = build(lease, &Facts::new()).unwrap().render().unwrap();
        assert!(html.contains("Dépôt excessif"));
        let mut lease = example_contract("empty");
        lease.deposit_basis_rent_cents = None;
        lease.deposit_basis_kind = None;
        lease.deposit_basis_advance_months = None;
        lease.rent_cents = Some(85_000);
        let html = build(lease, &Facts::new()).unwrap().render().unwrap();
        assert!(html.contains("Conditions d’origine du dépôt ou montant à vérifier"));
        assert!(!html.contains("Dépôt excessif"));
    }

    #[test]
    fn deposit_review_distinguishes_an_upper_bound_from_a_verified_frequency() {
        for (kind, cap) in [("empty", 50_101), ("furnished", 100_202)] {
            for (original, current, amount, excess) in [
                (None, None, cap, false),
                (None, Some(2), cap, false),
                (None, Some(2), cap + 1, true),
                (Some(3), Some(2), cap, true),
            ] {
                let mut lease = example_contract(kind);
                lease.rent_cents = Some(40_000); // A later rent is not the basis.
                lease.deposit_basis_rent_cents = Some(50_101);
                lease.deposit_basis_advance_months = original;
                lease.advance_months = current;
                lease.deposit_cents = Some(amount);
                let html = build(lease, &Facts::new()).unwrap().render().unwrap();
                assert_eq!(
                    html.contains("Régime ou périodicité d’origine à vérifier pour confirmer le plafond du dépôt."),
                    original.is_none()
                );
                assert_eq!(
                    html.contains("Périodicité de paiement à vérifier."),
                    current.is_none()
                );
                assert_eq!(html.contains("Dépôt excessif"), excess);
            }
        }
    }

    #[test]
    fn historical_lessor_declaration_is_independent_of_current_property_ownership() {
        for (ownership, display) in [("personal", "En propre"), ("sci", "SCI")] {
            for (declaration, months) in [("", None), ("family", Some(36)), ("company", Some(72))] {
                let mut lease = example_contract("empty");
                lease.property_ownership = ownership.into();
                let facts = if declaration.is_empty() {
                    Facts::new()
                } else {
                    Facts::from([("lessor".into(), declaration.into())])
                };
                let review = build(lease, &facts).unwrap();
                let contract = &review.groups[0];
                assert_eq!(
                    contract
                        .fields
                        .iter()
                        .find(|field| field.name == "lessor")
                        .unwrap()
                        .value,
                    declaration
                );
                match months {
                    None => {
                        assert!(
                            contract
                                .notes
                                .iter()
                                .any(|note| note.contains("Précisez le type de bailleur"))
                        );
                        assert!(
                            !contract
                                .notes
                                .iter()
                                .any(|note| note.contains("Durée minimale ordinaire"))
                        );
                    }
                    Some(months) => assert!(contract.notes.iter().any(|note| {
                        note.contains(&format!("Durée minimale ordinaire : {months} mois"))
                    })),
                }
                let html = review.render().unwrap();
                assert!(html.contains(&format!(
                    "<dt>Détention actuelle du bien</dt><dd>{display}</dd>"
                )));
                assert!(html.contains("La détention actuelle du bien ne permet pas de déduire le régime à la signature."));
            }
        }
    }

    #[test]
    fn advisory_review_uses_explicit_facts_and_escapes_the_reference() {
        let data = Facts::from_iter(
            [
                ("reference", "<fiction>"),
                ("area", "9"),
                ("height", "220"),
                ("lessor", "family"),
                ("term", "12"),
                ("built", "1949"),
                ("dpe_issued", "2026-01-01"),
                ("dpe_until", "2027-01-01"),
                ("gas", "no"),
                ("electric", "yes"),
                ("electric_on", "2026-01-01"),
                ("risks", "no"),
                ("noise", "no"),
                ("paid", "500"),
                ("actual", "500.01"),
                ("statement", "2028-01-31"),
                ("water", "yes"),
                ("remote", "yes"),
                ("days", "22"),
                ("repair", "major"),
                ("trouble", "yes"),
                ("notice", "yes"),
                ("keys", "2026-11-30"),
                ("same", "no"),
                ("received", "900"),
                ("deductions", "10"),
                ("proof_DeductionProof", "yes"),
            ]
            .map(|(key, value)| (key.to_string(), value.to_string())),
        );
        let html = build(example_contract("empty"), &data)
            .unwrap()
            .render()
            .unwrap();
        for message in [
            "Durée courte",
            "Complément : 0,01 €",
            "29/02/2028",
            "Ne pas entrer",
            "Plus de 21 jours",
            "des troubles",
            "890,00 €",
            "Notice du congé",
        ] {
            assert!(html.contains(message), "{message}");
        }
        for absent in [
            "<fiction>",
            "Dimensions insuffisantes",
            "rapport remis manquant",
            "Inventaire d’entrée signé",
            "Éligibilité énergétique à vérifier",
        ] {
            assert!(!html.contains(absent), "{absent}");
        }
    }

    #[test]
    fn review_surfaces_only_verified_deadlines_and_repayment_evidence() {
        let mut facts = pending_deposit_facts();
        let rendered = |facts: &Facts, keys| {
            let mut lease = example_contract("empty");
            lease.keys_returned_on = keys;
            build(lease, facts).unwrap().render().unwrap()
        };
        let keys = date("2026-11-30").unwrap();
        let html = rendered(&facts, keys);
        assert!(html.contains("Solde déclaré restant dû"));
        assert!(html.contains("30/12/2026"));
        assert!(html.contains("Délai écoulé."));
        facts.insert("same".into(), "no".into());
        let html = rendered(&facts, keys);
        assert!(html.contains("30/01/2027"));
        assert!(!html.contains("Délai écoulé."));
        facts.insert("keys".into(), "2026-11-29".into());
        let html = rendered(&facts, keys);
        assert!(html.contains("Ancienne date de remise dans un contrôle"));
        assert!(html.contains("name=\"keys_resolution\""));
        assert!(!html.contains("30/01/2027"));
        facts.remove("keys");
        let html = rendered(&facts, date("2026-11-29").unwrap());
        assert!(html.contains("doit être confirmé à nouveau"));
        assert!(!html.contains("Solde déclaré restant dû"));
        facts.insert("deposit_state".into(), "returned".into());
        facts.insert("deposit_returned_on".into(), "2026-12-10".into());
        facts.insert("deposit_returned_amount".into(), "100".into());
        facts.insert("deposit_reference".into(), "<virement fictif>".into());
        facts.insert(
            "deposit_correction_reason".into(),
            "Correction vérifiée".into(),
        );
        let html = rendered(&facts, keys);
        assert!(html.contains("Restitution intégrale déclarée effectuée le 10/12/2026"));
        assert!(html.contains("Correction vérifiée"));
        assert!(!html.contains("<virement fictif>"));
        assert!(!html.contains("Solde déclaré restant dû"));
        facts.insert("received".into(), "0".into());
        let html = rendered(&facts, keys);
        assert!(html.contains("Aucun solde à restituer"));
        assert!(!html.contains("Solde déclaré restant dû"));
    }

    #[test]
    fn charge_review_preserves_declarations_without_inventing_a_mixed_period_balance() {
        let facts = Facts::from_iter(
            [
                ("paid", "100"),
                ("actual", "99.99"),
                ("statement", "2026-01-31"),
            ]
            .map(|(k, v)| (k.into(), v.into())),
        );
        let mut lease = example_contract("furnished");
        let ordinary = charges(&facts, &lease).unwrap();
        assert!(
            ordinary
                .notes
                .iter()
                .any(|note| note.contains("À rembourser : 0,01 €"))
        );
        for mode in ["flat", "provisions"] {
            lease.charge_type = mode.into();
            lease.charge_period_ambiguous = true;
            let group = charges(&facts, &lease).unwrap();
            assert!(
                group
                    .notes
                    .iter()
                    .any(|note| note.contains("Aucun solde ni délai calculé"))
            );
            assert!(
                !group
                    .notes
                    .iter()
                    .any(|note| note.contains("À rembourser") || note.contains("Complément"))
            );
            for (key, value) in &facts {
                assert!(
                    group
                        .fields
                        .iter()
                        .any(|field| field.name == *key && field.value == *value)
                );
            }
        }
        lease.charge_period_ambiguous = false;
        lease.charge_type = "provisions".into();
        lease.start_on = lease.today.succ_opt().unwrap();
        let planned = charges(&facts, &lease).unwrap();
        assert!(
            planned
                .notes
                .iter()
                .any(|note| note.contains("Le bail n’a pas débuté"))
        );
        assert!(
            !planned
                .notes
                .iter()
                .any(|note| note.contains("À rembourser") || note.contains("Complément"))
        );
        lease.start_on = lease.today;
        lease.charge_type = "flat".into();
        assert!(
            charges(&facts, &lease)
                .unwrap()
                .fields
                .iter()
                .any(|field| field.name == "paid")
        );
        assert!(
            !charges(&Facts::new(), &lease)
                .unwrap()
                .fields
                .iter()
                .any(|field| field.name == "paid")
        );
    }

    #[test]
    fn incomplete_or_exceptional_contracts_never_report_eligibility() {
        let empty = Facts::new();
        let mut lease = example_contract("furnished");
        lease.advance_months = None;
        lease.signed_on = None;
        lease.energy_class = None;
        lease.charge_type = "flat".into();
        let html = build(lease, &empty).unwrap().render().unwrap();
        for message in [
            "Inventaire d’entrée signé",
            "Périodicité",
            "Date de contrôle manquante",
            "aucune régularisation",
            "Literie",
        ] {
            assert!(html.contains(message));
        }
        let other = build(example_contract("other"), &empty)
            .unwrap()
            .render()
            .unwrap();
        assert!(other.contains("Vérification manuelle"));
        assert!(!other.contains("Enregistrer le contrôle"));
        for (key, value) in [
            ("keys", "2026-02-31"),
            ("area", "-1"),
            ("gas", "fake"),
            ("days", "-1"),
            ("built", "10000"),
        ] {
            let facts = Facts::from([(key.into(), value.into())]);
            assert!(build(example_contract("empty"), &facts).is_err());
        }
    }
}
