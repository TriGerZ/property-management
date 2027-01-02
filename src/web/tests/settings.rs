use super::super::{
    AppError,
    properties::{Property, PropertyForm},
    property, settings,
    settings::Profile,
    validation::{required, valid_rooms, valid_row_version, valid_surface},
};
use super::{closed_pool, example_page};
use askama::Template;
use axum::{Form, extract::State};

#[test]
fn required_fields_trim_and_count_unicode_characters() {
    assert_eq!(required("  Éloïse  ").unwrap(), "Éloïse");
    assert!(required(" \n\t ").is_err());
    assert!(required(&"é".repeat(200)).is_ok());
    assert!(required(&"é".repeat(201)).is_err());
}

#[test]
fn new_property_requires_landlord_setup_and_user_text_is_escaped() {
    let mut page = example_page();
    page.section = "properties/new".into();
    page.profile.name.clear();
    let html = page.render().unwrap();
    assert!(html.contains("Configurer le bailleur"));
    assert!(!html.contains("action=\"/properties\""));
    page.profile.name = "Example landlord".into();
    assert!(page.render().unwrap().contains("action=\"/properties\""));
    page.section = "properties".into();
    page.properties[0].label = "<script>alert(1)</script>".into();
    let html = page.render().unwrap();
    assert!(html.contains("&#60;script&#62;alert(1)&#60;/script&#62;"));
    assert!(!html.contains("<script>alert(1)</script>"));
}

#[test]
fn owner_editor_versions_are_canonical_and_rendered() {
    assert!(valid_row_version("2"));
    assert!(valid_row_version("4294967295"));
    for value in ["", "new", "0", "02", "+2", "2x", "4294967296", " 2"] {
        assert!(!valid_row_version(value));
    }
    let mut page = example_page();
    page.section = "settings".into();
    page.profile = Profile::default();
    assert!(
        page.render()
            .unwrap()
            .contains("name=\"profile_version\" value=\"new\"")
    );
    page.profile.profile_version = "123".into();
    assert!(
        page.render()
            .unwrap()
            .contains("name=\"profile_version\" value=\"123\"")
    );
    page.section = "edit".into();
    page.property = Property {
        id: 8,
        property_version: "456".into(),
        ..Property::default()
    };
    assert!(
        page.render()
            .unwrap()
            .contains("name=\"property_version\" value=\"456\"")
    );
}

#[tokio::test]
async fn invalid_profile_and_property_landlord_fail_before_database_access() {
    let pool = closed_pool().await;
    assert!(matches!(
        settings(State(pool.clone()), Form(Profile::default())).await,
        Err(AppError::Invalid(_))
    ));
    let property_form = || PropertyForm {
        id: 0,
        property_version: String::new(),
        label: "Example property".into(),
        address: "Example address".into(),
        kind: "Apartment".into(),
        surface: "40".into(),
        rooms: "2".into(),
        ownership: "sci".into(),
        use_profile: Some(false),
        landlord_name: Some("Example company".into()),
        landlord_address: Some("Example company address".into()),
        confirm_duplicate: None,
    };
    for form in [
        PropertyForm {
            landlord_address: None,
            ..property_form()
        },
        PropertyForm {
            ownership: "unknown".into(),
            ..property_form()
        },
        PropertyForm {
            surface: "-1".into(),
            ..property_form()
        },
        PropertyForm {
            rooms: "0".into(),
            ..property_form()
        },
        PropertyForm {
            landlord_address: Some("A".repeat(201)),
            ..property_form()
        },
    ] {
        assert!(matches!(
            property(State(pool.clone()), Form(form)).await,
            Err(AppError::Invalid(_))
        ));
    }
    assert!(matches!(
        settings(
            State(pool),
            Form(Profile {
                name: "Example landlord".into(),
                receipt_city: "é".repeat(101),
                ..Profile::default()
            })
        )
        .await,
        Err(AppError::Invalid(_))
    ));
}

#[test]
fn optional_property_measurements_accept_exact_bounds_and_reject_invalid_values() {
    for (value, expected) in [
        ("", ""),
        ("35,25", "35.25"),
        ("0.01", "0.01"),
        ("9999999.99", "9999999.99"),
    ] {
        assert_eq!(valid_surface(value).unwrap(), expected);
    }
    for value in ["-1", "0", "0.001", "10000000", "abc", "1e2"] {
        assert!(valid_surface(value).is_err(), "{value}");
    }
    for value in ["", "1", "2147483647"] {
        assert_eq!(valid_rooms(value).unwrap(), value);
    }
    for value in ["0", "-2", "1.5", "2147483648", "abc"] {
        assert!(valid_rooms(value).is_err(), "{value}");
    }
}
