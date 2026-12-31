//! Server-side lease checks and operator reviews. No automatic ledger changes.
use super::{
    AppError, Form, Html, LeaseForm as Wizard, Path, PgPool, Redirect, Result, State, Template,
    cents, lock_due,
};
use chrono::NaiveDate;
use property_management::obligations::*;
use serde::Deserialize;
use std::collections::BTreeMap;

fn regime(kind: &str, shared: bool) -> Option<Lease> {
    match (kind, shared) {
        ("empty", false) => Some(Lease::Unfurnished),
        ("empty", true) => Some(Lease::UnfurnishedColocation),
        ("furnished", _) => Some(Lease::Furnished),
        _ => None,
    }
}

fn date(value: &str) -> Result<Option<NaiveDate>> {
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse()
        .map(Some)
        .map_err(|_| AppError::Invalid("Date invalide."))
}

pub(super) struct Terms {
    pub shared: bool,
    pub advance: Option<i16>,
    pub signed: Option<NaiveDate>,
    pub label: Option<String>,
}

impl Terms {
    pub fn parse(f: &Wizard) -> Result<Self> {
        let shared = match f.qualifying_share.as_str() {
            "" => false,
            "yes" if f.kind == "empty" => true,
            _ => return Err(AppError::Invalid("Vérifiez le régime de colocation nue.")),
        };
        let advance = match f.advance_months.as_str() {
            "" => None,
            "1" | "2" | "3" => f.advance_months.parse().ok(),
            _ => return Err(AppError::Invalid("Périodicité invalide.")),
        };
        let signed = date(&f.signed_on)?;
        let label = match f.energy_class.as_bytes() {
            [] => None,
            [b'A'..=b'G'] if signed.is_some() => Some(f.energy_class.clone()),
            _ => {
                return Err(AppError::Invalid(
                    "Précisez la date de signature et une classe DPE de A à G.",
                ));
            }
        };
        Ok(Self {
            shared,
            advance,
            signed,
            label,
        })
    }

    pub fn financial(&self, kind: &str, mode: &str, base: i64, deposit: i64) -> Result<()> {
        let Some(lease) = regime(kind, self.shared) else {
            return Ok(());
        };
        if mode == "flat" && !lease.allows_flat_charges() {
            return Err(AppError::Invalid(
                "Forfait interdit en location nue hors colocation éligible. Choisissez les provisions.",
            ));
        }
        // Even when the frequency is unknown the ordinary monthly cap is an upper bound.
        let cap = lease.deposit_cap(base as u64, self.advance.unwrap_or(1) as u8);
        if cap.is_some_and(|max| deposit as u64 > max) {
            return Err(AppError::Invalid(
                "Dépôt excessif hors charges : un mois en location nue, deux en meublé, aucun si paiement trimestriel à l’avance.",
            ));
        }
        Ok(())
    }

