//! Property editing, duplicate confirmation and property projection.
use super::{
    AppError, Result, bounded_text, required,
    validation::{valid_rooms, valid_row_version, valid_surface},
};
use askama::Template;
use axum::{
    Form,
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::{FromRow, PgPool};

pub(super) const STALE_PROPERTY: &str = "Ce bien a changé ou le formulaire n’est plus valide. Les informations enregistrées sont affichées. Vérifiez-les puis refaites vos modifications.";

#[derive(Default, FromRow)]
pub(super) struct Property {
    pub(super) id: i64,
    pub(super) property_version: String,
    pub(super) label: String,
    pub(super) address: String,
    pub(super) kind: String,
    pub(super) surface: String,
    pub(super) rooms: String,
    pub(super) ownership: String,
    pub(super) occupied: bool,
    pub(super) landlord_name: String,
    pub(super) landlord_address: String,
    pub(super) use_profile: bool,
    pub(super) tenant_name: String,
    pub(super) current_amount: i64,
}
#[derive(Deserialize)]
pub struct PropertyForm {
    pub(super) id: i64,
    #[serde(default)]
    pub(super) property_version: String,
    pub(super) label: String,
    pub(super) address: String,
    pub(super) kind: String,
    pub(super) surface: String,
    pub(super) rooms: String,
    pub(super) ownership: String,
    pub(super) use_profile: Option<bool>,
    pub(super) landlord_name: Option<String>,
    pub(super) landlord_address: Option<String>,
    pub(super) confirm_duplicate: Option<i64>,
}

#[derive(Template)]
#[template(path = "property-confirm.html")]
struct PropertyConfirmation {
    form: PropertyForm,
    matching_id: i64,
}

pub(super) fn property_url(id: i64, section: &str) -> Redirect {
    Redirect::to(&format!("/properties/{id}/{section}"))
}
pub async fn property(State(pool): State<PgPool>, Form(f): Form<PropertyForm>) -> Result<Response> {
    let label = required(&f.label)?;
    let address = required(&f.address)?;
    if f.id < 0 || !matches!(f.ownership.as_str(), "personal" | "sci") {
        return Err(AppError::Invalid("Bien ou détention invalide"));
    }
    let kind = bounded_text(&f.kind, 200)?;
    let surface = valid_surface(&f.surface)?;
    let rooms = valid_rooms(&f.rooms)?;
    let landlord_name = f
        .landlord_name
        .as_deref()
        .map(|name| bounded_text(name, 200))
        .transpose()?;
    let landlord_address = f
        .landlord_address
        .as_deref()
        .map(|address| bounded_text(address, 200))
        .transpose()?;
    if f.ownership == "sci" && f.use_profile != Some(false) {
        return Err(AppError::Invalid(
            "Sélectionnez un bailleur propre au bien et renseignez les coordonnées de la SCI.",
        ));
    }
    if f.use_profile == Some(false) {
        required(f.landlord_name.as_deref().unwrap_or_default())?;
        required(f.landlord_address.as_deref().unwrap_or_default())?;
    }
    if f.id > 0 && !valid_row_version(&f.property_version) {
        return Err(AppError::Invalid(STALE_PROPERTY));
    }
    // Serialize the duplicate check with property edits/creation. An exact
    // normalized name/address match is a warning, not a uniqueness constraint:
    // separate units may share the same street address and display name.
    // The highest matching ID is a confirmation snapshot: subsequent inserts
    // cause a fresh warning rather than letting a repeated submission create
    // another identical property. Unchanged edits need no new confirmation.
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT singleton FROM landlord FOR UPDATE")
        .execute(&mut *tx)
        .await?;
    if f.id > 0 {
        let observed = sqlx::query_scalar::<_, String>(
            "SELECT xmin::text FROM properties WHERE id=$1 FOR UPDATE",
        )
        .bind(f.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Missing)?;
        if observed != f.property_version {
            return Err(AppError::Invalid(STALE_PROPERTY));
        }
    }
    let matching_id = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM properties WHERE id<>$1 AND lower(trim(label))=lower($2)
         AND lower(trim(address))=lower($3)
         AND NOT EXISTS (SELECT 1 FROM properties existing WHERE existing.id=$1
            AND lower(trim(existing.label))=lower($2) AND lower(trim(existing.address))=lower($3))
         ORDER BY id DESC LIMIT 1",
    )
    .bind(f.id)
    .bind(label)
    .bind(address)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(matching_id) = matching_id
        && f.confirm_duplicate != Some(matching_id)
    {
        tx.rollback().await?;
        return Ok((
            StatusCode::CONFLICT,
            Html(
                PropertyConfirmation {
                    form: f,
                    matching_id,
                }
                .render()?,
            ),
        )
            .into_response());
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
        .bind(kind)
        .bind(surface)
        .bind(rooms)
        .bind(f.ownership)
        .bind(f.id)
        .bind(f.use_profile)
        .bind(landlord_name)
        .bind(landlord_address)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(if f.id == 0 {
            AppError::Invalid("Vérifiez le bien et les paramètres du bailleur.")
        } else {
            AppError::Missing
        })?;
    tx.commit().await?;
    Ok(property_url(id, "overview").into_response())
}
