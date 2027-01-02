//! Startup environment parsing. Never include a connection value in diagnostics.
use std::{env, error::Error, fmt, net::SocketAddr};

const DEFAULT_BIND_ADDR: &str = "127.0.0.1:8080";

pub(crate) struct Config {
    pub(crate) database_url: String,
    pub(crate) bind: SocketAddr,
}

#[derive(Debug)]
struct NonUnicodeDatabaseUrl;

impl fmt::Display for NonUnicodeDatabaseUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DATABASE_URL must contain Unicode text")
    }
}

impl Error for NonUnicodeDatabaseUrl {}

impl Config {
    pub(crate) fn from_env() -> Result<Self, Box<dyn Error>> {
        Self::from_values(env::var("DATABASE_URL"), env::var("BIND_ADDR"))
    }

    fn from_values(
        database_url: Result<String, env::VarError>,
        bind_addr: Result<String, env::VarError>,
    ) -> Result<Self, Box<dyn Error>> {
        // Discard only the non-Unicode payload, which may contain a password.
        // Preserve the original errors for missing values and malformed addresses.
        let database_url = match database_url {
            Err(env::VarError::NotUnicode(_)) => return Err(Box::new(NonUnicodeDatabaseUrl)),
            value => value?,
        };
        let bind = bind_addr
            .unwrap_or_else(|_| DEFAULT_BIND_ADDR.into())
            .parse()?;
        Ok(Self { database_url, bind })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    const DATABASE: &str = "postgresql://fictional:fictional@127.0.0.1/property_management_test";

    #[test]
    fn missing_or_non_unicode_bind_uses_loopback_default() {
        for bind in [
            env::VarError::NotPresent,
            env::VarError::NotUnicode(OsString::from("fictional input")),
        ] {
            let config = Config::from_values(Ok(DATABASE.into()), Err(bind)).unwrap();
            assert_eq!(config.bind, "127.0.0.1:8080".parse::<SocketAddr>().unwrap());
        }
    }

    #[test]
    fn explicit_socket_address_accepts_container_and_ipv6_bind() {
        for address in [
            "0.0.0.0:8080",
            "127.0.0.1:12345",
            "[::1]:8080",
            "127.0.0.1:0",
        ] {
            let config = Config::from_values(Ok(DATABASE.into()), Ok(address.into())).unwrap();
            assert_eq!(config.bind, address.parse::<SocketAddr>().unwrap());
        }
    }

    #[test]
    fn malformed_present_bind_is_error_not_fallback() {
        for address in ["", "localhost:8080", "127.0.0.1", "127.0.0.1:65536"] {
            let Err(error) = Config::from_values(Ok(DATABASE.into()), Ok(address.into())) else {
                panic!("Expected an invalid socket address");
            };
            assert!(error.is::<std::net::AddrParseError>());
        }
    }

    #[test]
    fn missing_database_configuration_precedes_invalid_bind() {
        let Err(missing) =
            Config::from_values(Err(env::VarError::NotPresent), Ok("bad bind".into()))
        else {
            panic!("Expected a missing database URL");
        };
        assert!(matches!(
            missing.downcast_ref::<env::VarError>(),
            Some(env::VarError::NotPresent)
        ));
        let Err(non_unicode) = Config::from_values(
            Err(env::VarError::NotUnicode(OsString::from("fictional value"))),
            Ok("bad bind".into()),
        ) else {
            panic!("Expected a non-Unicode database URL");
        };
        assert!(non_unicode.is::<NonUnicodeDatabaseUrl>());
    }

    #[test]
    fn configuration_errors_do_not_expose_input_values() {
        // Construct explicit input errors instead of modifying the global environment.
        let secret = "FICTIONAL_PRIVATE_VALUE";
        let Err(db_error) = Config::from_values(
            Err(env::VarError::NotUnicode(OsString::from(secret))),
            Err(env::VarError::NotPresent),
        ) else {
            panic!("Expected a database configuration error");
        };
        let Err(bind_error) = Config::from_values(Ok(DATABASE.into()), Ok(secret.into())) else {
            panic!("Expected a bind configuration error");
        };
        assert!(db_error.is::<NonUnicodeDatabaseUrl>());
        assert!(bind_error.is::<std::net::AddrParseError>());
        for error in [db_error, bind_error] {
            assert!(!format!("{error:?}").contains(secret));
            assert!(!error.to_string().contains(secret));
            assert!(error.source().is_none());
        }
    }

    #[test]
    fn database_url_is_preserved_for_sqlx_validation() {
        // Do not add a different URL parser or change how an empty present value
        // is handled; SQLx owns connection-string validation.
        for value in [DATABASE, ""] {
            let config =
                Config::from_values(Ok(value.into()), Err(env::VarError::NotPresent)).unwrap();
            assert_eq!(config.database_url, value);
        }
    }
}