    pub fn energy(&self, kind: &str) -> Result<()> {
        if regime(kind, self.shared).is_some()
            && let Some(day) = self.signed
            && energy_class(day, self.label.as_deref().and_then(|v| v.chars().next()))
                == Review::Required
        {
            return Err(AppError::Invalid(
                "Classe DPE incompatible avec une nouvelle location à cette date en métropole.",
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub struct Request {
    requested_on: NaiveDate,
    consent: String,
    delivered_on: String,
    channel: String,
    signed: Option<String>,
}

pub async fn request(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<Request>,
) -> Result<Redirect> {
    let agreed = match f.consent.as_str() {
        "yes" => true,
        "no" => false,
        _ => return Err(AppError::Invalid("Accord invalide.")),
    };
    let delivered = date(&f.delivered_on)?;
    let channel = match (delivered, f.channel.as_str()) {
        (None, "") => None,
        (Some(_), "paper") => Some("paper"),
        (Some(_), "email") if receipt_request(true, Some(agreed)) == Delivery::FreePaperOrEmail => {
            Some("email")
        }
        _ => {
            return Err(AppError::Invalid(
                "Vérifiez la date, le canal et l’accord explicite pour le courriel.",
            ));
        }
    };
    let mut tx = pool.begin().await?;
    let issued = lock_due(&mut tx, id).await?;
    let (today, issued_on): (NaiveDate, Option<NaiveDate>) =
        sqlx::query_as("SELECT current_date,(SELECT issued_on FROM receipts WHERE due_id=$1)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if f.requested_on > today
        || delivered.is_some_and(|day| {
            !issued
                || day > today
                || day < f.requested_on
                || Some(day) < issued_on
                || f.signed.as_deref() != Some("yes")
        })
    {
        return Err(AppError::Invalid(
            "Vérifiez les dates de demande, de génération et de remise de la quittance signée.",
        ));
    }
    sqlx::query("INSERT INTO receipt_requests(due_id,requested_on,email_agreed,delivered_on,channel)
        VALUES($1,$2,$3,$4,$5) ON CONFLICT(due_id) DO UPDATE SET requested_on=$2,email_agreed=$3,delivered_on=$4,channel=$5
        WHERE receipt_requests.delivered_on IS NULL RETURNING due_id")
        .bind(id).bind(f.requested_on).bind(agreed).bind(delivered).bind(channel)
        .fetch_optional(&mut *tx).await?.ok_or(AppError::Invalid("Remise déjà enregistrée."))?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{id}#delivery")))
}

type Facts = BTreeMap<String, String>;

#[derive(sqlx::FromRow)]
struct Contract {
    id: i64,
    property_id: i64,
    tenant_name: String,
    property_label: String,
    property_ownership: String,
    kind: String,
    charge_type: String,
    rent_cents: i64,
    deposit_cents: Option<i64>,
    qualifying_share: bool,
    advance_months: Option<i16>,
    signed_on: Option<NaiveDate>,
    energy_class: Option<String>,
    revision: i64,
    today: NaiveDate,
}

async fn contract(db: &mut sqlx::PgConnection, id: i64) -> Result<Contract> {
    Ok(sqlx::query_as("SELECT l.id,l.property_id,l.tenant_name,p.label property_label,p.ownership property_ownership,coalesce(l.kind,'') kind,coalesce(charge_type,'') charge_type,rent_cents,deposit_cents,qualifying_share,advance_months,signed_on,energy_class,
    coalesce((SELECT max(id) FROM lease_reviews WHERE lease_id=$1),0) revision,current_date today FROM leases l JOIN properties p ON p.id=l.property_id WHERE l.id=$1")
        .bind(id).fetch_one(db).await?)
}

pub async fn review(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Html<String>> {
    let mut db = pool.acquire().await?;
    let lease = contract(&mut db, id).await?;
    let mut facts: Facts = sqlx::query_as::<_, (String, String)>(
        "SELECT key,value FROM lease_reviews, jsonb_each_text(facts) WHERE id=$1",
    )
    .bind(lease.revision)
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect();
    // Direct ownership identifies an individual lessor. SCI family status and
    // all actual evidence/delivery facts still require explicit declaration.
    if lease.revision == 0 && lease.property_ownership == "personal" {
        facts.entry("lessor".into()).or_insert_with(|| "family".into());
    }
    Ok(Html(build(lease, &facts)?.render()?))
}

pub async fn save(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(mut facts): Form<Facts>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM leases WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let lease = contract(&mut tx, id).await?;
    if facts.remove("revision").as_deref() != Some(&lease.revision.to_string()) {
        return Err(AppError::Invalid(
            "Contrôle modifié entre-temps. Rechargez la page.",
        ));
    }
    normalize_conditions(&mut facts);
    let page = build(lease, &facts)?;
    let fields = page.groups.iter().flat_map(|group| &group.fields);
    if facts
        .keys()
        .any(|key| !fields.clone().any(|field| field.name == *key))
    {
        return Err(AppError::Invalid("Champ de contrôle invalide."));
    }
    let (keys, values): (Vec<_>, Vec<_>) = facts.into_iter().unzip();
    sqlx::query(
        "INSERT INTO lease_reviews(lease_id,facts) VALUES($1,jsonb_object($2::text[],$3::text[]))",
    )
    .bind(id)
    .bind(keys)
    .bind(values)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/leases/{id}/review")))
}

// Discard only answers made inapplicable by an explicit new declaration.
// Earlier review revisions remain immutable; unknown applicability is not proof.
fn normalize_conditions(facts: &mut Facts) {
    if facts.get("notice").is_none_or(|v| v != "yes") {
        facts.remove("proof_NoticeInformation");
    }
    if facts
        .get("deductions")
        .is_none_or(|v| v.is_empty() || cents(v).ok() == Some(0))
    {
        facts.remove("proof_DeductionProof");
    }
    if facts.get("leaving").is_none_or(|v| v != "yes")
        && ["keys", "deductions"]
            .iter()
            .all(|key| facts.get(*key).is_none_or(String::is_empty))
    {
        for key in [
            "proof_ExitInspectionAndKeys",
            "proof_ExitInventory",
            "proof_ForwardingAddress",
        ] {
            facts.remove(key);
        }
    }
    for name in ["gas", "electric", "risks", "noise"] {
        if facts.get(name).is_some_and(|v| v == "no") {
            facts.remove(&format!("{name}_on"));
            facts.remove(&format!("{name}_issued"));
            facts.remove(&format!("{name}_until"));
        }
    }
    if facts
        .get("built")
        .and_then(|v| v.parse::<u32>().ok())
        .is_some_and(|year| (1949..=9999).contains(&year))
    {
        facts.remove("lead_issued");
        facts.remove("lead_until");
    }
    if facts.get("repair").is_some_and(|v| v == "none") {
        for name in ["days", "notified", "access"] {
            facts.remove(name);
        }
    }
    if facts.get("renewal").is_none_or(String::is_empty) {
        facts.remove("grade");
    }
}

#[derive(Template)]
#[template(path = "review.html")]
struct ReviewPage {
    lease: Contract,
    groups: Vec<Group>,
}

#[derive(Default)]
struct Group {
    title: &'static str,
    fields: Vec<Field>,
    notes: Vec<String>,
    priority: Vec<String>,
    pending: usize,
}

impl Group {
    fn attention_count(&self) -> usize {
        self.notes.len() + self.pending + self.priority.len()
    }
}

impl ReviewPage {
    fn has_priority(&self) -> bool {
        self.groups.iter().any(|group| !group.priority.is_empty())
    }
    fn rent_label(&self) -> String {
        crate::receipt::money(self.lease.rent_cents)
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
struct Field {
    name: String,
    label: String,
    kind: &'static str,
    value: String,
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
            "proof_ExitInspectionAndKeys" | "proof_ExitInventory" | "proof_ForwardingAddress"
            | "keys" | "same" | "deductions" => "leaving",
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

fn build(lease: Contract, facts: &Facts) -> Result<ReviewPage> {
    let Some(kind) = regime(&lease.kind, lease.qualifying_share) else {
        return Ok(ReviewPage {
            lease,
            groups: vec![Group {
                title: "Régime particulier ou inconnu",
                notes: vec![
                    "Vérification manuelle nécessaire. Aucun calcul de droit commun appliqué."
                        .into(),
                ],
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
    if let Some(deposit) = lease.deposit_cents {
        if let Err(AppError::Invalid(message)) =
            terms.financial(&lease.kind, &lease.charge_type, lease.rent_cents, deposit)
        {
            entry.priority(message);
        }
    } else {
        entry.note("Dépôt à vérifier.");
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
        charges(facts, &lease.charge_type)?,
        works(facts)?,
        departure(facts, kind, lease.today)?,
    ];
    let mut proof = Section::new(facts, "Justificatifs");
    proof.input(
        "reference",
        "Référence du dossier conservé hors application",
        "text",
        &[],
    )?;
    groups.push(proof.group);
    Ok(ReviewPage { lease, groups })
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

fn charges(facts: &Facts, mode: &str) -> Result<Group> {
    let mut s = Section::new(facts, "Charges et informations périodiques");
    match mode {
        "provisions" => {
            let paid = s.amount("paid", "Provisions versées sur l’exercice (€)")?;
            let actual = s.amount("actual", "Part récupérable justifiée (€)")?;
            let sent = s.day("statement", "Décompte et répartition envoyés le")?;
            if let (Some(paid_cents), Some(cost), Some(day)) = (paid, actual, sent) {
                let statement = Charges::Provisions { paid_cents }
                    .annual_statement(cost, day)
                    .ok_or(AppError::Invalid("Date hors limites."))?;
                let balance = statement.balance_cents;
                s.note(format!("{} : {}. Régularisation au plus tôt le {}. Justificatifs disponibles jusqu’au {}.",if balance<0{"À rembourser"}else{"Complément"},crate::receipt::money(balance.abs() as i64),statement.earliest_adjustment.format("%d/%m/%Y"),statement.evidence_until.format("%d/%m/%Y")));
            } else {
                s.note("Régularisation annuelle à préparer : justifiez les provisions et la répartition.");
            }
        }
        "flat" => s.note("Forfait : aucune régularisation ultérieure."),
        _ => s.note("Mode de charges à vérifier."),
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

fn departure(facts: &Facts, kind: Lease, today: NaiveDate) -> Result<Group> {
    let mut s = Section::new(facts, "Congé, départ et restitution du dépôt");
    let notice = s.select("notice", "Congé du bailleur pour vente ou reprise", YES_NO)?;
    let leaving = s.select("leaving", "Départ en cours ou réalisé", YES_NO)?;
    let keys = s.day("keys", "Restitution des clés")?;
    let same = match s.select("same", "États des lieux conformes", YES_NO)? {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    };
    let received = s.amount("received", "Dépôt réellement reçu (€)")?;
    let deductions = s.amount("deductions", "Retenues (€), zéro si aucune")?;
    checklist_if(
        &mut s,
        Stage::LandlordSaleOrOccupationNotice,
        kind,
        &[],
        notice == "yes",
    )?;
    let departing = leaving == "yes" || keys.is_some() || deductions.is_some();
    checklist_if(
        &mut s,
        Stage::Departure,
        kind,
        &[Evidence::DeductionProof],
        departing,
    )?;
    if departing {
        if let Some(deadline) = deposit_deadline(keys, same) {
            s.note(format!(
                "Date limite ordinaire de restitution : {}. {}",
                deadline.format("%d/%m/%Y"),
                if today > deadline {
                    "Délai écoulé : vérifiez le remboursement."
                } else {
                    ""
                }
            ));
        } else {
            s.note("Précisez la remise des clés et la comparaison des états des lieux.");
        }
        let proof = facts
            .get("proof_DeductionProof")
            .is_some_and(|v| v == "yes");
        if let Some(balance) = received
            .zip(deductions)
            .and_then(|(a, b)| deposit_balance(a, b, proof))
        {
            s.note(format!(
                "Solde du dépôt à restituer : {}.",
                crate::receipt::money(balance as i64)
            ));
        } else {
            s.note("Solde à vérifier : montant reçu, retenues et justificatifs nécessaires.");
        }
    }
    Ok(s.group)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_contract(kind: &str) -> Contract {
        Contract {
            id: 1,
            property_id: 2,
            tenant_name: "Locataire fictif".into(),
            property_label: "Bien fictif".into(),
            property_ownership: "personal".into(),
            kind: kind.into(),
            charge_type: "provisions".into(),
            rent_cents: 90000,
            deposit_cents: Some(90000),
            qualifying_share: false,
            advance_months: Some(1),
            signed_on: date("2026-10-01").unwrap(),
            energy_class: Some("D".into()),
            revision: 1,
            today: date("2026-12-31").unwrap().unwrap(),
        }
    }

    #[test]
    fn inapplicable_review_answers_are_not_retained_as_current_evidence() {
        let mut facts = Facts::from_iter(
            [
                ("gas", "no"),
                ("gas_on", "2005-01-01"),
                ("gas_issued", "2024-01-01"),
                ("risks", "no"),
                ("risks_until", "2027-01-01"),
                ("electric", ""),
                ("electric_on", "2001-01-01"),
                ("built", "1949"),
                ("lead_issued", "2024-01-01"),
                ("renewal", ""),
                ("grade", "D"),
                ("proof_NoticeInformation", "yes"),
                ("reference", "Dossier fictif"),
            ]
            .map(|(key, value)| (key.to_owned(), value.to_owned())),
        );
        normalize_conditions(&mut facts);
        for name in [
            "gas_on",
            "gas_issued",
            "risks_until",
            "lead_issued",
            "grade",
            "proof_NoticeInformation",
        ] {
            assert!(!facts.contains_key(name), "{name}");
        }
        assert_eq!(facts["electric_on"], "2001-01-01");
        assert_eq!(facts["reference"], "Dossier fictif");
    }

    #[test]
    fn wizard_checks_verified_regime_and_signing_event() {
        let mut f = Wizard {
            kind: "empty".into(),
            signed_on: "2028-01-01".into(),
            energy_class: "F".into(),
            advance_months: "1".into(),
            ..Wizard::default()
        };
        let terms = Terms::parse(&f).unwrap();
        assert!(terms.energy("empty").is_err());
        assert!(terms.financial("empty", "flat", 90000, 0).is_err());
        assert!(
            terms
                .financial("empty", "provisions", 90000, 90001)
                .is_err()
        );
        assert!(terms.financial("furnished", "flat", 90000, 180000).is_ok());
        assert!(terms.financial("furnished", "flat", 90000, 180001).is_err());
        f.qualifying_share = "yes".into();
        f.advance_months = "3".into();
        let shared = Terms::parse(&f).unwrap();
        assert!(shared.financial("empty", "flat", 90000, 0).is_ok());
        assert!(shared.financial("empty", "flat", 90000, 1).is_err());
        f.kind = "furnished".into();
        assert!(Terms::parse(&f).is_err());
        f.qualifying_share.clear();
        f.signed_on.clear();
        assert!(Terms::parse(&f).is_err());
        f.energy_class.clear();
        f.advance_months = "0".into();
        assert!(Terms::parse(&f).is_err());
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
            "30/01/2027",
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
