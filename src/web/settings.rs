//! Landlord profile editing and its observed-row guard.
use super::{AppError, Result, bounded_text, required, validation::valid_row_version};
use axum::{Form, extract::State, response::Redirect};
use serde::Deserialize;
use sqlx::{FromRow, PgPool};

pub(super) const STALE_PROFILE: &str = "Les paramètres du bailleur ont changé ou le formulaire n’est plus valide. Les coordonnées enregistrées sont affichées. Vérifiez-les puis refaites vos modifications.";
#[derive(Default, FromRow, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub(super) profile_version: String,
    pub(super) name: String,
    pub(super) address: String,
    pub(super) email: String,
    pub(super) phone: String,
    #[serde(default)]
    pub(super) receipt_city: String,
}
impl Profile {
    pub(super) fn observed_version(&self) -> &str {
        if self.profile_version.is_empty() {
            "new"
        } else {
            &self.profile_version
        }
    }

    pub(super) fn receipt_city_missing(&self) -> bool {
        self.receipt_city.trim().is_empty()
    }
}
pub async fn settings(State(pool): State<PgPool>, Form(f): Form<Profile>) -> Result<Redirect> {
    let name = required(&f.name)?;
    let address = bounded_text(&f.address, 200)?;
    let email = bounded_text(&f.email, 254)?;
    let phone = bounded_text(&f.phone, 200)?;
    let receipt_city = bounded_text(&f.receipt_city, 100)?;
    // The singleton unique key serializes initial inserts; a concurrent winner
    // must not be overwritten. For edits PostgreSQL rechecks the observed xmin
    // predicate after acquiring the existing row lock.
    let statement = if f.profile_version == "new" {
        "INSERT INTO landlord(name,address,email,phone,receipt_city) VALUES($1,$2,$3,$4,$5)
         ON CONFLICT(singleton) DO NOTHING"
    } else if valid_row_version(&f.profile_version) {
        "UPDATE landlord SET name=$1,address=$2,email=$3,phone=$4,receipt_city=$5 WHERE xmin::text=$6"
    } else {
        return Err(AppError::Invalid(STALE_PROFILE));
    };
    let query = sqlx::query(statement)
        .bind(name)
        .bind(address)
        .bind(email)
        .bind(phone)
        .bind(receipt_city);
    let query = if f.profile_version == "new" {
        query
    } else {
        query.bind(&f.profile_version)
    };
    if query.execute(&pool).await?.rows_affected() != 1 {
        return Err(AppError::Invalid(STALE_PROFILE));
    }
    Ok(Redirect::to("/settings?saved"))
}
