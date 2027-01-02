use laravel::Application;
use laravel::foundation::ApplicationBuilder;

/// Create a fresh application for tests, reading `.env.testing` or `.env` with the overrides below.
pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    without_database().refresh_database()
}

/// For a test that brings a database of its own.
pub fn without_database() -> ApplicationBuilder {
    crate::configure().for_testing(env!("CARGO_MANIFEST_DIR")).with_envs([
        ("APP_ENV", "testing"),
        ("APP_DEBUG", "false"),
        ("BCRYPT_ROUNDS", "4"),
        ("CACHE_STORE", "memory"),
        ("DATABASE_URL", "sqlite://storage/app/testing.sqlite?mode=rwc"),
        ("SESSION_DRIVER", "database"),
        ("RESPALDO_VAULT_SOCKET", "/nowhere/panel.sock"),
    ])
}
